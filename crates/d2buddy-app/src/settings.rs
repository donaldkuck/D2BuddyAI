//! 桌面设置：保存到用户数据目录的 settings.toml，不改写手工配置或密钥。
use crate::{coach::CoachMode, profile, AppConfig};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use d2buddy_voice::TriggerMode;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct DesktopSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coach_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats_bracket: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_dashboard: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_trigger_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wake_word: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_followup_sec: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_endpoint_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_barge_in: Option<bool>,
}

pub(crate) fn file_path() -> PathBuf {
    profile::data_dir().join("settings.toml")
}

fn parse_bool(text: &str) -> Result<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Ok(true),
        "0" | "false" | "off" | "no" => Ok(false),
        _ => bail!("需要 true/false 或 1/0"),
    }
}

fn update_value(settings: &mut DesktopSettings, key: &str, value: &str) -> Result<()> {
    let value = value.trim();
    match key {
        "coach_mode" => {
            let v = value.to_ascii_lowercase();
            ensure_value(matches!(v.as_str(), "macro" | "detailed"), "只能是 macro 或 detailed")?;
            settings.coach_mode = Some(v);
        }
        "game_mode" => {
            let v = value.to_ascii_lowercase();
            ensure_value(
                matches!(v.as_str(), "auto" | "turbo" | "ranked" | "allpick"),
                "只能是 auto、turbo、ranked 或 allpick",
            )?;
            settings.game_mode = Some(v);
        }
        "stats_bracket" => {
            let n: u8 = value.parse().context("段位需要 0 到 8")?;
            ensure_value(n <= 8, "段位需要 0 到 8")?;
            settings.stats_bracket = Some(n);
        }
        "auto_dashboard" => settings.auto_dashboard = Some(parse_bool(value)?),
        "voice_trigger_mode" => {
            let v = value.to_ascii_lowercase();
            ensure_value(
                matches!(v.as_str(), "open_mic_vad" | "wake_word"),
                "只能是 open_mic_vad 或 wake_word",
            )?;
            settings.voice_trigger_mode = Some(v);
        }
        "wake_word" => {
            let word = value.trim();
            ensure_value(!word.is_empty(), "唤醒词不能为空")?;
            ensure_value(word.chars().count() <= 24, "唤醒词最多 24 个字符")?;
            ensure_value(
                !word.chars().any(|c| c.is_control()),
                "唤醒词不能包含换行或控制字符",
            )?;
            settings.wake_word = Some(word.to_owned());
        }
        "voice_followup_sec" => {
            let n: u32 = value.parse().context("追问窗口需要整数秒")?;
            ensure_value((5..=60).contains(&n), "追问窗口需在 5 到 60 秒之间")?;
            settings.voice_followup_sec = Some(n);
        }
        "voice_endpoint_ms" => {
            let n: u32 = value.parse().context("句末静音需要整数毫秒")?;
            ensure_value((250..=1500).contains(&n), "句末静音需在 250 到 1500 毫秒之间")?;
            settings.voice_endpoint_ms = Some(n);
        }
        "voice_barge_in" => settings.voice_barge_in = Some(parse_bool(value)?),
        other => bail!("未知设置项：{other}"),
    }
    Ok(())
}

fn ensure_value(ok: bool, message: &str) -> Result<()> {
    if !ok {
        bail!("{message}");
    }
    Ok(())
}

impl DesktopSettings {
    pub(crate) fn load_from(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let settings: Self = toml::from_str(&text)
                    .with_context(|| format!("设置文件格式不正确：{}", path.display()))?;
                validate_stored(&settings)?;
                Ok(settings)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("读取设置 {}", path.display())),
        }
    }

    pub(crate) fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = toml::to_string(self)?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut options = fs::OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&tmp)
            .with_context(|| format!("写入设置 {}", tmp.display()))?;
        let result = file.write_all(text.as_bytes()).and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = result.and_then(|_| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }
}

