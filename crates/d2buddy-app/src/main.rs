//! d2buddy-ai 主程序入口（Phase 1）。
//!
//! 运行模式：
//! - 默认：监听本地 GSI 端口，接收 Dota 2 官方推送，经状态差分后以文本
//!   调试输出教练提示（Mock LLM 或已配置的文本 LLM）。
//! - `--demo`：不依赖游戏在本地运行，依次回放合成 GSI 帧并打印事件与提示，
//!   用于无 Dota 环境下验证 Phase 1 闭环（等价于一份可复现的冒烟测试）。
//! - `--print-gsi-cfg`：打印 `gamestate_integration_d2buddy.cfg` 内容。
//! - `--install-gsi-cfg`：把 cfg 写入自动探测到的第一个候选安装路径。
//!
//! GUI（托盘/浮动卡片/复盘面板）与全双工语音在 Phase 2 落地；Phase 1 先以
//! 控制台文本输出走通采集 -> 差分 -> 知识库 -> 提示 的完整数据闭环。

mod coach;
#[cfg(any(windows, target_os = "macos"))]
mod desktop_llm;
mod diagnostics;
mod profile;
#[cfg(feature = "replay")]
mod replay;
mod settings;
mod update;
mod vision;
#[cfg(feature = "voice-local")]
mod voice_models;
#[cfg(feature = "voice-local")]
use coach::build_question_prompt;
use coach::GameContext;
#[cfg(test)]
mod coach_review;
#[cfg(feature = "voice-local")]
mod speech;
#[cfg(feature = "voice-local")]
use speech::{voice_respond, InterruptSlot, Output, Question};

use anyhow::{bail, Context, Result};
use d2buddy_gsi::GsiPayload;
#[cfg(test)]
use d2buddy_llm::ChatPrompt;
use d2buddy_llm::{HttpLlm, HttpLlmConfig, MockLlm, TextLlm, UnconfiguredLlm};
use d2buddy_meta::MetaStore;
use serde::Deserialize;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Deserialize)]
struct LlmConfig {
    /// "mock"（本地回显调试）| "http"（OpenAI 兼容接口，见下）| 其它值用 UnconfiguredLlm 明确报错。
    #[serde(default = "default_llm_provider")]
    provider: String,
    /// OpenAI 兼容接口基地址：OpenAI=`https://api.openai.com/v1`，
    /// DeepSeek=`https://api.deepseek.com`，通义兼容模式以控制台为准，
    /// 本地 Ollama=`http://127.0.0.1:11434/v1`（api_key_env 留空表示免鉴权）。
    #[serde(default = "default_llm_base_url")]
    base_url: String,
    /// 模型名，如 `gpt-4o-mini` / `deepseek-chat` / 本地模型名。
    #[serde(default = "default_llm_model")]
    model: String,
    /// API Key 所在的环境变量名（如 `OPENAI_API_KEY`）；Key 本身不要写进配置文件。
    #[serde(default = "default_llm_api_key_env")]
    api_key_env: Option<String>,
    #[serde(default = "default_llm_timeout_secs")]
    timeout_secs: u64,
}

fn default_llm_provider() -> String {
    "mock".to_string()
}

fn default_llm_base_url() -> String {
    "https://api.openai.com/v1".to_string()
}

fn default_llm_model() -> String {
    "gpt-4o-mini".to_string()
}

fn default_llm_api_key_env() -> Option<String> {
    Some("OPENAI_API_KEY".to_string())
}

fn default_llm_timeout_secs() -> u64 {
    60
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            provider: default_llm_provider(),
            base_url: default_llm_base_url(),
            model: default_llm_model(),
            api_key_env: default_llm_api_key_env(),
            timeout_secs: default_llm_timeout_secs(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct AppConfig {
    #[serde(default = "default_gsi_port")]
    gsi_port: u16,
    #[serde(default)]
    coach_mode: coach::CoachMode,
    /// 游戏模式口径："auto"（用 GSI 推送，未推送按排位）| "turbo" | "ranked" | "allpick"。
    #[serde(default)]
    game_mode: Option<String>,
    /// 玩家段位偏好（1=先锋 … 7=神话，8=冠绝）：胜率统计优先取该分段口径。
    #[serde(default)]
    stats_bracket: Option<u8>,
    /// 留空仅在本次运行保存最近的训练分类。
    #[serde(default)]
    practice_path: Option<PathBuf>,
    #[serde(default)]
    auto_dashboard: bool,
    #[serde(default = "default_meta_path")]
    meta_path: String,
    #[serde(default)]
    llm: LlmConfig,
    #[serde(default)]
    voice: d2buddy_voice::VoiceConfig,
    #[serde(default)]
    vision: d2buddy_vision::VisionConfig,
    #[serde(skip)]
    panel: settings::Panel,
}

fn default_gsi_port() -> u16 {
    3000
}

fn default_meta_path() -> String {
    "data/meta_current.json".to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            gsi_port: default_gsi_port(),
            coach_mode: coach::CoachMode::default(),
            game_mode: None,
            stats_bracket: None,
            practice_path: None,
            auto_dashboard: false,
            meta_path: default_meta_path(),
            llm: LlmConfig::default(),
            voice: d2buddy_voice::VoiceConfig::default(),
            vision: d2buddy_vision::VisionConfig::default(),
            panel: Default::default(),
        }
    }
}

#[derive(Debug, Default)]
struct Args {
    demo: bool,
    replay: Option<PathBuf>,
    study_lanes: bool,
    gsi_dump: Option<PathBuf>,
    gsi_replay: Option<PathBuf>,
    watch_dota: bool,
    check_gsi: bool,
    print_gsi_cfg: bool,
    install_gsi_cfg: bool,
    desktop_setup: bool,
    desktop_status: bool,
    dashboard: bool,
    dashboard_open: bool,
    export_diagnostics: bool,
    check_update: bool,
    download_update: bool,
    settings_get: bool,
    settings_set: Vec<(String, String)>,
    voice_models_remove: bool,
    version: bool,
    voice_setup: bool,
    desktop_voice: bool,
    verbose_snapshots: bool,
    config: Option<PathBuf>,
    meta: Option<PathBuf>,
    port: Option<u16>,
    // 本地离线语音 POC（需 --features voice-local 构建）
    voice_tts_text: Option<String>,
    voice_asr_wav: Option<PathBuf>,
    voice_chat_wav: Option<PathBuf>,
    voice_mic: bool,
    voice_listen: bool,
    voice_input: Option<PathBuf>,
    voice_kws_test: Option<PathBuf>,
    vision_test: bool,
    vision_save: Option<PathBuf>,
    vision_input: Option<PathBuf>,
    vision_provider: Option<String>,
    wake_word: Option<String>,
    game_mode: Option<String>,
    with_gsi: bool,
    voice_mic_seconds: Option<u64>,
    voice_mic_loop: Option<usize>,
    voice_bench: bool,
    models_dir: Option<PathBuf>,
    tts_sid: Option<i32>,
    tts_backend: Option<String>,
    tts_speed: Option<f32>,
    playback_sink: Option<String>,
    output_wav: Option<PathBuf>,
    play: bool,
}

