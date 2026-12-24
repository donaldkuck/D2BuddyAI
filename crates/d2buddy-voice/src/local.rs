//! 本地离线语音管线（feature `local`）：Silero VAD + SenseVoice ASR + Kokoro TTS。
//!
//! 全部本地推理，不依赖云端语音服务；模型文件通过
//! `scripts/download_local_models.sh` 下载到 `models/`（不进仓库）。
//! - ASR：SenseVoice int8（中英，非流式整句识别，吃 VAD 切出的完整语句，延迟低）
//! - VAD：Silero（`models/silero_vad.onnx`）
//! - TTS：Kokoro multi-lang v1.1（中文女声默认 sid=3 / zf_001）
//!
//! 本模块只提供同步阻塞的组件接口（识别/合成/录音/播放均为同步调用）；
//! 与 LLM 流式输出的编排（边生成边逐句合成）放在上层 app 的 POC 流程里。

use anyhow::{bail, Context, Result};
use sherpa_onnx::{
    GenerationConfig, KeywordSpotter, KeywordSpotterConfig, OfflineRecognizer,
    OfflineRecognizerConfig, OfflineSenseVoiceModelConfig, OfflineTts, OfflineTtsConfig,
    OfflineTtsKokoroModelConfig, OfflineTtsModelConfig, OfflineTtsVitsModelConfig, OnlineStream,
    SileroVadModelConfig, VadModelConfig, VoiceActivityDetector, Wave,
};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub const ASR_SAMPLE_RATE: u32 = 16000;
/// Kokoro v1.1 中文女声 zf_001 的 speaker id（官方映射表：zf 范围 3..=57）。
pub const DEFAULT_TTS_SID: i32 = 3;
const VAD_WINDOW: usize = 512;
const VAD_BUFFER_SEC: f32 = 30.0;

fn pstr(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// models/ 目录下各模型文件的解析结果。
#[derive(Debug, Clone)]
pub struct LocalModels {
    pub sensevoice_model: PathBuf,
    pub sensevoice_tokens: PathBuf,
    pub silero_vad: PathBuf,
    pub kokoro_model: PathBuf,
    pub kokoro_voices: PathBuf,
    pub kokoro_tokens: PathBuf,
    pub kokoro_data_dir: PathBuf,
    pub kokoro_dict_dir: PathBuf,
    /// 逗号分隔的 lexicon 列表（us-en 英文 + zh 中文）。
    pub kokoro_lexicon: String,
    /// 中文规则 FST（phone/date/number），逗号分隔。
    pub kokoro_rule_fsts: String,
    /// MeloTTS 中英模型（可选）。
    pub melo_model: PathBuf,
    pub melo_tokens: PathBuf,
    pub melo_lexicon: PathBuf,
    pub melo_rule_fsts: String,
    pub melo_available: bool,
    /// Piper 中文模型（可选）。sherpa v2 移除了内置 espeak
    /// 前端，合成时需用系统 `espeak-ng` 子进程把文本转音素再注入
    /// `GenerationConfig.phoneme_codepoints`（见 `phonemize_espeak`）。
    pub piper_model: PathBuf,
    pub piper_tokens: PathBuf,
    pub piper_available: bool,
    /// KWS 唤醒词模型（可选）：存在时连续聆听可用唤醒词模式。
    pub kws_encoder: PathBuf,
    pub kws_decoder: PathBuf,
    pub kws_joiner: PathBuf,
    pub kws_tokens: PathBuf,
    pub kws_keywords_file: PathBuf,
    pub kws_available: bool,
    /// 英文 KWS 模型（Gigaspeech，BPE 词表）：英文唤醒词自动选它。
    pub en_kws_encoder: PathBuf,
    pub en_kws_decoder: PathBuf,
    pub en_kws_joiner: PathBuf,
    pub en_kws_tokens: PathBuf,
    pub en_kws_keywords_file: PathBuf,
    pub en_kws_available: bool,
}

impl LocalModels {
    pub fn from_dir(models_dir: &Path) -> Result<Self> {
        let sense_dir = models_dir.join("sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17");
        let kokoro_dir = find_kokoro_dir(models_dir)?;
        let melo_dir = models_dir.join("vits-melo-tts-zh_en");
        let melo_model = melo_dir.join("model.onnx");
        let melo_available = melo_model.exists();
        let piper_dir = models_dir.join("vits-piper-zh_CN-huayan-medium");
        let piper_model = piper_dir.join("zh_CN-huayan-medium.onnx");
        let piper_available = piper_model.exists();
        let kws_dir = models_dir.join("sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01");
        let kws_encoder =
            kws_dir.join("encoder-epoch-99-avg-1-chunk-16-left-64.int8.onnx");
        let kws_available = kws_encoder.exists();
        let en_kws_dir =
            models_dir.join("sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01");
        let en_kws_encoder =
            en_kws_dir.join("encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx");
        let en_kws_available = en_kws_encoder.exists();
        let models = Self {
            sensevoice_model: sense_dir.join("model.int8.onnx"),
            sensevoice_tokens: sense_dir.join("tokens.txt"),
            silero_vad: models_dir.join("silero_vad.onnx"),
            kokoro_model: kokoro_dir.join(if kokoro_dir.join("model.onnx").exists() {
                "model.onnx"
            } else {
                "model.int8.onnx"
            }),
            kokoro_voices: kokoro_dir.join("voices.bin"),
            kokoro_tokens: kokoro_dir.join("tokens.txt"),
            kokoro_data_dir: kokoro_dir.join("espeak-ng-data"),
            kokoro_dict_dir: kokoro_dir.join("dict"),
            kokoro_lexicon: format!(
                "{},{}",
                pstr(&kokoro_dir.join("lexicon-us-en.txt")),
                pstr(&kokoro_dir.join("lexicon-zh.txt"))
            ),
            kokoro_rule_fsts: format!(
                "{},{},{}",
                pstr(&kokoro_dir.join("phone-zh.fst")),
                pstr(&kokoro_dir.join("date-zh.fst")),
                pstr(&kokoro_dir.join("number-zh.fst"))
            ),
            melo_model,
            melo_tokens: melo_dir.join("tokens.txt"),
            melo_lexicon: melo_dir.join("lexicon.txt"),
            melo_rule_fsts: format!(
                "{},{},{},{}",
                pstr(&melo_dir.join("date.fst")),
                pstr(&melo_dir.join("number.fst")),
                pstr(&melo_dir.join("new_heteronym.fst")),
                pstr(&melo_dir.join("phone.fst"))
            ),
            melo_available,
            piper_model,
            piper_tokens: piper_dir.join("tokens.txt"),
            piper_available,
            kws_encoder,
            kws_decoder: kws_dir.join("decoder-epoch-99-avg-1-chunk-16-left-64.int8.onnx"),
            kws_joiner: kws_dir.join("joiner-epoch-99-avg-1-chunk-16-left-64.int8.onnx"),
            kws_tokens: kws_dir.join("tokens.txt"),
            kws_keywords_file: kws_dir.join("keywords.txt"),
            kws_available,
            en_kws_encoder,
            en_kws_decoder: en_kws_dir
                .join("decoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx"),
            en_kws_joiner: en_kws_dir.join("joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx"),
            en_kws_tokens: en_kws_dir.join("tokens.txt"),
            en_kws_keywords_file: en_kws_dir.join("keywords.txt"),
            en_kws_available,
        };
        let missing: Vec<String> = models
            .required_files()
            .into_iter()
            .filter(|p| !p.exists())
            .map(|p| p.display().to_string())
            .collect();
        if !missing.is_empty() {
            bail!(
                "本地模型文件缺失（{} 个）:\n  {}\n先运行: bash scripts/download_local_models.sh",
                missing.len(),
                missing.join("\n  ")
            );
        }
        Ok(models)
    }

    fn required_files(&self) -> Vec<PathBuf> {
        let mut files = vec![
            self.sensevoice_model.clone(),
            self.sensevoice_tokens.clone(),
            self.silero_vad.clone(),
            self.kokoro_model.clone(),
            self.kokoro_voices.clone(),
            self.kokoro_tokens.clone(),
        ];
        if self.melo_available {
            files.push(self.melo_model.clone());
            files.push(self.melo_tokens.clone());
            files.push(self.melo_lexicon.clone());
        }
        if self.piper_available {
            files.push(self.piper_model.clone());
            files.push(self.piper_tokens.clone());
        }
        if self.kws_available {
            files.push(self.kws_encoder.clone());
            files.push(self.kws_decoder.clone());
            files.push(self.kws_joiner.clone());
            files.push(self.kws_tokens.clone());
            files.push(self.kws_keywords_file.clone());
        }
        if self.en_kws_available {
            files.push(self.en_kws_encoder.clone());
            files.push(self.en_kws_decoder.clone());
            files.push(self.en_kws_joiner.clone());
            files.push(self.en_kws_tokens.clone());
            files.push(self.en_kws_keywords_file.clone());
        }
        files
    }
}

fn find_kokoro_dir(models_dir: &Path) -> Result<PathBuf> {
    // float32 包优先：实测 int8 在 ARM 上 RTF≈1.0+（疑似反量化开销），
    // float 版走 MLAS fp32 内核可能更快（见 README 标定更新）。
    let float_dir = models_dir.join("kokoro-multi-lang-v1_1");
    if float_dir.join("model.onnx").is_file() {
        return Ok(float_dir);
    }
    let preferred = models_dir.join("kokoro-int8-multi-lang-v1_1");
    if preferred.is_dir() {
        return Ok(preferred);
    }
    if let Ok(entries) = std::fs::read_dir(models_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with("kokoro"))
                    .unwrap_or(false)
            {
                return Ok(p);
            }
        }
    }
    bail!(
        "在 {} 下找不到 kokoro 模型目录，先运行: bash scripts/download_local_models.sh",
        models_dir.display()
    )
}

#[derive(Debug, Clone)]
pub struct SegmentText {
    pub duration_sec: f64,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Transcription {
    pub text: String,
    pub segments: Vec<SegmentText>,
    /// 仅统计解码耗时（不含 VAD 切分逻辑本身以外的开销可忽略）。
    pub asr_elapsed: Duration,
    pub audio_duration_sec: f64,
    pub input_sample_rate: i32,
}

/// 本地离线管线：持有 ASR 与 TTS 模型实例（创建约数秒，进程内复用）。
pub struct LocalPipeline {
    models: LocalModels,
    recognizer: OfflineRecognizer,
    tts: OfflineTts,
    // 插话后仍在收尾的合成和下一轮共用同一实例。
    synth_lock: Mutex<()>,
    vad_threshold: f32,
    tts_sid: i32,
    /// 实际使用的 TTS 后端："melo" | "kokoro" | "piper"。
    tts_backend: &'static str,
    /// 合成语速（<1 变慢）：默认值由 --voice-bench 标定定版（Kokoro 1.15 / Melo 0.65），用户无需调。
    tts_speed: f32,
    pub load_elapsed: Duration,
}

/// 构造一个 Kokoro TTS 实例（主合成与并行 worker 共用同一配置）。
fn make_kokoro_tts(models: &LocalModels, num_threads: i32) -> Result<OfflineTts> {
    let config = OfflineTtsConfig {
        model: OfflineTtsModelConfig {
            kokoro: OfflineTtsKokoroModelConfig {
                model: Some(pstr(&models.kokoro_model)),
                voices: Some(pstr(&models.kokoro_voices)),
                tokens: Some(pstr(&models.kokoro_tokens)),
                data_dir: Some(pstr(&models.kokoro_data_dir)),
                dict_dir: Some(pstr(&models.kokoro_dict_dir)),
                lexicon: Some(models.kokoro_lexicon.clone()),
                length_scale: 1.0,
                ..Default::default()
            },
            num_threads,
            debug: false,
            // 默认 cpu。实验开关 D2BUDDY_TTS_PROVIDER=coreml 可在共享库构建下试 CoreML，
            // 但实测 Kokoro 的 TopK 动态形状会让 CoreML EP 崩溃（未捕获 Ort 异常），
            // 故不作为默认；静态库构建下该 EP 本就被禁用（自动回退日志）。
            provider: Some(
                std::env::var("D2BUDDY_TTS_PROVIDER")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "cpu".into())
                    .trim()
                    .to_string(),
            ),
            ..Default::default()
        },
        rule_fsts: Some(models.kokoro_rule_fsts.clone()),
        ..Default::default()
    };
    OfflineTts::create(&config).context("create Kokoro TTS session")
}

