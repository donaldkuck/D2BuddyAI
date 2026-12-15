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

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            minimap_interval_sec: default_interval_sec(),
            capture_on_question: default_true(),
            minimap_roi: default_minimap_roi(),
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
#[cfg(feature = "capture")]
pub fn capture_minimap_summary(config: &VisionConfig) -> Result<Option<String>, String> {
    use xcap::Window;
    let windows = Window::all().map_err(|e| format!("枚举窗口失败: {e}"))?;
    let window = windows
        .into_iter()
        .find(|w| w.title().to_ascii_lowercase().contains("dota"))
        .ok_or_else(|| "未找到 Dota 2 窗口（不在对局中？）".to_string())?;
    let img = window
        .capture_image()
        .map_err(|e| format!("截图失败（macOS 需在系统设置授予屏幕录制权限）: {e}"))?;
    let crop = crop_roi(&img, config.minimap_roi)
        .ok_or_else(|| "小地图 ROI 裁剪失败（检查 minimap_roi 配置）".to_string())?;
    Ok(Some(analyze_minimap(&crop)))
}

#[cfg(not(feature = "capture"))]
pub fn capture_minimap_summary(_config: &VisionConfig) -> Result<Option<String>, String> {
    Err("当前构建未包含截图捕获（需要 --features voice-vision）".into())
}

/// 提问时调用：按配置截图并返回小地图感知文本；任何失败都降级为 None（不阻塞回答）。
pub fn capture_and_analyze(config: &VisionConfig) -> Option<String> {
    if !config.enabled || !config.capture_on_question {
        return None;
    }
    match capture_minimap_summary(config) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[vision] 截图失败，已跳过视觉信息: {e}");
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
    fn crop_roi_uses_fractional_bounds() {
        let img = RgbaImage::new(200, 100);
        let crop = crop_roi(&img, [0.0, 0.5, 0.5, 0.5]).unwrap();
        assert_eq!(crop.width(), 100);
        assert_eq!(crop.height(), 50);
        assert!(crop_roi(&img, [0.9, 0.9, 0.5, 0.5]).is_some());
        assert!(crop_roi(&img, [0.0, 0.0, 0.0, 0.0]).is_none());
    }
}