fn parse_args() -> Result<Args> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1).peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--demo" => args.demo = true,
            "--replay" => {
                args.replay = Some(PathBuf::from(
                    it.next().context("--replay 需要 .dem 路径或 latest")?,
                ))
            }
            "--study-lanes" => args.study_lanes = true,
            "--gsi-dump" => args.gsi_dump = Some(it.next().context("--gsi-dump DIR")?.into()),
            "--gsi-replay" => {
                args.gsi_replay = Some(it.next().context("--gsi-replay FILE")?.into())
            }
            "--watch-dota" => args.watch_dota = true,
            "--check-gsi" => args.check_gsi = true,
            "--print-gsi-cfg" => args.print_gsi_cfg = true,
            "--desktop-setup" => {
                args.install_gsi_cfg = true;
                args.desktop_setup = true;
            }
            "--desktop-status" => args.desktop_status = true,
            "--dashboard" => args.dashboard = true,
            "--open" => args.dashboard_open = true,
            "--export-diagnostics" => args.export_diagnostics = true,
            "--check-update" => args.check_update = true,
            "--download-update" => args.download_update = true,
            "--settings-get" => args.settings_get = true,
            "--voice-models-remove" => args.voice_models_remove = true,
            "--settings-set" => {
                let pair = it
                    .next()
                    .context("--settings-set 需要 KEY=VALUE，例如 coach_mode=detailed")?;
                let (key, value) = pair
                    .split_once('=')
                    .context("--settings-set 需要 KEY=VALUE，例如 coach_mode=detailed")?;
                args.settings_set.push((key.to_owned(), value.to_owned()));
            }
            "--version" => args.version = true,
            "--voice-setup" => args.voice_setup = true,
            "--desktop-voice" => {
                args.desktop_voice = true;
                args.voice_listen = true;
                args.with_gsi = true;
            }
            "--install-gsi-cfg" => args.install_gsi_cfg = true,
            "--verbose-snapshots" => args.verbose_snapshots = true,
            "--config" => {
                args.config = Some(PathBuf::from(it.next().context("--config needs a path")?));
            }
            "--meta" => {
                args.meta = Some(PathBuf::from(it.next().context("--meta needs a path")?));
            }
            "--port" => {
                let v: u16 = it
                    .next()
                    .context("--port needs a number")?
                    .parse()
                    .context("bad --port")?;
                args.port = Some(v);
            }
            "--voice-tts" => {
                args.voice_tts_text = Some(it.next().context("--voice-tts needs text")?);
            }
            "--voice-asr" => {
                args.voice_asr_wav = Some(PathBuf::from(
                    it.next().context("--voice-asr needs a wav path")?,
                ));
            }
            "--voice-chat" => {
                args.voice_chat_wav = Some(PathBuf::from(
                    it.next().context("--voice-chat needs a wav path")?,
                ));
            }
            "--voice-mic" => args.voice_mic = true,
            "--voice-listen" => args.voice_listen = true,
            "--voice-input" => {
                args.voice_input = Some(PathBuf::from(
                    it.next().context("--voice-input needs a wav path")?,
                ));
            }
            "--voice-kws-test" => {
                args.voice_kws_test = Some(PathBuf::from(
                    it.next().context("--voice-kws-test needs a wav path")?,
                ));
            }
            "--vision-test" => args.vision_test = true,
            "--vision-input" => {
                args.vision_input = Some(PathBuf::from(
                    it.next().context("--vision-input needs an image path")?,
                ));
            }
            "--vision-provider" => {
                args.vision_provider = Some(
                    it.next()
                        .context("--vision-provider needs local_cv or vlm")?,
                );
            }
            "--vision-save" => {
                args.vision_save = Some(PathBuf::from(
                    it.next().context("--vision-save needs a png path")?,
                ));
            }
            "--wake-word" => {
                args.wake_word = Some(
                    it.next()
                        .context("--wake-word needs a phrase (e.g. \"hey buddy\")")?,
                );
            }
            "--game-mode" => {
                args.game_mode = Some(
                    it.next()
                        .context("--game-mode needs turbo|ranked|allpick|auto")?,
                );
            }
            "--with-gsi" => args.with_gsi = true,
            "--voice-bench" => args.voice_bench = true,
            "--voice-mic-seconds" => {
                args.voice_mic_seconds = Some(
                    it.next()
                        .context("--voice-mic-seconds needs a number")?
                        .parse()
                        .context("bad --voice-mic-seconds")?,
                );
            }
            "--voice-mic-loop" => {
                args.voice_mic_loop = Some(
                    it.next()
                        .context("--voice-mic-loop needs a number")?
                        .parse()
                        .context("bad --voice-mic-loop")?,
                );
            }
            "--models-dir" => {
                args.models_dir = Some(PathBuf::from(
                    it.next().context("--models-dir needs a path")?,
                ));
            }
            "--tts-sid" => {
                args.tts_sid = Some(
                    it.next()
                        .context("--tts-sid needs a number")?
                        .parse()
                        .context("bad --tts-sid")?,
                );
            }
            "--tts-backend" => {
                args.tts_backend =
                    Some(it.next().context("--tts-backend needs piper|melo|kokoro")?);
            }
            "--tts-speed" => {
                args.tts_speed = Some(
                    it.next()
                        .context("--tts-speed needs a number (e.g. 0.75)")?
                        .parse()
                        .context("bad --tts-speed")?,
                );
            }
            "--playback-sink" => {
                args.playback_sink = Some(it.next().context("--playback-sink needs device|null")?);
            }
            "--output-wav" => {
                args.output_wav = Some(PathBuf::from(
                    it.next().context("--output-wav needs a path")?,
                ));
            }
            "--play" => args.play = true,
            "-h" | "--help" => {
                println!("D2Buddy AI {}\n\nUSAGE:\n  d2buddy-ai [--demo] [--config PATH] [--meta PATH] [--port N]\n             [--watch-dota | --gsi-dump DIR | --gsi-replay FILE | --check-gsi | --print-gsi-cfg | --install-gsi-cfg] [--verbose-snapshots]\n\nDESKTOP:\n  --desktop-setup         install GSI cfg and configure Steam launch options\n  --desktop-status        print human-readable setup checklist\n  --dashboard [--open]    rebuild offline growth dashboard without Python\n  --export-diagnostics    write a redacted local diagnostics report\n  --check-update          check GitHub Releases (network)\n  --download-update       download and SHA-256 verify the latest package\n  --settings-get          print effective desktop settings as key=value\n  --settings-set KEY=VAL  save a desktop setting (repeatable, e.g. coach_mode=detailed)\n  --voice-models-remove   delete downloaded local voice models (desktop mode only)\n  --version               print application version\n\nLOCAL VOICE (build with --features voice-local):\n  --voice-setup           download optional local speech models on demand\n  --desktop-voice         ensure voice models, then listen with GSI\n  --voice-tts \"TEXT\" [--output-wav PATH] [--play]     offline TTS synth\n  --voice-asr FILE.wav                                  offline ASR transcribe\n  --voice-chat FILE.wav [--output-wav PATH] [--play]    ASR -> LLM stream -> TTS\n  --voice-mic [--voice-mic-seconds N] [--voice-mic-loop N]  mic clip -> chat -> playback\n  --voice-listen [--with-gsi]                               continuous listening (+game events)\n    [--voice-input FILE.wav] [--output-wav LAST.wav]        replay through the listener without a microphone\n  --voice-kws-test FILE.wav                                 test wake-word detection on a wav\n  [--tts-backend kokoro|piper|melo] [--tts-speed RATE]\n  [--models-dir models] [--tts-sid N] [--playback-sink device|null] [--wake-word PHRASE]\n\nREPLAY (--features replay):\n  --replay FILE.dem | latest                Offline macro coach, no network or capture\n    --study-lanes                           Export early lane observations as JSON\n\nVISION (live capture or VLM requires --features voice-vision):\n  --vision-test [--vision-input FILE | --vision-save FILE.png] [--vision-provider local_cv|vlm]\n    Analyze one foreground game window or replay a saved frame. VLM sends the image to the configured endpoint.\n", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    if args.study_lanes && args.replay.is_none() {
        bail!("--study-lanes 需要与 --replay FILE.dem 一起使用");
    }
    if args.dashboard_open && !args.dashboard {
        bail!("--open 需要与 --dashboard 一起使用");
    }
    let utility = args.dashboard
        || args.desktop_status
        || args.export_diagnostics
        || args.check_update
        || args.download_update
        || args.voice_setup;
    let management =
        utility || args.settings_get || !args.settings_set.is_empty() || args.voice_models_remove;
    let voice_active = args.voice_tts_text.is_some()
        || args.voice_asr_wav.is_some()
        || args.voice_kws_test.is_some()
        || args.voice_chat_wav.is_some()
        || args.voice_mic
        || args.voice_listen
        || args.voice_bench
        || args.desktop_voice;
    let active = args.demo
        || args.watch_dota
        || args.gsi_dump.is_some()
        || args.gsi_replay.is_some()
        || args.replay.is_some()
        || args.check_gsi
        || args.install_gsi_cfg
        || args.print_gsi_cfg
        || args.vision_test
        || voice_active;
    if management && active {
        bail!("管理命令只能单独运行（--dashboard / --desktop-status / --export-diagnostics / --check-update / --voice-setup / --settings-get / --settings-set / --voice-models-remove）");
    }
    let management_count = [
        args.dashboard,
        args.desktop_status,
        args.export_diagnostics,
        args.check_update,
        args.download_update,
        args.voice_setup,
        args.settings_get,
        !args.settings_set.is_empty(),
        args.voice_models_remove,
    ]
    .into_iter()
    .filter(|v| *v)
    .count();
    if management_count > 1 {
        bail!("这些管理命令不能同时使用");
    }
    let recording = args.gsi_dump.is_some() || args.gsi_replay.is_some();
    if recording
        && (args.replay.is_some() || (args.gsi_dump.is_some() && args.gsi_replay.is_some()))
    {
        bail!("录制和回放模式互斥");
    }
    if args.watch_dota && (recording || args.replay.is_some()) {
        bail!("--watch-dota 不能与录制或回放混用");
    }
    if (args.replay.is_some() || recording || args.watch_dota)
        && (args.demo
            || args.check_gsi
            || args.install_gsi_cfg
            || args.print_gsi_cfg
            || args.vision_test
            || args.voice_listen
            || args.voice_mic
            || args.voice_bench
            || args.voice_tts_text.is_some()
            || args.voice_asr_wav.is_some()
            || args.voice_chat_wav.is_some()
            || args.voice_kws_test.is_some()
            || args.with_gsi)
    {
        bail!("--watch-dota、--gsi-dump、--gsi-replay、--replay 只能单独运行，不与游戏监听、安装、演示或语音模式混用");
    }
    if args.voice_input.is_some() && !args.voice_listen {
        bail!("--voice-input 需要与 --voice-listen 一起使用");
    }
    if args.voice_input.is_some() && args.voice_input == args.output_wav {
        bail!("回放输入与回答音频不能使用同一路径");
    }
    if !args.vision_test
        && (args.vision_input.is_some()
            || args.vision_save.is_some()
            || args.vision_provider.is_some())
    {
        bail!("--vision-input / --vision-save / --vision-provider 需要与 --vision-test 一起使用");
    }
    if args.vision_input.is_some() && args.vision_save.is_some() {
        bail!("--vision-input 与 --vision-save 不能同时使用");
    }
    Ok(args)
}

fn load_config(path: Option<&Path>) -> Result<AppConfig> {
    let candidate = path.map(|p| p.to_path_buf()).or_else(|| {
        ["config.toml", "config.example.toml"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.exists())
    });
    match candidate {
        Some(p) => {
            let text = std::fs::read_to_string(&p)
                .with_context(|| format!("read config {}", p.display()))?;
            let cfg: AppConfig =
                toml::from_str(&text).with_context(|| format!("parse config {}", p.display()))?;
            eprintln!("[config] loaded {}", p.display());
            Ok(cfg)
        }
        None => {
            eprintln!(
                "[config] no config file found, using defaults (config.example.toml 可复制为模板)"
            );
            Ok(AppConfig::default())
        }
    }
}

fn load_meta(explicit: Option<&Path>, configured: &str) -> Result<MetaStore> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(p.to_path_buf());
    }
    candidates.push(PathBuf::from(configured));
    candidates.push(PathBuf::from("data/meta_current.json"));
    candidates.push(PathBuf::from("meta_current.json"));
    for c in &candidates {
        if c.exists() {
            let store = MetaStore::load(c)?;
            println!(
                "[meta] loaded patch {} from {}",
                store.patch_version(),
                c.display()
            );
            println!("[meta] 已载入 {} 个职业赛事对线分组", store.lane_count());
            let (groups, games) = store.rotation_counts();
            println!("[meta] 本地转线参考已载入 {groups} 个分组，覆盖 {games} 场录像");
            let (matches, decisive, trade) = store.fight_counts();
            println!(
                "[meta] 交战后资源参考已载入 {matches} 场比赛：{decisive} 个击杀差案例、{trade} 个互换案例"
            );
            let (heroes, skills, pairs) = store.guides().counts();
            println!("[meta] 英雄教学覆盖 {heroes} 名英雄、{skills} 项技能、{pairs} 条对线建议");
            let violations = store.check_progression_against_whitelist();
            if !violations.is_empty() {
                eprintln!(
                    "[meta] WARNING 条目引用了白名单外装备:\n  {}",
                    violations.join("\n  ")
                );
            }
            return Ok(store);
        }
    }
    bail!(
        "meta_current.json not found (tried: {}). Put it at data/meta_current.json or pass --meta.",
        candidates
            .iter()
            .map(|c| c.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )
}

