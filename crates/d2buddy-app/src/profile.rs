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
