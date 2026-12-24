//! d2buddy-voice: 全双工实时语音交互引擎。
//!
//! Phase 1 状态：仅落定配置契约（`VoiceConfig`），音频管线在 Phase 2 实现：
//! - `cpal` 跨平台音频 I/O（WASAPI / CoreAudio / PipeWire-ALSA）
//! - `ort` 运行轻量 Silero VAD 与唤醒词模型
//! - 1.5s 环形预缓冲（`ringbuf`）防吞字、毫秒级打断（barge-in）
//! - 两种引擎抽象：`realtime_ws`（Gemini Live / OpenAI Realtime 供应商待定）
//!   与 `pipeline`（ASR + 文本 LLM + TTS 降级流水线）
//!
//! 因此本 crate 暂不引入音频重型依赖，避免拖慢 Phase 1 构建；Phase 2 POC
//! 需要先验证：唤醒词引擎选型、回声消除方案、鼠标侧键全局监听的跨平台可行性。

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

/// 本地离线管线（Silero VAD + SenseVoice + Kokoro，cpal 音频 I/O）。
/// 需 `--features local` 编译，模型见 `scripts/download_local_models.sh`。
#[cfg(feature = "local")]
pub mod local;

/// 三种可选麦克风触发模式（`voice.trigger_mode`，可热切换）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerMode {
    /// 模式 A：纯自由麦开放麦，本地 Silero VAD 过滤非人声（默认，推荐单排）。
    OpenMicVad,
    /// 模式 B：唤醒词 + 连续对话窗口（推荐开黑/嘈杂环境）。
    WakeWord,
    /// 模式 C：按键说话（PTT），零误触发。
    PushToTalk,
}

impl Default for TriggerMode {
    fn default() -> Self {
        TriggerMode::OpenMicVad
    }
}

/// 语音协议引擎抽象。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceProvider {
    /// 原生全双工 WebSocket 流式引擎。
    RealtimeWs,
    /// ASR + 文本 LLM + 流式 TTS 三段式降级流水线。
    Pipeline,
}

impl Default for VoiceProvider {
    fn default() -> Self {
        VoiceProvider::RealtimeWs
    }
}

/// 语音配置（对应方案 §3.3.3 的 `config.example.toml` 片段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub trigger_mode: TriggerMode,
    #[serde(default)]
    pub provider: VoiceProvider,
    /// 人声检测灵敏度（0.0 ~ 1.0）。
    #[serde(default = "default_vad_threshold")]
    pub vad_threshold: f32,
    /// 连续聆听的句末静音窗口，离线文件识别独立使用 900 毫秒。
    #[serde(default = "default_endpoint_silence_ms")]
    pub endpoint_silence_ms: u32,
    /// 触发前保留的预缓冲毫秒数，防止吞字。
    #[serde(default = "default_preroll_ms")]
    pub preroll_buffer_ms: u32,
    /// `trigger_mode = "wake_word"` 时生效。
    #[serde(default)]
    pub wake_word: String,
    /// 唤醒后免重复唤醒的连续对话窗口时长（秒）。
    #[serde(default = "default_followup_window")]
    pub followup_window_sec: u32,
    /// 开放麦检测到外放设备时提醒佩戴耳机。
    #[serde(default = "default_true")]
    pub require_headphone_check: bool,
    /// `trigger_mode = "push_to_talk"` 时生效，如 `Mouse4`。
    #[serde(default)]
    pub ptt_hotkey: String,
    /// 允许玩家开口或按键打断 AI 当前播报。
    #[serde(default = "default_true")]
    pub barge_in_enabled: bool,
}

fn default_true() -> bool {
    true
}
fn default_vad_threshold() -> f32 {
    0.65
}
fn default_endpoint_silence_ms() -> u32 {
    360
}
fn default_preroll_ms() -> u32 {
    1500
}
fn default_followup_window() -> u32 {
    18
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            trigger_mode: TriggerMode::OpenMicVad,
            provider: VoiceProvider::RealtimeWs,
            vad_threshold: default_vad_threshold(),
            endpoint_silence_ms: default_endpoint_silence_ms(),
            preroll_buffer_ms: default_preroll_ms(),
            wake_word: String::new(),
            followup_window_sec: default_followup_window(),
            require_headphone_check: true,
            ptt_hotkey: String::new(),
            barge_in_enabled: true,
        }
    }
}

impl VoiceConfig {
    /// 校验模式与必填字段的匹配关系；`enabled = false` 时不校验。
    pub fn validate(&self) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        if !(250..=1500).contains(&self.endpoint_silence_ms) {
            bail!("voice.endpoint_silence_ms 须在 250 到 1500 毫秒之间");
        }
        match self.trigger_mode {
            TriggerMode::WakeWord if self.wake_word.trim().is_empty() => {
                bail!("voice.trigger_mode=wake_word 时 wake_word 不能空")
            }
            TriggerMode::PushToTalk if self.ptt_hotkey.trim().is_empty() => {
                bail!("voice.trigger_mode=push_to_talk 时 ptt_hotkey 不能空")
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_doc_example() {
        let cfg = VoiceConfig::default();
        assert_eq!(cfg.trigger_mode, TriggerMode::OpenMicVad);
        assert_eq!(cfg.provider, VoiceProvider::RealtimeWs);
        assert_eq!(cfg.preroll_buffer_ms, 1500);
        assert_eq!(cfg.followup_window_sec, 18);
        assert!((cfg.vad_threshold - 0.65).abs() < f32::EPSILON);
        cfg.validate().unwrap();
    }

    #[test]
    fn listen_endpoint_defaults_and_limits() {
        let old: VoiceConfig = toml::from_str("vad_threshold = 0.50").unwrap();
        assert_eq!(old.endpoint_silence_ms, 360);
        for (ms, valid) in [(249, false), (250, true), (900, true), (1500, true), (1501, false)] {
            let cfg: VoiceConfig = toml::from_str(&format!("endpoint_silence_ms = {ms}")).unwrap();
            assert_eq!(cfg.validate().is_ok(), valid, "{ms}ms");
        }
    }

    #[test]
    fn wake_word_mode_requires_word() {
        let cfg = VoiceConfig {
            trigger_mode: TriggerMode::WakeWord,
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn toml_round_trip() {
        let text = r#"
            enabled = true
            trigger_mode = "wake_word"
            provider = "pipeline"
            wake_word = "hey buddy"
            ptt_hotkey = "Mouse4"
        "#;
        let cfg: VoiceConfig = toml::from_str(text).unwrap_or_else(|_| {
            // toml 依赖未在本 crate 引入时此测试不编译到该路径；用 serde_json 等价校验枚举命名。
            panic!("toml parse failed")
        });
        assert_eq!(cfg.trigger_mode, TriggerMode::WakeWord);
        assert_eq!(cfg.provider, VoiceProvider::Pipeline);
    }
}