#[derive(Debug)]
struct MissingCoachModel;

impl std::fmt::Display for MissingCoachModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("请先在「设置 → AI 模型」测试并保存，再启动教练。")
    }
}
impl std::error::Error for MissingCoachModel {}

fn desktop_coach(cfg: &LlmConfig) -> Result<Box<dyn TextLlm>> {
    let model = make_llm(cfg);
    if !model.available() {
        return Err(MissingCoachModel.into());
    }
    Ok(model)
}

fn make_llm(cfg: &LlmConfig) -> Box<dyn TextLlm> {
    #[cfg(any(windows, target_os = "macos"))]
    if profile::desktop_active() {
        match desktop_llm::configured() {
            Ok(Some(client)) => return Box::new(client),
            Ok(None) if cfg.provider == "mock" => {
                println!("请先在「设置 → AI 模型」测试并保存，再启动教练。");
                return Box::new(UnconfiguredLlm);
            }
            Ok(None) => (),
            Err(_) => {
                eprintln!("无法读取系统凭据，请检查「设置 → AI 模型」");
                return Box::new(UnconfiguredLlm);
            }
        }
    }
    match cfg.provider.as_str() {
        "mock" => Box::new(MockLlm),
        "http" => {
            let build = HttpLlmConfig::from_env(
                &cfg.base_url,
                &cfg.model,
                cfg.api_key_env.as_deref().filter(|s| !s.is_empty()),
            )
            .and_then(|mut inner| {
                inner.timeout_secs = cfg.timeout_secs;
                HttpLlm::new(inner)
            });
            match build {
                Ok(llm) => {
                    println!(
                        "[llm] provider=http model={} base_url={}",
                        cfg.model, cfg.base_url
                    );
                    Box::new(llm)
                }
                Err(e) => {
                    if profile::desktop_active() {
                        eprintln!("[llm] 配置不可用，请打开「设置 → AI 模型」重新连接");
                        return Box::new(UnconfiguredLlm);
                    }
                    eprintln!("[llm] WARNING http 配置不可用（{e:#}），回退到 MockLlm（检查 config.toml 的 [llm] 与环境变量）");
                    Box::new(MockLlm)
                }
            }
        }
        _ => Box::new(UnconfiguredLlm),
    }
}

/// 流式打印一条教练提示：增量 token 到达即输出（控制台），并处理出错收尾。
/// 返回拼接后的全文（当前仅供日志/完整性校验使用）。
async fn print_advice_streaming(llm: &dyn TextLlm, turn: &coach::Turn) -> String {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(32);
    let mut fut = Box::pin(turn.stream(llm, tx));
    let mut full = String::new();
    let mut rx_open = true;
    loop {
        tokio::select! {
            biased;
            maybe = rx.recv(), if rx_open => {
                match maybe {
                    Some(tok) => {
                        print!("{tok}");
                        let _ = std::io::stdout().flush();
                        full.push_str(&tok);
                    }
                    None => { rx_open = false; }
                }
            }
            res = &mut fut => {
                while let Ok(tok) = rx.try_recv() {
                    print!("{tok}");
                    let _ = std::io::stdout().flush();
                    full.push_str(&tok);
                }
                match res {
                    Ok(text) => {
                        if full.is_empty() {
                            print!("{text}");
                            let _ = std::io::stdout().flush();
                            full = text;
                        }
                    }
                    Err(e) => {
                        if full.is_empty() {
                            print!("（LLM 不可用: {e:#}）");
                        } else {
                            print!("\n（流式中断: {e:#}，以上为已生成部分）");
                        }
                        let _ = std::io::stdout().flush();
                    }
                }
                break;
            }
        }
    }
    full
}

fn mode_override(args: &Args, config: &AppConfig) -> Option<String> {
    [args.game_mode.as_ref(), config.game_mode.as_ref()]
        .into_iter()
        .flatten()
        .map(|mode| mode.trim())
        .find(|mode| !mode.is_empty() && *mode != "auto")
        .map(str::to_owned)
}

async fn handle_demo_snapshot(
    ctx: &mut GameContext,
    payload: &GsiPayload,
    now: Instant,
    store: &MetaStore,
    llm: &dyn TextLlm,
) -> Result<()> {
    let prompts = ctx.process_at(payload, store, now);
    if let Some(summary) = ctx.summary(store) {
        println!("  [snapshot] {summary}");
    }
    for turn in prompts {
        print!("        教练: ");
        let _ = std::io::stdout().flush();
        print_advice_streaming(llm, &turn).await;
        println!();
    }
    Ok(())
}

async fn alert_timeout(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

#[cfg(feature = "voice-local")]
fn playback_sink_kind(args: &Args) -> Result<d2buddy_voice::local::PlaybackSink> {
    use d2buddy_voice::local::PlaybackSink;
    match args.playback_sink.as_deref() {
        None | Some("device") => Ok(PlaybackSink::Device),
        Some("null") => Ok(PlaybackSink::Null),
        Some(other) => bail!("未知 --playback-sink: {other}（可选 device | null）"),
    }
}

#[cfg(feature = "voice-local")]
fn local_models_dir(args: &Args) -> PathBuf {
    args.models_dir.clone().unwrap_or_else(|| {
        if profile::desktop_active() {
            profile::data_dir().join("models")
        } else {
            PathBuf::from("models")
        }
    })
}

#[cfg(feature = "voice-local")]
fn make_local_pipeline(
    args: &Args,
    config: &AppConfig,
    backend_override: Option<&str>,
) -> Result<d2buddy_voice::local::LocalPipeline> {
    let dir = local_models_dir(args);
    let models = d2buddy_voice::local::LocalModels::from_dir(&dir)?;
    let sid = args
        .tts_sid
        .unwrap_or(d2buddy_voice::local::DEFAULT_TTS_SID);
    let prefer_low_latency = args.voice_listen || args.play || args.voice_mic;
    let pipeline = d2buddy_voice::local::LocalPipeline::new(
        models,
        config.voice.vad_threshold,
        sid,
        backend_override,
        args.tts_speed,
        prefer_low_latency,
    )?;
    println!(
        "[voice] offline pipeline ready in {:?} (tts backend={}, speakers={}, sid={}, speed={})",
        pipeline.load_elapsed,
        pipeline.tts_backend(),
        pipeline.tts_num_speakers(),
        pipeline.tts_sid(),
        pipeline.tts_speed()
    );
    Ok(pipeline)
}

/// 解析唤醒词：命令行 --wake-word > 配置 voice.wake_word > 默认「小布丁」。
/// 纯英文唤醒词会自动选英文 Gigaspeech KWS 模型（见 WakeWordDetector::new）。
#[cfg(feature = "voice-local")]
fn resolve_wake_word(config: &AppConfig, override_word: Option<&str>) -> String {
    if let Some(w) = override_word.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        return w.to_string();
    }
    let w = config.voice.wake_word.trim();
    if w.is_empty() {
        "小布丁".to_string()
    } else {
        w.to_string()
    }
}