fn validate_stored(settings: &DesktopSettings) -> Result<()> {
    let mut check = DesktopSettings::default();
    if let Some(v) = &settings.coach_mode {
        update_value(&mut check, "coach_mode", v)?;
    }
    if let Some(v) = &settings.game_mode {
        update_value(&mut check, "game_mode", v)?;
    }
    if let Some(v) = settings.stats_bracket {
        update_value(&mut check, "stats_bracket", &v.to_string())?;
    }
    if let Some(v) = &settings.voice_trigger_mode {
        update_value(&mut check, "voice_trigger_mode", v)?;
    }
    if let Some(v) = &settings.wake_word {
        update_value(&mut check, "wake_word", v)?;
    }
    if let Some(v) = settings.voice_followup_sec {
        update_value(&mut check, "voice_followup_sec", &v.to_string())?;
    }
    if let Some(v) = settings.voice_endpoint_ms {
        update_value(&mut check, "voice_endpoint_ms", &v.to_string())?;
    }
    Ok(())
}

pub(crate) fn save_updates(pairs: &[(String, String)]) -> Result<DesktopSettings> {
    let path = file_path();
    let mut settings = DesktopSettings::load_from(&path)?;
    for (key, value) in pairs {
        update_value(&mut settings, key, value)
            .with_context(|| format!("设置项 {key} 无效"))?;
    }
    settings.save_to(&path)?;
    Ok(settings)
}

/// 把有效的桌面设置叠加到本次配置上。手工损坏的字段忽略并提示，不阻塞启动。
pub(crate) fn apply_to_config(cfg: &mut AppConfig, settings: &DesktopSettings) {
    if let Some(v) = &settings.coach_mode {
        cfg.coach_mode = if v.eq_ignore_ascii_case("detailed") {
            CoachMode::Detailed
        } else {
            CoachMode::Macro
        };
    }
    if let Some(v) = &settings.game_mode {
        cfg.game_mode = match v.as_str() {
            "auto" => None,
            "turbo" | "ranked" | "allpick" => Some(v.clone()),
            _ => cfg.game_mode.clone(),
        };
    }
    if let Some(n) = settings.stats_bracket {
        cfg.stats_bracket = (1..=8).contains(&n).then_some(n);
    }
    if let Some(enabled) = settings.auto_dashboard {
        cfg.auto_dashboard = enabled;
    }
    if let Some(v) = &settings.voice_trigger_mode {
        cfg.voice.trigger_mode = match v.as_str() {
            "wake_word" => TriggerMode::WakeWord,
            "open_mic_vad" | "push_to_talk" => TriggerMode::OpenMicVad,
            _ => cfg.voice.trigger_mode,
        };
    }
    if let Some(word) = &settings.wake_word {
        cfg.voice.wake_word = word.clone();
    }
    if cfg.voice.trigger_mode == TriggerMode::WakeWord && cfg.voice.wake_word.trim().is_empty() {
        cfg.voice.wake_word = "小布丁".into();
    }
    if let Some(sec) = settings.voice_followup_sec {
        if (5..=60).contains(&sec) {
            cfg.voice.followup_window_sec = sec;
        }
    }
    if let Some(ms) = settings.voice_endpoint_ms {
        if (250..=1500).contains(&ms) {
            cfg.voice.endpoint_silence_ms = ms;
        }
    }
    if let Some(enabled) = settings.voice_barge_in {
        cfg.voice.barge_in_enabled = enabled;
    }
}

pub(crate) fn apply(cfg: &mut AppConfig) {
    let path = file_path();
    match DesktopSettings::load_from(&path) {
        Ok(settings) => apply_to_config(cfg, &settings),
        Err(e) => eprintln!("[settings] 忽略桌面设置：{e:#}"),
    }
}

