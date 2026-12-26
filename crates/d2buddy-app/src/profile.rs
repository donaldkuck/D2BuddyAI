//! 桌面模式的数据目录和系统集成。桌面窗口不依赖工作目录可写。
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn desktop_active() -> bool {
    std::env::var_os("D2BUDDY_DESKTOP").is_some_and(|v| !v.is_empty())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

fn data_dir_from(
    explicit: Option<std::ffi::OsString>,
    xdg: Option<std::ffi::OsString>,
    local: Option<std::ffi::OsString>,
    roaming: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
    macos: bool,
    windows: bool,
) -> PathBuf {
    if let Some(dir) = explicit.filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    let base = if macos {
        home.map(|h| h.join("Library/Application Support"))
            .unwrap_or_else(std::env::temp_dir)
    } else if windows {
        local
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| roaming.filter(|v| !v.is_empty()).map(PathBuf::from))
            .or_else(|| home.map(|h| h.join("AppData/Local")))
            .unwrap_or_else(std::env::temp_dir)
    } else {
        xdg.filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".local/share")))
            .unwrap_or_else(std::env::temp_dir)
    };
    base.join(if windows { "D2BuddyAI" } else { "d2buddy-ai" })
}

pub(crate) fn data_dir() -> PathBuf {
    data_dir_from(
        std::env::var_os("D2BUDDY_DATA_DIR"),
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("LOCALAPPDATA"),
        std::env::var_os("APPDATA"),
        home_dir(),
        cfg!(target_os = "macos"),
        cfg!(windows),
    )
}

/// 桌面模式把练习档案放在用户数据目录，普通命令行模式仍遵循 config.toml。
pub(crate) fn apply_desktop_defaults(cfg: &mut crate::AppConfig) {
    if desktop_active() {
        if cfg
            .practice_path
            .as_ref()
            .is_none_or(|p| p.as_os_str().is_empty())
        {
            cfg.practice_path = Some(data_dir().join("practice.toml"));
        }
        cfg.auto_dashboard = true;
        crate::settings::apply(cfg);
    }
}

pub(crate) fn effective_practice_path(cfg: &crate::AppConfig) -> Option<PathBuf> {
    cfg.practice_path
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| {
            desktop_active().then(|| data_dir().join("practice.toml"))
        })
}

const CORE_MODEL_MARKERS: &[&str] = &[
    "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/model.int8.onnx",
    "silero_vad.onnx",
    "kokoro-multi-lang-v1_1/model.onnx",
];
const KWS_ZH_MARKER: &str =
    "sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01/encoder-epoch-99-avg-1-chunk-16-left-64.int8.onnx";
const KWS_EN_MARKER: &str =
    "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01/encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx";

/// 与语音唤醒检测器使用同一判定：含汉字走中文拼音模型，否则纯英文走英文模型。
pub(crate) fn wake_word_is_english(word: &str) -> bool {
    let has_cjk = word.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    let has_ascii = word.chars().any(|c| c.is_ascii_alphabetic());
    has_ascii && !has_cjk
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => dir_size(&path),
                Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |m| m.len()),
                _ => 0,
            }
        })
        .fold(0u64, u64::saturating_add)
}

/// 本地语音模型状态与占用：ready / incomplete / missing。
/// `wake_english` 为 Some 时还会检查对应中/英文唤醒词模型。
pub(crate) fn voice_models_state(wake_english: Option<bool>) -> (&'static str, u64) {
    let dir = data_dir().join("models");
    let mut ready = CORE_MODEL_MARKERS
        .iter()
        .all(|marker| dir.join(marker).is_file());
    if let Some(english) = wake_english {
        let marker = if english { KWS_EN_MARKER } else { KWS_ZH_MARKER };
        ready &= dir.join(marker).is_file();
    }
    let state = if ready {
        "ready"
    } else if dir.exists() {
        "incomplete"
    } else {
        "missing"
    };
    (state, dir_size(&dir))
}

pub(crate) fn downloads_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("D2BUDDY_DOWNLOAD_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    home_dir()
        .map(|h| h.join("Downloads"))
        .unwrap_or_else(|| data_dir().join("downloads"))
}

pub(crate) fn remove_voice_models() -> std::io::Result<u64> {
    let dir = data_dir().join("models");
    let bytes = dir_size(&dir);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(bytes)
}

pub(crate) fn open_path(path: &Path) -> std::io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(path);
        c
    } else if cfg!(windows) {
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler"]).arg(path);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    command.spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_platform_data_directories() {
        let home = Some(PathBuf::from("/home/player"));
        assert_eq!(
            data_dir_from(None, None, None, None, home.clone(), true, false),
            PathBuf::from("/home/player/Library/Application Support/d2buddy-ai")
        );
        assert_eq!(
            data_dir_from(
                None,
                None,
                Some("/local".into()),
                None,
                home.clone(),
                false,
                true
            ),
            PathBuf::from("/local/D2BuddyAI")
        );
        assert_eq!(
            data_dir_from(
                None,
                Some("/data".into()),
                None,
                None,
                home.clone(),
                false,
                false
            ),
            PathBuf::from("/data/d2buddy-ai")
        );
        assert_eq!(
            data_dir_from(
                Some("/custom".into()),
                Some("/data".into()),
                None,
                None,
                home,
                true,
                false
            ),
            PathBuf::from("/custom")
        );
    }
}