impl LocalPipeline {
    /// 默认使用 Kokoro 1.15。实时播放时在多核设备上增加 ASR 线程，
    /// 不改变音色、语速和离线转写的线程设置。
    pub fn new(
        models: LocalModels,
        vad_threshold: f32,
        tts_sid: i32,
        tts_backend_override: Option<&str>,
        tts_speed_override: Option<f32>,
        prefer_low_latency: bool,
    ) -> Result<Self> {
        let started = Instant::now();

        let mut asr_config = OfflineRecognizerConfig::default();
        asr_config.model_config.sense_voice = OfflineSenseVoiceModelConfig {
            model: Some(pstr(&models.sensevoice_model)),
            language: Some("auto".into()),
            use_itn: true,
        };
        asr_config.model_config.tokens = Some(pstr(&models.sensevoice_tokens));
        asr_config.model_config.provider = Some("cpu".into());
        // Kokoro 在多核机器上提高识别并行度。Piper 用于 CPU 竞争严重的场景，
        // 此时实测 4 个识别线程比 8 个线程的等待时间短。
        let cores = std::thread::available_parallelism().map_or(4, usize::from);
        let kokoro = matches!(tts_backend_override, None | Some("kokoro"));
        asr_config.model_config.num_threads = if prefer_low_latency && kokoro && cores >= 12 {
            8
        } else {
            4
        };
        let recognizer = OfflineRecognizer::create(&asr_config)
            .context("create SenseVoice recognizer (check model paths)")?;

        let backend_name: &'static str = match tts_backend_override {
            Some("piper") => {
                if !models.piper_available {
                    bail!("指定了 TTS 后端 piper，但模型不存在（见 scripts/download_local_models.sh）");
                }
                "piper"
            }
            Some("melo") => {
                if !models.melo_available {
                    bail!("指定了 TTS 后端 melo，但模型不存在（见 scripts/download_local_models.sh）");
                }
                "melo"
            }
            Some("kokoro") => "kokoro",
            Some(other) => bail!("未知 TTS 后端: {other}（可选 piper | melo | kokoro）"),
            None => "kokoro",
        };

