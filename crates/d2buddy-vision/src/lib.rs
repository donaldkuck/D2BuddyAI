//! d2buddy-vision: 通道 B — 局部截屏感知（增强插件，可选）。
//!
//! 设计约束（见方案 §3.1 通道 B）：
//! - **只在玩家提问时**抓一帧（不是全程录屏），且只裁剪小地图 ROI；
//! - 只用系统屏幕捕获 API 读显示器像素（`xcap`），不注入游戏进程、不读内存；
//! - 分析全程本地完成，只向 llama prompt 输出结构化文本，原始截图不出本机；
//! - 找不到 Dota 2 窗口（不在游戏里）就跳过，不截桌面/其他应用。
//!
//! 当前实现（V1）：小地图 3x3 网格彩色像素活动摘要（红/绿单位大致方位）。
//! 计分板敌方装备图标识别、兵线深度估计为后续迭代（需要真实截图校准）。

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisionConfig {
    #[serde(default)]
    pub enabled: bool,
    /// 小地图采样间隔（秒，V1 按需触发模式下仅作保留字段）。
    #[serde(default = "default_interval_sec")]
    pub minimap_interval_sec: u32,
    /// 提问时是否自动截图获取小地图信息。
    #[serde(default = "default_true")]
    pub capture_on_question: bool,
    /// 小地图 ROI（相对游戏窗口的 [x, y, w, h] 占比）。
    /// 默认按 16:9 全屏 + 默认 UI 缩放估计（左下角区域），不同分辨率/UI 设置需校准。
    #[serde(default = "default_minimap_roi")]
    pub minimap_roi: [f32; 4],
    /// 记分板(按住 Tab 时)面板 ROI（相对游戏窗口占比），装备图标网格在此区域内找。
    #[serde(default = "default_scoreboard_roi")]
    pub scoreboard_roi: [f32; 4],
    /// 记分板内装备图标起始 x（ROI 宽度占比）与列步进（ROI 宽度占比）。
    #[serde(default = "default_scoreboard_item_x0")]
    pub scoreboard_item_x0: f32,
    #[serde(default = "default_scoreboard_item_dx")]
    pub scoreboard_item_dx: f32,
}

fn default_interval_sec() -> u32 {
    4
}
fn default_true() -> bool {
    true
}
fn default_minimap_roi() -> [f32; 4] {
    [0.0, 0.735, 0.133, 0.265]
}
fn default_scoreboard_roi() -> [f32; 4] {
    [0.27, 0.04, 0.46, 0.44]
}
fn default_scoreboard_item_x0() -> f32 {
    0.50
}
fn default_scoreboard_item_dx() -> f32 {
    0.052
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            minimap_interval_sec: default_interval_sec(),
            capture_on_question: default_true(),
            minimap_roi: default_minimap_roi(),
            scoreboard_roi: default_scoreboard_roi(),
            scoreboard_item_x0: default_scoreboard_item_x0(),
            scoreboard_item_dx: default_scoreboard_item_dx(),
        }
    }
}

/// 当前构建是否包含截图捕获实现。
pub fn feature_enabled() -> bool {
    cfg!(any(feature = "vision", feature = "capture"))
}

/// 按相对 ROI 从图像裁剪子图（越界坐标会被钳制；尺寸不足返回 None）。
pub fn crop_roi(img: &image::RgbaImage, roi: [f32; 4]) -> Option<image::RgbaImage> {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return None;
    }
    let clamp01 = |v: f32| v.clamp(0.0, 1.0);
    let x0 = (clamp01(roi[0]) * w as f32) as u32;
    let y0 = (clamp01(roi[1]) * h as f32) as u32;
    let x1 = ((x0 as f32 + clamp01(roi[2]) * w as f32) as u32).min(w);
    let y1 = ((y0 as f32 + clamp01(roi[3]) * h as f32) as u32).min(h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(image::imageops::crop_imm(img, x0, y0, x1 - x0, y1 - y0).to_image())
}

