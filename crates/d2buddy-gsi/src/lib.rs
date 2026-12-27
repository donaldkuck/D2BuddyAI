//! d2buddy-gsi: 通道 A — 官方 GSI 数据流（主干，必选）。
//!
//! 在 Dota 2 配置目录放置 `gamestate_integration_d2buddy.cfg` 后，游戏客户端会
//! 向本地端口（如 `127.0.0.1:3000`）高频 HTTP POST JSON 状态。
//!
//! 合规边界：仅被动接收官方接口推送，不注入进程、不读内存、不发请求到游戏。
//! 正常对局下 GSI 拿不到战争迷雾与敌方实时出装，这是设计上的已知局限
//! （由可选的 d2buddy-vision 通道 B 在 Phase 3 补齐）。
//!
//! 玩家视角字段用本地人机局脱敏样本验证，见 tests/fixtures/bot_pregame.json。

use anyhow::{Context, Result};
use axum::{extract::State, http::StatusCode, routing::{get, post}, Router};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Provider {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub appid: Option<i64>,
    #[serde(default)]
    pub version: Option<i64>,
    #[serde(default)]
    pub timestamp: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GsiMap {
    #[serde(default)]
    pub name: Option<String>,
    /// 游戏模式原始值（部分版本推送，可能是数字 23/22/1 或字符串；缺失时上层用配置兜底）。
    #[serde(default)]
    pub game_mode: Option<serde_json::Value>,
    #[serde(default)]
    pub matchid: Option<String>,
    /// 如 `DOTA_GAMERULES_STATE_GAME_IN_PROGRESS` / `..._POST_GAME` / `..._HERO_SELECTION`
    #[serde(default)]
    pub game_state: Option<String>,
    #[serde(default)]
    pub game_time: Option<i64>,
    #[serde(default)]
    pub clock_time: Option<i64>,
    #[serde(default)]
    pub radiant_score: Option<i32>,
    #[serde(default)]
    pub dire_score: Option<i32>,
    #[serde(default)]
    pub daytime: Option<bool>,
    #[serde(default)]
    pub nightstime: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GsiPlayer {
    #[serde(default)]
    pub steamid: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub activity: Option<String>,
    #[serde(default)]
    pub kills: Option<i32>,
    #[serde(default)]
    pub deaths: Option<i32>,
    #[serde(default)]
    pub assists: Option<i32>,
    #[serde(default)]
    pub last_hits: Option<i32>,
    #[serde(default)]
    pub denies: Option<i32>,
    #[serde(default)]
    pub gpm: Option<i32>,
    #[serde(default)]
    pub xpm: Option<i32>,
    #[serde(default)]
    pub gold: Option<i32>,
    #[serde(default)]
    pub gold_reliable: Option<i32>,
    #[serde(default)]
    pub gold_unreliable: Option<i32>,
    /// 队伍表示在不同版本可能是字符串（"radiant"）或数字（2/3），
    /// 用宽容类型避免类型不匹配导致整帧解析失败，上层再归一化。
    #[serde(default, alias = "team_name")]
    pub team: Option<serde_json::Value>,
}

/// 把 GSI 的 game_mode 值归一化为 "turbo" / "allpick" / "ranked"（无法识别时 None）。
/// 数字枚举：23=Turbo, 22=Ranked All Pick, 2=Captain's Mode, 1=All Pick。
pub fn normalize_game_mode(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(23) => Some("turbo".into()),
            Some(1) => Some("allpick".into()),
            Some(22) | Some(2) => Some("ranked".into()),
            _ => None,
        },
        serde_json::Value::String(s) => {
            let low = s.trim().to_ascii_lowercase();
            if low.contains("turbo") {
                Some("turbo".into())
            } else if low.contains("all") && low.contains("pick") {
                Some("allpick".into())
            } else if low.contains("rank") || low.contains("captain") || low == "cm" {
                Some("ranked".into())
            } else {
                None
            }
        }
        _ => None,
    }
}

