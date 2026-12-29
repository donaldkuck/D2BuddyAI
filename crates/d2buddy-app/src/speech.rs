//! 流式回答和首音计时。模型加载、等待用户提问和后续播报时长均不计入首音。
use super::{coach::Turn, TextLlm};
use anyhow::Result;
use d2buddy_voice::local::{
    take_sentence, LocalPipeline, PlaybackSink, PlaybackState, StreamingPlayer,
};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) type InterruptSlot = Arc<Mutex<Option<Arc<Mutex<PlaybackState>>>>>;

/// 取消生成任务之外还要清掉播放器里尚未播出的样本。
pub(super) fn interrupt(slot: &InterruptSlot) -> bool {
    slot.lock().unwrap().take().is_some_and(|state| {
        let mut state = state.lock().unwrap();
        let played = state.first_voice_at().is_some();
        state.interrupt();
        played
    })
}

#[derive(Clone, Copy)]
pub(super) struct QuestionTiming {
    pub speech_end: Instant,
    asr_started: Instant,
    asr_done: Instant,
}

pub(super) struct Question {
    pub text: String,
    pub timing: QuestionTiming,
}

impl Question {
    pub fn recognize(
        pipeline: &LocalPipeline,
        samples: &[f32],
        speech_end: Instant,
    ) -> Result<Option<Self>> {
        if samples.len() < 4000 {
            return Ok(None);
        }
        let asr_started = Instant::now();
        let text = pipeline.transcribe_segment(samples)?;
        let asr_done = Instant::now();
        Ok((!text.trim().is_empty()).then_some(Self {
            text,
            timing: QuestionTiming {
                speech_end,
                asr_started,
                asr_done,
            },
        }))
    }

    // 短暂停顿后继续同一句时，等新的片段识别完再回答。计时从最后一段说完算起。
    pub fn continuation(self, now: Instant, played: bool) -> Option<String> {
        (!played
            && now.saturating_duration_since(self.timing.speech_end) <= Duration::from_millis(1300))
        .then_some(self.text)
    }
}

#[derive(Default)]
pub(super) struct Captions {
    pages: std::collections::VecDeque<(Instant, String)>,
    end: Option<Instant>,
}

impl Captions {
    fn push(&mut self, text: &str, duration: Duration, now: Instant) {
        let start = self.end.unwrap_or(now).max(now);
        let chars: Vec<_> = text.trim().chars().collect();
        for (i, page) in chars.chunks(42).enumerate() {
            let offset = duration.mul_f64((i * 42) as f64 / chars.len() as f64);
            self.pages
                .push_back((start + offset, page.iter().collect()));
        }
        self.end = Some(start + duration);
    }

    pub fn current(&mut self, now: Instant, hold: Duration) -> &str {
        while self.pages.get(1).is_some_and(|(at, _)| *at <= now) {
            self.pages.pop_front();
        }
        if self.end.is_some_and(|end| now >= end + hold) {
            self.pages.clear();
        }
        self.pages.front().map_or("", |(_, text)| text.as_str())
    }
}

#[test]
fn subtitles_follow_audio_queue_and_linger() {
    let mut c = Captions::default();
    let t = Instant::now();
    let sec = Duration::from_secs;
    c.push(&"甲".repeat(84), sec(4), t);
    c.push("乙", sec(1), t);
    assert_eq!(c.current(t + sec(3), sec(4)), "甲".repeat(42));
    assert_eq!(c.current(t + sec(4), sec(4)), "乙");
    assert_eq!(c.current(t + sec(8), sec(4)), "乙");
    assert_eq!(c.current(t + sec(9), sec(4)), "");
}

pub(super) struct Output<'a> {
    pub captions: Option<Arc<Mutex<Captions>>>,
    pub play: bool,
    pub sink: PlaybackSink,
    pub wav: Option<&'a Path>,
    pub slot: Option<InterruptSlot>,
    /// 只记录已送播的文字，便于用户直接接着回答教练的追问。
    pub spoken: Option<Arc<Mutex<String>>>,
}

// 合成期间经常已经收齐了后一句。把这些片段一起交给分句器，让它看得到紧随
// 长词之后的标点。无需等待尚未到达的 token。
fn append_ready_tokens(rx: &mut tokio::sync::mpsc::Receiver<String>, text: &mut String) {
    while let Ok(more) = rx.try_recv() {
        text.push_str(&more);
    }
}

// 确定有下一句时就排入自然停顿，让下一句合成与停顿重叠。
pub(super) fn add_pause(
    player: Option<&StreamingPlayer>,
    samples: &mut Vec<f32>,
    rate: i32,
) -> Result<()> {
    let start = samples.len();
    samples.resize(start + rate as usize * 150 / 1000, 0.0);
    if let Some(p) = player {
        p.send(&samples[start..], rate as u32)?;
    }
    Ok(())
}

