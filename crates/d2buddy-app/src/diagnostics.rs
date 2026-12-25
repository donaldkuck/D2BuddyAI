//! 本地质量计数、应用日志和可手动导出的脱敏诊断包。不联网、不上传。
use crate::AppConfig;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) fn quality_path() -> PathBuf {
    crate::profile::data_dir().join("quality.json")
}

pub(crate) fn log_path() -> PathBuf {
    crate::profile::data_dir().join("d2buddy.log")
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let result = file.write_all(text.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = result.and_then(|_| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Quality {
    pub(crate) version: u8,
    pub(crate) sessions: u64,
    pub(crate) games_finished: u64,
    pub(crate) alerts_started: u64,
    pub(crate) alerts_completed: u64,
    pub(crate) alerts_cancelled: u64,
    pub(crate) llm_errors: u64,
    pub(crate) latency_samples: u64,
    pub(crate) latency_ms_total: u64,
    pub(crate) panics: u64,
    #[serde(skip)]
    target: Option<PathBuf>,
}

impl Default for Quality {
    fn default() -> Self {
        Self {
            version: 1,
            sessions: 0,
            games_finished: 0,
            alerts_started: 0,
            alerts_completed: 0,
            alerts_cancelled: 0,
            llm_errors: 0,
            latency_samples: 0,
            latency_ms_total: 0,
            panics: 0,
            target: None,
        }
    }
}

impl Quality {
    pub(crate) fn load_from(path: &Path) -> Option<Self> {
        let text = fs::read_to_string(path).ok()?;
        let mut value: Self = serde_json::from_str(&text).ok()?;
        if value.version != 1 {
            return None;
        }
        value.target = Some(path.to_path_buf());
        Some(value)
    }

    pub(crate) fn save_to(&self, path: &Path) -> std::io::Result<()> {
        write_private(path, &serde_json::to_string_pretty(self).unwrap_or_default())
    }

    pub(crate) fn open() -> Self {
        Self::load_from(&quality_path()).unwrap_or_else(|| Self {
            target: Some(quality_path()),
            ..Self::default()
        })
    }

    pub(crate) fn persist(&self) {
        if let Some(path) = &self.target {
            let _ = self.save_to(path);
        }
    }

    pub(crate) fn begin_session(&mut self) {
        self.sessions = self.sessions.saturating_add(1);
        self.persist();
    }

    pub(crate) fn alert_started(&mut self) {
        self.alerts_started = self.alerts_started.saturating_add(1);
        self.persist();
    }

    pub(crate) fn alert_completed(&mut self, elapsed: Duration) {
        self.alerts_completed = self.alerts_completed.saturating_add(1);
        self.latency_samples = self.latency_samples.saturating_add(1);
        self.latency_ms_total = self
            .latency_ms_total
            .saturating_add(elapsed.as_millis().min(u128::from(u64::MAX)) as u64);
        self.persist();
    }

    pub(crate) fn alert_cancelled(&mut self) {
        self.alerts_cancelled = self.alerts_cancelled.saturating_add(1);
        self.persist();
    }

    pub(crate) fn game_finished(&mut self) {
        self.games_finished = self.games_finished.saturating_add(1);
        self.persist();
    }

    pub(crate) fn llm_error(&mut self) {
        self.llm_errors = self.llm_errors.saturating_add(1);
        self.persist();
    }

    pub(crate) fn mean_latency_ms(&self) -> Option<u64> {
        (self.latency_samples > 0).then(|| self.latency_ms_total / self.latency_samples)
    }
}

/// 追加一行应用日志。任何写入失败都忽略，不能影响教练主流程。
pub(crate) fn log(message: &str) {
    let path = log_path();
    let Some(parent) = path.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let clean = message.replace(['\r', '\n'], " ");
    let line = format!("[{}] {clean}\n", now_secs());
    let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    let _ = file.write_all(line.as_bytes());
    if path.metadata().is_ok_and(|m| m.len() > 256 * 1024) {
        trim_log(&path);
    }
}

fn trim_log(path: &Path) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(600)..].join("\n") + "\n";
    let _ = write_private(path, &tail);
}

fn record_panic() {
    let mut quality = Quality::open();
    quality.panics = quality.panics.saturating_add(1);
    quality.persist();
}

pub(crate) fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        record_panic();
        previous(info);
    }));
}

fn redact_text(text: &str, home: Option<&Path>) -> String {
    match home.and_then(|p| p.to_str()).filter(|s| !s.is_empty()) {
        Some(home) => text.replace(home, "~"),
        None => text.to_owned(),
    }
}

fn log_tail(limit: usize) -> String {
    let Ok(text) = fs::read_to_string(log_path()) else {
        return "（暂无应用日志）".into();
    };
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(limit)..].join("\n");
    redact_text(&tail, home.as_deref())
}

fn api_key_configured(cfg: &AppConfig) -> bool {
    cfg.llm
        .api_key_env
        .as_deref()
        .filter(|s| !s.is_empty())
        .is_some_and(|name| {
            std::env::var_os(name).is_some_and(|value| !value.is_empty())
        })
}