/// 语速标定 bench：对教练常用句在多个语速下合成，再用 ASR 回转测字错误率，
/// 同时统计语速（字/秒）与合成 RTF，用于定死默认语速（而不是让用户调）。
#[cfg(feature = "voice-local")]
async fn run_voice_bench(args: &Args, config: &AppConfig) -> Result<()> {
    const TEXTS: [&str; 6] = [
        "敌法师前期先出狂战，分身斧出来之后就带线牵制。",
        "先出假腿，狂战太贵，前期没鞋容易被抓。",
        "对面来抓你就提前撤，不要硬拼。",
        "这波先做推推棒，跳刀下波再补。",
        "肉山刷新前三十秒，提前过去占视野。",
        "六级之前不要离开下路，安心补刀发育。",
    ];

    fn normalize(s: &str) -> Vec<char> {
        s.chars().filter(|c| c.is_alphanumeric()).collect()
    }

    fn cer(reference: &str, hypothesis: &str) -> f64 {
        let r = normalize(reference);
        let h = normalize(hypothesis);
        if r.is_empty() {
            return 0.0;
        }
        // Levenshtein 距离（短句，DP 足够）
        let mut prev: Vec<usize> = (0..=h.len()).collect();
        for (i, rc) in r.iter().enumerate() {
            let mut cur = vec![i + 1];
            for (j, hc) in h.iter().enumerate() {
                let cost = if rc == hc { 0 } else { 1 };
                cur.push((prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost));
            }
            prev = cur;
        }
        prev[h.len()] as f64 / r.len() as f64
    }

    let backends: Vec<&str> = match args.tts_backend.as_deref() {
        Some(b) => vec![b],
        None => vec!["piper", "melo", "kokoro"],
    };
    for backend in backends {
        let pipeline = make_local_pipeline(args, config, Some(backend))?;
        let speeds: &[f32] = match backend {
            "piper" => &[1.0, 0.9, 0.8, 0.7],
            "melo" => &[1.0, 0.85, 0.75, 0.65, 0.55],
            _ => &[1.3, 1.2, 1.1, 1.0, 0.9],
        };
        for speed in speeds {
            let mut cer_sum = 0.0f64;
            let mut dur_sum = 0.0f64;
            let mut synth_sum = 0.0f64;
            let mut chars_total = 0usize;
            for text in TEXTS {
                let t0 = Instant::now();
                let (samples, rate) = pipeline.synthesize_with_speed(text, *speed)?;
                let synth = t0.elapsed();
                let dur = samples.len() as f64 / rate as f64;
                let pcm16 = d2buddy_voice::local::resample_mono(&samples, rate as u32, 16000);
                let tr = pipeline.transcribe_samples(&pcm16)?;
                let e = cer(text, &tr.text);
                cer_sum += e;
                dur_sum += dur;
                synth_sum += synth.as_secs_f64();
                chars_total += normalize(text).len();
                println!(
                    "BENCH backend={backend} speed={speed} cer={e:.3} dur={dur:.2} hyp={:?}",
                    tr.text
                );
            }
            let n = TEXTS.len() as f64;
            println!(
                "SUMMARY backend={backend} speed={speed} mean_cer={:.3} avg_dur={:.2} chars_per_sec={:.2} rtf={:.2}",
                cer_sum / n,
                dur_sum / n,
                chars_total as f64 / dur_sum,
                synth_sum / dur_sum
            );
        }
    }
    Ok(())
}