        let (tts_config, effective_sid, backend_name) = if backend_name == "piper" {
            (
                OfflineTtsConfig {
                    model: OfflineTtsModelConfig {
                        vits: OfflineTtsVitsModelConfig {
                            model: Some(pstr(&models.piper_model)),
                            tokens: Some(pstr(&models.piper_tokens)),
                            length_scale: 1.0,
                            noise_scale: 0.667,
                            noise_scale_w: 0.8,
                            ..Default::default()
                        },
                        num_threads: 4,
                        debug: false,
                        provider: Some("cpu".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                0,
                "piper",
            )
        } else if backend_name == "melo" {
            (
                OfflineTtsConfig {
                    model: OfflineTtsModelConfig {
                        vits: OfflineTtsVitsModelConfig {
                            model: Some(pstr(&models.melo_model)),
                            tokens: Some(pstr(&models.melo_tokens)),
                            lexicon: Some(pstr(&models.melo_lexicon)),
                            length_scale: 1.0,
                            ..Default::default()
                        },
                        num_threads: 4,
                        debug: false,
                        provider: Some("cpu".into()),
                        ..Default::default()
                    },
                    rule_fsts: Some(models.melo_rule_fsts.clone()),
                    ..Default::default()
                },
                0,
                "melo",
            )
        } else {
            // Kokoro 配置由 make_kokoro_tts 统一构造（并行 worker 共用同一函数）。
            (OfflineTtsConfig::default(), tts_sid, "kokoro")
        };
        let tts = if backend_name == "kokoro" {
            make_kokoro_tts(&models, 8)
                .context("create Kokoro TTS (check model paths)")?
        } else {
            OfflineTts::create(&tts_config)
                .with_context(|| format!("create {backend_name} TTS (check model paths)"))?
        };

        // 标定定版默认值（--voice-bench 实测，含 2026-12-13 真人试听反馈后上调）：
        // Kokoro 1.15（1.0 时 CER 0.072/3.97字/s，1.1 时 0.103/4.27字/s，
        // 1.3 时 0.099/5.33字/s；取中间 1.15 ≈4.4字/s 的自然对话语速）；
        // Melo 最佳点 0.65（再慢反升，且多次运行间 CER 波动大）；
        // Piper 最佳点 0.8（CER 0.215，RTF 0.04）。用户无需再调 --tts-speed。
        let effective_speed = tts_speed_override.unwrap_or(match backend_name {
            "melo" => 0.65,
            "piper" => 0.8,
            _ => 1.15,
        });
        if !(0.4..=1.5).contains(&effective_speed) {
            bail!("tts speed 超出范围 [0.4, 1.5]: {effective_speed}");
        }

        Ok(Self {
            models,
            recognizer,
            tts,
            synth_lock: Mutex::new(()),
            vad_threshold,
            tts_sid: effective_sid,
            tts_backend: backend_name,
            tts_speed: effective_speed,
            load_elapsed: started.elapsed(),
        })
    }

    pub fn models(&self) -> &LocalModels {
        &self.models
    }

    pub fn tts_sample_rate(&self) -> i32 {
        self.tts.sample_rate()
    }

    pub fn tts_num_speakers(&self) -> i32 {
        self.tts.num_speakers()
    }

    pub fn tts_backend(&self) -> &'static str {
        self.tts_backend
    }

    pub fn tts_sid(&self) -> i32 {
        self.tts_sid
    }

    pub fn tts_speed(&self) -> f32 {
        self.tts_speed
    }

    /// 用 Silero VAD 把 16kHz 单声道样本切成语句段。
    pub fn vad_segments(&self, samples16k: &[f32]) -> Result<Vec<Vec<f32>>> {
        let mut segmenter = self.create_vad_segmenter(self.vad_threshold)?;
        let mut segments = Vec::new();
        for ev in segmenter.push(samples16k).into_iter().chain(segmenter.flush()) {
            if let VadEvent::Segment { samples: s, .. } = ev {
                if !s.is_empty() {
                    segments.push(s);
                }
            }
        }
        Ok(segments)
    }

    /// 创建一个持续分句器（连续聆听模式用，可指定 VAD 阈值）。
    pub fn create_vad_segmenter(&self, threshold: f32) -> Result<VadSegmenter> {
        VadSegmenter::new(&self.models.silero_vad, threshold)
    }

    /// 仅改变连续聆听的停顿阈值，离线转写保留较长的分句窗口。
    pub fn listen_segmenter(&self, threshold: f32, silence_ms: u32) -> Result<VadSegmenter> {
        VadSegmenter::with_silence(&self.models.silero_vad, threshold, silence_ms)
    }

    pub fn kws_available(&self) -> bool {
        self.models.kws_available
    }

    pub fn create_wake_word_detector(&self, wake_word: &str) -> Result<WakeWordDetector> {
        WakeWordDetector::new(&self.models, wake_word)
    }

    /// 离线检测一个 WAV 里的唤醒词命中（返回命中时间点秒与词条），供 CLI 自测。
    pub fn detect_wake_word_in_file(
        &self,
        path: &Path,
        wake_word: &str,
    ) -> Result<Vec<(f64, String)>> {
        let wave = Wave::read(&pstr(path))
            .with_context(|| format!("读取 WAV 失败: {}", path.display()))?;
        let input_rate = wave.sample_rate();
        let raw: Vec<f32> = wave.samples().to_vec();
        let samples16k = if input_rate as u32 == ASR_SAMPLE_RATE {
            raw
        } else {
            resample_mono(&raw, input_rate as u32, ASR_SAMPLE_RATE)
        };
        let mut detector = self.create_wake_word_detector(wake_word)?;
        let mut hits = Vec::new();
        let chunk = 1600usize; // 100ms
        let mut i = 0;
        while i < samples16k.len() {
            let end = (i + chunk).min(samples16k.len());
            if let Some(kw) = detector.feed(&samples16k[i..end]) {
                hits.push((i as f64 / ASR_SAMPLE_RATE as f64, kw));
            }
            i = end;
        }
        // 尾部补 0.5s 静音让识别器flush出边界命中（与官方示例一致）。
        if let Some(kw) = detector.feed(&vec![0.0f32; 8000]) {
            hits.push((samples16k.len() as f64 / ASR_SAMPLE_RATE as f64, kw));
        }
        Ok(hits)
    }

    /// 转写一段完整的 16kHz 语句。
    pub fn transcribe_segment(&self, samples16k: &[f32]) -> Result<String> {
        if samples16k.is_empty() {
            return Ok(String::new());
        }
        let stream = self.recognizer.create_stream();
        stream.accept_waveform(ASR_SAMPLE_RATE as i32, samples16k);
        self.recognizer.decode(&stream);
        Ok(stream
            .get_result()
            .map(|r| correct_dota_terms(r.text.trim()))
            .unwrap_or_default())
    }

    /// 读 WAV -> 重采样到 16k -> VAD 分句 -> 逐句转写拼接。
    pub fn transcribe_file(&self, path: &Path) -> Result<Transcription> {
        let wave = Wave::read(&pstr(path))
            .with_context(|| format!("读取 WAV 失败: {}", path.display()))?;
        let input_rate = wave.sample_rate();
        let raw: Vec<f32> = wave.samples().to_vec();
        let duration_sec = raw.len() as f64 / input_rate.max(1) as f64;
        let samples16k = if input_rate as u32 == ASR_SAMPLE_RATE {
            raw
        } else {
            resample_mono(&raw, input_rate as u32, ASR_SAMPLE_RATE)
        };
        let segments = self.vad_segments(&samples16k)?;
        let started = Instant::now();
        let mut seg_texts = Vec::new();
        let mut joined = String::new();
        for seg in &segments {
            let text = self.transcribe_segment(seg)?;
            if !text.is_empty() {
                if !joined.is_empty() {
                    joined.push(' ');
                }
                joined.push_str(&text);
            }
            seg_texts.push(SegmentText {
                duration_sec: seg.len() as f64 / ASR_SAMPLE_RATE as f64,
                text,
            });
        }
        Ok(Transcription {
            text: joined,
            segments: seg_texts,
            asr_elapsed: started.elapsed(),
            audio_duration_sec: duration_sec,
            input_sample_rate: input_rate,
        })
    }

    /// 对内存中的 16kHz 样本做同样的分句+转写（麦克风录音路径复用）。
    pub fn transcribe_samples(&self, samples16k: &[f32]) -> Result<Transcription> {
        let started = Instant::now();
        let segments = self.vad_segments(samples16k)?;
        let mut seg_texts = Vec::new();
        let mut joined = String::new();
        for seg in &segments {
            let text = self.transcribe_segment(seg)?;
            if !text.is_empty() {
                if !joined.is_empty() {
                    joined.push(' ');
                }
                joined.push_str(&text);
            }
            seg_texts.push(SegmentText {
                duration_sec: seg.len() as f64 / ASR_SAMPLE_RATE as f64,
                text,
            });
        }
        Ok(Transcription {
            text: joined,
            segments: seg_texts,
            asr_elapsed: started.elapsed(),
            audio_duration_sec: samples16k.len() as f64 / ASR_SAMPLE_RATE as f64,
            input_sample_rate: ASR_SAMPLE_RATE as i32,
        })
    }

    /// 合成一句话，返回 (f32 样本, 采样率)。语速用管道配置的 `tts_speed`。
    pub fn synthesize(&self, text: &str) -> Result<(Vec<f32>, i32)> {
        self.synthesize_with_speed(text, self.tts_speed)
    }

    /// 按指定语速合成（<1 变慢）。语速标定 bench 用它扫描不同速度的听辨率。
    pub fn synthesize_with_speed(&self, text: &str, speed: f32) -> Result<(Vec<f32>, i32)> {
        let _guard = self.synth_lock.lock().map_err(|_| anyhow::anyhow!("TTS 合成线程异常退出"))?;
        if self.tts_backend == "piper" {
            // sherpa v2 的 Piper VITS 无内置前端：文本先经 espeak-ng 转音素序列，
            // 以 phoneme_codepoints 注入，原文传空（与官方 piper-phonemize 示例一致）。
            let codepoints = phonemize_espeak(text)?;
            let gen = GenerationConfig {
                sid: self.tts_sid,
                speed,
                phoneme_codepoints: Some(vec![codepoints]),
                ..Default::default()
            };
            let audio = self
                .tts
                .generate_with_config("", &gen, Some(|_samples: &[f32], _progress: f32| true))
                .with_context(|| format!("Piper TTS 合成失败: {text}"))?;
            let mut samples = audio.samples().to_vec();
            normalize_peak(&mut samples, 0.85);
            return Ok((samples, audio.sample_rate()));
        }
        let gen = GenerationConfig { sid: self.tts_sid, speed, ..Default::default() };
        // Kokoro/Melo 前端词典里没有破折号等装饰标点（会刷 OOV 警告并丢字），
        // 合成前统一换成逗号。
        let clean = text.replace("——", "，").replace("—", "，").replace("…", "，");
        let audio = self
            .tts
            .generate_with_config(&clean, &gen, Some(|_samples: &[f32], _progress: f32| true))
            .with_context(|| format!("TTS 合成失败: {text}"))?;
        let mut samples = audio.samples().to_vec();
        normalize_peak(&mut samples, 0.85);
        Ok((samples, audio.sample_rate()))
    }

    /// 双 worker 并行合成多小句（仅 Kokoro 后端）：每个 worker 在自己线程里
    /// 独立加载一份 Kokoro 实例，轮流领小句合成。Kokoro 单实例 RTF≈1.0
    /// 边合边播必断流；双 worker 有效 RTF≈0.5，播放队列能保持领先。
    /// 返回结果与输入 texts 同序。
    pub fn synthesize_clauses_parallel(
        &self,
        texts: &[String],
        speed: f32,
    ) -> Result<Vec<(Vec<f32>, i32)>> {
        if self.tts_backend != "kokoro" {
            bail!("synthesize_clauses_parallel 仅支持 kokoro 后端（当前 {}）", self.tts_backend);
        }
        if texts.len() <= 1 {
            return texts
                .iter()
                .map(|t| self.synthesize_with_speed(t, speed))
                .collect();
        }
        let workers = 2.min(texts.len());
        let models: &LocalModels = &self.models;
        let sid = self.tts_sid;
        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let mut results: Vec<Option<(Vec<f32>, i32)>> = (0..texts.len()).map(|_| None).collect();
        std::thread::scope(|scope| -> Result<()> {
            let mut handles = Vec::new();
            for _w in 0..workers {
                let texts_ref: &[String] = texts;
                let next_idx = &next_idx;
                handles.push(scope.spawn(move || -> Result<Vec<(usize, Vec<f32>, i32)>> {
                    let worker_started = Instant::now();
                    // 每 worker 2 线程（单会话 8 线程收益已饱和，双会话再叠线程只争用）。
                    let tts = make_kokoro_tts(models, 2)?;
                    let mut out = Vec::new();
                    loop {
                        // 动态领活：谁先空谁取下一句，避免长句拖尾在慢 worker 上。
                        let idx = next_idx.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if idx >= texts_ref.len() {
                            break;
                        }
                        let gen = GenerationConfig { sid, speed, ..Default::default() };
                        let audio = tts
                            .generate_with_config(
                                &texts_ref[idx],
                                &gen,
                                Some(|_samples: &[f32], _progress: f32| true),
                            )
                            .with_context(|| format!("TTS 合成失败: {}", texts_ref[idx]))?;
                        out.push((idx, audio.samples().to_vec(), audio.sample_rate()));
                    }
                    eprintln!("[tts-worker] done in {:?} ({} clauses)", worker_started.elapsed(), out.len());
                    Ok(out)
                }));
            }
            for h in handles {
                for (idx, samples, rate) in
                    h.join().map_err(|_| anyhow::anyhow!("kokoro worker thread panicked"))??
                {
                    results[idx] = Some((samples, rate));
                }
            }
            Ok(())
        })?;
        results
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .context("parallel synth missing result")
    }

    pub fn save_wav(samples: &[f32], sample_rate: i32, path: &Path) -> Result<()> {
        if sherpa_onnx::write(&pstr(path), samples, sample_rate) {
            Ok(())
        } else {
            bail!("写出 WAV 失败: {}", path.display())
        }
    }
}

/// 用系统 `espeak-ng` 把中文文本转成 Piper 音素代码点序列（voice=cmn，
/// 与 zh_CN huayan 模型包 onnx.json 里声明的 espeak voice 一致）。
/// 变换规则（对齐 piper-phonemize 库的输出，实测确定）：
/// - 必须用 `--ipa=3`（默认 --ipa 级别部分音素/声调标注不同）；
/// - 用参数传文本而非 stdin 无换行喂入：stdin 无结尾换行时 espeak 会在
///   末尾多输出一段语言标记音素，直接污染合成尾部；
/// - 去掉零宽连接符 U+200D（--ipa=3 在辅音簇间插入，tokens 表里没有）；
/// - 去掉换行（espeak 在逗号处断行，官方音素序列那里不插空格）；
/// 其余字符（含重音符号、声调数字、点号、空格）原样保留，
/// 由 sherpa 按 tokens.txt 映射为模型音素 id。
pub fn phonemize_espeak(text: &str) -> Result<Vec<i32>> {
    use std::process::{Command, Stdio};
    let output = Command::new("espeak-ng")
        .args(["-v", "cmn", "--ipa=3", "-q"])
        .arg(text)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| {
            anyhow::anyhow!(
                "启动 espeak-ng 失败（Piper 后端运行时需要 espeak-ng；macOS: brew install espeak-ng）: {e}"
            )
        })?;
    if !output.status.success() {
        bail!(
            "espeak-ng 失败: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let phonemes = String::from_utf8_lossy(&output.stdout);
    Ok(phonemes
        .chars()
        .filter(|c| *c != '\u{200d}' && *c != '\n' && *c != '\r')
        .map(|c| c as i32)
        .collect())
}

/// 把单声道帧填进交织声道布局的输出缓冲：每帧样本复制到全部声道，
/// 不足部分填 0。实测踩坑：逐槽位顺序填会把单声道信号拆成
/// 两路半速错位声道（立体声设备上听起来糊成一团、音调也错）。
pub fn fill_channels<T: Copy>(out: &mut [T], channels: usize, mono: &[f32], conv: fn(f32) -> T) {
    let channels = channels.max(1);
    let frames = out.len() / channels;
    for i in 0..frames {
        let s = conv(if i < mono.len() { mono[i] } else { 0.0 });
        for j in 0..channels {
            out[i * channels + j] = s;
        }
    }
    for slot in out.iter_mut().skip(frames * channels) {
        *slot = conv(0.0);
    }
}

/// 峰值归一化到 target（增益封顶 4 倍/约 12dB）：Kokoro 原始峰值仅 0.35，
/// 在笔记本扬声器上偏小声、听不清；适度提音量不改变音色本身。
pub fn normalize_peak(samples: &mut [f32], target: f32) {
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 0.001 && peak < target {
        let gain = (target / peak).min(4.0);
        for s in samples.iter_mut() {
            *s *= gain;
        }
    }
}

/// Dota 术语 ASR 纠错：SenseVoice 对“假腿/分身斧/狂战”等词的常见同音误识别。
/// 只做词表替换（域内高频词优先），ASR 原文其余部分不动。
pub fn correct_dota_terms(text: &str) -> String {
    const REPLACEMENTS: [(&str, &str); 11] = [
        ("黑黄杖", "黑皇杖"),
        ("甲推", "假腿"),
        ("夹腿", "假腿"),
        ("加腿", "假腿"),
        ("分身府", "分身斧"),
        ("分身辅", "分身斧"),
        ("分身付", "分身斧"),
        ("狂站", "狂战"),
        ("狂炸", "狂战"),
        ("迪法师", "敌法师"),
        ("敌法是", "敌法师"),
    ];
    let mut out = text.to_string();
    // 仅在询问金币数量的语境纠正“只报数字”，不修改正常举报用语。
    if text.contains("多少金币") {
        out = out.replace("举报数字", "只报数字");
    }
    // 莱恩人机局的实测误听。保留“逃出魔掌”等正常用语。
    if text.trim_matches([' ', '，', '。', '？', '?']) == "魔掌" {
        out = out.replace("魔掌", "魔杖");
    } else {
        for phrase in ["魔掌多少钱", "魔掌多少金", "魔掌价格", "买魔掌", "先出魔掌"]
        {
            if out.contains(phrase) {
                out = out.replace(phrase, &phrase.replace("魔掌", "魔杖"));
            }
        }
    }
    if text.contains("做事业")
        && ["辅助", "插眼", "排眼", "几号位"]
            .iter()
            .any(|w| text.contains(w))
    {
        out = out.replace("做事业", "做视野");
    }
    for (from, to) in REPLACEMENTS {
        out = out.replace(from, to);
    }
    out
}

/// 线性插值重采样（单声道）。POC 级实现：48k->16k 直接抽取式插值，
/// 有一定混叠，但对 ASR 识别中文足够；正式版应换带抗混叠滤波的重采样器。
pub fn resample_mono(samples: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if samples.is_empty() || from_rate == to_rate || from_rate == 0 || to_rate == 0 {
        return samples.to_vec();
    }
    let ratio = from_rate as f64 / to_rate as f64;
    let out_len = ((samples.len() as f64 / ratio).round() as usize).max(1);
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let lo = pos.floor() as usize;
        let hi = (lo + 1).min(samples.len() - 1);
        let frac = (pos - lo as f64) as f32;
        out.push(samples[lo] * (1.0 - frac) + samples[hi] * frac);
    }
    out
}

const SENTENCE_END: [char; 8] = ['。', '！', '？', '；', '.', '!', '?', ';'];
const CLAUSE_END: [char; 4] = ['，', '、', ',', ':'];
/// 小句最长非空白字符数：超过就强制切分（除非紧接着就是标点），
/// 避免首句太长导致 Kokoro 首音延迟过高（实测 15 字首句合成约 4 秒）。
const MAX_CLAUSE_CHARS: usize = 12;

/// 从流式文本缓冲中取走第一句/小句（含标点）。
/// 句末标点必定切分；逗号类标点在前文非空白字符达到 4 个时也切分；
/// 无标点长句在 MAX_CLAUSE_CHARS 附近切分，保留完整的数字和英文单词，
/// 让 TTS 能按短语逐段合成、尽早开始播报。
pub fn take_sentence(buffer: &mut String) -> Option<String> {
    let mut prefix_non_ws = 0usize;
    for (idx, ch) in buffer.char_indices() {
        // 文本流可能刚好停在 “55.”。等下一片确认是小数点还是句号，
        // 达到小句长度上限时也保留完整数字和紧随其后的百分号。
        let next = buffer[idx + ch.len_utf8()..].chars().next();
        let decimal = ch == '.'
            && buffer.as_bytes()[..idx].last().is_some_and(u8::is_ascii_digit)
            && next.is_none_or(|c| c.is_ascii_digit());
        let number = ch.is_ascii_digit()
            && next.is_none_or(|c| c.is_ascii_digit() || matches!(c, '.' | '%' | '％'));
        if decimal || number {
            prefix_non_ws += 1;
            continue;
        }
        let is_end = SENTENCE_END.contains(&ch);
        let is_clause = CLAUSE_END.contains(&ch) && prefix_non_ws >= 4;
        let at_max = !ch.is_whitespace() && prefix_non_ws + 1 >= MAX_CLAUSE_CHARS;
        if is_end || is_clause || at_max {
            if at_max && !is_end && !is_clause {
                // 英文技能名和内部装备名可能跨多个 token。等词尾再切分。
                let word_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
                if word_char(ch) && next.is_none_or(word_char) {
                    prefix_non_ws += 1;
                    continue;
                }
                // 再往后 4 个非空白字符内若有标点，交给标点切分，不在这里硬切。
                let ahead_has_delim = buffer[idx + ch.len_utf8()..]
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .take(4)
                    .any(|c| SENTENCE_END.contains(&c) || CLAUSE_END.contains(&c));
                if ahead_has_delim {
                    prefix_non_ws += 1;
                    continue;
                }
            }
            let end = idx + ch.len_utf8();
            let sentence: String = buffer.drain(..end).collect();
            if sentence.trim().is_empty() {
                // 连续标点：把标点并入上下文继续攒，递归尝试下一句。
                return take_sentence(buffer);
            }
            return Some(sentence);
        }
        if !ch.is_whitespace() {
            prefix_non_ws += 1;
        }
    }
    None
}

// ---------------------------------------------------------------------------
// cpal 音频 I/O（录音为同步阻塞的定长片段，播放为同步阻塞播放整段样本）
// ---------------------------------------------------------------------------

/// 流式重采样器：跨回调块保持插值相位，避免逐块独立重采样引入周期性失真。
pub struct ChunkResampler {
    ratio: f64,
    buffer: Vec<f32>,
    pos: f64,
}

impl ChunkResampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        Self {
            ratio: if to_rate == 0 { 1.0 } else { from_rate as f64 / to_rate as f64 },
            buffer: Vec::new(),
            pos: 0.0,
        }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        self.buffer.extend_from_slice(input);
        let mut out = Vec::new();
        while self.pos + 1.0 < self.buffer.len() as f64 {
            let lo = self.pos.floor() as usize;
            let frac = (self.pos - lo as f64) as f32;
            out.push(self.buffer[lo] * (1.0 - frac) + self.buffer[lo + 1] * frac);
            self.pos += self.ratio;
        }
        // pos 可能 overshoot 出缓冲尾部（最后一个插值点跨界），drain 钳制到实际长度，
        // 剩余 pos 即新块内的相位偏移。
        let drop_n = (self.pos.floor() as usize).min(self.buffer.len());
        if drop_n > 0 {
            self.buffer.drain(..drop_n);
            self.pos -= drop_n as f64;
        }
        out
    }
}