/// 小地图 3x3 网格彩色活动摘要。
/// 统计每格饱和像素里偏红/偏绿的数量（英雄头像与兵线点都会计入，
/// 因此表述为空泛的“像素活动”，不当作精确单位计数）。
pub fn analyze_minimap(img: &image::RgbaImage) -> String {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return "小地图裁剪为空".into();
    }
    const ZONES: [[&str; 3]; 3] = [
        ["左上", "上方中央", "右上"],
        ["左侧中部", "地图中央", "右侧中部"],
        ["左下", "下方中央", "右下"],
    ];
    let mut parts: Vec<String> = Vec::new();
    for row in 0..3u32 {
        for col in 0..3u32 {
            let x0 = col * w / 3;
            let x1 = ((col + 1) * w / 3).min(w);
            let y0 = row * h / 3;
            let y1 = ((row + 1) * h / 3).min(h);
            let mut red = 0u64;
            let mut green = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = img.get_pixel(x, y);
                    let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
                    let mx = r.max(g).max(b);
                    let mn = r.min(g).min(b);
                    if mx - mn <= 70 || mx <= 90 {
                        continue; // 灰度/暗像素不计
                    }
                    if g >= r && g >= b {
                        green += 1;
                    } else if r > g && r >= b {
                        red += 1;
                    }
                }
            }
            let cell_area = ((x1 - x0) * (y1 - y0)) as u64;
            let threshold = (cell_area / 200).max(20);
            if red + green >= threshold {
                parts.push(format!("{}: 红{}px/绿{}px", ZONES[row as usize][col as usize], red, green));
            }
        }
    }
    if parts.is_empty() {
        "小地图未检测到明显彩色单位活动".into()
    } else {
        format!(
            "小地图3x3网格彩色像素活动（红≈偏敌方色/绿≈偏己方色）: {}",
            parts.join("；")
        )
    }
}

/// 抓取 Dota 2 窗口的小地图区域并分析。返回 Ok(None) 表示窗口/ROI 不可用，
/// Err 表示捕获失败（权限等）并附可读原因。需 `capture` feature。
/// 常见核心装备内部名（记分板图标模板匹配候选集，按歧义率/价值取样而非全 214 件，
/// 避免全量扫描的延迟与误检；冷门件不在此列，后续可扩）。
pub const CORE_ITEMS: &[&str] = &[
    "bfury", "black_king_bar", "blink", "manta", "power_treads", "heart",
    "assault_cuirass", "shivas_guard", "hood_of_defiance", "pipe_of_insight",
    "glimmer_cape", "force_staff", "shadow_blade", "silver_edge", "maelstrom",
    "mjollnir", "radiance", "daedalus", "butterfly", "monkey_king_bar",
    "abyssal_blade", "scythe_of_vyse", "orchid_malevolence", "bloodthorn",
    "aghanims_scepter", "aghanims_shard", "arcane_boots", "phase_boots",
    "boots_of_travel", "blade_mail", "heavens_halberd", "lotus_orb",
    "linkens_sphere", "refresher_orb", "octarine_core", "satantic",
    "spirit_vessel", "solar_crest", "guardian_greaves", "crimson_guard",
    "echo_sabre", "diffusal_blade", "desolator", "nullifier", "harpoon",
    "ward_observer", "ward_sentry", "dust", "gem_of_true_sight",
];

const TEMPLATE_SIZE: u32 = 24;

/// 装备图标模板（24x24 灰度、零均值归一化向量）。
#[derive(Debug, Clone)]
pub struct IconTemplate {
    pub name: String,
    gray: Vec<f32>,
}