/// 把 GSI 的 team 值归一化为 "radiant" / "dire"（无法识别时 None）。
pub fn normalize_team(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(s) => {
            let low = s.trim().to_ascii_lowercase();
            if low.contains("radiant") || low == "2" {
                Some("radiant".into())
            } else if low.contains("dire") || low == "3" {
                Some("dire".into())
            } else {
                None
            }
        }
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(2) => Some("radiant".into()),
            Some(3) => Some("dire".into()),
            _ => None,
        },
        _ => None,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AbilitySlot {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub level: Option<i32>,
    #[serde(default)]
    pub cooldown: Option<i32>,
    #[serde(default)]
    pub ultimate: Option<bool>,
    #[serde(default)]
    pub can_cast: Option<bool>,
    #[serde(default)]
    pub passive: Option<bool>,
    #[serde(default)]
    pub ability_active: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ItemSlot {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub cooldown: Option<i32>,
    #[serde(default)]
    pub charges: Option<i32>,
    #[serde(default)]
    pub can_cast: Option<bool>,
    #[serde(default)]
    pub passive: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GsiHero {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub level: Option<i32>,
    #[serde(default)]
    pub alive: Option<bool>,
    #[serde(default)]
    pub respawn_seconds: Option<i32>,
    #[serde(default)]
    pub health: Option<i32>,
    #[serde(default)]
    pub max_health: Option<i32>,
    #[serde(default)]
    pub health_percent: Option<i32>,
    #[serde(default)]
    pub mana: Option<i32>,
    #[serde(default)]
    pub max_mana: Option<i32>,
    #[serde(default)]
    pub mana_percent: Option<i32>,
    /// 部分版本把 KDA 放在 hero 下，两处都兼容。
    #[serde(default)]
    pub kills: Option<i32>,
    #[serde(default)]
    pub deaths: Option<i32>,
    #[serde(default)]
    pub assists: Option<i32>,
    /// `ability0`..`abilityN`，含大招标记。
    #[serde(default)]
    pub abilities: BTreeMap<String, AbilitySlot>,
    /// 玩家视角的 slot0..8、teleport0、neutral0 等槽位，兼容旧样本的 item0..8。
    #[serde(default)]
    pub items: BTreeMap<String, ItemSlot>,
}

impl GsiHero {
    /// 当前携带的装备内部名列表（已去掉 GSI 的 `item_` 前缀，空位已过滤）。
    /// 例如 GSI 的 `item_black_king_bar` -> `black_king_bar`，
    /// 可直接与 `d2buddy-meta` 的 `valid_items` 白名单比较。
    pub fn owned_items(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|(key, _)| !key.starts_with("stash") && !key.starts_with("preserved_neutral"))
            .filter_map(|(_, slot)| slot.name.as_deref())
            .map(normalize_item_name)
            .filter(|n| !n.is_empty() && n != "empty")
            .collect()
    }
}

/// 去掉 GSI 装备名统一的 `item_` 前缀。
pub fn normalize_item_name(raw: &str) -> String {
    raw.strip_prefix("item_").unwrap_or(raw).to_string()
}

/// 一次 GSI POST 的完整推送。未知顶层字段（minimap / allplayers / events 等）
/// 暂以原始 JSON 保留在 `extra` 里不丢弃，Phase 3 需要时再结构化。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GsiPayload {
    #[serde(default)]
    pub provider: Option<Provider>,
    #[serde(default)]
    pub map: Option<GsiMap>,
    #[serde(default)]
    pub player: Option<GsiPlayer>,
    #[serde(default)]
    pub hero: Option<GsiHero>,
    /// BP 阶段选/禁信息。结构随版本变化，Phase 1 先按原始 JSON 保存并用
    /// 字符串指纹做变更检测；拿到真实样本后（Sprint 0）改为结构化解析。
    #[serde(default)]
    pub draft: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

pub fn parse_payload(bytes: &[u8]) -> Result<GsiPayload> {
    let mut payload: GsiPayload = serde_json::from_slice(bytes).context("parse GSI payload")?;
    // 玩家视角的槽位与 hero 同级。仅接收单个有效槽位，避免观战的 team2/team3
    // 或新增的非槽位字段影响整帧。保留旧版嵌套字段作为回退。
    fn read_slots<T: serde::de::DeserializeOwned>(
        value: Option<serde_json::Value>,
        slots: &mut BTreeMap<String, T>,
    ) {
        if let Some(serde_json::Value::Object(map)) = value {
            for (key, value) in map {
                if value.get("name").is_some() {
                    if let Ok(slot) = serde_json::from_value(value) {
                        slots.insert(key, slot);
                    }
                }
            }
        }
    }
    if let Some(hero) = &mut payload.hero {
        read_slots(payload.extra.remove("items"), &mut hero.items);
        read_slots(payload.extra.remove("abilities"), &mut hero.abilities);
    }
    Ok(payload)
}

/// 草稿部分的变更指纹：相同选人重复推送时指纹不变，选人变更时指纹变化。
pub fn draft_fingerprint(payload: &GsiPayload) -> Option<String> {
    payload.draft.as_ref()
        .filter(|d| !d.as_object().is_some_and(|m| m.is_empty()))
        .map(|d| d.to_string())
}

/// 结构化草稿信息（从原始 draft JSON 提取英雄序列）。
/// 官方示例结构为 `team2/team3` 下的 `picks`/`bans` 数组，但不同版本字段可能漂移，
/// 因此这里做通用递归提取：收集所有 `npc_dota_hero_*` 字符串，
/// 按祖先键名是否含 "ban" 分类、team2/team3 归队（无队伍键的归入 team2 池）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DraftInfo {
    /// team2（Radiant）在选英雄内部名（完整 npc_ 名），保持出现顺序、去重。
    pub team2_picks: Vec<String>,
    /// team3（Dire）已选英雄。
    pub team3_picks: Vec<String>,
    /// 双方全部禁用英雄（不分队）。
    pub bans: Vec<String>,
}