/// 常驻麦克风流：独立线程持有 cpal 输入流，持续把 16kHz 单声道块送入通道。
/// `stop()`（或 Drop）会停流并汇合线程，此时接收端通道断开。
pub struct MicStream {
    rx: Option<std_mpsc::Receiver<Vec<f32>>>,
    stop_tx: Option<std_mpsc::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl MicStream {
    pub fn take_receiver(&mut self) -> std_mpsc::Receiver<Vec<f32>> {
        self.rx.take().expect("mic receiver already taken")
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

impl Drop for MicStream {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 按真实时间回放测试音频，沿用连续聆听的唤醒、分句和打断逻辑。
/// 不打开输入设备。末尾追加短静音以便 VAD 输出最后一句。
pub fn spawn_wav_stream(path: &Path) -> Result<MicStream> {
    let wave = Wave::read(&pstr(path))
        .with_context(|| format!("读取 WAV 失败: {}", path.display()))?;
    if wave.sample_rate() <= 0 || wave.samples().is_empty() {
        bail!("无效或空的 WAV: {}", path.display());
    }
    let mut samples = resample_mono(wave.samples(), wave.sample_rate() as u32, ASR_SAMPLE_RATE);
    samples.resize(samples.len() + ASR_SAMPLE_RATE as usize, 0.0);
    let (tx, rx) = std_mpsc::channel();
    let (stop_tx, stop_rx) = std_mpsc::channel();
    let join = std::thread::spawn(move || {
        let mut deadline = Instant::now();
        for block in samples.chunks(ASR_SAMPLE_RATE as usize / 100) {
            if tx.send(block.to_vec()).is_err() {
                break;
            }
            deadline += Duration::from_millis(10);
            let wait = deadline.saturating_duration_since(Instant::now());
            if !matches!(stop_rx.recv_timeout(wait), Err(std_mpsc::RecvTimeoutError::Timeout)) {
                break;
            }
        }
    });
    Ok(MicStream { rx: Some(rx), stop_tx: Some(stop_tx), join: Some(join) })
}

pub fn spawn_mic_stream() -> Result<MicStream> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    let (tx, rx) = std_mpsc::channel::<Vec<f32>>();
    let (ready_tx, ready_rx) = std_mpsc::sync_channel::<std::result::Result<(), String>>(1);
    let (stop_tx, stop_rx) = std_mpsc::channel::<()>();
    let join = std::thread::spawn(move || {
        let host = cpal::default_host();
        let device = match host.default_input_device() {
            Some(d) => d,
            None => {
                let _ = ready_tx.send(Err("没有可用的麦克风输入设备（检查系统麦克风权限）".into()));
                return;
            }
        };
        let supported = match device.default_input_config() {
            Ok(c) => c,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("读取麦克风默认输入配置失败: {e}")));
                return;
            }
        };
        let format = supported.sample_format();
        let config = supported.config();
        let channels = config.channels.max(1) as usize;
        let device_rate = config.sample_rate.0;
        let err_fn = |e: cpal::StreamError| eprintln!("[mic] stream error: {e}");

        macro_rules! build_recorder {
            ($ty:ty, $conv:expr) => {{
                let conv: fn($ty) -> f32 = $conv;
                let tx = tx.clone();
                let mut resampler = ChunkResampler::new(device_rate, ASR_SAMPLE_RATE);
                device.build_input_stream(
                    &config,
                    move |data: &[$ty], _info: &cpal::InputCallbackInfo| {
                        let mut mono = Vec::with_capacity(data.len() / channels + 1);
                        for frame in data.chunks_exact(channels) {
                            mono.push(
                                frame.iter().map(|s| conv(*s)).sum::<f32>() / channels as f32,
                            );
                        }
                        let chunk = resampler.process(&mono);
                        if !chunk.is_empty() {
                            let _ = tx.send(chunk);
                        }
                    },
                    err_fn,
                    None,
                )
            }};
        }

        let stream = match format {
            cpal::SampleFormat::F32 => build_recorder!(f32, |x: f32| x),
            cpal::SampleFormat::I16 => build_recorder!(i16, |x: i16| x as f32 / 32768.0),
            cpal::SampleFormat::U16 => {
                build_recorder!(u16, |x: u16| (x as f32 - 32768.0) / 32768.0)
            }
            other => {
                let _ = ready_tx.send(Err(format!("不支持的麦克风采样格式: {other:?}")));
                return;
            }
        };
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("构建麦克风输入流失败: {e}")));
                return;
            }
        };
        if let Err(e) = stream.play() {
            let _ = ready_tx.send(Err(format!("启动麦克风失败（检查麦克风权限）: {e}")));
            return;
        }
        let _ = ready_tx.send(Ok(()));
        // 流在线程内常驻，直到 stop 或通道断开。
        loop {
            match stop_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(()) | Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        drop(stream);
    });

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(MicStream {
            rx: Some(rx),
            stop_tx: Some(stop_tx),
            join: Some(join),
        }),
        Ok(Err(e)) => {
            let _ = join.join();
            bail!("{e}")
        }
        Err(_) => bail!("麦克风启动超时（检查系统麦克风权限）"),
    }
}

/// 同步录音指定秒数，返回 16kHz 单声道样本（定长片段模式，内部复用常驻流）。
pub fn record_clip(seconds: u64) -> Result<Vec<f32>> {
    let mut mic = spawn_mic_stream()?;
    let rx = mic.take_receiver();
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut out: Vec<f32> = Vec::new();
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(remaining) {
            Ok(chunk) => out.extend_from_slice(&chunk),
            Err(_) => break,
        }
    }
    mic.stop();
    Ok(out)
}

/// 滚动样本历史：按绝对样本序号保留最近一段已喂入 VAD 的音频，
/// 供语句段前后补留白（VAD 段边界常切掉首尾弱音节，导致 ASR 丢字）。
struct SampleHistory {
    /// data[0] 对应的绝对样本序号。
    start: u64,
    data: VecDeque<f32>,
    capacity: usize,
}

impl SampleHistory {
    fn new(capacity: usize) -> Self {
        Self { start: 0, data: VecDeque::new(), capacity }
    }

    fn push(&mut self, samples: &[f32]) {
        self.data.extend(samples.iter().copied());
        while self.data.len() > self.capacity {
            self.data.pop_front();
            self.start += 1;
        }
    }

    fn extract(&self, from: u64, to: u64) -> Vec<f32> {
        let end = self.start + self.data.len() as u64;
        if to <= self.start || from >= end {
            return Vec::new();
        }
        let s = from.max(self.start);
        let e = to.min(end);
        let skip = (s - self.start) as usize;
        let take = (e - s) as usize;
        self.data.iter().skip(skip).take(take).copied().collect()
    }
}

/// 持续 VAD 分句器：喂入 16kHz 样本块，产出“开口”事件与完整语句段。
/// - 开口事件要求 `detected()` 连续 3 窗（约 96ms）为真才触发，防咔哒声误报，
///   供连续聆听里播放中打断（barge-in）使用；
/// - 语句段前后补留白（前 300ms / 后 150ms，来自滚动历史），避免切掉首尾字。
pub struct VadSegmenter {
    vad: VoiceActivityDetector,
    buffer: Vec<f32>,
    history: SampleHistory,
    onset_windows: usize,
    onset_emitted: bool,
}

#[derive(Debug)]
pub enum VadEvent {
    SpeechStarted,
    Segment {
        samples: Vec<f32>,
        /// 根据输入样本时间线估计话音末尾，不包括等待静音和 ASR 补白。
        speech_end: Instant,
    },
    /// 唤醒词命中（由 KWS 检测器在泵送线程产生，携带命中的词条文本）。
    KeywordSpotted(String),
}