pub(super) async fn voice_respond(
    pipeline: &Arc<LocalPipeline>,
    turn: Turn,
    llm: &dyn TextLlm,
    output: Output<'_>,
    timing: Option<QuestionTiming>,
) -> Result<()> {
    let sink = output.sink;
    let player = if output.play || sink == PlaybackSink::Null {
        // 每次入队的是一整小句，可立即播放。后续小句在当前小句播放期间合成。
        let p = StreamingPlayer::new(pipeline.tts_sample_rate() as u32, sink)?;
        if let Some(slot) = output.slot {
            *slot.lock().unwrap() = Some(p.state_handle());
        }
        Some(p)
    } else {
        None
    };

    print!("        教练: ");
    let _ = std::io::stdout().flush();
    let started = Instant::now();
    let mut all_samples = Vec::new();
    let mut rate = 0;
    let mut count = 0;
    let mut first_token = None;
    let mut first_clause = None;
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(32);
    let consume = async {
        let mut rx = rx;
        let mut buffer = String::new();
        loop {
            let mut token = rx.recv().await;
            if let Some(ref mut text) = token {
                first_token.get_or_insert_with(Instant::now);
                if count > 0 {
                    append_ready_tokens(&mut rx, text);
                }
                print!("{text}");
                let _ = std::io::stdout().flush();
                buffer.push_str(text);
            }
            // 流关闭时一并处理未带标点的尾句。
            while let Some(sentence) = take_sentence(&mut buffer).or_else(|| {
                (token.is_none() && !buffer.is_empty()).then(|| std::mem::take(&mut buffer))
            }) {
                let sentence = sentence.trim().to_owned();
                if !sentence.chars().any(char::is_alphanumeric) {
                    continue;
                }
                if count > 0 {
                    add_pause(player.as_ref(), &mut all_samples, rate)?;
                }
                let tts_start = Instant::now();
                let synth = Arc::clone(pipeline);
                // 被打断后本次推理可能仍在收尾。只允许还在聆听循环里的任务送播。
                let (sentence, audio) = tokio::task::spawn_blocking(move || {
                    let audio = synth.synthesize(&sentence);
                    (sentence, audio)
                })
                .await?;
                let (samples, sample_rate) = audio?;
                if samples.is_empty() {
                    continue;
                }
                first_clause.get_or_insert_with(|| (tts_start, Instant::now()));
                rate = sample_rate;
                if let Some(p) = &player {
                    p.send(&samples, rate as u32)?;
                    if let Some(captions) = &output.captions {
                        let duration = Duration::from_secs_f64(samples.len() as f64 / rate as f64);
                        captions
                            .lock()
                            .unwrap()
                            .push(&sentence, duration, Instant::now());
                    }
                    if let Some(text) = &output.spoken {
                        text.lock().unwrap().push_str(&sentence);
                    }
                }
                all_samples.extend_from_slice(&samples);
                count += 1;
                println!(
                    "\n[tts] 第{count}句合成完成: {sentence:?} ({:.2}s 音频, 累计 {:?})",
                    samples.len() as f64 / rate as f64,
                    started.elapsed()
                );
            }
            if token.is_none() {
                break;
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    let (stream, synthesis) = tokio::join!(turn.stream(llm, tx), consume);
    println!();
    synthesis?;
    let Some((tts_start, tts_done)) = first_clause else {
        stream?;
        println!("[voice] 没有可合成的文本，跳过 TTS");
        return Ok(());
    };
    if let Some(out) = output.wav {
        LocalPipeline::save_wav(&all_samples, rate, out)?;
        println!("[voice] 回答音频已保存: {}", out.display());
    }
    println!(
        "[voice] timings: 首token {:?}, 全部合成完成 {:?}, 合成音频 {:.2}s / {count} 句",
        first_token.map(|t| t.duration_since(started)),
        started.elapsed(),
        all_samples.len() as f64 / rate as f64
    );
    if let Some(mut p) = player {
        let state = p.state_handle();
        let dev_rate = p.device_rate().max(1) as f64;
        tokio::task::spawn_blocking(move || p.finish()).await?;
        let st = state.lock().unwrap();
        println!(
            "[stream] sink={sink:?} 首音延迟(自文本请求) {:?}, 已播 {:.2}s, 断流停顿 {:.2}s",
            st.first_voice_at().map(|t| t.duration_since(started)),
            st.played_samples() as f64 / dev_rate,
            st.underrun_samples() as f64 / dev_rate
        );
        if let (Some(q), Some(voice), Some(token)) = (timing, st.first_voice_at(), first_token) {
            println!(
                "[latency] sink={sink:?} end_to_voice_ms={} endpoint_ms={} asr_ms={} context_ms={} first_token_ms={} token_to_clause_ms={} first_tts_ms={} playback_ms={}",
                (voice - q.speech_end).as_millis(),
                (q.asr_started - q.speech_end).as_millis(),
                (q.asr_done - q.asr_started).as_millis(),
                (started - q.asr_done).as_millis(),
                (token - started).as_millis(),
                (tts_start - token).as_millis(),
                (tts_done - tts_start).as_millis(),
                (voice - tts_done).as_millis()
            );
        }
    }
    // 流式响应中途失败时，已送播的残句不能算作一次完整的回答。
    stream.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_preserves_preceding_audio_and_duration() {
        let mut samples = vec![1.0, -1.0];
        add_pause(None, &mut samples, 24000).unwrap();
        assert_eq!(&samples[..2], &[1.0, -1.0]);
        assert_eq!(samples.len(), 2 + 3600);
        assert!(samples[2..].iter().all(|s| *s == 0.0));
    }

    #[test]
    fn keeps_words_together_across_buffered_tokens() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let mut text = "835金币优先魔瓶控符续".to_string();
        tx.try_send("航".to_string()).unwrap();
        tx.try_send("，再买鞋。".to_string()).unwrap();
        append_ready_tokens(&mut rx, &mut text);
        assert_eq!(
            take_sentence(&mut text).as_deref(),
            Some("835金币优先魔瓶控符续航，")
        );
        assert_eq!(text, "再买鞋。");
    }

    #[test]
    fn joins_a_short_pause_only_before_reply_is_audible() {
        let now = Instant::now();
        let question = || Question {
            text: "我想买".to_owned(),
            timing: QuestionTiming {
                speech_end: now,
                asr_started: now,
                asr_done: now,
            },
        };
        let soon = now + Duration::from_millis(1000);
        assert_eq!(
            question().continuation(soon, false).as_deref(),
            Some("我想买")
        );
        assert_eq!(question().continuation(soon, true), None);
        assert_eq!(
            question().continuation(now + Duration::from_secs(2), false),
            None
        );
    }
}