fn normalized_gray(img: &image::RgbaImage) -> Vec<f32> {
    let resized = image::imageops::resize(
        img,
        TEMPLATE_SIZE,
        TEMPLATE_SIZE,
        image::imageops::FilterType::Triangle,
    );
    let mut v: Vec<f32> = resized
        .pixels()
        .map(|p| 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32)
        .collect();
    let mean = v.iter().sum::<f32>() / v.len().max(1) as f32;
    for x in &mut v {
        *x -= mean;
    }
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-6 {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}

impl IconTemplate {
    pub fn from_image(name: &str, img: &image::RgbaImage) -> Self {
        Self { name: name.to_string(), gray: normalized_gray(img) }
    }
}

/// 在一个图标格里找最相似模板，返回 (内部名, 相关系数)。无模板返回 None。
pub fn match_cell(
    cell: &image::RgbaImage,
    templates: &[IconTemplate],
) -> Option<(String, f32)> {
    let v = normalized_gray(cell);
    let mut best: Option<(String, f32)> = None;
    for t in templates {
        let score: f32 = v.iter().zip(&t.gray).map(|(a, b)| a * b).sum();
        if best.as_ref().map(|(_, s)| score > *s).unwrap_or(true) {
            best = Some((t.name.clone(), score));
        }
    }
    best
}

/// 记分板装备格的像素矩形（x, y, w, h）。几何为估计值，靠配置校准。
pub fn scoreboard_cell_rect(
    img_w: u32,
    img_h: u32,
    config: &VisionConfig,
    row: usize,
    col: usize,
) -> Option<(u32, u32, u32, u32)> {
    let roi = config.scoreboard_roi;
    let roi_w = roi[2] * img_w as f32;
    let roi_h = roi[3] * img_h as f32;
    let roi_x = roi[0] * img_w as f32;
    let roi_y = roi[1] * img_h as f32;
    let row_h = roi_h / 10.0;
    let cell_h = row_h * 0.65;
    let cy = roi_y + row as f32 * row_h + (row_h - cell_h) / 2.0;
    let cell_w = roi_w * config.scoreboard_item_dx * 0.8;
    let cx = roi_x + roi_w * config.scoreboard_item_x0 + col as f32 * (roi_w * config.scoreboard_item_dx);
    let x = cx.floor() as u32;
    let y = cy.floor() as u32;
    if x >= img_w || y >= img_h {
        return None;
    }
    let w = (cell_w as u32).min(img_w - x);
    let h = (cell_h as u32).min(img_h - y);
    if w < 4 || h < 4 {
        None
    } else {
        Some((x, y, w, h))
    }
}

/// 在记分板区域识别装备图标。own_team 为 radiant 时敌方在下半 5 行，dire 时在上半。
/// 返回 (排号 0-9, 内部名, 分数)，分数 >=0.82 才保留。
pub fn detect_scoreboard_items(
    img: &image::RgbaImage,
    config: &VisionConfig,
    own_team: Option<&str>,
    templates: &[IconTemplate],
) -> Vec<(usize, String, f32)> {
    if templates.is_empty() {
        return Vec::new();
    }
    let rows: Vec<usize> = match own_team {
        Some("dire") => (0..5).collect(),
        Some("radiant") => (5..10).collect(),
        _ => (0..10).collect(),
    };
    let mut hits = Vec::new();
    for row in rows {
        for col in 0..10 {
            let Some((x, y, w, h)) =
                scoreboard_cell_rect(img.width(), img.height(), config, row, col)
            else {
                continue;
            };
            let cell = image::imageops::crop_imm(img, x, y, w, h).to_image();
            if let Some((name, score)) = match_cell(&cell, templates) {
                if score >= 0.82 {
                    hits.push((row, name, score));
                }
            }
        }
    }
    hits
}

/// 整窗分析：小地图摘要 + 记分板装备识别（同一帧全屏捕获的游戏窗口裁剪图）。
pub fn analyze_full_window(
    img: &image::RgbaImage,
    config: &VisionConfig,
    own_team: Option<&str>,
    templates: &[IconTemplate],
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(crop) = crop_roi(img, config.minimap_roi) {
        parts.push(analyze_minimap(&crop));
    }
    let hits = detect_scoreboard_items(img, config, own_team, templates);
    if !hits.is_empty() {
        let mut rows: Vec<(usize, Vec<String>)> = Vec::new();
        for (row, name, score) in &hits {
            let label = format!("{}({:.2})", name, score);
            match rows.iter_mut().find(|(r, _)| r == row) {
                Some((_, names)) => names.push(label),
                None => rows.push((*row, vec![label])),
            }
        }
        let row_strs: Vec<String> = rows
            .iter()
            .map(|(row, names)| format!("第{}排: {}", row + 1, names.join("、")))
            .collect();
        parts.push(format!(
            "记分板识别到的装备图标（模板匹配，行序从上到下）: {}",
            row_strs.join("；")
        ));
    }
    parts.join("；")
}

/// 从缓存目录加载/下载装备图标模板（下载失败的单件跳过，不阻塞）。
#[cfg(feature = "capture")]
pub fn load_item_templates(names: &[&str], cache_dir: &Path) -> Vec<IconTemplate> {
    let mut out = Vec::new();
    for name in names {
        let path = cache_dir.join(format!("{name}.png"));
        if !path.exists() {
            let _ = std::fs::create_dir_all(cache_dir);
            let url = format!(
                "https://cdn.cloudflare.steamstatic.com/apps/dota2/images/dota_react/items/{name}.png"
            );
            if let Ok(resp) = reqwest::blocking::get(&url) {
                if resp.status().is_success() {
                    if let Ok(bytes) = resp.bytes() {
                        let _ = std::fs::write(&path, &bytes);
                    }
                }
            }
        }
        if let Ok(img) = image::open(&path) {
            out.push(IconTemplate::from_image(name, &img.to_rgba8()));
        }
    }
    out
}

#[cfg(not(feature = "capture"))]
pub fn load_item_templates(_names: &[&str], _cache_dir: &Path) -> Vec<IconTemplate> {
    Vec::new()
}

/// 全屏截图并裁剪到 Dota 2 窗口区域（窗口外桌面内容不进入后续分析，保隐私）。
#[cfg(feature = "capture")]
pub fn capture_game_window() -> Result<image::RgbaImage, String> {
    use xcap::{Monitor, Window};
    let windows = Window::all().map_err(|e| format!("枚举窗口失败: {e}"))?;
    let window = windows
        .into_iter()
        .find(|w| w.title().to_ascii_lowercase().contains("dota"))
        .ok_or_else(|| "未找到 Dota 2 窗口（不在对局中？）".to_string())?;
    let monitors = Monitor::all().map_err(|e| format!("枚举显示器失败: {e}"))?;
    let cx = window.x() + (window.width() as i32) / 2;
    let cy = window.y() + (window.height() as i32) / 2;
    let monitor = monitors
        .into_iter()
        .find(|m| {
            cx >= m.x()
                && cx < m.x() + m.width() as i32
                && cy >= m.y()
                && cy < m.y() + m.height() as i32
        })
        .ok_or_else(|| "Dota 窗口不在任何已连接显示器上".to_string())?;
    let full = monitor
        .capture_image()
        .map_err(|e| format!("全屏截图失败（macOS 需在系统设置授予屏幕录制权限）: {e}"))?;
    let rx = (window.x() - monitor.x()).clamp(0, full.width() as i32) as u32;
    let ry = (window.y() - monitor.y()).clamp(0, full.height() as i32) as u32;
    let rw = window.width().min(full.width() - rx);
    let rh = window.height().min(full.height() - ry);
    if rw == 0 || rh == 0 {
        return Err("游戏窗口区域无效".into());
    }
    Ok(image::imageops::crop_imm(&full, rx, ry, rw, rh).to_image())
}

#[cfg(not(feature = "capture"))]
pub fn capture_game_window() -> Result<image::RgbaImage, String> {
    Err("当前构建未包含截图捕获（需要 --features voice-vision）".into())
}

#[cfg(feature = "capture")]
pub fn capture_minimap_summary(config: &VisionConfig) -> Result<Option<String>, String> {
    let img = capture_game_window()?;
    let crop = crop_roi(&img, config.minimap_roi)
        .ok_or_else(|| "小地图 ROI 裁剪失败（检查 minimap_roi 配置）".to_string())?;
    Ok(Some(analyze_minimap(&crop)))
}

#[cfg(not(feature = "capture"))]
pub fn capture_minimap_summary(_config: &VisionConfig) -> Result<Option<String>, String> {
    Err("当前构建未包含截图捕获（需要 --features voice-vision）".into())
}

/// 提问时调用：全屏截图→定位游戏窗口→整窗分析（小地图+记分板装备）返回文本；
/// 任何失败都降级为 None（不阻塞回答）。图标模板从 icon_cache 目录读/下载。
pub fn capture_and_analyze(
    config: &VisionConfig,
    own_team: Option<&str>,
    icon_cache: &Path,
) -> Option<String> {
    if !config.enabled || !config.capture_on_question {
        return None;
    }
    match capture_game_window() {
        Ok(img) => {
            let templates = load_item_templates(CORE_ITEMS, icon_cache);
            Some(analyze_full_window(&img, config, own_team, &templates))
        }
        Err(e) => {
            eprintln!("[vision] 全屏截图失败，已跳过视觉信息: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    #[test]
    fn disabled_by_default() {
        let cfg = VisionConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.minimap_interval_sec, 4);
        assert!(cfg.capture_on_question);
        assert_eq!(cfg.minimap_roi, [0.0, 0.735, 0.133, 0.265]);
    }

    #[test]
    fn analyze_minimap_detects_colored_regions() {
        let mut img = RgbaImage::new(90, 90);
        // 右上格涂红、左下格涂绿。
        for y in 0..30 {
            for x in 60..90 {
                img.put_pixel(x, y, Rgba([220, 30, 30, 255]));
            }
        }
        for y in 60..90 {
            for x in 0..30 {
                img.put_pixel(x, y, Rgba([30, 220, 30, 255]));
            }
        }
        let s = analyze_minimap(&img);
        assert!(s.contains("右上"), "{s}");
        assert!(s.contains("左下"), "{s}");
        assert!(s.contains("红"), "{s}");
        // 纯灰图无活动。
        let gray = RgbaImage::from_pixel(60, 60, Rgba([80, 80, 80, 255]));
        assert!(analyze_minimap(&gray).contains("未检测到"), "{}", analyze_minimap(&gray));
    }

    #[test]
    fn scoreboard_icon_matching_detects_pasted_templates() {
        // 造两个纹理完全不同的合成图标模板。
        let make_icon = |seed: u32| -> RgbaImage {
            let mut img = RgbaImage::new(48, 48);
            for y in 0..48 {
                for x in 0..48 {
                    img.put_pixel(
                        x,
                        y,
                        Rgba([
                            ((x * 7 + seed * 13) % 256) as u8,
                            ((y * 5 + seed * 29) % 256) as u8,
                            ((x * 3 + y * 11 + seed * 7) % 256) as u8,
                            255,
                        ]),
                    );
                }
            }
            img
        };
        let templates = vec![
            IconTemplate::from_image("bfury", &make_icon(1)),
            IconTemplate::from_image("blink", &make_icon(2)),
        ];
        let cfg = VisionConfig { enabled: true, ..Default::default() };
        let mut full = RgbaImage::from_pixel(960, 540, Rgba([40, 40, 40, 255]));
        // 按几何把图标贴到第 7 排（敌方行，own_team=radiant 时查 5..10）第 2、3 格。
        for (col, seed) in [(2usize, 1u32), (3usize, 2u32)] {
            let (x, y, w, h) = scoreboard_cell_rect(960, 540, &cfg, 7, col).unwrap();
            let icon = make_icon(seed);
            let resized = image::imageops::resize(&icon, w, h, image::imageops::FilterType::Triangle);
            for yy in 0..h {
                for xx in 0..w {
                    full.put_pixel(x + xx, y + yy, *resized.get_pixel(xx, yy));
                }
            }
        }
        let hits = detect_scoreboard_items(&full, &cfg, Some("radiant"), &templates);
        let names: Vec<&str> = hits.iter().map(|(_, n, _)| n.as_str()).collect();
        assert!(names.contains(&"bfury"), "hits={hits:?}");
        assert!(names.contains(&"blink"), "hits={hits:?}");
        assert!(hits.iter().all(|(row, _, _)| *row == 7));
        // 整窗分析应包含小地图行与记分板行。
        let summary = analyze_full_window(&full, &cfg, Some("radiant"), &templates);
        assert!(summary.contains("记分板"), "{summary}");
    }

    #[test]
    fn crop_roi_uses_fractional_bounds() {
        let img = RgbaImage::new(200, 100);
        let crop = crop_roi(&img, [0.0, 0.5, 0.5, 0.5]).unwrap();
        assert_eq!(crop.width(), 100);
        assert_eq!(crop.height(), 50);
        assert!(crop_roi(&img, [0.9, 0.9, 0.5, 0.5]).is_some());
        assert!(crop_roi(&img, [0.0, 0.0, 0.0, 0.0]).is_none());
    }
}