// 首尾计时跳过数字静音和极低电平的合成音频头尾，约 -50 dBFS。
const SIGNAL_FLOOR: f32 = 0.003;

fn samples_duration(n: u64, rate: u32) -> Duration {
    Duration::from_secs_f64(n as f64 / rate.max(1) as f64)
}

const SEG_PRE_PAD: u64 = 4800; // 300ms @16k
const SEG_POST_PAD: u64 = 2400; // 150ms @16k

impl VadSegmenter {
    pub fn new(silero_model: &Path, threshold: f32) -> Result<Self> {
        Self::with_silence(silero_model, threshold, 900)
    }

    fn with_silence(silero_model: &Path, threshold: f32, silence_ms: u32) -> Result<Self> {
        let mut silero = SileroVadModelConfig::default();
        silero.model = Some(pstr(silero_model));
        silero.threshold = threshold;
        silero.min_silence_duration = silence_ms as f32 / 1000.0;
        silero.min_speech_duration = 0.25;
        silero.max_speech_duration = 30.0;
        let config = VadModelConfig {
            silero_vad: silero,
            ten_vad: Default::default(),
            sample_rate: ASR_SAMPLE_RATE as i32,
            num_threads: 1,
            provider: Some("cpu".into()),
            debug: false,
        };
        let vad = VoiceActivityDetector::create(&config, VAD_BUFFER_SEC)
            .context("create Silero VAD (segmenter)")?;
        // 保留约 32 秒历史：覆盖最长 30 秒语句段 + 前后留白。
        let history = SampleHistory::new(32 * ASR_SAMPLE_RATE as usize);
        Ok(Self { vad, buffer: Vec::new(), history, onset_windows: 0, onset_emitted: false })
    }

    fn drain_segments(&self, events: &mut Vec<VadEvent>) {
        while let Some(seg) = self.vad.front() {
            let start = seg.start().max(0) as u64;
            let n = seg.n().max(0) as u64;
            let raw = seg.samples().to_vec();
            self.vad.pop();
            if raw.is_empty() {
                continue;
            }
            let padded = self.history.extract(
                start.saturating_sub(SEG_PRE_PAD),
                start + n + SEG_POST_PAD,
            );
            let last = raw.iter().rposition(|s| s.abs() >= SIGNAL_FLOOR)
                .map_or(n, |i| i as u64 + 1);
            let received = self.history.start + self.history.data.len() as u64 + self.buffer.len() as u64;
            let lag = samples_duration(received.saturating_sub(start + last), ASR_SAMPLE_RATE);
            let now = Instant::now();
            events.push(VadEvent::Segment {
                speech_end: now.checked_sub(lag).unwrap_or(now),
                samples: if padded.len() > raw.len() { padded } else { raw },
            });
        }
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<VadEvent> {
        self.buffer.extend_from_slice(samples);
        let mut events = Vec::new();
        while self.buffer.len() >= VAD_WINDOW {
            let chunk: Vec<f32> = self.buffer.drain(..VAD_WINDOW).collect();
            self.history.push(&chunk);
            self.vad.accept_waveform(&chunk);
            if self.vad.detected() {
                self.onset_windows += 1;
                if self.onset_windows >= 3 && !self.onset_emitted {
                    events.push(VadEvent::SpeechStarted);
                    self.onset_emitted = true;
                }
            } else {
                self.onset_windows = 0;
                self.onset_emitted = false;
            }
            self.drain_segments(&mut events);
        }
        events
    }

    pub fn flush(&mut self) -> Vec<VadEvent> {
        self.vad.flush();
        let mut events = Vec::new();
        self.drain_segments(&mut events);
        self.onset_windows = 0;
        self.onset_emitted = false;
        events
    }
}

/// 把唤醒短语编码成 sherpa KWS 的 keywords 行（`token token ... @短语`）。
/// 顺序：包内 keywords.txt 已有词条直接复用；硬编码拼音表覆盖常用字；
/// 英文字母逐字成 token。其余字符报错并列出支持范围。
pub fn encode_wake_word(
    phrase: &str,
    tokens: &std::collections::HashMap<String, i32>,
    pack_keywords: &str,
) -> Result<String> {
    let phrase = phrase.trim();
    if phrase.is_empty() {
        bail!("唤醒词不能为空");
    }
    if let Some(line) = pack_keywords
        .lines()
        .map(|l| l.trim())
        .find(|l| l.ends_with(&format!("@{phrase}")))
    {
        return Ok(line.to_string());
    }
    // 拼音建模单元（声母+带调韵母），按字给 token 序列。
    let pinyin: std::collections::HashMap<char, &[&str]> = [
        ('小', &["x", "iǎo"][..]),
        ('布', &["b", "ù"][..]),
        ('丁', &["d", "īng"][..]),
        ('宝', &["b", "ǎo"][..]),
        ('贝', &["b", "èi"][..]),
        ('队', &["d", "uèi"][..]),
        ('友', &["y", "ǒu"][..]),
    ]
    .into_iter()
    .collect();
    let mut seq: Vec<&str> = Vec::new();
    for ch in phrase.chars() {
        if ch.is_whitespace() {
            continue;
        } else if let Some(tokens_for_char) = pinyin.get(&ch) {
            seq.extend(tokens_for_char.iter().copied());
        } else if ch.is_ascii_alphabetic() {
            // 英文字母逐字成 token（借用标签先泄漏成 &'static str 由调用方保证生命周期：
            // 这里用 Box::leak 生成静态字符串，唤醒词配置为进程内常驻对象，可接受）。
            let lowered = ch.to_ascii_lowercase().to_string();
            seq.push(Box::leak(lowered.into_boxed_str()));
        } else {
            bail!(
                "唤醒词包含不支持的字 '{ch}'（拼音表仅覆盖 小布丁宝贝队友 等字 + 英文字母；包内现成词条见 models 的 keywords.txt）"
            );
        }
    }
    for tok in &seq {
        if !tokens.contains_key(*tok) {
            bail!("唤醒词 token '{tok}' 不在 KWS tokens 表中");
        }
    }
    Ok(format!("{} @{phrase}", seq.join(" ")))
}

/// 英文唤醒词编码（Gigaspeech BPE 词表）：大写后按词贪心最长匹配 token，
/// 每词首 token 带 ▁ 前缀（与包内 keywords.txt 的 `▁HE Y ▁B U DD Y` 形式一致）。
pub fn encode_english_wake_word(
    phrase: &str,
    tokens: &std::collections::HashMap<String, i32>,
) -> Result<String> {
    let phrase = phrase.trim();
    if phrase.is_empty() {
        bail!("唤醒词不能为空");
    }
    let mut seq: Vec<String> = Vec::new();
    for word in phrase.split_whitespace() {
        let upper = word
            .trim_matches(|c: char| !c.is_ascii_alphabetic() && c != '\'')
            .to_ascii_uppercase();
        if upper.is_empty() {
            continue;
        }
        let chars: Vec<char> = upper.chars().collect();
        let mut pos = 0usize;
        let mut first = true;
        while pos < chars.len() {
            let remaining = &chars[pos..];
            let mut found: Option<String> = None;
            for len in (1..=remaining.len()).rev() {
                let piece: String = remaining[..len].iter().collect();
                let cand = if first { format!("▁{piece}") } else { piece };
                if tokens.contains_key(&cand) {
                    found = Some(cand);
                    pos += len;
                    break;
                }
            }
            let tok = found.with_context(|| {
                format!("英文唤醒词在 BPE 词表中找不到 token（词 '{word}' 第 {pos} 字符起）")
            })?;
            seq.push(tok);
            first = false;
        }
    }
    if seq.is_empty() {
        bail!("唤醒词不能为空");
    }
    Ok(seq.join(" "))
}

fn load_token_map(path: &Path) -> Result<std::collections::HashMap<String, i32>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("读取 KWS tokens 失败: {}", path.display()))?;
    let mut map = std::collections::HashMap::new();
    for line in text.lines() {
        let mut parts = line.rsplitn(2, char::is_whitespace);
        let (Some(id_str), Some(tok)) = (parts.next(), parts.next()) else {
            continue;
        };
        if let Ok(id) = id_str.trim().parse::<i32>() {
            map.insert(tok.trim().to_string(), id);
        }
    }
    Ok(map)
}

/// 唤醒词检测器（sherpa Zipformer KWS 流式识别，只监听 tokens 序列）。
/// `feed` 返回 Some(词条) 表示命中（内部已 reset 流，可继续喂入）。
pub struct WakeWordDetector {
    spotter: KeywordSpotter,
    stream: OnlineStream,
}

impl WakeWordDetector {
    pub fn new(models: &LocalModels, wake_word: &str) -> Result<Self> {
        let phrase = wake_word.trim();
        let has_cjk = phrase.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        let has_ascii_alpha = phrase.chars().any(|c| c.is_ascii_alphabetic());
        // 按唤醒词语言选模型包：纯英文 -> Gigaspeech 英文包；含汉字 -> 中文拼音包。
        let (encoder, decoder, joiner, tokens_path, keywords_path, line) =
            if has_ascii_alpha && !has_cjk {
                if !models.en_kws_available {
                    bail!(
                        "英文 KWS 模型不存在（见 scripts/download_local_models.sh 下载 sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01）"
                    );
                }
                let tokens = load_token_map(&models.en_kws_tokens)?;
                let line = encode_english_wake_word(phrase, &tokens)?;
                (
                    &models.en_kws_encoder,
                    &models.en_kws_decoder,
                    &models.en_kws_joiner,
                    &models.en_kws_tokens,
                    &models.en_kws_keywords_file,
                    line,
                )
            } else {
                if !models.kws_available {
                    bail!(
                        "中文 KWS 模型不存在（见 scripts/download_local_models.sh 下载 sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01）"
                    );
                }
                let tokens = load_token_map(&models.kws_tokens)?;
                let pack_keywords =
                    std::fs::read_to_string(&models.kws_keywords_file).unwrap_or_default();
                let line = encode_wake_word(phrase, &tokens, &pack_keywords)?;
                (
                    &models.kws_encoder,
                    &models.kws_decoder,
                    &models.kws_joiner,
                    &models.kws_tokens,
                    &models.kws_keywords_file,
                    line,
                )
            };
        let mut config = KeywordSpotterConfig::default();
        config.model_config.transducer.encoder = Some(pstr(encoder));
        config.model_config.transducer.decoder = Some(pstr(decoder));
        config.model_config.transducer.joiner = Some(pstr(joiner));
        config.model_config.tokens = Some(pstr(tokens_path));
        config.model_config.provider = Some("cpu".into());
        config.model_config.num_threads = 2;
        config.keywords_file = Some(pstr(keywords_path));
        let spotter = KeywordSpotter::create(&config).context("create KeywordSpotter")?;
        // create_stream_with_keywords 的语义是用该列表替换预置列表，正合我们只需要一个唤醒词。
        let stream = spotter.create_stream_with_keywords(&line);
        Ok(Self { spotter, stream })
    }

    /// 喂入一块 16kHz 音频，命中时返回命中的词条文本。
    pub fn feed(&mut self, samples16k: &[f32]) -> Option<String> {
        self.stream.accept_waveform(16000, samples16k);
        while self.spotter.is_ready(&self.stream) {
            self.spotter.decode(&self.stream);
            if let Some(result) = self.spotter.get_result(&self.stream) {
                if !result.keyword.is_empty() {
                    let keyword = result.keyword.clone();
                    self.spotter.reset(&self.stream);
                    return Some(keyword);
                }
            }
        }
        None
    }
}