fn render_bundle(
    cfg: &AppConfig,
    port: u16,
    status: &[String],
    practice: &str,
    quality: &Quality,
    logs: &str,
    generated: u64,
) -> String {
    let mut out = String::new();
    out.push_str("D2Buddy AI 诊断包\n");
    out.push_str("本文件不包含 API Key、Steam 账号、聊天原文或游戏原始帧，可手动发送给开发者。\n\n");
    out.push_str(&format!("生成时间（Unix 秒）: {generated}\n"));
    out.push_str(&format!(
        "版本: {}\n系统: {} / {}\n\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    out.push_str("[配置摘要]\n");
    out.push_str(&format!("gsi_port={port}\n"));
    out.push_str(&format!("coach_mode={:?}\n", cfg.coach_mode));
    out.push_str(&format!(
        "game_mode={}\n",
        cfg.game_mode.as_deref().filter(|s| !s.is_empty()).unwrap_or("auto")
    ));
    out.push_str(&format!(
        "stats_bracket={}\n",
        cfg.stats_bracket
            .map_or_else(|| "auto".into(), |n| n.to_string())
    ));
    out.push_str(&format!("auto_dashboard={}\n", cfg.auto_dashboard));
    out.push_str(&format!("llm_provider={}\n", cfg.llm.provider));
    out.push_str(&format!("llm_model={}\n", cfg.llm.model));
    out.push_str(&format!(
        "llm_api_key_configured={}\n",
        api_key_configured(cfg)
    ));
    out.push_str(&format!("voice_enabled={}\n", cfg.voice.enabled));
    out.push_str(&format!("voice_trigger_mode={:?}\n", cfg.voice.trigger_mode));
    out.push_str(&format!("voice_provider={:?}\n", cfg.voice.provider));
    out.push_str(&format!("vision_enabled={}\n", cfg.vision.enabled));
    out.push_str(&format!("vision_provider={}\n\n", cfg.vision.provider));
    out.push_str("[连接状态]\n");
    for line in status {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("\n[训练档案]\n");
    out.push_str(practice);
    out.push('\n');
    out.push_str("\n[本地质量计数]\n");
    out.push_str(&serde_json::to_string_pretty(quality).unwrap_or_default());
    out.push_str(&format!(
        "\n平均主动提醒延迟: {}ms\n\n[最近应用日志]\n",
        quality
            .mean_latency_ms()
            .map_or_else(|| "—".into(), |ms| format!("{ms}"))
    ));
    out.push_str(logs.trim_end());
    out.push('\n');
    out
}

pub(crate) fn export(
    cfg: &AppConfig,
    port: u16,
    output: Option<&Path>,
) -> Result<PathBuf> {
    let practice_count = crate::profile::effective_practice_path(cfg)
        .map(|path| crate::coach::practice_record_count(&path));
    let practice = match practice_count {
        Some(n) => format!("records={n}"),
        None => "not_configured=仅本次运行保存".into(),
    };
    let text = render_bundle(
        cfg,
        port,
        &crate::gsi_check::diagnostic_lines(port),
        &practice,
        &Quality::open(),
        &log_tail(80),
        now_secs(),
    );
    let path = output
        .map(Path::to_path_buf)
        .unwrap_or_else(|| crate::profile::data_dir().join(format!("d2buddy-diagnostics-{}.txt", now_secs())));
    write_private(&path, &text)
        .with_context(|| format!("写入诊断包 {}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_roundtrip_and_counts() {
        let dir = std::env::temp_dir().join(format!("d2buddy-quality-{}", std::process::id()));
        let file = dir.join("quality.json");
        let mut q = Quality::default();
        q.alert_started();
        q.alert_completed(Duration::from_millis(120));
        q.alert_cancelled();
        q.game_finished();
        q.save_to(&file).unwrap();
        let loaded = Quality::load_from(&file).unwrap();
        assert_eq!(loaded.alerts_started, 1);
        assert_eq!(loaded.alerts_completed, 1);
        assert_eq!(loaded.alerts_cancelled, 1);
        assert_eq!(loaded.games_finished, 1);
        assert_eq!(loaded.mean_latency_ms(), Some(120));
        assert_eq!(
            redact_text("failed at /home/me/.steam", Some(Path::new("/home/me"))),
            "failed at ~/.steam"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn diagnostics_do_not_include_secret_value() {
        let mut cfg = AppConfig::default();
        cfg.llm.provider = "http".into();
        cfg.llm.api_key_env = Some("D2BUDDY_TEST_SECRET".into());
        let text = render_bundle(
            &cfg,
            3111,
            &["gsi_cfg=installed".into(), "steam_accounts=2".into()],
            "records=3",
            &Quality::default(),
            "（暂无应用日志）",
            1,
        );
        assert!(text.contains("llm_api_key_configured=false"));
        assert!(text.contains("steam_accounts=2"));
        assert!(text.contains("records=3"));
        assert!(!text.contains("sk-"));
        assert!(!text.contains("http://"));
        assert!(!text.contains("7656119"));
    }
}