pub fn parse_draft(value: &serde_json::Value) -> DraftInfo {
    fn push_unique(v: &mut Vec<String>, s: &str) {
        if !v.iter().any(|x| x == s) {
            v.push(s.to_string());
        }
    }
    fn walk(v: &serde_json::Value, path: &mut Vec<String>, out: &mut DraftInfo) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, val) in map {
                    path.push(k.clone());
                    walk(val, path, out);
                    path.pop();
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    walk(item, path, out);
                }
            }
            serde_json::Value::String(s) if s.starts_with("npc_dota_hero_") => {
                let in_bans = path.iter().any(|p| p.to_ascii_lowercase().contains("ban"));
                if in_bans {
                    push_unique(&mut out.bans, s);
                } else if path.iter().any(|p| p == "team3") {
                    push_unique(&mut out.team3_picks, s);
                } else {
                    // team2 或未标注队伍：归入 team2 池（己方判定在上层结合 player.team 再修正）。
                    push_unique(&mut out.team2_picks, s);
                }
            }
            _ => {}
        }
    }
    let mut out = DraftInfo::default();
    walk(value, &mut Vec::new(), &mut out);
    out
}

pub fn build_router(tx: mpsc::Sender<GsiPayload>) -> Router {
    Router::new()
        .route("/", post(handle_gsi))
        .route("/health", get(|| async { "ok" }))
        .with_state(tx)
}

async fn handle_gsi(
    State(tx): State<mpsc::Sender<GsiPayload>>,
    body: axum::body::Bytes,
) -> StatusCode {
    match parse_payload(&body) {
        Ok(payload) => {
            // 通道满时丢帧而非阻塞游戏推送：GSI 是周期快照，丢一帧可接受。
            let _ = tx.try_send(payload);
            StatusCode::OK
        }
        Err(e) => {
            eprintln!("[gsi] bad payload: {e}");
            StatusCode::BAD_REQUEST
        }
    }
}