/// 同步播放一段单声道样本（自动重采样到输出设备采样率），播完返回。
pub fn play_blocking(samples: &[f32], sample_rate: u32) -> Result<()> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    if samples.is_empty() {
        return Ok(());
    }
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("没有可用的音频输出设备")?;
    let supported = device
        .default_output_config()
        .context("读取默认输出配置失败")?;
    let format = supported.sample_format();
    let config = supported.config();
    let device_rate = config.sample_rate.0;
    let resampled = resample_mono(samples, sample_rate, device_rate);
    let samples_arc = Arc::new(resampled);
    let err_fn = |e: cpal::StreamError| eprintln!("[audio] output stream error: {e}");

    let channels = config.channels.max(1) as usize;
    macro_rules! build_player {
        ($ty:ty, $conv:expr) => {{
            let conv: fn(f32) -> $ty = $conv;
            let src = Arc::clone(&samples_arc);
            let pos = Arc::new(Mutex::new(0usize));
            device.build_output_stream(
                &config,
                move |out: &mut [$ty], _info: &cpal::OutputCallbackInfo| {
                    // out 是交织声道布局：按帧复制单声道样本到每个声道，
                    // 不能逐槽位顺序填（会把信号拆成两路半速错位声道）。
                    let mut p = pos.lock().unwrap();
                    let mut mono = vec![0.0f32; out.len() / channels];
                    for slot in mono.iter_mut() {
                        if *p < src.len() {
                            *slot = src[*p];
                            *p += 1;
                        }
                    }
                    drop(p);
                    fill_channels(out, channels, &mono, conv);
                },
                err_fn,
                None,
            )
        }};
    }

    let stream = match format {
        cpal::SampleFormat::F32 => build_player!(f32, |x: f32| x).context("构建音频输出流失败")?,
        cpal::SampleFormat::I16 => {
            build_player!(i16, |x: f32| (x * 32767.0).clamp(-32768.0, 32767.0) as i16)
                .context("构建音频输出流失败")?
        }
        cpal::SampleFormat::U16 => {
            build_player!(u16, |x: f32| ((x * 0.5 + 0.5).clamp(0.0, 1.0) * 65535.0) as u16)
                .context("构建音频输出流失败")?
        }
        other => bail!("不支持的输出采样格式: {other:?}"),
    };
    stream.play().context("启动音频输出失败")?;
    let play_dur = Duration::from_secs_f64(samples_arc.len() as f64 / device_rate.max(1) as f64)
        + Duration::from_millis(300);
    std::thread::sleep(play_dur);
    drop(stream);
    Ok(())
}

/// 流式播放目标：真实音频设备，或空消耗（按实时速度假播放，用于无声验证时序）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackSink {
    Device,
    Null,
}

/// 播放队列状态（播放线程与控制端共享）。
/// generation 机制是 barge-in 的基础：打断时 generation+1 并清空队列，
/// 在途的旧音频块在入队时因 generation 不符被丢弃。
#[derive(Debug)]
pub struct PlaybackState {
    queue: VecDeque<f32>,
    generation: u64,
    first_output_at: Option<Instant>,
    first_voice_at: Option<Instant>,
    played_samples: usize,
    /// 播放开始后队列被取空的样本数（边合边播跟不上时的断流时长，可换算停顿秒数）。
    underrun_samples: usize,
    /// 预缓冲门槛：首播前队列需攒够该样本数（0=不等待）。合成速度≈播放速度时
    /// 靠预缓冲吸收抖动，减少断流；收到 Stop 时置 flush_requested 解除门槛。
    prebuffer_samples: usize,
    flush_requested: bool,
    /// 实际播出样本的回采缓冲（设备采样率单声道）：AEC 的远端参考信号。
    /// 每次 pop 出的样本都同步写入，只保留最近约 2 秒。
    reference_tap: Arc<Mutex<VecDeque<f32>>>,
    device_rate: u32,
}

impl PlaybackState {
    pub fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            generation: 0,
            first_output_at: None,
            first_voice_at: None,
            played_samples: 0,
            underrun_samples: 0,
            prebuffer_samples: 0,
            flush_requested: false,
            reference_tap: Arc::new(Mutex::new(VecDeque::new())),
            device_rate: 48000,
        }
    }

    pub fn set_device_rate(&mut self, rate: u32) {
        self.device_rate = rate;
    }

    pub fn device_rate(&self) -> u32 {
        self.device_rate
    }

    /// 参考信号回采缓冲句柄（AEC 处理线程消费）。
    pub fn reference_tap(&self) -> Arc<Mutex<VecDeque<f32>>> {
        Arc::clone(&self.reference_tap)
    }

    pub fn set_prebuffer_samples(&mut self, n: usize) {
        self.prebuffer_samples = n;
    }

    pub fn mark_flush_requested(&mut self) {
        self.flush_requested = true;
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 入队一块音频；generation 不是当前代（已被打断）时丢弃并返回 false。
    pub fn push_chunk(&mut self, generation: u64, samples: &[f32]) -> bool {
        if generation != self.generation {
            return false;
        }
        self.queue.extend(samples.iter().copied());
        true
    }

    /// 打断：进入下一代并清空队列，返回新 generation。
    /// 首音时间与 flush 标记重置，下一代重新走预缓冲门槛。
    pub fn interrupt(&mut self) -> u64 {
        self.generation += 1;
        self.queue.clear();
        self.first_output_at = None;
        self.first_voice_at = None;
        self.flush_requested = false;
        self.generation
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// 弹出至多 out.len() 个样本到 out，返回实际弹出数（记录首声时间以测首音延迟）。
    /// 已经开播后再取空记为欠载（合成跟不上播放造成的断流）。
    pub fn pop_samples(&mut self, out: &mut [f32]) -> usize {
        // 预缓冲门槛：还没开播且攒够样本前不出声（不计欠载）。
        if self.first_output_at.is_none()
            && !self.flush_requested
            && self.queue.len() < self.prebuffer_samples
        {
            return 0;
        }
        let n = out.len().min(self.queue.len());
        for slot in out.iter_mut().take(n) {
            *slot = self.queue.pop_front().unwrap_or(0.0);
        }
        if n > 0 {
            if self.first_output_at.is_none() {
                self.first_output_at = Some(Instant::now());
            }
            if self.first_voice_at.is_none() {
                if let Some(i) = out[..n].iter().position(|s| s.abs() >= SIGNAL_FLOOR) {
                    self.first_voice_at = Some(Instant::now() + samples_duration(i as u64, self.device_rate));
                }
            }
            self.played_samples += n;
            // 回采刚播出的样本作为 AEC 远端参考（只保留最近约 2 秒）。
            let mut tap = self.reference_tap.lock().unwrap();
            tap.extend(out[..n].iter().copied());
            let cap = (self.device_rate.max(1) as usize) * 2;
            while tap.len() > cap {
                tap.pop_front();
            }
        } else if self.first_output_at.is_some() && !self.flush_requested {
            self.underrun_samples += out.len();
        }
        n
    }

    pub fn underrun_samples(&self) -> usize {
        self.underrun_samples
    }

    pub fn first_output_at(&self) -> Option<Instant> {
        self.first_output_at
    }

    /// 首个超过静音阈值的样本进入输出回调的时间估计，未计硬件的额外延迟。
    pub fn first_voice_at(&self) -> Option<Instant> {
        self.first_voice_at
    }

    pub fn played_samples(&self) -> usize {
        self.played_samples
    }
}

enum PlayerMsg {
    Chunk { generation: u64, samples: Vec<f32> },
    Stop,
}

/// 常驻线程流式播放器：独立线程持有 cpal 输出流，按块接收音频入队播放，
/// 合成线程不必等播完即可继续合成下一句（边合边播，首音延迟≈首小句合成时间）。
pub struct StreamingPlayer {
    tx: std_mpsc::Sender<PlayerMsg>,
    state: Arc<Mutex<PlaybackState>>,
    join: Option<std::thread::JoinHandle<()>>,
    device_rate: u32,
}

impl StreamingPlayer {
    pub fn new(source_rate: u32, sink: PlaybackSink) -> Result<Self> {
        let device_rate = match sink {
            PlaybackSink::Null => source_rate,
            PlaybackSink::Device => output_device_rate()?,
        };
        let state = Arc::new(Mutex::new(PlaybackState::new()));
        state.lock().unwrap().set_device_rate(device_rate);
        let (tx, rx) = std_mpsc::channel::<PlayerMsg>();
        let (ready_tx, ready_rx) = std_mpsc::channel::<std::result::Result<(), String>>();
        let thread_state = Arc::clone(&state);
        let join = std::thread::spawn(move || match sink {
            PlaybackSink::Device => run_device_loop(rx, thread_state, ready_tx),
            PlaybackSink::Null => run_null_loop(rx, thread_state, ready_tx, device_rate),
        });
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => bail!("audio player thread startup failed: {e}"),
            Err(_) => bail!("audio player thread startup timeout"),
        }
        eprintln!("[stream] player ready source_rate={source_rate} device_rate={device_rate} sink={sink:?}");
        Ok(Self { tx, state, join: Some(join), device_rate })
    }

    pub fn device_rate(&self) -> u32 {
        self.device_rate
    }

    /// 设置预缓冲秒数：攒够该时长音频才开始出声（合成速度≈播放速度的后端用）。
    pub fn set_prebuffer_seconds(&self, secs: f64) {
        let n = (secs * self.device_rate.max(1) as f64) as usize;
        self.state.lock().unwrap().set_prebuffer_samples(n);
    }

    /// 状态句柄（供打断线程/统计读取）。
    pub fn state_handle(&self) -> Arc<Mutex<PlaybackState>> {
        Arc::clone(&self.state)
    }

    /// AEC 远端参考信号回采缓冲（设备采样率单声道，实际播出的样本）。
    pub fn reference_tap(&self) -> Arc<Mutex<VecDeque<f32>>> {
        self.state.lock().unwrap().reference_tap()
    }

    /// 发送一块音频（自动重采样到设备采样率）；内部捕获当前 generation，
    /// 若发送期间发生打断，该块会在播放线程被丢弃。
    pub fn send(&self, samples: &[f32], source_rate: u32) -> Result<()> {
        let generation = self.state.lock().unwrap().generation();
        let owned = if source_rate == self.device_rate {
            samples.to_vec()
        } else {
            resample_mono(samples, source_rate, self.device_rate)
        };
        self.tx
            .send(PlayerMsg::Chunk { generation, samples: owned })
            .context("audio player thread closed")?;
        Ok(())
    }

    /// 打断当前播报：清空队列并进入下一代，返回新 generation。
    pub fn interrupt(&self) -> u64 {
        self.state.lock().unwrap().interrupt()
    }

    /// 正常结束：播完队列中剩余音频后退出线程并汇合。
    pub fn finish(&mut self) {
        let _ = self.tx.send(PlayerMsg::Stop);
        if let Some(h) = self.join.take() {
            let _ = h.join();
        }
    }
}

/// 回声消除器（Sonora 纯 Rust WebRTC AEC3 + 噪声抑制）。
/// 输入为 16kHz 单声道：capture=麦克风，render=实际播放信号（回采）。
/// 内部按 10ms 帧攒帧处理，输出长度可能比输入少不足一帧的尾巴；
/// render 不足时补零（无播放时即静音远端），与 capture 时间轴对齐。
pub struct EchoCanceller {
    apm: sonora::AudioProcessing,
    render_buf: Vec<f32>,
    capture_buf: Vec<f32>,
}