/// 连续聆听主循环：麦克风块在阻塞线程里过 Silero VAD，主循环在
/// 「聆听」与「回答中」两态间 select 并发（含可选 GSI 事件流）：
/// - 聆听态：完整语句段转写后成为问题（带当前局势摘要），或 GSI 高价值
///   事件触发主动提醒（GameContext 生成 prompt），任一启动回答；
/// - 回答中：继续聆听与接收 GSI，检测到开口（SpeechStarted）立即打断当前
///   播报（清空队列并取消回答），
///   打断期间说完的整句存为下一问；期间的 GSI 提醒排队在回答后播出。
/// 麦克风与扬声器同时使用时启用 AEC，仍建议戴耳机。
#[cfg(feature = "voice-local")]
async fn run_voice_listen(
    pipeline: &std::sync::Arc<d2buddy_voice::local::LocalPipeline>,
    llm: &dyn TextLlm,
    store: &MetaStore,
    config: &AppConfig,
    sink: d2buddy_voice::local::PlaybackSink,
    wake_word: String,
    mode_override: Option<String>,
    mut gsi_rx: Option<tokio::sync::mpsc::Receiver<GsiPayload>>,
    args: &Args,
) -> Result<()> {
    use d2buddy_voice::local::VadEvent;
    use std::pin::Pin;
    use std::sync::Arc;

    // 聆听分句阈值封顶 0.5：配置里的 0.65 对弱声/远场偏高，易漏检与切头。
    let listen_threshold = config.voice.vad_threshold.min(0.5);
    println!(
        "[listen] 开始连续聆听（VAD 阈值 {listen_threshold}）：直接说话提问，回答播放中开口可打断。建议戴耳机；外放时 AEC 会大幅抑制自触发但仍可能误触发，Ctrl+C 退出。"
    );
    let mut mic = if let Some(path) = &args.voice_input {
        println!("[listen] 回放 {}，未打开麦克风", path.display());
        d2buddy_voice::local::spawn_wav_stream(path)?
    } else {
        d2buddy_voice::local::spawn_mic_stream()?
    };
    let mic_rx = mic.take_receiver();
    let segmenter =
        pipeline.listen_segmenter(listen_threshold, config.voice.endpoint_silence_ms)?;
    println!(
        "[listen] 断句静音阈值 {}ms",
        config.voice.endpoint_silence_ms
    );
    #[cfg(feature = "voice-vision")]
    if config.vision.enabled
        && (config.vision.capture_on_question || config.vision.capture_on_alert)
    {
        tokio::spawn(vision::warm_icons());
    }
    let player_slot: InterruptSlot = Arc::new(std::sync::Mutex::new(None));
    // 回声消除（Sonora AEC3）：远端参考 = 播放回调实际播出的样本（回采缓冲）。
    // 创建失败时降级为直通（仍建议戴耳机）。
    let mut aec = if sink == d2buddy_voice::local::PlaybackSink::Null || args.voice_input.is_some()
    {
        // 预录文件不含本次播放的回声，静音播放器也不发声。虚假的参考会消掉插话开头。
        println!("[listen] 文件回放或静音测试，跳过声学回声消除");
        None
    } else {
        match d2buddy_voice::local::EchoCanceller::new() {
            Ok(a) => {
                println!("[listen] AEC 已启用（Sonora AEC3，参考信号=播放回采，含初始延迟估计）");
                Some(a)
            }
            Err(e) => {
                eprintln!("[listen] AEC 初始化失败，降级直通: {e:#}");
                None
            }
        }
    };
    // 唤醒词模式（trigger_mode=wake_word）：检测器在主线创建，失败则降级为任意说话触发，
    // 保证主循环的窗口门控与泵送线程的检测能力一致。
    let wake_mode = matches!(
        config.voice.trigger_mode,
        d2buddy_voice::TriggerMode::WakeWord
    );
    let wake_word_str = wake_word;
    let mut wake_detector = if wake_mode {
        match pipeline.create_wake_word_detector(&wake_word_str) {
            Ok(d) => {
                println!("[listen] 唤醒词检测已启用: {wake_word_str}（说出唤醒词后进入对话窗口）");
                Some(d)
            }
            Err(e) => {
                eprintln!("[listen] 唤醒词检测器创建失败，降级为任意说话触发: {e:#}");
                None
            }
        }
    } else {
        None
    };
    let wake_active = wake_mode && wake_detector.is_some();
    let followup_secs = config.voice.followup_window_sec.max(3) as u64;

    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel::<VadEvent>();
    let pump_slot = player_slot.clone();
    let pump = tokio::task::spawn_blocking(move || {
        let mut segmenter = segmenter;
        let mut ref_resampler: Option<d2buddy_voice::local::ChunkResampler> = None;
        let mut last_kws_hit = Instant::now()
            .checked_sub(std::time::Duration::from_secs(10))
            .unwrap_or_else(Instant::now);
        while let Ok(chunk) = mic_rx.recv() {
            let cleaned: Vec<f32> = if let Some(aec) = aec.as_mut() {
                // 取走当前播放器的回采样本（设备采样率）并重采样到 16k 喂 AEC。
                let ref16: Vec<f32> = {
                    let state_handle = pump_slot.lock().unwrap().clone();
                    match state_handle {
                        Some(st) => {
                            let (tap, dev_rate) = {
                                let guard = st.lock().unwrap();
                                (guard.reference_tap(), guard.device_rate())
                            };
                            let drained: Vec<f32> = tap.lock().unwrap().drain(..).collect();
                            if drained.is_empty() {
                                Vec::new()
                            } else {
                                let rs = ref_resampler.get_or_insert_with(|| {
                                    d2buddy_voice::local::ChunkResampler::new(dev_rate, 16000)
                                });
                                rs.process(&drained)
                            }
                        }
                        None => Vec::new(),
                    }
                };
                aec.process(&chunk, &ref16)
            } else {
                chunk.clone()
            };
            if let Some(detector) = wake_detector.as_mut() {
                if let Some(kw) = detector.feed(&cleaned) {
                    if last_kws_hit.elapsed() >= std::time::Duration::from_secs(2) {
                        last_kws_hit = Instant::now();
                        let _ = ev_tx.send(VadEvent::KeywordSpotted(kw));
                    }
                }
            }
            for ev in segmenter.push(&cleaned) {
                if ev_tx.send(ev).is_err() {
                    return;
                }
            }
        }
        for ev in segmenter.flush() {
            let _ = ev_tx.send(ev);
        }
    });
    let mut respond_fut: Option<
        Pin<Box<dyn core::future::Future<Output = Result<()>> + Send + '_>>,
    > = None;
    let mut pending_question: Option<Question> = None;
    let mut active_question: Option<Question> = None;
    let mut live_decision = false;
    let mut prefix: Option<String> = None;
    let mut alerts = coach::AlertQueue::default();
    let mut quality = diagnostics::Quality::open();
    quality.begin_session();
    diagnostics::log("voice: listening session started");
    let mut alert_started_at: Option<Instant> = None;
    let mut current_is_alert = false;
    let mut post_recorded = false;
    let panel = if args.desktop_voice {
        watch::overlay(&config.panel)
    } else {
        None
    };
    let captions = Arc::new(std::sync::Mutex::new(speech::Captions::default()));
    let mut subtitle_tick = tokio::time::interval(std::time::Duration::from_millis(250));
    let mut last_frame = None;
    let spoken = Arc::new(std::sync::Mutex::new(String::new()));
    let mut topic = None;
    let followup_window = std::time::Duration::from_secs(followup_secs);
    let mut speaking = false;
    let mut input_open = true;
    let mut wake_until: Option<Instant> = None;
    let mut game_ctx = GameContext::live(
        mode_override,
        config.practice_path.as_deref(),
        config.coach_mode,
    );
    game_ctx.local_only = !llm.available();
    game_ctx.enable_dashboard(config.auto_dashboard);
    if gsi_rx.is_some() {
        println!("[gsi->voice] 已接入对局事件：关键节点将主动语音提醒，提问会带当前局势");
    }

    loop {
        if wake_until.is_some_and(|until| Instant::now() >= until) && respond_fut.is_none() {
            wake_until = None;
            println!("[listen] 对话窗口结束，休眠（说「{wake_word_str}」唤醒）");
        }
        if respond_fut.is_none() && !speaking {
            // 玩家提问优先，正在说话时也不抢播提醒。
            let is_question = pending_question.is_some();
            let prompt = if let Some(q) = pending_question.take() {
                if args.verbose_snapshots {
                    if let Some(s) = game_ctx.summary(store) {
                        println!("[gsi->voice] 提问时局势: {s}");
                    }
                }
                let p = game_ctx.question(&q.text, store);
                active_question = Some(q);
                Some(p)
            } else {
                let p = alerts.start(&game_ctx, Instant::now()).map(|turn| {
                    if args.desktop_voice && !game_ctx.local_only {
                        game_ctx.for_model(turn, store)
                    } else {
                        turn
                    }
                });
                if p.is_some() {
                    quality.alert_started();
                    alert_started_at = Some(Instant::now());
                }
                p
            };
            if let Some(mut turn) = prompt {
                current_is_alert = !is_question;
                live_decision = turn.live_decision;
                turn.allow_clarification();
                topic = turn.topic.take();
                spoken.lock().unwrap().clear();
                *captions.lock().unwrap() = Default::default();
                let timing = active_question.as_ref().map(|q| q.timing);
                let team = game_ctx.player_team();
                let output = Output {
                    play: true,
                    sink,
                    wav: args
                        .output_wav
                        .as_deref()
                        .filter(|_| args.voice_input.is_some()),
                    slot: Some(player_slot.clone()),
                    captions: panel.as_ref().map(|_| captions.clone()),
                    spoken: Some(spoken.clone()),
                };
                if wake_active {
                    wake_until =
                        Some(Instant::now() + std::time::Duration::from_secs(followup_secs));
                }
                let learned = game_ctx.has_learned_skill();
                // 截图、LLM 和 TTS 都在可被插话取消的任务内。
                respond_fut = Some(Box::pin(async move {
                    vision::observe(config, &mut turn, timing.is_some(), team.as_deref()).await;
                    if args.desktop_voice && current_is_alert && turn.needs_model() {
                        let line = llm.complete_chat(&turn.prompt).await?;
                        if coach::invalid_item(&line, store)
                            || (learned && coach::denies_skills(&line))
                        {
                            return Ok(());
                        }
                        turn = coach::Turn::local(line.replace("**", ""));
                    }
                    voice_respond(pipeline, turn, llm, output, timing).await
                }));
                println!("[listen] 回答中（开口可打断）...");
            } else if !input_open {
                println!("[listen] 音频流结束，退出");
                break;
            }
        }

        let deadline = alerts.deadline();
        tokio::select! {
            biased;
            ev = ev_rx.recv(), if input_open => match ev {
                Some(VadEvent::SpeechStarted) => {
                    speaking = true;
                    println!("[listen] 听到说话...");
                    if config.voice.barge_in_enabled && respond_fut.take().is_some() {
                        alerts.cancel();
                        if current_is_alert && alert_started_at.take().is_some() {
                            quality.alert_cancelled();
                        }
                        current_is_alert = false;
                        *captions.lock().unwrap() = Default::default();
                        let played = speech::interrupt(&player_slot);
                        if played && game_ctx.remember_question(topic.take(), &spoken.lock().unwrap(), Instant::now()+followup_window) && wake_active {
                            wake_until = Some(Instant::now()+followup_window);
                        }
                        prefix = active_question.take().and_then(|q| q.continuation(Instant::now(), played));
                        println!("[barge-in] 检测到你开口，已打断当前播报");
                    }
                }
                Some(VadEvent::KeywordSpotted(kw)) => {
                    if wake_active {
                        wake_until = Some(Instant::now() + std::time::Duration::from_secs(followup_secs));
                        println!("[listen] 唤醒词「{kw}」命中，进入 {followup_secs}s 对话窗口");
                    }
                }
                Some(VadEvent::Segment { samples, speech_end }) => {
                    speaking = false;
                    let previous = prefix.take();
                    if wake_active && wake_until.is_none() {
                        continue;
                    }
                    if let Some(mut question) = Question::recognize(pipeline, &samples, speech_end)? {
                        if wake_active && question.text.trim_matches(|c: char| !c.is_alphanumeric()) == wake_word_str {
                            wake_until = Some(Instant::now() + std::time::Duration::from_secs(followup_secs));
                            println!("[listen] 唤醒词听到，进入 {followup_secs}s 对话窗口");
                        } else {
                            if let Some(previous) = previous {
                                question.text.insert_str(0, &previous);
                            }
                            println!("[listen] 你: {}", question.text);
                            pending_question = Some(question);
                        }
                    }
                }
                None => {
                    // 文件读完时仍可能有正在播放的回答或已排队的提醒。
                    input_open = false;
                    speaking = false;
                    gsi_rx = None;
                }
            },
            // 先消费同时就绪的状态变更，再允许识图、合成或送播继续。
            gsi = async { gsi_rx.as_mut().expect("guarded by if").recv().await }, if gsi_rx.is_some() => {
                if let Some(payload) = gsi {
                    last_frame = Some(Instant::now());
                    let epoch = game_ctx.dialogue_epoch;
                    let post = payload.map.as_ref().and_then(|m| m.game_state.as_deref()) == Some("DOTA_GAMERULES_STATE_POST_GAME");
                    if post && !post_recorded { quality.game_finished(); post_recorded = true; }
                    else if !post { post_recorded = false; }
                    let stop_alert = alerts.update(&mut game_ctx, &payload, store, Instant::now());
                    let reset = epoch != game_ctx.dialogue_epoch;
                    // 只取消已过时的交战判断。其他问题仍由玩家优先，绝不抢在玩家说话时播报。
                    let stale_decision = live_decision && active_question.is_some()
                        && alerts.supersedes_live_decision(&game_ctx);
                    if stale_decision {
                        active_question = None;
                    }
                    if reset {
                        prefix = None;
                        active_question = None;
                        pending_question = None;
                    }
                    if stop_alert || reset || stale_decision {
                        let was_running = respond_fut.take().is_some();
                        if was_running && current_is_alert {
                            if alert_started_at.take().is_some() {
                                quality.alert_cancelled();
                            }
                        }
                        current_is_alert = false;
                        *captions.lock().unwrap() = Default::default();
                        speech::interrupt(&player_slot);
                        topic = None;
                        println!("[coach] 局势已变，停止旧提醒或回答");
                    }
                } else {
                    println!("[gsi] 数据流结束，不再接收对局事件");
                    gsi_rx = None;
                }
            }
            _ = alert_timeout(deadline) => {
                alerts.cancel();
                if respond_fut.take().is_some() && current_is_alert && alert_started_at.take().is_some() {
                    quality.alert_cancelled();
                }
                current_is_alert = false;
                *captions.lock().unwrap() = Default::default();
                speech::interrupt(&player_slot);
                topic = None;
                println!("[coach] 主动提醒已过期，停止播报");
            }
            _ = subtitle_tick.tick(), if panel.is_some() => {
                let now = Instant::now();
                let text = captions.lock().unwrap().current(now, config.panel.hold()).to_owned();
                if !text.is_empty() || last_frame.is_some_and(|at| now.duration_since(at).as_secs() < 4) {
                    if let Some(tx) = &panel {
                        let mut state = game_ctx.panel_state(store, now, &text);
                        if !text.is_empty() { state["advice"] = text.into(); }
                        let _ = tx.try_send(state.to_string());
                    }
                }
            }
            res = async { respond_fut.as_mut().expect("guarded by if").await }, if respond_fut.is_some() => {
                respond_fut = None;
                let was_alert = current_is_alert;
                current_is_alert = false;
                let started_at = alert_started_at.take();
                let question = active_question.take();
                *player_slot.lock().unwrap() = None;
                let said = std::mem::take(&mut *spoken.lock().unwrap());
                if res.is_ok() && !said.is_empty() {
                    let now = Instant::now();
                    game_ctx.delivered(question.as_ref().map(|q|q.text.as_str()),&said,store,now);
                    alerts.complete(&mut game_ctx, now);
                    if was_alert {
                        if let Some(at) = started_at { quality.alert_completed(at.elapsed()); }
                    }
                } else {
                    alerts.cancel();
                    if res.is_err() { quality.llm_error(); }
                    if was_alert && started_at.is_some() { quality.alert_cancelled(); }
                }
                if res.is_ok() && game_ctx.remember_question(topic.take(), &said, Instant::now()+followup_window) {
                    println!("[coach] 等待口头补充，{followup_secs}秒内可直接回答");
                    if wake_active {
                        wake_until = Some(Instant::now()+followup_window);
                    }
                }
                if let Err(e) = res {
                    println!("[listen] 回答出错: {e:#}（继续聆听）");
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(15)), if respond_fut.is_none() => {
                println!("[listen] 聆听中...");
            }
        }
    }

    mic.stop();
    let _ = pump.await;
    Ok(())
}

/// 本地离线语音 POC 总入口（四种模式互斥，按优先级取第一个）。
async fn run_voice_mode(args: &Args, config: &AppConfig, store: &MetaStore) -> Result<()> {
    #[cfg(feature = "voice-local")]
    {
        use d2buddy_voice::local::LocalPipeline;
        if args.voice_bench {
            return run_voice_bench(args, config).await;
        }
        let desktop_model = (args.desktop_voice && profile::desktop_active())
            .then(|| desktop_coach(&config.llm))
            .transpose()?;
        if args.voice_setup || args.desktop_voice {
            let dir = local_models_dir(args);
            let wake = matches!(
                config.voice.trigger_mode,
                d2buddy_voice::TriggerMode::WakeWord
            )
            .then(|| resolve_wake_word(config, args.wake_word.as_deref()));
            voice_models::ensure(&dir, wake.as_deref()).await?;
            if args.voice_setup && !args.desktop_voice {
                println!("语音模型已就绪。桌面版可点击「语音教练」；命令行可用 --voice-listen --with-gsi。");
                return Ok(());
            }
        }
        let sink = playback_sink_kind(args)?;
        let pipeline = std::sync::Arc::new(make_local_pipeline(
            args,
            config,
            args.tts_backend.as_deref(),
        )?);

        if let Some(text) = &args.voice_tts_text {
            // 按小句逐段合成并（可选）流式送播：长文本不必等全合成完才出声。
            let streaming = args.play || sink == d2buddy_voice::local::PlaybackSink::Null;
            let started = Instant::now();
            let mut player = if streaming {
                let p = d2buddy_voice::local::StreamingPlayer::new(
                    pipeline.tts_sample_rate() as u32,
                    sink,
                )?;
                Some(p)
            } else {
                None
            };
            let mut clauses: Vec<String> = Vec::new();
            let mut buf = text.clone();
            while let Some(c) = d2buddy_voice::local::take_sentence(&mut buf) {
                clauses.push(c);
            }
            if !buf.trim().is_empty() {
                clauses.push(buf);
            }
            let mut all_samples: Vec<f32> = Vec::new();
            let mut rate: i32 = 0;
            let mut synth_total = std::time::Duration::ZERO;
            for clause in &clauses {
                let clause = clause.trim();
                if !clause.chars().any(char::is_alphanumeric) {
                    continue;
                }
                if !all_samples.is_empty() {
                    speech::add_pause(player.as_ref(), &mut all_samples, rate)?;
                }
                let t0 = Instant::now();
                let (samples, r) = pipeline.synthesize(clause)?;
                synth_total += t0.elapsed();
                rate = r;
                all_samples.extend_from_slice(&samples);
                if let Some(p) = &player {
                    p.send(&samples, r as u32)?;
                    println!("[tts] 小句已送播: {clause:?} (累计合成 {:?})", synth_total);
                }
            }
            if rate == 0 {
                bail!("--voice-tts 文本为空，无法合成");
            }
            let out = args
                .output_wav
                .clone()
                .unwrap_or_else(|| PathBuf::from("voice-tts-out.wav"));
            LocalPipeline::save_wav(&all_samples, rate, &out)?;
            let dur = all_samples.len() as f64 / rate as f64;
            println!(
                "[voice-tts] {text:?} -> {} ({:.2}s 音频, 合成 {:?}, RTF {:.2})",
                out.display(),
                dur,
                synth_total,
                synth_total.as_secs_f64() / dur.max(0.01)
            );
            if let Some(mut p) = player.take() {
                let state = p.state_handle();
                let dev_rate = p.device_rate();
                p.finish();
                let st = state.lock().unwrap();
                println!(
                    "[stream] sink={sink:?} 首音延迟(自合成开始) {:?}, 已播 {:.2}s, 断流停顿 {:.2}s",
                    st.first_voice_at().map(|t| t.duration_since(started)),
                    st.played_samples() as f64 / dev_rate.max(1) as f64,
                    st.underrun_samples() as f64 / dev_rate.max(1) as f64
                );
            }
            return Ok(());
        }

        if let Some(wav) = &args.voice_asr_wav {
            let tr = pipeline.transcribe_file(wav)?;
            for (i, seg) in tr.segments.iter().enumerate() {
                println!("  [seg {}] {:.2}s {:?}", i + 1, seg.duration_sec, seg.text);
            }
            println!(
                "[voice-asr] {} (输入 {}Hz {:.2}s, ASR {:?}, RTF {:.2})",
                tr.text,
                tr.input_sample_rate,
                tr.audio_duration_sec,
                tr.asr_elapsed,
                tr.asr_elapsed.as_secs_f64() / tr.audio_duration_sec.max(0.01)
            );
            return Ok(());
        }

        if let Some(wav) = &args.voice_kws_test {
            let wake = resolve_wake_word(config, args.wake_word.as_deref());
            let hits = pipeline.detect_wake_word_in_file(wav, &wake)?;
            if hits.is_empty() {
                println!(
                    "[kws-test] 未检测到唤醒词「{wake}」（文件: {}）",
                    wav.display()
                );
            } else {
                for (t, kw) in hits {
                    println!("[kws-test] {t:.2}s 命中: {kw}");
                }
            }
            return Ok(());
        }

        if let Some(wav) = &args.voice_chat_wav {
            let tr = pipeline.transcribe_file(wav)?;
            println!("[voice] 转写: {}", tr.text);
            if tr.text.trim().is_empty() {
                println!("[voice] 转写为空，结束（检查 wav 是否含人声）");
                return Ok(());
            }
            let llm = make_llm(&config.llm);
            return voice_respond(
                &pipeline,
                coach::Turn::plain(build_question_prompt(
                    &tr.text,
                    None,
                    store,
                    config.coach_mode,
                )),
                llm.as_ref(),
                Output {
                    play: args.play,
                    sink,
                    wav: args.output_wav.as_deref(),
                    slot: None,
                    captions: None,
                    spoken: None,
                },
                None,
            )
            .await;
        }

        if args.voice_listen {
            let llm = desktop_model.unwrap_or_else(|| make_llm(&config.llm));
            let mut gsi_rx = None;
            if args.with_gsi {
                let (tx, rx) = tokio::sync::mpsc::channel::<GsiPayload>(256);
                gsi_rx = Some(rx);
                let addr: SocketAddr =
                    format!("127.0.0.1:{}", args.port.unwrap_or(config.gsi_port)).parse()?;
                println!("[gsi] 已随聆听启动对局事件流: http://{addr}/（被动接收官方推送）");
                tokio::spawn(async move {
                    if let Err(e) = d2buddy_gsi::serve(addr, tx).await {
                        eprintln!("[gsi] server stopped: {e:#}");
                    }
                });
            }
            let wake_word = resolve_wake_word(config, args.wake_word.as_deref());
            // 模式口径解析：CLI --game-mode > 配置 game_mode（auto/空视为自动）。
            let mode_override = mode_override(args, config);
            return run_voice_listen(
                &pipeline,
                llm.as_ref(),
                store,
                config,
                sink,
                wake_word,
                mode_override,
                gsi_rx,
                args,
            )
            .await;
        }

        if args.voice_mic {
            let seconds = args.voice_mic_seconds.unwrap_or(6).max(1);
            let loops = args.voice_mic_loop.unwrap_or(1).max(1);
            let llm = make_llm(&config.llm);
            for i in 1..=loops {
                println!(
                    "\n[mic {i}/{loops}] 请在 {seconds} 秒内对麦克风说话（戴耳机避免外放回声）..."
                );
                let samples = d2buddy_voice::local::record_clip(seconds)?;
                let tr = pipeline.transcribe_samples(&samples)?;
                println!("[voice] 转写: {}", tr.text);
                if tr.text.trim().is_empty() {
                    println!("[voice] 未识别到人声，跳过本轮");
                    continue;
                }
                // 麦克风模式强制播放回答；--output-wav 若给出则每轮覆盖保存。
                voice_respond(
                    &pipeline,
                    coach::Turn::plain(build_question_prompt(
                        &tr.text,
                        None,
                        store,
                        config.coach_mode,
                    )),
                    llm.as_ref(),
                    Output {
                        play: true,
                        sink,
                        wav: args.output_wav.as_deref(),
                        slot: None,
                        captions: None,
                        spoken: None,
                    },
                    None,
                )
                .await?;
            }
            return Ok(());
        }
        return Ok(());
    }
    #[cfg(not(feature = "voice-local"))]
    {
        let _ = (args, config, store);
        bail!(
            "本地语音 POC 需要带 voice-local feature 构建，例如:\n  \
             SHERPA_ONNX_ARCHIVE_DIR=$PWD/models/_archive cargo run -p d2buddy-app --features voice-local -- --voice-tts \"你好\""
        )
    }
}

/// `--demo`：回放合成 GSI 帧（使用无冷却配置保证每个事件都可见）。
async fn run_demo(store: &MetaStore, llm_cfg: &LlmConfig) -> Result<()> {
    println!("=== D2Buddy AI Phase 1 demo（合成 GSI 帧回放，关闭冷却以便观察每个事件）===");
    let llm = make_llm(llm_cfg);
    let mut ctx = GameContext::demo();
    let t0 = Instant::now();

    let frames: Vec<(&str, &str)> = vec![
        ("BP 第一次选人", FRAME_DRAFT_1),
        ("BP 选人变更", FRAME_DRAFT_2),
        ("开局对线", FRAME_EARLY),
        ("6 级 + 狂战成型", FRAME_LEVEL6_BFURY),
        ("阵亡", FRAME_DEATH),
        ("赛后", FRAME_POSTGAME),
    ];
    for (i, (label, json)) in frames.iter().enumerate() {
        println!("\n--- {label} ---");
        let payload: GsiPayload = d2buddy_gsi::parse_payload(json.as_bytes())?;
        handle_demo_snapshot(
            &mut ctx,
            &payload,
            t0 + std::time::Duration::from_secs(i as u64 * 10),
            store,
            llm.as_ref(),
        )
        .await?;
    }
    println!("\n=== demo 结束：GSI 解析 -> 差分 -> 防刷屏(演示关闭) -> meta 摘要 -> LLM 提示 全链路已跑通 ===");
    Ok(())
}

fn print_buildings(payload: &GsiPayload) {
    for (team, name, hp) in payload.buildings() {
        println!("[building] {team} {name} {}/{}", hp.health, hp.max_health);
    }
}

async fn run_live(config: &AppConfig, args: &Args, store: MetaStore) -> Result<()> {
    let port = args.port.unwrap_or(config.gsi_port);
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse()?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<GsiPayload>(256);

    println!("[gsi] listening on http://{addr}/  (POST from Dota 2 client)");
    println!("[gsi] 未安装 cfg 时运行: d2buddy-ai --print-gsi-cfg 查看内容，或 --install-gsi-cfg 自动写入");
    if config.vision.enabled && config.vision.capture_on_alert {
        println!(
            "[vision] 关键提醒缺信息时会核对一帧前台游戏，模式 {}",
            config.vision.provider
        );
    }
    if config.voice.enabled && config.voice.trigger_mode != d2buddy_voice::TriggerMode::OpenMicVad {
        println!(
            "[voice] trigger_mode={:?} 已配置，但 Phase 2 未实现 — 本阶段仅文本输出",
            config.voice.trigger_mode
        );
    }

    let server = tokio::spawn(d2buddy_gsi::serve(addr, tx));

    let mut quality = diagnostics::Quality::open();
    quality.begin_session();
    diagnostics::log(&format!("live: listening on {addr}"));
    let llm = make_llm(&config.llm);
    let mut ctx = GameContext::live(
        mode_override(args, config),
        config.practice_path.as_deref(),
        config.coach_mode,
    );
    ctx.local_only = !llm.available();
    ctx.enable_dashboard(config.auto_dashboard);
    let mut alerts = coach::AlertQueue::default();
    let mut output = None;
    let mut alert_started_at: Option<Instant> = None;
    let mut post_recorded = false;
    let llm = llm.as_ref();
    println!("[core] state machine ready. Waiting for Dota 2 GSI pushes... (Ctrl+C to stop)");
    loop {
        if output.is_none() {
            if let Some(mut turn) = alerts.start(&ctx, Instant::now()) {
                quality.alert_started();
                alert_started_at = Some(Instant::now());
                let team = ctx.player_team();
                output = Some(Box::pin(async move {
                    vision::observe(config, &mut turn, false, team.as_deref()).await;
                    print!("        教练: ");
                    let _ = std::io::stdout().flush();
                    let text = print_advice_streaming(llm, &turn).await;
                    println!();
                    !text.is_empty()
                }));
            }
        }
        let deadline = alerts.deadline();
        tokio::select! {
            biased;
            data = rx.recv() => {
                let Some(payload) = data else { break };
                let post = payload.map.as_ref().and_then(|m| m.game_state.as_deref()) == Some("DOTA_GAMERULES_STATE_POST_GAME");
                if post && !post_recorded { quality.game_finished(); post_recorded = true; }
                else if !post { post_recorded = false; }
                if alerts.update(&mut ctx, &payload, &store, Instant::now()) {
                    output = None;
                    if alert_started_at.take().is_some() { quality.alert_cancelled(); }
                    println!("\n[coach] 局势已变，停止旧提醒");
                }
                if args.verbose_snapshots {
                    print_buildings(&payload);
                    if let Some(summary) = ctx.summary(&store) {
                        println!("  [snapshot] {summary}");
                    }
                }
            }
            _ = alert_timeout(deadline) => {
                alerts.cancel();
                output = None;
                if alert_started_at.take().is_some() { quality.alert_cancelled(); }
                println!("\n[coach] 主动提醒已过期，停止输出");
            }
            sent = async { output.as_mut().expect("guarded by if").await }, if output.is_some() => {
                output = None;
                if sent {
                    alerts.complete(&mut ctx, Instant::now());
                    if let Some(at) = alert_started_at.take() { quality.alert_completed(at.elapsed()); }
                } else {
                    alerts.cancel();
                    if alert_started_at.take().is_some() { quality.alert_cancelled(); }
                }
            }
        }
    }
    server.await?
}

const FRAME_DRAFT_1: &str = r#"{
  "provider": {"name": "Dota 2", "appid": 570},
  "player": {"team_name": "radiant"},
  "map": {"game_state": "DOTA_GAMERULES_STATE_HERO_SELECTION", "clock_time": 0},
  "draft": {"team2": {"picks": ["npc_dota_hero_antimage"]}, "team3": {"picks": []}}
}"#;