pub(crate) fn effective_lines(cfg: &AppConfig) -> Vec<(&'static str, String)> {
    let coach_mode = match cfg.coach_mode {
        CoachMode::Macro => "macro",
        CoachMode::Detailed => "detailed",
    };
    let game_mode = cfg
        .game_mode
        .as_deref()
        .filter(|v| !v.is_empty())
        .unwrap_or("auto");
    let voice_trigger_mode = match cfg.voice.trigger_mode {
        TriggerMode::OpenMicVad => "open_mic_vad",
        TriggerMode::WakeWord => "wake_word",
        TriggerMode::PushToTalk => "push_to_talk",
    };
    let wake_word = if cfg.voice.wake_word.trim().is_empty() {
        "小布丁"
    } else {
        cfg.voice.wake_word.trim()
    };
    vec![
        ("coach_mode", coach_mode.into()),
        ("game_mode", game_mode.into()),
        ("stats_bracket", cfg.stats_bracket.unwrap_or(0).to_string()),
        ("auto_dashboard", u8::from(cfg.auto_dashboard).to_string()),
        ("voice_trigger_mode", voice_trigger_mode.into()),
        ("wake_word", wake_word.into()),
        (
            "voice_followup_sec",
            cfg.voice.followup_window_sec.to_string(),
        ),
        (
            "voice_endpoint_ms",
            cfg.voice.endpoint_silence_ms.to_string(),
        ),
        (
            "voice_barge_in",
            u8::from(cfg.voice.barge_in_enabled).to_string(),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn validates_and_applies_settings() {
        let mut settings = DesktopSettings::default();
        for (key, value) in pairs(&[
            ("coach_mode", "detailed"),
            ("game_mode", "turbo"),
            ("stats_bracket", "6"),
            ("auto_dashboard", "false"),
            ("voice_trigger_mode", "wake_word"),
            ("wake_word", "小布丁"),
            ("voice_followup_sec", "25"),
            ("voice_endpoint_ms", "500"),
            ("voice_barge_in", "0"),
        ]) {
            update_value(&mut settings, &key, &value).unwrap();
        }
        let mut cfg = AppConfig::default();
        cfg.auto_dashboard = true;
        apply_to_config(&mut cfg, &settings);
        assert!(matches!(cfg.coach_mode, CoachMode::Detailed));
        assert_eq!(cfg.game_mode.as_deref(), Some("turbo"));
        assert_eq!(cfg.stats_bracket, Some(6));
        assert!(!cfg.auto_dashboard);
        assert_eq!(cfg.voice.trigger_mode, TriggerMode::WakeWord);
        assert_eq!(cfg.voice.wake_word, "小布丁");
        assert_eq!(cfg.voice.followup_window_sec, 25);
        assert_eq!(cfg.voice.endpoint_silence_ms, 500);
        assert!(!cfg.voice.barge_in_enabled);

        for (key, value) in [
            ("coach_mode", "fast"),
            ("stats_bracket", "9"),
            ("wake_word", ""),
            ("voice_followup_sec", "2"),
            ("voice_endpoint_ms", "100"),
            ("unknown", "1"),
        ] {
            assert!(update_value(&mut settings, key, value).is_err(), "{key}={value}");
        }
    }

    #[test]
    fn settings_file_roundtrip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("d2buddy-settings-{}", std::process::id()));
        let path = dir.join("settings.toml");
        let mut settings = DesktopSettings::default();
        update_value(&mut settings, "coach_mode", "macro").unwrap();
        update_value(&mut settings, "voice_trigger_mode", "wake_word").unwrap();
        settings.save_to(&path).unwrap();
        let loaded = DesktopSettings::load_from(&path).unwrap();
        assert_eq!(loaded, settings);
        let mut cfg = AppConfig::default();
        apply_to_config(&mut cfg, &loaded);
        assert_eq!(cfg.voice.wake_word, "小布丁");
        assert!(effective_lines(&cfg).iter().any(|(k, v)| *k == "coach_mode" && v == "macro"));
        fs::remove_dir_all(dir).unwrap();
    }
}