impl EchoCanceller {
    pub fn new() -> Result<Self> {
        use sonora::config::EchoCanceller as ApmEchoCanceller;
        // 只开回声消除，不开噪声抑制：NS 会连同近端语音的弱细节一起压，
        // 下游 SenseVoice 本身抗噪足够。AGC 同样不开（避免泵动音量）。
        let config = sonora::Config {
            echo_canceller: Some(ApmEchoCanceller::default()),
            ..Default::default()
        };
        let mut apm = sonora::AudioProcessing::builder()
            .config(config)
            .capture_config(sonora::StreamConfig::new(16000, 1))
            .render_config(sonora::StreamConfig::new(16000, 1))
            .build();
        // 初始延迟估计：设备缓冲+声学路径粗估 120ms，AEC3 的延迟估计器会再细调。
        let _ = apm.set_stream_delay_ms(120);
        Ok(Self { apm, render_buf: Vec::new(), capture_buf: Vec::new() })
    }

    /// 处理一块麦克风音频，render 为同时间轴的播放参考（可空=静音远端）。
    /// 返回处理后的音频（长度为凑满整帧的部分）。
    pub fn process(&mut self, capture: &[f32], render: &[f32]) -> Vec<f32> {
        self.capture_buf.extend_from_slice(capture);
        self.render_buf.extend_from_slice(render);
        let mut out = Vec::new();
        while self.capture_buf.len() >= 160 {
            if self.render_buf.len() < 160 {
                self.render_buf.resize(160, 0.0);
            }
            let render_frame: Vec<f32> = self.render_buf.drain(..160).collect();
            let capture_frame: Vec<f32> = self.capture_buf.drain(..160).collect();
            let mut render_dest = vec![0.0f32; 160];
            let mut capture_dest = vec![0.0f32; 160];
            let _ = self.apm.process_render_f32(&[&render_frame], &mut [&mut render_dest]);
            let _ = self.apm.process_capture_f32(&[&capture_frame], &mut [&mut capture_dest]);
            out.extend_from_slice(&capture_dest);
        }
        out
    }
}

fn output_device_rate() -> Result<u32> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    let device = host.default_output_device().context("没有可用的音频输出设备")?;
    let config = device.default_output_config().context("读取默认输出配置失败")?;
    Ok(config.sample_rate().0)
}

fn run_device_loop(
    rx: std_mpsc::Receiver<PlayerMsg>,
    state: Arc<Mutex<PlaybackState>>,
    ready_tx: std_mpsc::Sender<std::result::Result<(), String>>,
) {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let device = match host.default_output_device() {
        Some(d) => d,
        None => {
            let _ = ready_tx.send(Err("no output device".into()));
            return;
        }
    };
    let supported = match device.default_output_config() {
        Ok(c) => c,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("{e}")));
            return;
        }
    };
    let format = supported.sample_format();
    let config = supported.config();
    let err_fn = |e: cpal::StreamError| eprintln!("[audio] stream error: {e}");

    let channels = config.channels.max(1) as usize;
    macro_rules! build_stream {
        ($ty:ty, $conv:expr) => {{
            let conv: fn(f32) -> $ty = $conv;
            let st = Arc::clone(&state);
            device.build_output_stream(
                &config,
                move |out: &mut [$ty], _info: &cpal::OutputCallbackInfo| {
                    // 按帧填充：每帧的单声道样本复制到该帧的全部声道。
                    let mut buf = vec![0.0f32; out.len() / channels];
                    let n = st.lock().unwrap().pop_samples(&mut buf);
                    fill_channels(out, channels, &buf[..n], conv);
                },
                err_fn,
                None,
            )
        }};
    }

    let stream = match format {
        cpal::SampleFormat::F32 => build_stream!(f32, |x: f32| x),
        cpal::SampleFormat::I16 => {
            build_stream!(i16, |x: f32| (x * 32767.0).clamp(-32768.0, 32767.0) as i16)
        }
        cpal::SampleFormat::U16 => {
            build_stream!(u16, |x: f32| ((x * 0.5 + 0.5).clamp(0.0, 1.0) * 65535.0) as u16)
        }
        other => {
            let _ = ready_tx.send(Err(format!("unsupported sample format {other:?}")));
            return;
        }
    };
    let stream = match stream {
        Ok(s) => s,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("build stream: {e}")));
            return;
        }
    };
    if let Err(e) = stream.play() {
        let _ = ready_tx.send(Err(format!("play: {e}")));
        return;
    }
    let _ = ready_tx.send(Ok(()));

    let mut stop_requested = false;
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(PlayerMsg::Chunk { generation, samples }) => {
                state.lock().unwrap().push_chunk(generation, &samples);
            }
            Ok(PlayerMsg::Stop) => {
                stop_requested = true;
                state.lock().unwrap().mark_flush_requested();
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if stop_requested && state.lock().unwrap().is_empty() {
            break;
        }
    }
    drop(stream);
}

