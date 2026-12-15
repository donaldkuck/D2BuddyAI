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

use anyhow::{bail, Context, Result};
use d2buddy_core::{
    GameEvent, GameSnapshot, PeriodicAdvisor, StateMachine, TriggerConfig, STATE_HERO_SELECTION,
    STATE_POST_GAME,
};
use d2buddy_gsi::GsiPayload;
use d2buddy_llm::{
    build_bp_chat_prompt, build_live_chat_prompt, build_postgame_chat_prompt, ChatPrompt, HttpLlm,
    HttpLlmConfig, MockLlm, TextLlm, UnconfiguredLlm,
};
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
    /// 游戏模式口径："auto"（用 GSI 推送，未推送按排位）| "turbo" | "ranked" | "allpick"。
    #[serde(default)]
    game_mode: Option<String>,
    /// 玩家段位偏好（1=先锋 … 7=神话，8=冠绝）：胜率统计优先取该分段口径。
    #[serde(default)]
    stats_bracket: Option<u8>,
    #[serde(default = "default_meta_path")]
    meta_path: String,
    #[serde(default)]
    llm: LlmConfig,
    #[serde(default)]
    voice: d2buddy_voice::VoiceConfig,
    #[serde(default)]
    vision: d2buddy_vision::VisionConfig,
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
            game_mode: None,
            stats_bracket: None,
            meta_path: default_meta_path(),
            llm: LlmConfig::default(),
            voice: d2buddy_voice::VoiceConfig::default(),
            vision: d2buddy_vision::VisionConfig::default(),
        }
    }
}