const FRAME_DRAFT_2: &str = r#"{
  "provider": {"name": "Dota 2", "appid": 570},
  "player": {"team_name": "radiant"},
  "map": {"game_state": "DOTA_GAMERULES_STATE_HERO_SELECTION", "clock_time": 20},
  "draft": {"team2": {"picks": ["npc_dota_hero_antimage"]}, "team3": {"picks": ["npc_dota_hero_axe"]}}
}"#;

const FRAME_EARLY: &str = r#"{
  "map": {"game_state": "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS", "clock_time": 180},
  "player": {"kills": 0, "deaths": 0, "assists": 1, "last_hits": 24, "gpm": 380},
  "hero": {"name": "npc_dota_hero_antimage", "level": 4, "alive": true,
           "items": {"item0": {"name": "item_power_treads"}, "item1": {"name": "item_wraith_band"}}}
}"#;

const FRAME_LEVEL6_BFURY: &str = r#"{
  "map": {"game_state": "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS", "clock_time": 720},
  "player": {"kills": 2, "deaths": 0, "assists": 1, "last_hits": 118, "gpm": 512},
  "hero": {"name": "npc_dota_hero_antimage", "level": 6, "alive": true,
           "items": {"item0": {"name": "item_power_treads"}, "item1": {"name": "item_bfury"}}}
}"#;