fn run_null_loop(
    rx: std_mpsc::Receiver<PlayerMsg>,
    state: Arc<Mutex<PlaybackState>>,
    ready_tx: std_mpsc::Sender<std::result::Result<(), String>>,
    device_rate: u32,
) {
    let _ = ready_tx.send(Ok(()));
    // 模拟设备的 10 ms 回调。收消息与等待下一次播放共用同一个截止时间，
    // 避免每个音频块既等待 recv_timeout 又 sleep，导致排队和打断测试失真。
    let mut buf = vec![0.0f32; (device_rate / 100).max(1) as usize];
    let period = Duration::from_millis(10);
    let mut next_tick = Instant::now() + period;
    let mut stopping = false;
    loop {
        let wait = next_tick.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            let mut st = state.lock().unwrap();
            st.pop_samples(&mut buf);
            if stopping && st.is_empty() {
                break;
            }
            next_tick += period;
            continue;
        }
        match rx.recv_timeout(wait) {
            Ok(PlayerMsg::Chunk { generation, samples }) => {
                state.lock().unwrap().push_chunk(generation, &samples);
            }
            Ok(PlayerMsg::Stop) => {
                stopping = true;
                let mut st = state.lock().unwrap();
                if st.is_empty() {
                    break;
                }
                st.mark_flush_requested();
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_dc_and_length() {
        let input = vec![0.5f32; 48000];
        let out = resample_mono(&input, 48000, 16000);
        assert!((out.len() as i64 - 16000).abs() <= 1, "len={}", out.len());
        assert!(out.iter().all(|v| (*v - 0.5).abs() < 1e-6));
        // 同采样率直通
        assert_eq!(resample_mono(&input, 16000, 16000), input);
        // 24k -> 16k 长度约 2/3
        let out2 = resample_mono(&vec![0.0f32; 24000], 24000, 16000);
        assert!((out2.len() as i64 - 16000).abs() <= 1);
    }

    #[test]
    fn take_sentence_splits_on_punctuation() {
        let mut buf = "狂战已出，优先带线。下一句还没完".to_string();
        // 前缀达到 4 字后逗号也切分（短语级合成，尽早首播）。
        assert_eq!(take_sentence(&mut buf).as_deref(), Some("狂战已出，"));
        assert_eq!(take_sentence(&mut buf).as_deref(), Some("优先带线。"));
        assert_eq!(take_sentence(&mut buf), None);
        buf.push_str("。再补分身！尾巴");
        assert_eq!(take_sentence(&mut buf).as_deref(), Some("下一句还没完。"));
        assert_eq!(take_sentence(&mut buf).as_deref(), Some("再补分身！"));
        assert_eq!(take_sentence(&mut buf), None);
        assert_eq!(buf, "尾巴");
        // 前缀不足 4 字的逗号不单独切分。
        let mut short = "好的，执行".to_string();
        assert_eq!(take_sentence(&mut short), None);
        // 无标点长句在 12 字处强制切分（压首音延迟）；其后 4 字内有逗号时优先按逗号整句切。
        let mut long = "蓝胖这版本就出秘法鞋转闪烁匕首，后面补黑皇杖。".to_string();
        assert_eq!(
            take_sentence(&mut long).as_deref(),
            Some("蓝胖这版本就出秘法鞋转闪烁匕首，")
        );
        assert_eq!(take_sentence(&mut long).as_deref(), Some("后面补黑皇杖。"));
        let mut nopunct = "这是一段没有标点的长句子需要强制切分处理".to_string();
        assert_eq!(take_sentence(&mut nopunct).as_deref(), Some("这是一段没有标点的长句子"));
    }

    #[test]
    fn take_sentence_keeps_dota_names_across_token_boundaries() {
        for (mut buf, suffix, expected) in [
            ("用 Stone Remnan".to_string(), "t 清线补刀", "用 Stone Remnant"),
            ("645金币先出magic".to_string(), "_stick加鞋游走", "645金币先出magic_stick"),
        ] {
            assert!(take_sentence(&mut buf).is_none());
            buf.push_str(suffix);
            assert_eq!(take_sentence(&mut buf).as_deref(), Some(expected));
        }
    }

    #[test]
    fn take_sentence_preserves_streamed_decimal_percentages() {
        // 第二组让数字的首位恰好落在第 12 字（长句切分点）。
        for prefix in ["这版本总体胜率", "该英雄在本版本总体胜率"] {
            let mut buf = prefix.to_string();
            for chunk in ["5", "5.", "7"] {
                buf.push_str(chunk);
                assert_eq!(take_sentence(&mut buf), None);
            }
            buf.push_str("%，是名单里最高的。");
            assert_eq!(take_sentence(&mut buf).unwrap(), format!("{prefix}55.7%，"));
            assert_eq!(buf, "是名单里最高的。");
        }
        let mut period = "等级是5. 下一句".to_string();
        assert_eq!(take_sentence(&mut period).as_deref(), Some("等级是5."));
    }

    #[test]
    fn chunk_resampler_streaming_48k_to_16k() {
        let mut rs = ChunkResampler::new(48000, 16000);
        let mut total = 0usize;
        // 三块 DC 输入：输出应全为 0.5，总长约 16000（块边界不丢相位）。
        for _ in 0..3 {
            let out = rs.process(&vec![0.5f32; 16000]);
            assert!(out.iter().all(|v| (*v - 0.5).abs() < 1e-6));
            total += out.len();
        }
        assert!((total as i64 - 16000).abs() <= 2, "total={total}");
        // 24k -> 16k：4800 输入约 3200 输出。
        let mut rs2 = ChunkResampler::new(24000, 16000);
        let out2 = rs2.process(&vec![0.25f32; 4800]);
        assert!((out2.len() as i64 - 3200).abs() <= 2, "len={}", out2.len());
    }

    #[test]
    fn fill_channels_duplicates_mono_per_frame() {
        // 立体声交织填充：每帧单声道样本必须复制到两个声道，
        // 不能逐槽位顺序填（那会把信号拆成两路半速错位声道）。
        let mut out = vec![9.0f32; 8];
        fill_channels(&mut out, 2, &[1.0, 2.0, 3.0], |x| x);
        assert_eq!(out, vec![1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 0.0, 0.0]);
        // 单声道直通
        let mut mono = vec![0.0f32; 3];
        fill_channels(&mut mono, 1, &[4.0, 5.0], |x| x);
        assert_eq!(mono, vec![4.0, 5.0, 0.0]);
    }

    #[test]
    fn normalize_peak_boosts_quiet_audio_with_cap() {
        let mut s = vec![0.1f32, -0.35, 0.2];
        normalize_peak(&mut s, 0.85);
        assert!((s[1].abs() - 0.85).abs() < 1e-6, "{s:?}");
        // 已够响的不动；增益封顶 4 倍。
        let mut loud = vec![0.9f32];
        normalize_peak(&mut loud, 0.85);
        assert_eq!(loud, vec![0.9]);
        let mut tiny = vec![0.01f32];
        normalize_peak(&mut tiny, 0.85);
        assert!((tiny[0] - 0.04).abs() < 1e-6, "gain capped at 4x: {tiny:?}");
    }

    #[test]
    fn correct_dota_terms_fixes_common_asr_errors() {
        assert_eq!(correct_dota_terms("魔掌多少钱？"), "魔杖多少钱？");
        assert_eq!(correct_dota_terms("魔掌。"), "魔杖。");
        assert_eq!(correct_dota_terms("逃出魔掌。"), "逃出魔掌。");
        assert_eq!(
            correct_dota_terms("作为辅助，我应该怎么做事业？"),
            "作为辅助，我应该怎么做视野？"
        );
        assert_eq!(correct_dota_terms("我想做事业"), "我想做事业");
        assert_eq!(correct_dota_terms("对面谁出了黑黄杖"), "对面谁出了黑皇杖");
        assert_eq!(correct_dota_terms("先出甲推，狂站太贵"), "先出假腿，狂战太贵");
        assert_eq!(correct_dota_terms("分身府出来再补"), "分身斧出来再补");
        assert_eq!(correct_dota_terms("迪法师前期"), "敌法师前期");
        assert_eq!(correct_dota_terms("今天天气不错"), "今天天气不错");
        assert_eq!(correct_dota_terms("我现在有多少金币，举报数字。"), "我现在有多少金币，只报数字。");
        assert_eq!(correct_dota_terms("举报数字昵称的玩家"), "举报数字昵称的玩家");
    }

    #[test]
    fn sample_history_extract_with_clamping() {
        let mut h = SampleHistory::new(10);
        h.push(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0]);
        // 容量 10：只保留最近 10 个（序号 2..12）。
        assert_eq!(h.start, 2);
        assert_eq!(h.extract(0, 4), vec![2.0, 3.0]);
        assert_eq!(h.extract(5, 8), vec![5.0, 6.0, 7.0]);
        assert!(h.extract(100, 200).is_empty());
    }

    #[test]
    fn encode_wake_word_for_xiaobuding() {
        let tokens: std::collections::HashMap<String, i32> = [
            ("x", 48), ("iǎo", 115), ("b", 29), ("ù", 8), ("d", 53), ("īng", 139),
            ("h", 75), ("e", 163), ("y", 11), ("u", 195),
        ]
        .iter()
        .map(|(t, id)| (t.to_string(), *id))
        .collect();
        // 硬编码拼音：小布丁 -> x iǎo b ù d īng
        assert_eq!(
            encode_wake_word("小布丁", &tokens, "").unwrap(),
            "x iǎo b ù d īng @小布丁"
        );
        // 英文逐字
        assert_eq!(
            encode_wake_word("hey buddy", &tokens, "").unwrap(),
            "h e y b u d d y @hey buddy"
        );
        // 包内现成词条优先原样复用
        let pack = "x iǎo ài tóng xué @小爱同学\n";
        assert_eq!(
            encode_wake_word("小爱同学", &tokens, pack).unwrap(),
            "x iǎo ài tóng xué @小爱同学"
        );
        // 不支持的字报错
        assert!(encode_wake_word("悟空", &tokens, "").is_err());
    }

    #[test]
    fn encode_english_wake_word_bpe() {
        let tokens: std::collections::HashMap<String, i32> = [
            ("▁HE", 1), ("Y", 2), ("▁B", 3), ("U", 4), ("DD", 5),
        ]
        .iter()
        .map(|(t, id)| (t.to_string(), *id))
        .collect();
        assert_eq!(
            encode_english_wake_word("hey buddy", &tokens).unwrap(),
            "▁HE Y ▁B U DD Y"
        );
        // 词表中没有的组合应报错而非静默生成无效关键词。
        assert!(encode_english_wake_word("zebra", &tokens).is_err());
    }

    #[test]
    fn playback_state_interrupt_drops_stale_chunks() {
        let mut st = PlaybackState::new();
        let g0 = st.generation();
        assert!(st.push_chunk(g0, &[0.1, 0.2, 0.3]));
        // 打断：队列清空、代数+1，旧代的块被丢弃。
        let g1 = st.interrupt();
        assert_eq!(g1, g0 + 1);
        assert!(st.is_empty());
        assert!(!st.push_chunk(g0, &[9.9]));
        assert!(st.is_empty());
        assert!(st.push_chunk(g1, &[0.4, 0.5]));
        let mut out = [0.0f32; 4];
        let n = st.pop_samples(&mut out);
        assert_eq!(n, 2);
        assert_eq!(&out[..n], &[0.4, 0.5]);
        assert!(st.first_output_at().is_some());
        assert_eq!(st.played_samples(), 2);
    }

    #[test]
    fn first_voice_excludes_leading_silence_and_resets_on_interrupt() {
        let mut state = PlaybackState::new();
        state.set_device_rate(16000);
        assert!(state.push_chunk(0, &[0.0, 0.001, 0.0, -0.1]));
        let mut out = [0.0; 2];
        assert_eq!(state.pop_samples(&mut out), 2);
        assert!(state.first_output_at().is_some());
        assert!(state.first_voice_at().is_none());
        let before = Instant::now();
        assert_eq!(state.pop_samples(&mut out), 2);
        assert!(state.first_voice_at().unwrap() >= before + samples_duration(1, 16000));
        state.mark_flush_requested();
        assert_eq!(state.pop_samples(&mut out), 0);
        assert_eq!(state.underrun_samples(), 0);
        state.interrupt();
        assert!(state.first_voice_at().is_none());
    }

    #[test]
    fn playback_prebuffer_gates_first_output() {
        let mut st = PlaybackState::new();
        st.set_prebuffer_samples(4);
        assert!(st.push_chunk(0, &[1.0, 2.0]));
        let mut out = [0.0f32; 4];
        // 未攒够 4 个样本：不出声，也不算欠载。
        assert_eq!(st.pop_samples(&mut out), 0);
        assert_eq!(st.underrun_samples(), 0);
        assert!(st.push_chunk(0, &[3.0, 4.0, 5.0]));
        assert_eq!(st.pop_samples(&mut out), 4);
        assert!(st.first_output_at().is_some());
        // flush 后门槛解除：剩余样本可取完。
        st.mark_flush_requested();
        assert_eq!(st.pop_samples(&mut out), 1);
    }

    #[test]
    fn aec_reduces_synthetic_echo_preserves_near_end() {
        // 确定性伪随机噪声（LCG）。
        fn noise(n: usize, seed: u32, amp: f32) -> Vec<f32> {
            let mut s = seed;
            (0..n)
                .map(|_| {
                    s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                    ((s >> 9) as f32 / (1u32 << 23) as f32 - 1.0) * amp
                })
                .collect()
        }
        let sr = 16000usize;
        let total = sr * 3;
        let delay = sr * 120 / 1000; // 120ms 模拟扬声器->麦克风路径延迟
        let reference = noise(total, 42, 0.5);
        // 近端用谐波合成“人声”（基频漂移+谐波衰减+音节包络门控），
        // 白噪声会被残余抑制当平稳噪声压掉，不具代表性。
        let near_full: Vec<f32> = (0..total)
            .map(|i| {
                let t = i as f32 / sr as f32;
                let f0 = 160.0 + 40.0 * (2.0 * std::f32::consts::PI * 0.7 * t).sin();
                let mut v = 0.0f32;
                for k in 1..=8u32 {
                    v += (2.0 * std::f32::consts::PI * f0 * k as f32 * t).sin() / k as f32;
                }
                let env = if (t * 2.0) % 1.0 < 0.6 { 1.0 } else { 0.15 };
                v * 0.18 * env
            })
            .collect();
        let mut capture = vec![0.0f32; total];
        for i in 0..total {
            let echo = if i >= delay { reference[i - delay] * 0.6 } else { 0.0 };
            let near = if i >= sr * 2 { near_full[i - sr * 2] } else { 0.0 };
            capture[i] = (echo + near).clamp(-1.0, 1.0);
        }
        let mut aec = EchoCanceller::new().unwrap();
        let mut out: Vec<f32> = Vec::new();
        let chunk = 320;
        let mut i = 0;
        while i < total {
            let end = (i + chunk).min(total);
            out.extend(aec.process(&capture[i..end], &reference[i..end]));
            i = end;
        }
        let rms = |v: &[f32]| -> f64 {
            (v.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>() / v.len().max(1) as f64)
                .sqrt()
        };
        for s in 0..6 {
            let (a, b) = (sr * s / 2, sr * (s + 1) / 2);
            eprintln!(
                "[aec-test] seg {} in={:.4} out={:.4}",
                s,
                rms(&capture[a..b]),
                rms(&out[a..b])
            );
        }
        // ERLE：回声单独存在的中后段 [1.5s,2.0s) 输入/输出 RMS 比。
        let (a, b) = (sr * 3 / 2, sr * 2);
        let in_rms = rms(&capture[a..b]);
        let out_rms = rms(&out[a..b]);
        let erle_db = 20.0 * (in_rms / out_rms.max(1e-9)).log10();
        eprintln!("[aec-test] ERLE={erle_db:.1} dB (in={in_rms:.4} out={out_rms:.4})");
        assert!(erle_db > 10.0, "ERLE too low: {erle_db:.1} dB");
        // 近端保真：近端存在的中后段 [2.5s,3.0s) 输出 RMS 应接近近端信号 RMS。
        let (a2, b2) = (sr * 5 / 2, sr * 3);
        let near_rms = rms(&near_full[sr / 2..sr]);
        let out2_rms = rms(&out[a2..b2]);
        eprintln!("[aec-test] near_rms={near_rms:.4} out_rms={out2_rms:.4}");
        assert!(
            out2_rms > near_rms * 0.4,
            "near-end over-suppressed: out={out2_rms:.4} near={near_rms:.4}"
        );
    }

    #[test]
    fn wav_replay_resamples_and_closes_without_a_microphone() {
        let path = std::env::temp_dir().join(format!("d2buddy-input-{}.wav", std::process::id()));
        LocalPipeline::save_wav(&[0.25; 2400], 24000, &path).unwrap();
        let mut input = spawn_wav_stream(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let rx = input.take_receiver();
        let mut audio = Vec::new();
        while let Ok(chunk) = rx.recv_timeout(Duration::from_secs(3)) {
            audio.extend(chunk);
        }
        input.stop();
        assert_eq!(audio.len(), 1600 + 16000);
        assert!(audio[..1600].iter().any(|x| x.abs() > 0.1));
        assert!(audio[1600..].iter().all(|x| *x == 0.0));
    }

    #[test]
    fn null_player_streams_and_finishes() {
        // 空消耗播放器：送块 -> 应按块入队并在 finish 后排空，统计可读。
        let mut player = StreamingPlayer::new(16000, PlaybackSink::Null).unwrap();
        let handle = player.state_handle();
        let gen = handle.lock().unwrap().generation();
        // 直接向状态入队等价于 send 路径的入队语义（send 内部多一次重采样，恒等率时无损）。
        {
            let mut st = handle.lock().unwrap();
            assert!(st.push_chunk(gen, &vec![0.0f32; 1600]));
        }
        player.finish();
        let st = handle.lock().unwrap();
        assert_eq!(st.played_samples(), 1600);
    }
}