#[derive(Debug, Default)]
struct Args {
    demo: bool,
    print_gsi_cfg: bool,
    install_gsi_cfg: bool,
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
    voice_kws_test: Option<PathBuf>,
    vision_test: bool,
    vision_save: Option<PathBuf>,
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
            "--print-gsi-cfg" => args.print_gsi_cfg = true,
            "--install-gsi-cfg" => args.install_gsi_cfg = true,
            "--verbose-snapshots" => args.verbose_snapshots = true,
            "--config" => {
                args.config = Some(PathBuf::from(it.next().context("--config needs a path")?));
            }
            "--meta" => {
                args.meta = Some(PathBuf::from(it.next().context("--meta needs a path")?));
            }
            "--port" => {
                let v: u16 = it.next().context("--port needs a number")?.parse().context("bad --port")?;
                args.port = Some(v);
            }
            "--voice-tts" => {
                args.voice_tts_text = Some(it.next().context("--voice-tts needs text")?);
            }
            "--voice-asr" => {
                args.voice_asr_wav = Some(PathBuf::from(it.next().context("--voice-asr needs a wav path")?));
            }
            "--voice-chat" => {
                args.voice_chat_wav = Some(PathBuf::from(it.next().context("--voice-chat needs a wav path")?));
            }
            "--voice-mic" => args.voice_mic = true,
            "--voice-listen" => args.voice_listen = true,
            "--voice-kws-test" => {
                args.voice_kws_test = Some(PathBuf::from(it.next().context("--voice-kws-test needs a wav path")?));
            }
            "--vision-test" => args.vision_test = true,
            "--vision-save" => {
                args.vision_save = Some(PathBuf::from(it.next().context("--vision-save needs a png path")?));
            }
            "--wake-word" => {
                args.wake_word = Some(it.next().context("--wake-word needs a phrase (e.g. \"hey buddy\")")?);
            }
            "--game-mode" => {
                args.game_mode = Some(it.next().context("--game-mode needs turbo|ranked|allpick|auto")?);
            }
            "--with-gsi" => args.with_gsi = true,
            "--voice-bench" => args.voice_bench = true,
            "--voice-mic-seconds" => {
                args.voice_mic_seconds = Some(it.next().context("--voice-mic-seconds needs a number")?.parse().context("bad --voice-mic-seconds")?);
            }
            "--voice-mic-loop" => {
                args.voice_mic_loop = Some(it.next().context("--voice-mic-loop needs a number")?.parse().context("bad --voice-mic-loop")?);
            }
            "--models-dir" => {
                args.models_dir = Some(PathBuf::from(it.next().context("--models-dir needs a path")?));
            }
            "--tts-sid" => {
                args.tts_sid = Some(it.next().context("--tts-sid needs a number")?.parse().context("bad --tts-sid")?);
            }
            "--tts-backend" => {
                args.tts_backend = Some(it.next().context("--tts-backend needs melo|kokoro")?);
            }
            "--tts-speed" => {
                args.tts_speed = Some(it.next().context("--tts-speed needs a number (e.g. 0.75)")?.parse().context("bad --tts-speed")?);
            }
            "--playback-sink" => {
                args.playback_sink = Some(it.next().context("--playback-sink needs device|null")?);
            }
            "--output-wav" => {
                args.output_wav = Some(PathBuf::from(it.next().context("--output-wav needs a path")?));
            }
            "--play" => args.play = true,
            "-h" | "--help" => {
                println!("D2Buddy AI (Phase 1)\n\nUSAGE:\n  d2buddy-ai [--demo] [--config PATH] [--meta PATH] [--port N]\n             [--print-gsi-cfg | --install-gsi-cfg] [--verbose-snapshots]\n\nLOCAL VOICE POC (build with --features voice-local):\n  --voice-tts \"TEXT\" [--output-wav PATH] [--play]     offline TTS synth\n  --voice-asr FILE.wav                                  offline ASR transcribe\n  --voice-chat FILE.wav [--output-wav PATH] [--play]    ASR -> LLM stream -> TTS\n  --voice-mic [--voice-mic-seconds N] [--voice-mic-loop N]  mic clip -> chat -> playback\n  --voice-listen [--with-gsi]                               continuous listening (+game events)\n  --voice-kws-test FILE.wav                                 test wake-word detection on a wav\n  --vision-test                                             capture game window minimap now (build --features voice-vision)\n  [--models-dir models] [--tts-sid N] [--playback-sink device|null] [--wake-word PHRASE]\n");
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    Ok(args)
}

fn load_config(path: Option<&Path>) -> Result<AppConfig> {
    let candidate = path
        .map(|p| p.to_path_buf())
        .or_else(|| {
            ["config.toml", "config.example.toml"]
                .iter()
                .map(PathBuf::from)
                .find(|p| p.exists())
        });
    match candidate {
        Some(p) => {
            let text = std::fs::read_to_string(&p).with_context(|| format!("read config {}", p.display()))?;
            let cfg: AppConfig = toml::from_str(&text).with_context(|| format!("parse config {}", p.display()))?;
            println!("[config] loaded {}", p.display());
            Ok(cfg)
        }
        None => {
            println!("[config] no config file found, using defaults (config.example.toml 可复制为模板)");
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
            println!("[meta] loaded patch {} from {}", store.patch_version(), c.display());
            let violations = store.check_progression_against_whitelist();
            if !violations.is_empty() {
                eprintln!("[meta] WARNING 条目引用了白名单外装备:\n  {}", violations.join("\n  "));
            }
            return Ok(store);
        }
    }
    bail!(
        "meta_current.json not found (tried: {}). Put it at data/meta_current.json or pass --meta.",
        candidates.iter().map(|c| c.display().to_string()).collect::<Vec<_>>().join(", ")
    )
}

fn make_llm(cfg: &LlmConfig) -> Box<dyn TextLlm> {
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
                    println!("[llm] provider=http model={} base_url={}", cfg.model, cfg.base_url);
                    Box::new(llm)
                }
                Err(e) => {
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
async fn print_advice_streaming(llm: &dyn TextLlm, prompt: &ChatPrompt) -> String {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(32);
    let mut fut = Box::pin(llm.complete_chat_stream(prompt, tx));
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

/// 处理一帧快照：差分 -> 冷却过滤 -> 对每个事件生成一条教练文本并打印。
async fn handle_snapshot(
    sm: &mut StateMachine,
    snapshot: GameSnapshot,
    now: Instant,
    store: &MetaStore,
    llm: &dyn TextLlm,
    verbose: bool,
) -> Result<()> {
    let hero_meta = snapshot
        .hero_name
        .as_deref()
        .and_then(|n| store.hero(n));
    let summary = d2buddy_core::summarize(&snapshot, hero_meta);
    if verbose {
        println!("  [snapshot] {summary}");
    }
    let mut events: Vec<GameEvent> = sm.ingest(snapshot.clone(), now);
    // 比赛结束的那一帧只输出一条赛后复盘，不再逐条播报帧间累计的升级/击杀等事件。
    if events.iter().any(|e| matches!(e, GameEvent::GameStateChanged { to, .. } if to == STATE_POST_GAME)) {
        events.retain(|e| matches!(e, GameEvent::GameStateChanged { to, .. } if to == STATE_POST_GAME));
    }
    for event in &events {
        let is_postgame = matches!(event, GameEvent::GameStateChanged { to, .. } if to == STATE_POST_GAME);
        let prompt = if is_postgame {
            build_postgame_chat_prompt(&snapshot, hero_meta, &store, &[])
        } else {
            build_live_chat_prompt(&snapshot, hero_meta, &store, &[])
        };
        let core_note = match event {
            GameEvent::ItemAcquired { item } if d2buddy_core::is_core_item(hero_meta, item) => " ★核心装备成型",
            _ => "",
        };
        print!("[event] {event:?}{core_note}\n        局势: {summary}\n        教练: ");
        let _ = std::io::stdout().flush();
        print_advice_streaming(llm, &prompt).await;
        println!();
    }
    Ok(())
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
fn make_local_pipeline(
    args: &Args,
    config: &AppConfig,
    backend_override: Option<&str>,
) -> Result<d2buddy_voice::local::LocalPipeline> {
    let dir = args
        .models_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from("models"));
    let models = d2buddy_voice::local::LocalModels::from_dir(&dir)?;
    let sid = args.tts_sid.unwrap_or(d2buddy_voice::local::DEFAULT_TTS_SID);
    // 要播放（--play 或麦克风回话）且没有显式指定后端时，自动选低延迟 Melo，
    // 避免 Kokoro 边合边播断流；存文件模式自动选最清晰的 Kokoro。用户无需设置。
    let prefer_low_latency = backend_override.is_none() && (args.play || args.voice_mic);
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

/// 解析 VLM 设置：视觉专用配置优先，缺省继承 [llm] 的 base_url/model/api_key_env。
/// 返回 (base_url, model, api_key)；Key 环境变量缺失时报错（由调用方降级本地 CV）。
#[cfg(feature = "voice-local")]
fn resolve_vlm_settings(config: &AppConfig) -> std::result::Result<(String, String, Option<String>), String> {
    let base = config
        .vision
        .vlm_base_url
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| config.llm.base_url.clone());
    let model = config
        .vision
        .vlm_model
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| config.llm.model.clone());
    // DeepSeek 官方接口：只有 deepseek-flash 支持图片输入（deepseek-v4-pro 不支持），
    // 若继承到的是 deepseek-chat / v4-pro 等文本名，自动切换到 deepseek-flash。
    let model = if base.contains("api.deepseek.com")
        && model != "deepseek-flash"
        && model != "deepseek-v4-flash-vision-exp"
    {
        "deepseek-flash".to_string()
    } else {
        model
    };
    let key_env = config
        .vision
        .vlm_api_key_env
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| config.llm.api_key_env.clone().filter(|s| !s.trim().is_empty()));
    let key = match key_env {
        Some(name) => Some(
            std::env::var(&name)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| format!("环境变量 {name} 未设置（VLM 需要支持图片模型的 API Key）"))?,
        ),
        None => None,
    };
    Ok((base, model, key))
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

/// 构建玩家提问的语音回答 prompt（可选带入当前局势摘要）。
#[cfg(feature = "voice-local")]
fn build_question_prompt(
    transcript: &str,
    context_summary: Option<&str>,
    store: &MetaStore,
) -> ChatPrompt {
    ChatPrompt {
        system: format!(
            "你是 Dota 2 语音教练。用简短口语化的一到两句话回答玩家的问题：第一句先给结论（不超过12个字），再展开。\
             推荐装备只能从当前版本白名单中选择: {}",
            store.data().valid_items.join(", ")
        ),
        user: format!(
            "玩家语音提问: {transcript}\n当前局势: {}",
            context_summary
                .unwrap_or("本地测试没有真实对局数据，请基于问题本身作答。")
        ),
    }
}

/// 打断信号槽：listen 循环把当前播放器的状态句柄放进来，
/// 检测到用户开口时直接 interrupt 状态（清队列+换代），并置位 flag 让编排停下后续合成。
#[cfg(feature = "voice-local")]
type InterruptSlot = std::sync::Arc<
    std::sync::Mutex<Option<std::sync::Arc<std::sync::Mutex<d2buddy_voice::local::PlaybackState>>>>,
>;

/// Kokoro 流式播放专用编排：Kokoro 单实例合成 RTF≈1.0，逐句顺序合成边播必断流；
/// 这里先收齐 LLM 流式回答，双 worker 并行合成全部小句（有效 RTF≈0.5），
/// 再连续送播——清晰度取 Kokoro，播放连续平滑，代价是首音在并行合成完成后。
#[cfg(feature = "voice-local")]
#[allow(dead_code)] // 并行合成实测无加速，保留实现备查（见 synthesize_clauses_parallel）
async fn voice_respond_kokoro_parallel(
    pipeline: &d2buddy_voice::local::LocalPipeline,
    prompt: &ChatPrompt,
    llm: &dyn TextLlm,
    sink: d2buddy_voice::local::PlaybackSink,
    output_wav: Option<&Path>,
    started: Instant,
) -> Result<()> {
    let mut player = d2buddy_voice::local::StreamingPlayer::new(
        pipeline.tts_sample_rate() as u32,
        sink,
    )?;
    player.set_prebuffer_seconds(2.0);

    // 1) 收齐 LLM 回答（边收边打印），此阶段不同步做合成。
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(32);
    let mut fut = Box::pin(llm.complete_chat_stream(prompt, tx));
    let mut stream_result: Option<Result<String>> = None;
    let mut rx_open = true;
    let mut full_text = String::new();
    let mut first_token_at: Option<Instant> = None;
    print!("        教练: ");
    let _ = std::io::stdout().flush();
    loop {
        tokio::select! {
            biased;
            maybe = rx.recv(), if rx_open => {
                match maybe {
                    Some(tok) => {
                        if first_token_at.is_none() {
                            first_token_at = Some(Instant::now());
                        }
                        print!("{tok}");
                        let _ = std::io::stdout().flush();
                        full_text.push_str(&tok);
                    }
                    None => { rx_open = false; }
                }
            }
            res = &mut fut, if stream_result.is_none() => {
                stream_result = Some(res);
            }
        }
        if stream_result.is_some() && !rx_open {
            break;
        }
    }
    println!();
    let llm_done_at = Instant::now();
    if let Some(Err(e)) = &stream_result {
        if full_text.is_empty() {
            println!("[voice] LLM 不可用: {e:#}（无文本可合成）");
            return Ok(());
        }
        println!("[voice] LLM 流式中断: {e:#}（使用已生成部分继续合成）");
    }

    // 2) 切小句 + 双 worker 并行合成。
    let mut clauses: Vec<String> = Vec::new();
    let mut buf = full_text.clone();
    while let Some(c) = d2buddy_voice::local::take_sentence(&mut buf) {
        let c = c.trim().to_string();
        if c.chars().count() >= 2 {
            clauses.push(c);
        }
    }
    if buf.trim().chars().count() >= 2 {
        clauses.push(buf.trim().to_string());
    }
    if clauses.is_empty() {
        println!("[voice] 没有可合成的文本，跳过 TTS");
        return Ok(());
    }
    let synth_started = Instant::now();
    let results = pipeline.synthesize_clauses_parallel(&clauses, pipeline.tts_speed())?;
    let synth_elapsed = synth_started.elapsed();
    println!(
        "[tts] 并行合成完成: {} 小句 {:?}（双 worker）",
        results.len(),
        synth_elapsed
    );

    // 3) 按序送播（队列里已攒满，播放连续）并拼总音频存盘。
    let mut all_samples: Vec<f32> = Vec::new();
    let mut rate: i32 = 0;
    for (i, (samples, r)) in results.iter().enumerate() {
        rate = *r;
        if i > 0 {
            let gap = vec![0.0f32; *r as usize * 150 / 1000];
            all_samples.extend_from_slice(&gap);
            player.send(&gap, *r as u32)?;
        }
        all_samples.extend_from_slice(samples);
        player.send(samples, *r as u32)?;
    }
    if let Some(out) = output_wav {
        d2buddy_voice::local::LocalPipeline::save_wav(&all_samples, rate, out)?;
        println!("[voice] 回答音频已保存: {}", out.display());
    }
    let audio_dur = all_samples.len() as f64 / rate as f64;
    println!(
        "[voice] timings: 首token {:?}, LLM完成 {:?}, 并行合成 {:?}, 合成音频 {:.2}s / {} 句",
        first_token_at.map(|t| t.duration_since(started)),
        llm_done_at.duration_since(started),
        synth_elapsed,
        audio_dur,
        clauses.len()
    );
    let state = player.state_handle();
    let dev_rate = player.device_rate();
    player.finish();
    let st = state.lock().unwrap();
    println!(
        "[stream] sink={sink:?} 首音延迟(自回答开始) {:?}, 已播 {:.2}s, 断流停顿 {:.2}s",
        st.first_output_at().map(|t| t.duration_since(started)),
        st.played_samples() as f64 / dev_rate.max(1) as f64,
        st.underrun_samples() as f64 / dev_rate.max(1) as f64
    );
    Ok(())
}

/// 一次「转写文本 -> 流式 LLM 回答 -> 按句 TTS -> 保存/播放」的编排（本地 POC）。
/// 逐句合成：LLM token 流里每凑满一句就立刻合成该句并入总音频，
/// 用各阶段时间戳量化 ASR/LLM/TTS 延迟（后续接实时流水线时的基线数据）。
#[cfg(feature = "voice-local")]
async fn voice_respond(
    pipeline: &d2buddy_voice::local::LocalPipeline,
    prompt: ChatPrompt,
    llm: &dyn TextLlm,
    play: bool,
    sink: d2buddy_voice::local::PlaybackSink,
    output_wav: Option<&Path>,
    interrupt: Option<(std::sync::Arc<std::sync::atomic::AtomicBool>, InterruptSlot)>,
) -> Result<()> {
    let started = Instant::now();

    let streaming = play || sink == d2buddy_voice::local::PlaybackSink::Null;
    // 注：Kokoro 双 worker 并行合成已实测无加速（内存带宽瓶颈），不再走并行路径，
    // Kokoro 流式走下方逐句合成 + 播放预缓冲；voice_respond_kokoro_parallel 保留备查。

    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(32);
    let mut fut = Box::pin(llm.complete_chat_stream(&prompt, tx));
    let mut stream_result: Option<Result<String>> = None;
    let mut rx_open = true;
    let mut full_text = String::new();
    let mut buffer = String::new();
    let mut all_samples: Vec<f32> = Vec::new();
    let mut tts_rate: Option<i32> = None;
    let mut tts_sentences = 0usize;
    let mut first_token_at: Option<Instant> = None;
    let mut interrupted = false;

    // 流式播放：合成线程与播放线程并行——小句一合成完就入播放队列，
    // 不等整段答完（首音延迟 ≈ 第一小句合成耗时）。sink=Null 时假播放测时序。
    // 注：Kokoro 已在上面走并行合成专用路径，这里处理 Piper/Melo 的逐句合成。
    let mut player: Option<d2buddy_voice::local::StreamingPlayer> = if streaming {
        let p = d2buddy_voice::local::StreamingPlayer::new(
            pipeline.tts_sample_rate() as u32,
            sink,
        )?;
        // Kokoro 合成≈播放速度，显式选它流式时加 2 秒预缓冲吸收抖动。
        if pipeline.tts_backend() == "kokoro" {
            p.set_prebuffer_seconds(2.0);
        }
        if let Some((_, slot)) = &interrupt {
            *slot.lock().unwrap() = Some(p.state_handle());
        }
        Some(p)
    } else {
        None
    };

    print!("        教练: ");
    let _ = std::io::stdout().flush();
    loop {
        if let Some((flag, _)) = &interrupt {
            if flag.load(std::sync::atomic::Ordering::SeqCst) {
                interrupted = true;
                break;
            }
        }
        tokio::select! {
            biased;
            maybe = rx.recv(), if rx_open => {
                match maybe {
                    Some(tok) => {
                        if first_token_at.is_none() {
                            first_token_at = Some(Instant::now());
                        }
                        print!("{tok}");
                        let _ = std::io::stdout().flush();
                        full_text.push_str(&tok);
                        buffer.push_str(&tok);
                        while let Some(sentence) = d2buddy_voice::local::take_sentence(&mut buffer) {
                            let sentence = sentence.trim().to_string();
                            if sentence.chars().count() >= 2 {
                                if let Some((flag, _)) = &interrupt {
                                    if flag.load(std::sync::atomic::Ordering::SeqCst) {
                                        interrupted = true;
                                        break;
                                    }
                                }
                                let (samples, rate) = pipeline.synthesize(&sentence)?;
                                // 小句之间留 150ms 停顿：逐句合成直接拼接会连珠炮一样赶。
                                if !all_samples.is_empty() {
                                    let gap = vec![0.0f32; rate as usize * 150 / 1000];
                                    all_samples.extend_from_slice(&gap);
                                    if let Some(p) = &player {
                                        p.send(&gap, rate as u32)?;
                                    }
                                }
                                tts_rate = Some(rate);
                                println!(
                                    "\n[tts] 第{}句合成完成: {sentence:?} ({:.2}s 音频, 累计 {:?})",
                                    tts_sentences + 1,
                                    samples.len() as f64 / rate as f64,
                                    started.elapsed()
                                );
                                all_samples.extend_from_slice(&samples);
                                if let Some(p) = &player {
                                    p.send(&samples, rate as u32)?;
                                }
                                tts_sentences += 1;
                            }
                        }
                    }
                    None => { rx_open = false; }
                }
            }
            res = &mut fut, if stream_result.is_none() => {
                stream_result = Some(res);
            }
        }
        if stream_result.is_some() && !rx_open {
            break;
        }
    }
    println!();

    if interrupted {
        println!("[barge-in] 当前回答已被打断，停止后续合成");
        if let Some(mut p) = player.take() {
            p.finish();
        }
        return Ok(());
    }

    match &stream_result {
        Some(Ok(_)) => {}
        Some(Err(e)) => {
            if full_text.is_empty() {
                println!("[voice] LLM 不可用: {e:#}（无文本可合成）");
                return Ok(());
            }
            println!("[voice] LLM 流式中断: {e:#}（使用已生成部分继续合成）");
        }
        None => {}
    }

    // 收尾：缓冲里不足一句的尾巴也合成掉。
    let tail = buffer.trim().to_string();
    if tail.chars().count() >= 2 {
        let (samples, rate) = pipeline.synthesize(&tail)?;
        if !all_samples.is_empty() {
            let gap = vec![0.0f32; rate as usize * 150 / 1000];
            all_samples.extend_from_slice(&gap);
            if let Some(p) = &player {
                p.send(&gap, rate as u32)?;
            }
        }
        tts_rate = Some(rate);
        all_samples.extend_from_slice(&samples);
        if let Some(p) = &player {
            p.send(&samples, rate as u32)?;
        }
        tts_sentences += 1;
    }

    let Some(rate) = tts_rate else {
        println!("[voice] 没有可合成的文本，跳过 TTS");
        return Ok(());
    };
    if let Some(out) = output_wav {
        d2buddy_voice::local::LocalPipeline::save_wav(&all_samples, rate, out)?;
        println!("[voice] 回答音频已保存: {}", out.display());
    }
    let audio_dur = all_samples.len() as f64 / rate as f64;
    println!(
        "[voice] timings: 首token {:?}, 全部合成完成 {:?}, 合成音频 {:.2}s / {} 句",
        first_token_at.map(|t| t.duration_since(started)),
        started.elapsed(),
        audio_dur,
        tts_sentences
    );
    if let Some(mut p) = player.take() {
        // 流式播放与合成并行：这里只需等播放队列排空，不等合成（已完成）。
        let state = p.state_handle();
        let dev_rate = p.device_rate();
        p.finish();
        let st = state.lock().unwrap();
        println!(
            "[stream] sink={sink:?} 首音延迟(自回答开始) {:?}, 已播 {:.2}s, 断流停顿 {:.2}s",
            st.first_output_at().map(|t| t.duration_since(started)),
            st.played_samples() as f64 / dev_rate.max(1) as f64,
            st.underrun_samples() as f64 / dev_rate.max(1) as f64
        );
    }
    Ok(())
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
                let (samples, rate) =
                    pipeline.synthesize_with_speed(text, *speed)?;
                let synth = t0.elapsed();
                let dur = samples.len() as f64 / rate as f64;
                let pcm16 =
                    d2buddy_voice::local::resample_mono(&samples, rate as u32, 16000);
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

/// 对局上下文：持有核心状态机与最新快照，把 GSI 帧转成主动提醒 prompt。
/// 事件经 TriggerFilter 冷却后至多每 25 秒一条（全局间隔），不会刷屏。
#[cfg(feature = "voice-local")]
struct GameContext {
    sm: StateMachine,
    advisor: PeriodicAdvisor,
    latest: Option<GameSnapshot>,
    /// 用户显式指定的模式口径（CLI --game-mode 或配置 game_mode，非 auto 时优先）。
    mode_override: Option<String>,
    /// 最近一次非空草稿的双方阵容（draft 结束后 GSI 不再推送，靠它保持敌方信息）。
    last_sides: Option<(Vec<String>, Vec<String>, Vec<String>)>,
}

#[cfg(feature = "voice-local")]
fn describe_game_event(event: &GameEvent, snap: &GameSnapshot) -> String {
    let hero = snap.hero_name.as_deref().unwrap_or("玩家英雄");
    match event {
        GameEvent::DraftChanged => "选人阶段敌我选人发生变化".into(),
        GameEvent::HeroLevelUp { to, .. } => {
            if *to == 6 {
                format!("{hero}升到6级强势期")
            } else {
                format!("{hero}升级到{to}级")
            }
        }
        GameEvent::ItemAcquired { item } => format!("{hero}获得装备{item}"),
        GameEvent::Kill { .. } => format!("{hero}完成击杀"),
        GameEvent::HeroDied => format!("{hero}阵亡"),
        GameEvent::HeroRespawned => format!("{hero}复活"),
        GameEvent::GameStateChanged { to, .. } => format!("游戏阶段切换到{to}"),
    }
}

#[cfg(feature = "voice-local")]
impl GameContext {
    fn new(mode_override: Option<String>) -> Self {
        Self {
            sm: StateMachine::new(TriggerConfig::default()),
            advisor: PeriodicAdvisor::new(),
            latest: None,
            mode_override,
            last_sides: None,
        }
    }

    /// 生效模式：显式覆盖 > GSI 推送值 > 默认排位。
    fn effective_mode(&self) -> String {
        if let Some(m) = &self.mode_override {
            return m.clone();
        }
        if let Some(m) = self.latest.as_ref().and_then(|s| s.game_mode.clone()) {
            return m;
        }
        "ranked".to_string()
    }

    /// 当前是否处于 BP/选人阶段（有草稿阵容或游戏状态为选择阶段）。
    fn is_draft_phase(&self) -> bool {
        self.latest
            .as_ref()
            .map(|s| {
                s.game_state.as_deref() == Some(STATE_HERO_SELECTION)
                    || !s.all_draft_picks().is_empty()
            })
            .unwrap_or(false)
    }

    /// 判定己方/敌方阵容：优先 player.team，其次自身英雄在草稿中的归属，
    /// 都未知时默认 team2 为己方（prompt 中前端阵容标注会保留队伍名供模型参考）。
    fn sides(&self) -> (Vec<String>, Vec<String>, Vec<String>) {
        let Some(snap) = &self.latest else {
            return (Vec::new(), Vec::new(), Vec::new());
        };
        let own_radiant: Option<bool> = match snap.player_team.as_deref() {
            Some("radiant") => Some(true),
            Some("dire") => Some(false),
            _ => match &snap.hero_name {
                Some(h) if snap.draft_team2_picks.contains(h) => Some(true),
                Some(h) if snap.draft_team3_picks.contains(h) => Some(false),
                _ => None,
            },
        };
        let current = if own_radiant == Some(false) {
            (
                snap.draft_team3_picks.clone(),
                snap.draft_team2_picks.clone(),
                snap.draft_bans.clone(),
            )
        } else {
            (
                snap.draft_team2_picks.clone(),
                snap.draft_team3_picks.clone(),
                snap.draft_bans.clone(),
            )
        };
        // 本帧草稿已空（对局中后段）时回退到最近一次非空草稿的阵容。
        if current.0.is_empty() && current.1.is_empty() && current.2.is_empty() {
            if let Some(last) = &self.last_sides {
                return last.clone();
            }
        }
        current
    }

    fn bp_prompt(&self, store: &MetaStore, question: Option<&str>) -> ChatPrompt {
        let (ally, enemy, banned) = self.sides();
        let snap = self.latest.as_ref().expect("bp prompt requires latest snapshot");
        build_bp_chat_prompt(snap, store, &ally, &enemy, &banned, &self.effective_mode(), question)
    }

    fn player_team(&self) -> Option<String> {
        self.latest.as_ref().and_then(|s| s.player_team.clone())
    }

    fn summary(&self, store: &MetaStore) -> Option<String> {
        self.latest.as_ref().map(|s| {
            let hero = s.hero_name.as_deref().and_then(|n| store.hero(n));
            d2buddy_core::summarize(s, hero)
        })
    }

    /// 处理一帧 GSI：更新快照并差分；有高价值事件时返回主动提醒 prompt。
    fn process(&mut self, payload: &GsiPayload, store: &MetaStore) -> Option<ChatPrompt> {
        let snap = GameSnapshot::from(payload);
        let hero_meta = snap.hero_name.as_deref().and_then(|n| store.hero(n));
        let events = self.sm.ingest(snap.clone(), Instant::now());
        self.latest = Some(snap.clone());
        if !snap.all_draft_picks().is_empty() || !snap.draft_bans.is_empty() {
            self.last_sides = Some(self.sides());
        }
        let Some(event) = events.into_iter().next() else {
            // 无事件帧：周期检查目标窗口与经济节奏，决定是否主动给时机建议。
            let bench_gpm = hero_meta
                .and_then(|h| h.stats.as_ref())
                .and_then(|s| s.benchmarks.gold_per_min);
            if let Some(desc) = self.advisor.check(&snap, bench_gpm) {
                println!(
                    "[gsi->voice] 时机提醒: {desc} | {}",
                    d2buddy_core::summarize(&snap, hero_meta)
                );
                let (_ally, enemy, _banned) = self.sides();
                let mut prompt = build_live_chat_prompt(&snap, hero_meta, store, &enemy);
                prompt.user.push_str(&format!(
                    "\n时机提醒: {desc}。请用一句话告诉玩家现在该干什么（打钱/游走/打目标），结合其英雄、装备与当前局势。"
                ));
                return Some(prompt);
            }
            return None;
        };
        println!(
            "[gsi->voice] 事件: {event:?} | {}",
            d2buddy_core::summarize(&snap, hero_meta)
        );
        let (_ally, enemy, _banned) = self.sides();
        if matches!(&event, GameEvent::GameStateChanged { to, .. } if to == STATE_POST_GAME) {
            return Some(build_postgame_chat_prompt(&snap, hero_meta, store, &enemy));
        }
        if snap.game_state.as_deref() == Some(STATE_HERO_SELECTION)
            || !snap.all_draft_picks().is_empty()
        {
            return Some(self.bp_prompt(store, None));
        }
        let mut prompt = build_live_chat_prompt(&snap, hero_meta, store, &enemy);
        let desc = describe_game_event(&event, &snap);
        prompt.user.push_str(&format!(
            "\n教练主动提醒事件: {desc}。请用一句简短口语化的话提醒玩家，不要复述事件名。"
        ));
        Some(prompt)
    }
}

/// 连续聆听主循环：麦克风块在阻塞线程里过 Silero VAD，主循环在
/// 「聆听」与「回答中」两态间 select 并发（含可选 GSI 事件流）：
/// - 聆听态：完整语句段转写后成为问题（带当前局势摘要），或 GSI 高价值
///   事件触发主动提醒（GameContext 生成 prompt），任一启动回答；
/// - 回答中：继续聆听与接收 GSI，检测到开口（SpeechStarted）立即打断当前
///   播报（PlaybackState.interrupt 清队列 + flag 让编排停止后续合成），
///   打断期间说完的整句存为下一问；期间的 GSI 提醒排队在回答后播出。
/// 注意：需戴耳机——扬声器外放会被麦克风录回并自触发打断（无 AEC 前提）。
#[cfg(feature = "voice-local")]
async fn run_voice_listen(
    pipeline: &d2buddy_voice::local::LocalPipeline,
    llm: &dyn TextLlm,
    store: &MetaStore,
    config: &AppConfig,
    sink: d2buddy_voice::local::PlaybackSink,
    wake_word: String,
    mode_override: Option<String>,
    mut gsi_rx: Option<tokio::sync::mpsc::Receiver<GsiPayload>>,
) -> Result<()> {
    use d2buddy_voice::local::VadEvent;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    // 聆听分句阈值封顶 0.5：配置里的 0.65 对弱声/远场偏高，易漏检与切头。
    let listen_threshold = config.voice.vad_threshold.min(0.5);
    println!(
        "[listen] 开始连续聆听（VAD 阈值 {listen_threshold}）：直接说话提问，回答播放中开口可打断。建议戴耳机；外放时 AEC 会大幅抑制自触发但仍可能误触发，Ctrl+C 退出。"
    );
    let mut mic = d2buddy_voice::local::spawn_mic_stream()?;
    let mic_rx = mic.take_receiver();
    let segmenter = pipeline.create_vad_segmenter(listen_threshold)?;
    let interrupt_flag = Arc::new(AtomicBool::new(false));
    let player_slot: InterruptSlot = Arc::new(std::sync::Mutex::new(None));
    // 回声消除（Sonora AEC3）：远端参考 = 播放回调实际播出的样本（回采缓冲）。
    // 创建失败时降级为直通（仍建议戴耳机）。
    let mut aec = match d2buddy_voice::local::EchoCanceller::new() {
        Ok(a) => {
            println!("[listen] AEC 已启用（Sonora AEC3，参考信号=播放回采，含初始延迟估计）");
            Some(a)
        }
        Err(e) => {
            eprintln!("[listen] AEC 初始化失败，降级直通: {e:#}");
            None
        }
    };
    // 唤醒词模式（trigger_mode=wake_word）：检测器在主线创建，失败则降级为任意说话触发，
    // 保证主循环的窗口门控与泵送线程的检测能力一致。
    let wake_mode = matches!(config.voice.trigger_mode, d2buddy_voice::TriggerMode::WakeWord);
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
                                let rs = ref_resampler
                                    .get_or_insert_with(|| {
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
    let mut pending_text: Option<String> = None;
    let mut pending_alert: Option<ChatPrompt> = None;
    let mut wake_until: Option<Instant> = None;
    let mut game_ctx = GameContext::new(mode_override);
    if gsi_rx.is_some() {
        println!("[gsi->voice] 已接入对局事件：关键节点将主动语音提醒，提问会带当前局势");
    }

    'listen: loop {
        if respond_fut.is_none() {
            // 决定下一次播报内容：待播提醒 > 待答问题 > 等待新事件（三路并发）。
            let prompt: ChatPrompt = loop {
                if wake_active {
                    if let Some(until) = wake_until {
                        if Instant::now() >= until {
                            wake_until = None;
                            println!(
                                "[listen] 对话窗口结束，休眠（说「{wake_word_str}」唤醒）"
                            );
                        }
                    }
                }
                if let Some(p) = pending_alert.take() {
                    break p;
                }
                if let Some(t) = pending_text.take() {
                    break if game_ctx.is_draft_phase() {
                        game_ctx.bp_prompt(store, Some(&t))
                    } else {
                        // 玩家提问时主动截图取小地图信息（仅本地分析转文本，失败自动降级）。
                        let base_summary = game_ctx.summary(store);
                        let vision_text = if config.vision.provider == "vlm" {
                            match resolve_vlm_settings(config) {
                                Ok((base, model, key)) => {
                                    d2buddy_vision::capture_and_analyze_vlm(
                                        &config.vision,
                                        game_ctx.player_team().as_deref(),
                                        Path::new("models/item-icons"),
                                        &base,
                                        &model,
                                        key.as_deref(),
                                    )
                                    .await
                                }
                                Err(e) => {
                                    eprintln!("[vision] VLM 配置不可用，降级本地 CV: {e}");
                                    d2buddy_vision::capture_and_analyze(
                                        &config.vision,
                                        game_ctx.player_team().as_deref(),
                                        Path::new("models/item-icons"),
                                    )
                                }
                            }
                        } else {
                            d2buddy_vision::capture_and_analyze(
                                &config.vision,
                                game_ctx.player_team().as_deref(),
                                Path::new("models/item-icons"),
                            )
                        };
                        if let Some(v) = &vision_text {
                            println!("[vision] 截图感知: {v}");
                        }
                        let merged = match (base_summary, vision_text) {
                            (Some(s), Some(v)) => Some(format!("{s}\n截图感知: {v}")),
                            (None, Some(v)) => Some(format!("截图感知: {v}")),
                            (s, None) => s,
                        };
                        build_question_prompt(&t, merged.as_deref(), store)
                    };
                }
                tokio::select! {
                    biased;
                    ev = ev_rx.recv() => match ev {
                        None => {
                            println!("[listen] 麦克风流结束，退出");
                            break 'listen;
                        }
                        Some(VadEvent::SpeechStarted) => {
                            println!("[listen] 听到说话...");
                        }
                        Some(VadEvent::KeywordSpotted(kw)) => {
                            wake_until = Some(
                                Instant::now()
                                    + std::time::Duration::from_secs(followup_secs),
                            );
                            println!(
                                "[listen] 唤醒词「{kw}」命中，进入 {followup_secs}s 对话窗口"
                            );
                        }
                        Some(VadEvent::Segment(samples)) => {
                            if samples.len() >= 4000 && !(wake_active && wake_until.is_none()) {
                                let text = pipeline.transcribe_segment(&samples)?;
                                let pure_wake = wake_active
                                    && text
                                        .trim()
                                        .trim_matches(|c: char| !c.is_alphanumeric())
                                        == wake_word_str;
                                if pure_wake {
                                    wake_until = Some(
                                        Instant::now()
                                            + std::time::Duration::from_secs(followup_secs),
                                    );
                                    println!("[listen] 唤醒词听到，进入 {followup_secs}s 对话窗口");
                                } else if !text.trim().is_empty() {
                                    println!("[listen] 你: {text}");
                                    pending_text = Some(text);
                                }
                            }
                        }
                    },
                    gsi = async { gsi_rx.as_mut().expect("guarded by if").recv().await }, if gsi_rx.is_some() => {
                        match gsi {
                            Some(payload) => {
                                if let Some(p) = game_ctx.process(&payload, store) {
                                    pending_alert = Some(p);
                                }
                            }
                            None => {
                                println!("[gsi] 数据流结束，不再接收对局事件");
                                gsi_rx = None;
                            }
                        }
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_secs(15)) => {
                        println!("[listen] 聆听中...");
                    }
                }
            };
            interrupt_flag.store(false, Ordering::SeqCst);
            *player_slot.lock().unwrap() = None;
            if wake_active {
                // 有活动则刷新对话窗口。
                wake_until =
                    Some(Instant::now() + std::time::Duration::from_secs(followup_secs));
            }
            let fut = voice_respond(
                pipeline,
                prompt,
                llm,
                true,
                sink,
                None,
                Some((interrupt_flag.clone(), player_slot.clone())),
            );
            respond_fut = Some(Box::pin(fut));
            println!("[listen] 回答中（开口可打断）...");
            continue;
        }

        let mut fut = respond_fut.take().unwrap();
        tokio::select! {
            biased;
            ev = ev_rx.recv() => {
                match ev {
                    Some(VadEvent::SpeechStarted) => {
                        respond_fut = Some(fut);
                        if !interrupt_flag.load(Ordering::SeqCst) {
                            interrupt_flag.store(true, Ordering::SeqCst);
                            if let Some(state) = player_slot.lock().unwrap().clone() {
                                state.lock().unwrap().interrupt();
                            }
                            println!("[barge-in] 检测到你开口，已打断当前播报");
                        }
                    }
                    Some(VadEvent::KeywordSpotted(_kw)) => {
                        respond_fut = Some(fut);
                        if wake_active {
                            wake_until = Some(
                                Instant::now()
                                    + std::time::Duration::from_secs(followup_secs),
                            );
                        }
                    }
                    Some(VadEvent::Segment(samples)) => {
                        respond_fut = Some(fut);
                        if samples.len() >= 4000 {
                            let text = pipeline.transcribe_segment(&samples)?;
                            if !text.trim().is_empty() {
                                println!("[listen] 你(打断期间): {text}");
                                pending_text = Some(text);
                            }
                        }
                    }
                    None => {
                        let _ = fut.as_mut().await;
                        println!("[listen] 麦克风流结束，退出");
                        break 'listen;
                    }
                }
            }
            gsi = async { gsi_rx.as_mut().expect("guarded by if").recv().await }, if gsi_rx.is_some() => {
                respond_fut = Some(fut);
                match gsi {
                    Some(payload) => {
                        if let Some(p) = game_ctx.process(&payload, store) {
                            println!("[gsi->voice] 回答中收到提醒事件，已排队");
                            pending_alert = Some(p);
                        }
                    }
                    None => {
                        println!("[gsi] 数据流结束，不再接收对局事件");
                        gsi_rx = None;
                    }
                }
            }
            res = &mut fut => {
                respond_fut = None;
                *player_slot.lock().unwrap() = None;
                if let Err(e) = res {
                    println!("[listen] 回答出错: {e:#}（继续聆听）");
                }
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
        let sink = playback_sink_kind(args)?;
        let pipeline = make_local_pipeline(args, config, args.tts_backend.as_deref())?;

        if let Some(text) = &args.voice_tts_text {
            // 按小句逐段合成并（可选）流式送播：长文本不必等全合成完才出声。
            let streaming = args.play || sink == d2buddy_voice::local::PlaybackSink::Null;
            let mut player = if streaming {
                let p = d2buddy_voice::local::StreamingPlayer::new(
                    pipeline.tts_sample_rate() as u32,
                    sink,
                )?;
                if pipeline.tts_backend() == "kokoro" {
                    p.set_prebuffer_seconds(2.0);
                }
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
            let mut first = true;
            for clause in &clauses {
                let clause = clause.trim();
                if clause.chars().count() < 2 {
                    continue;
                }
                let t0 = Instant::now();
                let (samples, r) = pipeline.synthesize(clause)?;
                synth_total += t0.elapsed();
                rate = r;
                if !first {
                    let gap = vec![0.0f32; r as usize * 150 / 1000];
                    all_samples.extend_from_slice(&gap);
                    if let Some(p) = &player {
                        p.send(&gap, r as u32)?;
                    }
                }
                first = false;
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
                    "[stream] sink={sink:?} 已播 {:.2}s, 断流停顿 {:.2}s",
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
                println!("[kws-test] 未检测到唤醒词「{wake}」（文件: {}）", wav.display());
            } else {
                for (t, kw) in hits {
                    println!("[kws-test] {t:.2}s 命中: {kw}");
                }
            }
            return Ok(());
        }

        if args.vision_test {
            // 全屏截图 -> 裁剪游戏窗口 -> 整窗分析（小地图+记分板装备）。
            // --vision-save 可把游戏窗口截图存盘用于校准 ROI/记分板几何（仅测试模式）。
            match d2buddy_vision::capture_game_window() {
                Ok(img) => {
                    if let Some(p) = &args.vision_save {
                        match img.save(p) {
                            Ok(()) => println!("[vision-test] 游戏窗口截图已保存: {}", p.display()),
                            Err(e) => println!("[vision-test] 保存截图失败: {e}"),
                        }
                    }
                    if config.vision.provider == "vlm" {
                        match resolve_vlm_settings(config) {
                            Ok((base, model, key)) => {
                                match d2buddy_vision::analyze_image_vlm(
                                    &img,
                                    &base,
                                    &model,
                                    key.as_deref(),
                                    None,
                                )
                                .await
                                {
                                    Ok(s) => println!("[vision-test] VLM: {s}"),
                                    Err(e) => println!("[vision-test] VLM 失败: {e}"),
                                }
                            }
                            Err(e) => println!("[vision-test] VLM 配置不可用: {e}"),
                        }
                    } else {
                        let templates = d2buddy_vision::load_item_templates(
                            d2buddy_vision::CORE_ITEMS,
                            Path::new("models/item-icons"),
                        );
                        // 自测模式无 GSI 上下文：own_team=None 时扫描全部 10 行。
                        println!(
                            "[vision-test] {}",
                            d2buddy_vision::analyze_full_window(&img, &config.vision, None, &templates)
                        );
                    }
                }
                Err(e) => println!("[vision-test] 失败: {e}"),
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
                build_question_prompt(&tr.text, None, store),
                llm.as_ref(),
                args.play,
                sink,
                args.output_wav.as_deref(),
                None,
            )
            .await;
        }

        if args.voice_listen {
            let llm = make_llm(&config.llm);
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
            let mode_override = args
                .game_mode
                .clone()
                .filter(|s| !s.trim().is_empty() && s.trim() != "auto")
                .or_else(|| {
                    config
                        .game_mode
                        .clone()
                        .filter(|s| !s.trim().is_empty() && s.trim() != "auto")
                });
            return run_voice_listen(
                &pipeline,
                llm.as_ref(),
                store,
                config,
                sink,
                wake_word,
                mode_override,
                gsi_rx,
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
                    build_question_prompt(&tr.text, None, store),
                    llm.as_ref(),
                    true,
                    sink,
                    args.output_wav.as_deref(),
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
    let mut sm = StateMachine::new(TriggerConfig::no_cooldown());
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
        let snapshot = GameSnapshot::from(&payload);
        handle_snapshot(&mut sm, snapshot, t0 + std::time::Duration::from_secs(i as u64 * 10), store, llm.as_ref(), true).await?;
    }
    println!("\n=== demo 结束：GSI 解析 -> 差分 -> 防刷屏(演示关闭) -> meta 摘要 -> LLM 提示 全链路已跑通 ===");
    Ok(())
}

async fn run_live(config: &AppConfig, args: &Args, store: MetaStore) -> Result<()> {
    let port = args.port.unwrap_or(config.gsi_port);
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse()?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<GsiPayload>(256);

    println!("[gsi] listening on http://{addr}/  (POST from Dota 2 client)");
    println!("[gsi] 未安装 cfg 时运行: d2buddy-ai --print-gsi-cfg 查看内容，或 --install-gsi-cfg 自动写入");
    if config.vision.enabled {
        println!("[vision] enabled in config, but Phase 3 未实现 — 本阶段忽略");
    }
    if config.voice.enabled && config.voice.trigger_mode != d2buddy_voice::TriggerMode::OpenMicVad {
        println!("[voice] trigger_mode={:?} 已配置，但 Phase 2 未实现 — 本阶段仅文本输出", config.voice.trigger_mode);
    }

    let server_tx = tx.clone();
    let server = tokio::spawn(async move { d2buddy_gsi::serve(addr, server_tx).await });

    let llm = make_llm(&config.llm);
    let mut sm = StateMachine::new(TriggerConfig::default());
    println!("[core] state machine ready. Waiting for Dota 2 GSI pushes... (Ctrl+C to stop)");
    while let Some(payload) = rx.recv().await {
        if server.is_finished() {
            break;
        }
        let snapshot = GameSnapshot::from(&payload);
        handle_snapshot(&mut sm, snapshot, Instant::now(), &store, llm.as_ref(), args.verbose_snapshots).await?;
    }
    server.abort();
    Ok(())
}

const FRAME_DRAFT_1: &str = r#"{
  "provider": {"name": "Dota 2", "appid": 570},
  "map": {"game_state": "DOTA_GAMERULES_STATE_HERO_SELECTION", "clock_time": 0},
  "draft": {"team2": {"picks": ["npc_dota_hero_antimage"]}, "team3": {"picks": []}}
}"#;

const FRAME_DRAFT_2: &str = r#"{
  "provider": {"name": "Dota 2", "appid": 570},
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

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<()> {
    let args = parse_args()?;

    if args.print_gsi_cfg {
        print!("{}", d2buddy_gsi::cfg_content(args.port.unwrap_or(3000)));
        return Ok(());
    }
    if args.install_gsi_cfg {
        let port = args.port.unwrap_or(3000);
        let candidates = d2buddy_gsi::candidate_cfg_paths();
        // 优先选择父目录真实存在的候选路径，避免在未安装 Dota 的机器上乱建目录。
        let chosen = candidates
            .iter()
            .find(|p| p.parent().map(|d| d.exists()).unwrap_or(false))
            .or_else(|| candidates.first())
            .context("no candidate cfg path (HOME not set?)")?;
        d2buddy_gsi::write_cfg(chosen, port)?;
        println!("[gsi] cfg written to {}", chosen.display());
        println!("重启 Dota 2 后客户端将把状态推送到 http://127.0.0.1:{port}/");
        return Ok(());
    }

    let config = load_config(args.config.as_deref())?;
    config.voice.validate().context("voice config invalid")?;
    let mut store = load_meta(args.meta.as_deref(), &config.meta_path)?;
    store.set_bracket(config.stats_bracket);
    if let Some(b) = store.bracket() {
        println!("[meta] winrate bracket preference set to {b}");
    }

    if args.voice_tts_text.is_some() || args.voice_asr_wav.is_some() || args.voice_kws_test.is_some() || args.vision_test || args.voice_chat_wav.is_some() || args.voice_mic || args.voice_listen || args.voice_bench {
        return run_voice_mode(&args, &config, &store).await;
    }

    if args.demo {
        run_demo(&store, &config.llm).await
    } else {
        run_live(&config, &args, store).await
    }
}