const FRAME_DEATH: &str = r#"{
  "map": {"game_state": "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS", "clock_time": 780},
  "player": {"kills": 2, "deaths": 1, "assists": 1, "last_hits": 125, "gpm": 505},
  "hero": {"name": "npc_dota_hero_antimage", "level": 6, "alive": false, "respawn_seconds": 12,
           "items": {"item0": {"name": "item_power_treads"}, "item1": {"name": "item_bfury"}}}
}"#;

const FRAME_POSTGAME: &str = r#"{
  "map": {"game_state": "DOTA_GAMERULES_STATE_POST_GAME", "clock_time": 3420},
  "player": {"kills": 8, "deaths": 3, "assists": 5, "last_hits": 420, "gpm": 548},
  "hero": {"name": "npc_dota_hero_antimage", "level": 22, "alive": true,
           "items": {"item0": {"name": "item_power_treads"}, "item1": {"name": "item_bfury"},
                     "item2": {"name": "item_manta"}, "item3": {"name": "item_abyssal_blade"}}}
}"#;

mod gsi_check;
mod narration;
mod steam_setup;
mod watch;

async fn run_main() -> Result<()> {
    let args = parse_args()?;
    if args.version {
        println!("D2Buddy AI {}", update::CURRENT_VERSION);
        return Ok(());
    }
    if args.check_update {
        println!("{}", update::check_message().await);
        return Ok(());
    }
    if args.download_update {
        println!("{}", update::download_message().await);
        return Ok(());
    }
    if args.settings_get {
        let mut cfg = load_config(args.config.as_deref())?;
        profile::apply_desktop_defaults(&mut cfg);
        for (key, value) in settings::effective_lines(&cfg) {
            println!("{key}={value}");
        }
        let wake = (cfg.voice.trigger_mode == d2buddy_voice::TriggerMode::WakeWord)
            .then(|| profile::wake_word_is_english(&cfg.voice.wake_word));
        let (state, bytes) = profile::voice_models_state(wake);
        println!(
            "voice_local_compiled={}",
            u8::from(cfg!(feature = "voice-local"))
        );
        println!("voice_models_status={state}");
        println!("voice_models_mb={}", bytes.div_ceil(1024 * 1024));
        return Ok(());
    }
    if args.voice_models_remove {
        if !profile::desktop_active() {
            bail!("--voice-models-remove 只能在桌面模式使用（D2BUDDY_DESKTOP=1）");
        }
        let freed = profile::remove_voice_models()?;
        if freed == 0 && profile::voice_models_state(None).0 == "missing" {
            println!("还没有下载语音模型，无需删除。");
        } else {
            println!(
                "已删除语音模型，释放约 {} MB。再次点击「语音教练」可重新下载。",
                freed.div_ceil(1024 * 1024)
            );
        }
        return Ok(());
    }
    if !args.settings_set.is_empty() {
        settings::save_updates(&args.settings_set)?;
        println!("设置已保存：{}", settings::file_path().display());
        println!("重新启动教练或语音教练后生效。");
        return Ok(());
    }
    if args.desktop_status || args.export_diagnostics {
        let mut cfg = load_config(args.config.as_deref())?;
        profile::apply_desktop_defaults(&mut cfg);
        let port = args.port.unwrap_or(cfg.gsi_port);
        if args.desktop_status {
            let count = profile::effective_practice_path(&cfg)
                .map(|path| coach::practice_record_count(&path));
            return gsi_check::desktop_status(port, count);
        }
        let path = diagnostics::export(&cfg, port, None)?;
        println!("诊断包已导出：{}", path.display());
        println!(
            "文件只含配置摘要、状态和计数，不含 API Key、Steam 账号或聊天原文，可发给开发者。"
        );
        return Ok(());
    }

    if args.check_gsi || args.print_gsi_cfg || args.install_gsi_cfg {
        let port = match args.port {
            Some(port) => port,
            None => load_config(args.config.as_deref())?.gsi_port,
        };
        if args.check_gsi {
            return gsi_check::run(port);
        }
        if args.print_gsi_cfg {
            print!("{}", d2buddy_gsi::cfg_content(port));
            return Ok(());
        }

        let roots = d2buddy_gsi::steam_root_candidates();
        let candidates = d2buddy_gsi::candidate_cfg_paths();
        // 只要游戏安装目录存在即可继续，cfg / gamestate_integration 缺失时由 write_cfg 创建。
        let has_install = |p: &PathBuf| {
            [2usize, 3, 4]
                .into_iter()
                .any(|n| p.ancestors().nth(n).is_some_and(Path::is_dir))
        };
        let chosen = candidates.iter().find(|p| has_install(p)).with_context(|| {
            if roots.is_empty() {
                "未检测到 Steam 安装目录。请确认已安装 Steam 和 Dota 2；也可设置环境变量 STEAM_PATH 指向 Steam 目录后重试。"
                    .to_string()
            } else {
                let roots = roots
                    .iter()
                    .take(6)
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("；");
                let paths = candidates
                    .iter()
                    .take(6)
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("；");
                format!(
                    "未找到 Dota 2 的 game/dota/cfg。已检查 Steam 目录：{roots}；候选配置位置：{paths}。请确认 Dota 2 已通过 Steam 安装并至少启动过一次；仍失败可设置环境变量 STEAM_PATH 指向 Steam 目录后重试。"
                )
            }
        })?;
        d2buddy_gsi::write_cfg(chosen, port)?;
        if args.desktop_setup {
            println!("游戏连接配置已安装。");
            steam_setup::configure()?;
            diagnostics::log("desktop setup completed");
            return Ok(());
        }
        println!("[gsi] cfg written to {}", chosen.display());
        println!("在 Steam 的 Dota 2 启动选项添加 -gamestateintegration 并重启游戏，状态将推送到 http://127.0.0.1:{port}/");
        return Ok(());
    }

    #[cfg(feature = "replay")]
    if args.study_lanes {
        let path = args.replay.as_deref().context("缺少录像路径")?;
        return replay::run(path, None);
    }
    let mut config = load_config(args.config.as_deref())?;
    profile::apply_desktop_defaults(&mut config);
    if let Some(dir) = &args.gsi_dump {
        return d2buddy_gsi::recording::capture(
            ([127, 0, 0, 1], args.port.unwrap_or(config.gsi_port)).into(),
            dir,
        )
        .await;
    }
    if let Some(_path) = args.replay.as_deref() {
        #[cfg(feature = "replay")]
        return replay::run(
            _path,
            Some(&load_meta(args.meta.as_deref(), &config.meta_path)?),
        );
        #[cfg(not(feature = "replay"))]
        bail!("--replay 需要带 --features replay 构建");
    }
    if args.vision_test {
        return vision::run_test(&args, &config).await;
    }
    let mut store = load_meta(args.meta.as_deref(), &config.meta_path)?;
    store.set_bracket(config.stats_bracket);
    if let Some(b) = store.bracket() {
        println!("[meta] winrate bracket preference set to {b}");
    }
    if args.dashboard {
        let history = profile::effective_practice_path(&config)
            .context("没有可用的练习档案路径，请先设置 practice_path 或使用桌面版")?;
        let (output, count) = coach::write_dashboard(&history, &store)?;
        println!("成长看板已更新：{count} 条记录 · {}", output.display());
        if args.dashboard_open {
            profile::open_path(&output).context("看板已生成，但无法打开浏览器，请手动打开它")?;
        }
        return Ok(());
    }
    config.voice.validate().context("voice config invalid")?;

    if args.watch_dota {
        return watch::run(&args, &config, &store).await;
    }
    if let Some(path) = &args.gsi_replay {
        let mut ctx = GameContext::live(mode_override(&args, &config), None, config.coach_mode);
        let start = Instant::now();
        let mut candidates = 0;
        let mut last_outlook = None;
        let frames = d2buddy_gsi::recording::replay(path, |elapsed, payload| {
            let now = start.checked_add(elapsed).context("时间超出范围")?;
            for turn in ctx.process_at(&payload, &store, now) {
                candidates += 1;
                println!("[{}ms] 候选 {}", elapsed.as_millis(), turn.prompt.user);
            }
            if args.verbose_snapshots {
                let outlook = ctx.outlook(&store, now);
                if outlook != last_outlook {
                    if let Some(line) = &outlook {
                        println!("[outlook] {line}");
                    }
                    last_outlook = outlook;
                }
                print_buildings(&payload);
                if let Some(summary) = ctx.summary(&store) {
                    println!("[snapshot] {summary}");
                }
            }
            Ok(())
        })?;
        println!("[gsi] {frames} 帧，{candidates} 条候选提醒");
        return Ok(());
    }
    if args.voice_tts_text.is_some()
        || args.voice_asr_wav.is_some()
        || args.voice_kws_test.is_some()
        || args.voice_chat_wav.is_some()
        || args.voice_mic
        || args.voice_listen
        || args.voice_bench
        || args.voice_setup
        || args.desktop_voice
    {
        return run_voice_mode(&args, &config, &store).await;
    }

    if args.demo {
        run_demo(&store, &config.llm).await
    } else {
        run_live(&config, &args, store).await
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    #[cfg(any(windows, target_os = "macos"))]
    if profile::desktop_active() {
        if let Some(action) = std::env::args()
            .nth(1)
            .filter(|a| matches!(a.as_str(), "--ai-get" | "--ai-save" | "--ai-clear"))
        {
            println!(
                "{}",
                desktop_llm::command(&action)
                    .await
                    .unwrap_or_else(|_| "操作失败，请检查系统凭据存储权限和输入内容".into())
            );
            return Ok(());
        }
    }
    diagnostics::install_panic_hook();
    let result = run_main().await;
    if let Err(error) = &result {
        if error.is::<MissingCoachModel>() {
            eprintln!("{error}");
            std::process::exit(78);
        }
        diagnostics::log(&format!("error: {error:#}"));
    }
    result
}