/// 在 `addr` 上启动 GSI HTTP 监听。此函数阻塞到服务关闭。
pub async fn serve(addr: SocketAddr, tx: mpsc::Sender<GsiPayload>) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("bind GSI listener on {addr}"))?;
    serve_bound(listener,tx).await
}

/// 使用已绑定的监听器，让调用方在端口占用时决定是否重试。
pub async fn serve_bound(listener: tokio::net::TcpListener, tx: mpsc::Sender<GsiPayload>) -> Result<()> {
    axum::serve(listener, build_router(tx))
        .await
        .context("GSI server stopped with error")?;
    Ok(())
}

/// 生成 Valve GSI 配置文件内容。把返回值写入 Dota 2 配置目录下的
/// `gamestate_integration_d2buddy.cfg` 后重启游戏即可开始推送。
pub fn cfg_content(port: u16) -> String {
    format!(r#""Dota 2 Game State Integration v1.0"
{{
 "uri" "http://127.0.0.1:{port}"
 "timeout" "5.0"
 "buffer" "0.1"
 "throttle" "0.5"
 "heartbeat" "3.0"
 "data"
 {{
  "provider" "1"
  "map" "1"
  "player" "1"
  "hero" "1"
  "abilities" "1"
  "items" "1"
  "draft" "1"
  "buildings" "1"
 }}
 "auth"
 {{
  "token" "d2buddy"
 }}
}}
"#)
}

const DOTA_APP_ID: &str = "570";
const DOTA_STEAM_DIR: &str = "dota 2 beta";
const GSI_CFG_NAME: &str = "gamestate_integration_d2buddy.cfg";

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
}

fn add_root(roots: &mut Vec<PathBuf>, path: PathBuf) {
    if path.is_dir() && !roots.contains(&path) {
        roots.push(path);
    }
}

/// Steam 主目录候选（环境变量 `STEAM_PATH` 优先且视为唯一覆盖；
/// Windows 还会读取注册表、常见安装位置与各盘 Steam/SteamLibrary 目录）。
pub fn steam_root_candidates() -> Vec<PathBuf> {
    if let Ok(p) = std::env::var("STEAM_PATH") {
        let p = p.trim();
        if !p.is_empty() {
            return vec![PathBuf::from(p)];
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        use std::path::Path as StdPath;
        for root in registry::steam_roots() {
            add_root(&mut roots, root);
        }
        for key in ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"] {
            if let Some(pf) = std::env::var_os(key) {
                add_root(&mut roots, PathBuf::from(pf).join("Steam"));
            }
        }
        if let Some(drive) = std::env::var_os("SystemDrive") {
            add_root(&mut roots, PathBuf::from(drive).join("Steam"));
        }
        if let Some(home) = home_dir() {
            for name in ["Steam", "SteamLibrary"] {
                add_root(&mut roots, home.join(name));
            }
        }
        for letter in b'C'..=b'Z' {
            let drive = format!("{}:\\", letter as char);
            if !StdPath::new(&drive).is_dir() {
                continue;
            }
            for tail in [
                "Steam",
                "SteamLibrary",
                "Games\\Steam",
                "Games\\SteamLibrary",
                "Program Files (x86)\\Steam",
                "Program Files\\Steam",
            ] {
                let candidate = PathBuf::from(format!("{drive}{tail}"));
                if candidate.join("steamapps").is_dir() {
                    add_root(&mut roots, candidate);
                }
            }
        }
    }
    if let Some(home) = home_dir() {
        #[cfg(target_os = "macos")]
        add_root(
            &mut roots,
            home.join("Library/Application Support/Steam"),
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        for rel in [
            ".local/share/Steam",
            ".steam/steam",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam",
        ] {
            add_root(&mut roots, home.join(rel));
        }
        #[cfg(not(any(unix, windows)))]
        let _ = &home;
    }
    roots
}

#[cfg(windows)]
mod registry {
    use std::{ffi::c_void, path::PathBuf};

    const HKEY_CURRENT_USER: isize = 0x80000001u32 as i32 as isize;
    const HKEY_LOCAL_MACHINE: isize = 0x80000002u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            hkey: isize,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn query(root: isize, subkey: &str, value: &str) -> Option<PathBuf> {
        let subkey = wide(subkey);
        let value = wide(value);
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
        let mut size = 0u32;
        let rc = unsafe {
            RegGetValueW(
                root,
                subkey.as_ptr(),
                value.as_ptr(),
                flags,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if rc != 0 || size == 0 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize / 2) + 2];
        let mut size = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegGetValueW(
                root,
                subkey.as_ptr(),
                value.as_ptr(),
                flags,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc != 0 {
            return None;
        }
        buf.truncate((size as usize / 2).min(buf.len()));
        while buf.last() == Some(&0) {
            buf.pop();
        }
        let text = String::from_utf16(&buf).ok()?;
        let text = text.trim().trim_matches('"').trim().replace('/', "\\");
        (!text.is_empty()).then(|| PathBuf::from(text))
    }

    pub(super) fn steam_roots() -> Vec<PathBuf> {
        [
            query(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
            query(
                HKEY_LOCAL_MACHINE,
                r"SOFTWARE\WOW6432Node\Valve\Steam",
                "InstallPath",
            ),
            query(HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath"),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// 极简 VDF 引号字符串提取（处理 `\\` 与 `\"` 转义），供 libraryfolders/appmanifest 解析。
fn vdf_quoted_strings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        while let Some(c) = chars.next() {
            if c == '\\' {
                // Preserve literal Windows separators as well as VDF-escaped ones.
                if matches!(chars.peek(), Some('\\' | '"')) {
                    s.push(chars.next().unwrap());
                } else {
                    s.push(c);
                }
            } else if c == '"' {
                break;
            } else {
                s.push(c);
            }
        }
        out.push(s);
    }
    out
}

/// 解析 `libraryfolders.vdf`，返回所有库路径（`"path"` 键的值）。
pub fn parse_libraryfolders(text: &str) -> Vec<PathBuf> {
    let strs = vdf_quoted_strings(text);
    strs.windows(2)
        .filter(|pair| pair[0] == "path")
        .map(|pair| PathBuf::from(pair[1].clone()))
        .collect()
}

/// 解析 `appmanifest_570.acf` 的 installdir 字段（相对 steamapps/common 的目录名）。
pub fn parse_appmanifest_installdir(text: &str) -> Option<String> {
    let strs = vdf_quoted_strings(text);
    strs.windows(2)
        .find(|pair| pair[0] == "installdir")
        .map(|pair| pair[1].clone())
        .filter(|s| !s.is_empty())
}

fn cfg_path_for_install(install_root: &std::path::Path) -> PathBuf {
    install_root.join("game/dota/cfg/gamestate_integration").join(GSI_CFG_NAME)
}

fn push_unique(paths: &mut Vec<PathBuf>, p: PathBuf) {
    if !paths.contains(&p) {
        paths.push(p);
    }
}

/// 在给定 Steam 根目录下定位 Dota 2 的 GSI cfg 候选路径：
/// 解析每个库的 libraryfolders.vdf 与 appmanifest_570.acf 精确安装目录，
/// 再回退到默认目录名 `dota 2 beta` 的猜测路径。
pub fn find_dota_cfg_paths(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for root in roots {
        let mut libs: Vec<PathBuf> = vec![root.clone()];
        for vdf in [
            root.join("steamapps/libraryfolders.vdf"),
            root.join("config/libraryfolders.vdf"),
        ] {
            if let Ok(text) = std::fs::read_to_string(&vdf) {
                for lib in parse_libraryfolders(&text) {
                    if !libs.contains(&lib) {
                        libs.push(lib);
                    }
                }
            }
        }
        for lib in &libs {
            let steamapps = lib.join("steamapps");
            let manifest = steamapps.join(format!("appmanifest_{DOTA_APP_ID}.acf"));
            if let Ok(text) = std::fs::read_to_string(&manifest) {
                if let Some(installdir) = parse_appmanifest_installdir(&text) {
                    push_unique(
                        &mut out,
                        cfg_path_for_install(&steamapps.join("common").join(installdir)),
                    );
                }
            }
            push_unique(
                &mut out,
                cfg_path_for_install(&steamapps.join("common").join(DOTA_STEAM_DIR)),
            );
        }
    }
    out
}

/// 自动探测 Dota 2 的 GSI `.cfg` 安装位置候选（按可能性排序，建议先选父目录真实存在的）。
pub fn candidate_cfg_paths() -> Vec<PathBuf> {
    let roots = steam_root_candidates();
    let found = find_dota_cfg_paths(&roots);
    if !found.is_empty() {
        return found;
    }
    // 兜底：没有可解析库时按根目录拼默认路径（供 --install-gsi-cfg 建目录时选）。
    roots
        .iter()
        .map(|r| cfg_path_for_install(&r.join("steamapps/common").join(DOTA_STEAM_DIR)))
        .collect()
}

/// 把 cfg 内容写入指定路径（用于自动安装；写入前请由上层做路径确认）。
pub fn write_cfg(path: &std::path::Path, port: u16) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create cfg dir {}", parent.display()))?;
    }
    std::fs::write(path, cfg_content(port))
        .with_context(|| format!("write cfg {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 按 Valve 公开规范手写的合成样本。拿到真实推送后应替换/补充为真实 fixture。
    pub const SAMPLE_JSON: &str = r#"{
      "provider": {"name": "Dota 2", "appid": 570, "version": 52, "timestamp": 1734000000},
      "map": {
        "name": "dota", "matchid": "8123456789",
        "game_state": "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS",
        "game_time": 845, "clock_time": 720,
        "daytime": true, "nightstime": false
      },
      "player": {
        "steamid": "76561198000000000", "name": "player1", "activity": "playing",
        "kills": 2, "deaths": 1, "assists": 3, "last_hits": 118, "denies": 9,
        "gpm": 512, "xpm": 560, "gold": 1240, "gold_reliable": 1240,
        "gold_unreliable": 0, "team": "radiant"
      },
      "hero": {
        "name": "npc_dota_hero_antimage", "level": 11, "alive": true,
        "respawn_seconds": 0, "health": 1400, "max_health": 1400,
        "health_percent": 100, "mana": 800, "max_mana": 912, "mana_percent": 88,
        "abilities": {
          "ability0": {"name": "antimage_mana_break", "level": 4, "cooldown": 0},
          "ability3": {"name": "antimage_mana_void", "level": 1, "cooldown": 0, "ultimate": true}
        },
        "items": {
          "item0": {"name": "item_power_treads", "cooldown": 0},
          "item1": {"name": "item_bfury", "cooldown": 0},
          "item2": {"name": "empty", "cooldown": 0},
          "neutral0": {"name": "item_occult_bracelet", "cooldown": 0}
        }
      },
      "draft": {"team2": {"bans": ["npc_dota_hero_axe"]}, "team3": {"picks": ["npc_dota_hero_medusa"]}}
    }"#;

    #[test]
    fn reads_live_bot_player_and_top_level_slots() {
        let p = parse_payload(include_bytes!("../tests/fixtures/bot_pregame.json")).unwrap();
        let player = p.player.as_ref().unwrap();
        assert_eq!(normalize_team(player.team.as_ref().unwrap()).as_deref(), Some("radiant"));
        assert_eq!(player.gold, Some(540));
        assert_eq!(draft_fingerprint(&p), None);
        let hero = p.hero.as_ref().unwrap();
        assert_eq!(hero.owned_items(), ["tpscroll"]);
        assert_eq!(hero.items["teleport0"].charges, Some(1));
        assert_eq!(hero.abilities["ability1"].name.as_deref(), Some("obsidian_destroyer_astral_imprisonment"));
    }

    #[test]
    fn ignores_inactive_storage_and_isolates_bad_slots() {
        let p = parse_payload(br#"{"hero":{}, "items":{
            "slot0":{"name":"item_boots"}, "slot1":{"name":"item_test","charges":"?"},
            "stash0":{"name":"item_blink"}, "preserved_neutral6":{"name":"item_test"}
        }}"#).unwrap();
        assert_eq!(p.hero.unwrap().owned_items(), ["boots"]);
    }

    #[test]
    fn parses_sample_payload() {
        let p = parse_payload(SAMPLE_JSON.as_bytes()).unwrap();
        let map = p.map.as_ref().unwrap();
        assert_eq!(map.clock_time, Some(720));
        assert_eq!(map.game_state.as_deref(), Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS"));
        let hero = p.hero.as_ref().unwrap();
        assert_eq!(hero.name.as_deref(), Some("npc_dota_hero_antimage"));
        assert_eq!(hero.level, Some(11));
        assert_eq!(p.player.as_ref().unwrap().kills, Some(2));
    }

    #[test]
    fn owned_items_strip_prefix_and_skip_empty() {
        let p = parse_payload(SAMPLE_JSON.as_bytes()).unwrap();
        let items = p.hero.as_ref().unwrap().owned_items();
        assert!(items.contains(&"power_treads".to_string()));
        assert!(items.contains(&"bfury".to_string()));
        assert!(!items.iter().any(|i| i.contains("item_") || i == "empty"));
    }

    #[test]
    fn draft_fingerprint_changes_with_draft() {
        let p1 = parse_payload(SAMPLE_JSON.as_bytes()).unwrap();
        let p2 = parse_payload(SAMPLE_JSON.as_bytes()).unwrap();
        assert_eq!(draft_fingerprint(&p1), draft_fingerprint(&p2));
        let changed = SAMPLE_JSON.replace("npc_dota_hero_medusa", "npc_dota_hero_axe");
        let p3 = parse_payload(changed.as_bytes()).unwrap();
        assert_ne!(draft_fingerprint(&p1), draft_fingerprint(&p3));
    }

    #[test]
    fn parse_libraryfolders_extracts_paths() {
        let text = r#""libraryfolders"
{
    "0"
    {
        "path"		"C:\\Program Files (x86)\\Steam"
    }
    "1"
    {
        "path"		"D:\\SteamLibrary"
        "apps" { "570" "123" }
    }
}"#;
        let libs = parse_libraryfolders(text);
        assert_eq!(libs.len(), 2);
        assert_eq!(libs[0].display().to_string(), r"C:\Program Files (x86)\Steam");
        assert_eq!(libs[1].display().to_string(), r"D:\SteamLibrary");
        let raw = r#""path" "C:\Program Files (x86)\Steam" "path" "D:\SteamLibrary""#;
        assert_eq!(parse_libraryfolders(raw), libs);
        assert!(parse_libraryfolders("no quotes here").is_empty());
    }

    #[test]
    fn parse_appmanifest_installdir_finds_value() {
        let text = r#""AppState"
{
        "appid" "570"
        "installdir" "dota 2 beta"
}"#;
        assert_eq!(parse_appmanifest_installdir(text).as_deref(), Some("dota 2 beta"));
        assert_eq!(parse_appmanifest_installdir("\"appid\" \"570\""), None);
    }

    #[test]
    fn find_dota_cfg_paths_with_custom_library() {
        let base = std::env::temp_dir().join(format!("d2buddy-steam-test-{}", std::process::id()));
        let root = base.join("Steam");
        let lib2 = base.join("SteamLibrary");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(root.join("steamapps/common/dota 2 beta")).unwrap();
        std::fs::create_dir_all(lib2.join("steamapps/common/dota 2 beta")).unwrap();
        std::fs::write(
            root.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} }}",
                root.display(),
                lib2.display()
            ),
        )
        .unwrap();
        std::fs::write(
            lib2.join("steamapps/appmanifest_570.acf"),
            "\"AppState\" { \"appid\" \"570\" \"installdir\" \"dota 2 beta\" }",
        )
        .unwrap();
        let paths = find_dota_cfg_paths(&[root.clone()]);
        let expect_root = root.join("steamapps/common/dota 2 beta/game/dota/cfg/gamestate_integration/gamestate_integration_d2buddy.cfg");
        let expect_lib = lib2.join("steamapps/common/dota 2 beta/game/dota/cfg/gamestate_integration/gamestate_integration_d2buddy.cfg");
        assert!(paths.contains(&expect_root), "paths={paths:?}");
        assert!(paths.contains(&expect_lib), "paths={paths:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_draft_extracts_teams_and_bans() {
        let v: serde_json::Value = serde_json::json!({
            "team2": {"picks": ["npc_dota_hero_antimage"], "bans": ["npc_dota_hero_medusa"]},
            "team3": {"picks": ["npc_dota_hero_axe", "npc_dota_hero_antimage"]}
        });
        let d = parse_draft(&v);
        assert_eq!(d.team2_picks, vec!["npc_dota_hero_antimage"]);
        // team3 里的 antimage 是另一队同名不可能出现，但去重逻辑独立于队伍：
        // 同名在不同队各自保留，不在 bans 里。
        assert!(d.team3_picks.contains(&"npc_dota_hero_axe".to_string()));
        assert_eq!(d.bans, vec!["npc_dota_hero_medusa"]);
        // 非法结构不 panic。
        assert_eq!(parse_draft(&serde_json::json!(null)), DraftInfo::default());
        // team 归一化：字符串与数字两种表示。
        assert_eq!(normalize_team(&serde_json::json!("radiant")).as_deref(), Some("radiant"));
        assert_eq!(normalize_team(&serde_json::json!(3)).as_deref(), Some("dire"));
        assert_eq!(normalize_team(&serde_json::json!("unknown")), None);
    }

    #[test]
    fn cfg_content_has_uri_and_token() {
        let cfg = cfg_content(3000);
        let example = include_str!("../../../examples/gamestate_integration_d2buddy.cfg");
        assert_eq!(cfg, example.replace("\r\n", "\n"));
        assert!(cfg.contains("http://127.0.0.1:3000"));
        assert!(cfg.contains("d2buddy"));
        assert!(cfg.contains(r#""heartbeat" "3.0""#));
        for key in ["provider", "map", "player", "hero", "abilities", "items", "draft", "buildings"] {
            assert!(cfg.contains(&format!(r#""{key}" "1""#)));
        }
        assert!(cfg_content(31057).contains("http://127.0.0.1:31057"));
        assert!(cfg.contains("\"throttle\" \"0.5\""));
    }

    #[test]
    fn bad_json_is_error() {
        assert!(parse_payload(b"not json").is_err());
    }
}

pub mod recording;

#[derive(Debug, Deserialize)]
pub struct BuildingHealth {
    pub health: u32,
    pub max_health: u32,
}

impl GsiPayload {
    /// 只返回本帧有明确血量的建筑。缺失不能推断为已摧毁。
    pub fn buildings(&self) -> impl Iterator<Item = (&str, &str, BuildingHealth)> {
        self.extra.get("buildings").and_then(|v| v.as_object()).into_iter().flatten()
            .flat_map(|(team, entries)| {
                entries.as_object().into_iter().flatten().filter_map(move |(name, entry)| {
                    let hp = BuildingHealth::deserialize(entry).ok()?;
                    (hp.max_health > 0 && hp.health <= hp.max_health)
                        .then_some((team.as_str(), name.as_str(), hp))
                })
            })
    }
}

#[test]
fn demo_buildings_skip_incomplete_entries() {
    let frame = parse_payload(br#"{"buildings":{"radiant":{"dota_goodguys_tower1_mid":{"health":1800,"max_health":1800},"unknown":{"health":0}}}}"#).unwrap();
    let mut entries = frame.buildings();
    let (team, name, hp) = entries.next().unwrap();
    assert_eq!((team, name, hp.health, hp.max_health), ("radiant", "dota_goodguys_tower1_mid", 1800, 1800));
    assert!(entries.next().is_none());
}
