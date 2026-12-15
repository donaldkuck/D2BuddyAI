//! d2buddy-llm: 文本 LLM 推理（赛后深度复盘、离线补丁摘要提炼、降级兼容流水线）。
//!
//! Phase 1 起提供真实实现：`HttpLlm` 对接 **OpenAI 兼容**的
//! `POST {base_url}/chat/completions` 接口，一个实现通吃 OpenAI、
//! DeepSeek、通义千问兼容模式、本地 Ollama/vLLM——切换供应商只改配置
//! （`base_url` / `model` / `api_key_env`），API Key 只从环境变量读取，
//! 不写进配置文件。
//!
//! 接口分两层：
//! - `complete(prompt)`：整段字符串补全（调试/Mock 兼容路径）；
//! - `complete_chat(ChatPrompt)`：system/user 双消息（真实供应商路径）；
//! - `complete_chat_stream(prompt, tx)`：SSE 流式增量回调，语音流水线
//!   （ASR->LLM->TTS）靠它实现「边生成边播」。默认实现退化为非流式整段。
//!
//! 实时全双工语音走 `d2buddy-voice` 的 WebSocket 引擎，与本 crate 的文本
//! 接口互不耦合：语音会话的上下文由 `d2buddy-core::summarize` 产出后注入。

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use d2buddy_core::GameSnapshot;
use d2buddy_meta::{HeroMeta, MetaStore};
use futures_util::StreamExt;
use serde::Deserialize;
use std::time::Duration;
use tokio::sync::mpsc;

/// 一次 chat 调用的双消息结构：system 装静态约束（白名单/打法规则），
/// user 装动态局势。比一整条字符串拼接更省 token、约束更稳。
#[derive(Debug, Clone, PartialEq)]
pub struct ChatPrompt {
    pub system: String,
    pub user: String,
}

impl ChatPrompt {
    pub fn user_only(user: impl Into<String>) -> Self {
        Self { system: String::new(), user: user.into() }
    }

    /// 拼回单条字符串（Mock 解析与调试日志兼容路径）。
    pub fn to_flat_string(&self) -> String {
        if self.system.is_empty() {
            self.user.clone()
        } else {
            format!("{}\n{}", self.system, self.user)
        }
    }
}

/// 文本补全的统一接口。真实实现将对接具体供应商的 HTTP API。
#[async_trait]
pub trait TextLlm: Send + Sync {
    async fn complete(&self, prompt: &str) -> Result<String>;

    /// 双消息补全。默认实现：拼接后转发到 `complete`（Mock 等旧实现自动兼容）。
    async fn complete_chat(&self, prompt: &ChatPrompt) -> Result<String> {
        self.complete(&prompt.to_flat_string()).await
    }

    /// 流式补全：把增量文本逐段发到 `tx`，函数返回值为拼接后的全文。
    /// 默认实现退化为「整段生成后一次发出」。
    async fn complete_stream(&self, prompt: &str, tx: mpsc::Sender<String>) -> Result<String> {
        let out = self.complete(prompt).await?;
        let _ = tx.send(out.clone()).await;
        Ok(out)
    }

    /// 双消息流式补全（真实供应商路径）。默认实现退化为 `complete_chat` 整段。
    async fn complete_chat_stream(
        &self,
        prompt: &ChatPrompt,
        tx: mpsc::Sender<String>,
    ) -> Result<String> {
        let out = self.complete_chat(prompt).await?;
        let _ = tx.send(out.clone()).await;
        Ok(out)
    }
}

/// 未配置真实供应商时的占位实现：明确报错而非静默返回假数据，
/// 避免调试时把"未配置"误认为模型输出。
pub struct UnconfiguredLlm;

#[async_trait]
impl TextLlm for UnconfiguredLlm {
    async fn complete(&self, _prompt: &str) -> Result<String> {
        bail!("文本 LLM 未配置（provider 不是 mock 也不是 http，或 http 的环境变量缺失）")
    }
}

/// 确定性 Mock：不联网、零延迟，把局势摘要回显为教练提示，便于 Phase 1 调试。
pub struct MockLlm;

#[async_trait]
impl TextLlm for MockLlm {
    async fn complete(&self, prompt: &str) -> Result<String> {
        let summary = prompt
            .lines()
            .find(|l| l.starts_with("局势摘要:"))
            .map(|l| l.trim_start_matches("局势摘要:").trim())
            .unwrap_or("(无摘要)");
        let whitelist_count = prompt
            .lines()
            .find(|l| l.starts_with("有效装备白名单:"))
            .map(|l| {
                let list = l.trim_start_matches("有效装备白名单:").trim();
                if list.is_empty() { 0 } else { list.matches(',').count() + 1 }
            })
            .unwrap_or(0);
        Ok(format!(
            "【Mock教练】已结合当前局势（{summary}）：狂战/核心装成型前以发育避战为主，成型后再找节奏点推进。\
             可用装备白名单 {whitelist_count} 件已校验，无幻觉装备推荐。"
        ))
    }
}

// ---------------------------------------------------------------------------
// HttpLlm：OpenAI 兼容 chat/completions 客户端
// ---------------------------------------------------------------------------

/// HTTP LLM 配置。`api_key` 由构造时从 `api_key_env` 指向的环境变量解析，
/// 不进入配置文件、也不被序列化打印。
#[derive(Debug, Clone)]
pub struct HttpLlmConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub timeout_secs: u64,
    pub temperature: f32,
}

impl HttpLlmConfig {
    /// 从配置层参数构造：`api_key_env` 给出环境变量名（如 `DEEPSEEK_API_KEY`）；
    /// 给了名字但环境变量缺失/为空则报错（本地 Ollama 场景给 None 表示免鉴权）。
    pub fn from_env(
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key_env: Option<&str>,
    ) -> Result<Self> {
        let api_key = match api_key_env {
            None => None,
            Some(name) => {
                let value = std::env::var(name)
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .with_context(|| {
                        format!("环境变量 {name} 未设置（需要该供应商的 API Key）")
                    })?;
                Some(value)
            }
        };
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            api_key,
            timeout_secs: 60,
            temperature: 0.3,
        })
    }
}

pub struct HttpLlm {
    config: HttpLlmConfig,
    client: reqwest::Client,
}

impl HttpLlm {
    pub fn new(config: HttpLlmConfig) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs.max(1)))
            .user_agent("d2buddy-ai/0.1")
            .build()
            .context("build HTTP client")?;
        Ok(Self { config, client })
    }

    pub fn config(&self) -> &HttpLlmConfig {
        &self.config
    }

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.config.base_url.trim_end_matches('/'))
    }

    fn request_body(&self, prompt: &ChatPrompt, stream: bool) -> serde_json::Value {
        let mut messages = Vec::new();
        if !prompt.system.is_empty() {
            messages.push(serde_json::json!({"role": "system", "content": prompt.system}));
        }
        messages.push(serde_json::json!({"role": "user", "content": prompt.user}));
        serde_json::json!({
            "model": self.config.model,
            "messages": messages,
            "stream": stream,
            "temperature": self.config.temperature,
        })
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.config.api_key {
            Some(key) => req.bearer_auth(key),
            None => req,
        }
    }

    /// 发送 POST 并在连接级失败时递增退避重试（200ms → 800ms）。
    /// 典型场景：连接池复用了已被服务端关闭的空闲连接（HTTP/1.0 服务器常见），
    /// 或代理/TLS 握手瞬断（实测 DeepSeek 流式时出现过 TLS EOF）。
    /// 只对「还没收到响应头」的失败重试，不重试流式中途的错误，避免重复回答。
    async fn post_with_retry(&self, body: serde_json::Value, stream: bool) -> Result<reqwest::Response> {
        let mut last_err: Option<anyhow::Error> = None;
        for attempt in 0..3 {
            let send = self.apply_auth(self.client.post(self.endpoint())).json(&body).send().await;
            match send {
                Ok(resp) => return Ok(resp),
                Err(e) if e.is_connect() && attempt < 2 => {
                    last_err = Some(e.into());
                    let backoff = if attempt == 0 { 200 } else { 800 };
                    tokio::time::sleep(Duration::from_millis(backoff)).await;
                }
                Err(e) => {
                    return Err(e)
                        .with_context(|| {
                            format!(
                                "POST {} ({}model={})",
                                self.endpoint(),
                                if stream { "stream, " } else { "" },
                                self.config.model
                            )
                        });
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("POST failed without error")))
            .with_context(|| format!("POST {} (model={})", self.endpoint(), self.config.model))
    }
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessage,
}

#[derive(Debug, Deserialize)]
struct ChatMessage {
    content: String,
}

/// 解析一行为 SSE `data: {...}` 增量内容。`[DONE]`、空行、注释行返回 None。
fn parse_sse_delta(line: &str) -> Option<String> {
    let data = line.strip_prefix("data:")?.trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(data).ok()?;
    v.pointer("/choices/0/delta/content")?.as_str().map(|s| s.to_string())
}

#[async_trait]
impl TextLlm for HttpLlm {
    async fn complete(&self, prompt: &str) -> Result<String> {
        self.complete_chat(&ChatPrompt::user_only(prompt)).await
    }

    async fn complete_chat(&self, prompt: &ChatPrompt) -> Result<String> {
        let resp = self.post_with_retry(self.request_body(prompt, false), false).await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("LLM 接口返回 {status}: {}", truncate(&body, 400));
        }
        let parsed: ChatCompletionResponse = resp.json().await.context("parse chat completion response")?;
        parsed
            .choices
            .into_iter()
            .next()
            .map(|c| c.message.content)
            .context("LLM response has no choices")
    }

    async fn complete_chat_stream(
        &self,
        prompt: &ChatPrompt,
        tx: mpsc::Sender<String>,
    ) -> Result<String> {
        let resp = self.post_with_retry(self.request_body(prompt, true), true).await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("LLM 接口返回 {status}: {}", truncate(&body, 400));
        }
        let mut stream = resp.bytes_stream();
        let mut pending = String::new();
        let mut full = String::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.context("read LLM stream chunk")?;
            pending.push_str(&String::from_utf8_lossy(&chunk));
            // 只处理完整的行；不完整的尾行留到下个 chunk 拼接（网络分包可能切断一行）。
            let mut rest = pending.clone();
            loop {
                let Some(nl) = rest.find('\n') else { break };
                let line: String = rest.drain(..=nl).collect();
                if let Some(delta) = parse_sse_delta(line.trim_end()) {
                    full.push_str(&delta);
                    if tx.send(delta).await.is_err() {
                        // 接收方已离开（上层取消/打断），提前终止以免继续烧 token。
                        bail!("stream consumer closed, aborting LLM stream");
                    }
                }
            }
            pending = rest;
        }
        // 最后一个 chunk 可能没有结尾换行，做一次收尾处理。
        if let Some(delta) = parse_sse_delta(pending.trim_end()) {
            full.push_str(&delta);
            let _ = tx.send(delta).await;
        }
        Ok(full)
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max_chars).collect();
        format!("{cut}…")
    }
}

// ---------------------------------------------------------------------------
// Prompt 构建（system/user 双消息）
// ---------------------------------------------------------------------------

const SYSTEM_RULES: &str = "\
你是 Dota 2 旁观教练。约束：\
1) 只输出对玩家当前这一局有帮助的简短建议（口播场景默认一到两句话）；\
2) 推荐装备只能从给定的当前版本有效装备白名单中选择，禁止推荐已移除/不存在的装备；\
3) 不确定的信息不要编造；\
4) 禁止输出任何自动操作/注入游戏的建议；\
5) 统计数据是样本估计：引用胜率时尽量带样本场次，对抗/组合数据样本较小且偏高分段，\
不要把单条胜率表述为必然结论，必要时说明只是数据倾向。";

/// 构建「主动提醒」类提示词（局中事件触发），注入局势摘要 + 白名单。
pub fn build_live_chat_prompt(
    snapshot: &GameSnapshot,
    hero_meta: Option<&HeroMeta>,
    store: &MetaStore,
    enemy_heroes: &[String],
) -> ChatPrompt {
    let summary = d2buddy_core::summarize(snapshot, hero_meta);
    let system = format!(
        "{SYSTEM_RULES}\n\
         当前补丁版本: {}\n\
         有效装备白名单: {}",
        store.patch_version(),
        store.data().valid_items.join(", ")
    );
    let mut user = format!("局势摘要:{summary}");
    if let Some(meta) = hero_meta {
        user.push_str(&format!(
            "\n该英雄核心出装: {}\n打法要点: {}",
            meta.item_progression.core.join(", "),
            meta.playstyle_notes
        ));
        if !meta.recent_change.is_empty() {
            user.push_str(&format!("\n本补丁该英雄变更: {}", meta.recent_change));
        }
        // 官方结构化数据（dotaconstants 生成）：基础属性 + 技能（冷却/大招标记）。
        if let Some(attrs) = &meta.attributes {
            user.push_str(&format!(
                "\n英雄属性: 主属性{} 基础力量{:.0}/敏捷{:.0}/智力{:.0} 攻击{}-{} 护甲{:.0} 移速{} 射程{}",
                attrs.primary_attr,
                attrs.strength_base,
                attrs.agility_base,
                attrs.intelligence_base,
                attrs.base_attack_min,
                attrs.base_attack_max,
                attrs.base_armor,
                attrs.move_speed,
                attrs.attack_range
            ));
        }
        if !meta.abilities.is_empty() {
            let parts: Vec<String> = meta
                .abilities
                .iter()
                .take(6)
                .map(|a| {
                    let cd = a
                        .cooldowns
                        .first()
                        .map(|c| format!("冷却{c}s"))
                        .unwrap_or_default();
                    let ult = if a.ultimate { "大招 " } else { "" };
                    format!("{}{}{}", ult, a.display_name, if cd.is_empty() { cd } else { format!("({cd})") })
                })
                .collect();
            user.push_str(&format!("\n技能: {}", parts.join("、")));
        }
    }
    // 动态统计（OpenDota 近期样本）：胜率/时长胜率/同段位中位水平与弱势对线。
    // 样本量小的指标不注入，避免模型把噪声当结论。
    if let Some(meta) = hero_meta {
        if let Some(stats) = &meta.stats {
            let mut parts: Vec<String> = Vec::new();
            // Turbo 局用 Turbo 专属胜率口径（与常规局差异常可达数个百分点）。
            let (wr_opt, wr_label): (Option<f64>, String) =
                if snapshot.game_mode.as_deref() == Some("turbo") {
                    (stats.turbo_win_rate.or(stats.win_rate), "Turbo胜率".to_string())
                } else if let Some(b) = store.bracket() {
                    // 段位偏好命中时用分段胜率并注明口径，避免全段混合胜率误导。
                    (store.win_rate_for(stats), format!("胜率(段位{b})"))
                } else {
                    (stats.win_rate, "胜率".to_string())
                };
            if let Some(wr) = wr_opt {
                parts.push(format!("{wr_label}{:.1}%", wr * 100.0));
            }
            if stats.pub_pick > 0 {
                parts.push(format!("出场{}场", stats.pub_pick));
            }
            if let Some(gpm) = stats.benchmarks.gold_per_min {
                parts.push(format!("同段位金钱/分中位{:.0}", gpm));
            }
            if let (Some(cur), Some(bench)) = (snapshot.gpm, stats.benchmarks.gold_per_min) {
                if bench > 0.0 {
                    parts.push(format!(
                        "当前GPM{}为中位{:.0}%",
                        cur,
                        cur as f64 / bench * 100.0
                    ));
                }
            }
            if let Some(dpm) = stats.benchmarks.hero_damage_per_min {
                parts.push(format!("英雄伤害/分中位{:.0}", dpm));
            }
            if !parts.is_empty() {
                let d = &stats.duration_win_rates;
                let fmt = |v: Option<f64>| match v {
                    Some(x) => format!("{:.0}%", x * 100.0),
                    None => "-".to_string(),
                };
                user.push_str(&format!(
                    "\n统计(近期): {} 时长胜率 前期{}/中期{}/后期{}",
                    parts.join(" "),
                    fmt(d.early),
                    fmt(d.mid),
                    fmt(d.late)
                ));
            }
        }
        if let Some(hero_name) = snapshot.hero_name.as_deref() {
            let weak = store.weak_matchups(hero_name, 30, 3);
            if !weak.is_empty() {
                let parts: Vec<String> = weak
                    .iter()
                    .map(|(name, st)| {
                        format!(
                            "{} (胜率{:.0}%, {}场)",
                            d2buddy_meta::hero_short_name(name),
                            st.win_rate * 100.0,
                            st.games
                        )
                    })
                    .collect();
                user.push_str(&format!("\n数据上较难打的对手: {}", parts.join("、")));
            }
        }
    }
    // 分路分布与同英雄常见出装（动态统计层）：分路样本来自解析比赛子集，
    // 出装只是购买热度不是单件胜率，表述上保持参考口径。
    if let Some(meta) = hero_meta {
        if let Some(stats) = &meta.stats {
            if !stats.lane_stats.is_empty() {
                let label = |role: u8| match role {
                    1 => "安全路",
                    2 => "中路",
                    3 => "劣单路",
                    4 => "打野",
                    5 => "游走",
                    _ => "其他",
                };
                let total: u64 = stats.lane_stats.iter().map(|l| l.games).sum();
                if total > 0 {
                    let parts: Vec<String> = stats
                        .lane_stats
                        .iter()
                        .take(3)
                        .map(|l| {
                            format!(
                                "{} {:.0}%(胜率{:.0}%)",
                                label(l.lane_role),
                                l.games as f64 / total as f64 * 100.0,
                                l.win_rate * 100.0
                            )
                        })
                        .collect();
                    user.push_str(&format!("\n分路分布(解析样本): {}", parts.join(" ")));
                }
            }
            if !stats.item_popularity.is_empty() {
                let mut stage_lines: Vec<String> = Vec::new();
                for (stage, label) in [
                    ("start", "起始"),
                    ("early", "前期"),
                    ("mid", "中期"),
                    ("late", "后期"),
                ] {
                    let items: Vec<String> = stats
                        .item_popularity
                        .iter()
                        .filter(|i| i.stage == stage)
                        .take(3)
                        .map(|i| {
                            store
                                .item(&i.item)
                                .map(|it| it.display_name.clone())
                                .unwrap_or_else(|| i.item.clone())
                        })
                        .collect();
                    if !items.is_empty() {
                        stage_lines.push(format!("{label}:{}", items.join("/")));
                    }
                }
                if !stage_lines.is_empty() {
                    user.push_str(&format!(
                        "\n同英雄常见出装(分阶段热度): {}",
                        stage_lines.join(" ")
                    ));
                }
            }
        }
    }
    // 敌方威胁与克制提示：按敌方技能伤害类型/特点 + 常见出装归纳（启发式，
    // 敌方真实出装在迷雾中不可见，只能按其热门出装作先验推测）。
    if !enemy_heroes.is_empty() {
        let hints = store.counter_hints(enemy_heroes);
        let mut lines: Vec<String> = Vec::new();
        for hint in hints.iter().take(3) {
            if hint.tags.is_empty() && hint.suggested_items.is_empty() {
                continue;
            }
            let item_names: Vec<String> = hint
                .suggested_items
                .iter()
                .map(|name| {
                    store
                        .item(name)
                        .map(|it| format!("{}({})", it.display_name, name))
                        .unwrap_or_else(|| name.clone())
                })
                .collect();
            lines.push(format!(
                "- {}: {}；参考装备: {}",
                d2buddy_meta::hero_short_name(&hint.enemy),
                hint.tags.join("/"),
                item_names.join("、")
            ));
        }
        if !lines.is_empty() {
            user.push_str(&format!(
                "\n敌方威胁与克制提示(由敌方技能与常见出装归纳，实际出装未知时仅作参考):\n{}",
                lines.join("\n")
            ));
        }
    }
    // 目标计时（当前版本刷新规则）：帮助模型判断该刷该游走还是该占点。
    if let Some(clock) = snapshot.clock_time {
        let t = d2buddy_core::objective_countdowns(clock);
        let mut parts = vec![
            format!("功能神符{}秒后", t.powerup_sec),
            format!("赏金{}秒后", t.bounty_sec),
            format!("智慧神龛{}秒后", t.wisdom_sec),
        ];
        if let Some(tor) = t.tormentor_first_sec {
            parts.push(format!("折磨者首刷{}秒后", tor));
        }
        user.push_str(&format!("\n目标计时: {}", parts.join(" ")));
    }
    // 当前已出装备的属性行（内部名保留以便模型对应中文俗称）。
    let item_lines: Vec<String> = snapshot
        .items
        .iter()
        .take(6)
        .filter_map(|name| {
            store.item(name).map(|it| {
                let attr = if it.attributes.is_empty() {
                    String::new()
                } else {
                    format!(": {}", it.attributes.iter().take(4).cloned().collect::<Vec<_>>().join("; "))
                };
                format!("{}({}){}", it.display_name, name, attr)
            })
        })
        .collect();
    if !item_lines.is_empty() {
        user.push_str(&format!("\n当前装备属性: {}", item_lines.join("；")));
    }
    ChatPrompt { system, user }
}

/// 构建赛后复盘提示词（长文本，Phase 1 先拼装接口，深度报告在 Phase 2 GUI 展示）。
pub fn build_postgame_chat_prompt(
    snapshot: &GameSnapshot,
    hero_meta: Option<&HeroMeta>,
    store: &MetaStore,
    enemy_heroes: &[String],
) -> ChatPrompt {
    let mut prompt = build_live_chat_prompt(snapshot, hero_meta, store, enemy_heroes);
    prompt.user.push_str(
        "\n请根据最终局势摘要写一份简短赛后复盘：\
         1) 本局关键转折点；2) 出装时机是否合理；3) 下一局可以改进的一件事。\
         每点一句话，不要复述装备白名单。",
    );
    prompt
}

/// BP 选人 prompt：注入双方阵容、禁用、以及按统计打分出的候选名单（附理由）。
/// 候选由 `MetaStore::recommend_heroes` 计算（胜率/对抗/组合/位置缺口），
/// prompt 明确约束只能从名单里选，避免模型凭记忆乱推荐。
pub fn build_bp_chat_prompt(
    snapshot: &GameSnapshot,
    store: &MetaStore,
    ally: &[String],
    enemy: &[String],
    banned: &[String],
    mode: &str,
    question: Option<&str>,
) -> ChatPrompt {
    let summary = d2buddy_core::summarize(snapshot, None);
    let mode_note = match mode {
        "turbo" => {
            "当前模式: 快速模式(Turbo)。胜率采用 Turbo 专属数据；对抗/组合为常规局口径，仅作弱参考。允许镜像选人。"
        }
        "allpick" => "当前模式: 全选(All Pick)。双方可以选相同英雄，镜像选人合法。",
        _ => "当前模式: 排位/队长模式。双方不能选相同英雄。",
    };
    let system = format!(
        "{SYSTEM_RULES}\n\
         当前补丁版本: {}\n\
         {mode_note}\n\
         你现在协助玩家在选人阶段挑英雄。只能从下方候选名单中推荐英雄，\
         理由必须引用名单里给出的胜率/对抗/组合数据，不要编造未给出的数字，\
         不要推荐已被 pick 或 ban 的英雄。",
        store.patch_version()
    );
    let short = |names: &[String]| -> String {
        if names.is_empty() {
            "无".to_string()
        } else {
            names
                .iter()
                .map(|n| d2buddy_meta::hero_short_name(n))
                .collect::<Vec<_>>()
                .join("/")
        }
    };
    let mut user = format!(
        "局势摘要:{summary}\n己方已选: {}\n敌方已选: {}\n已禁用: {}",
        short(ally),
        short(enemy),
        short(banned)
    );
    let candidates = store.recommend_heroes(ally, enemy, banned, Some(mode));
    if candidates.is_empty() {
        user.push_str("\n候选名单: 无（阵容已满或数据不足）");
    } else {
        user.push_str("\n候选名单（按综合评分排序）:");
        for c in &candidates {
            let display = store
                .hero(&c.hero)
                .map(|h| h.display_name.as_str())
                .unwrap_or("?");
            user.push_str(&format!(
                "\n- {}({}): {}",
                display,
                d2buddy_meta::hero_short_name(&c.hero),
                if c.reasons.is_empty() {
                    format!("评分{:.1}", c.score)
                } else {
                    format!("评分{:.1} 理由: {}", c.score, c.reasons.join("; "))
                }
            ));
        }
    }
    if let Some(q) = question {
        user.push_str(&format!("\n玩家语音提问: {q}"));
    }
    user.push_str("\n结合双方阵容选出最适合的一个英雄，用一到两句口语化的话给出选择和具体理由。");
    ChatPrompt { system, user }
}

/// 旧版单字符串入口（保持兼容：调试输出/Mock 解析路径）。
pub fn build_live_prompt(
    snapshot: &GameSnapshot,
    hero_meta: Option<&HeroMeta>,
    store: &MetaStore,
    enemy_heroes: &[String],
) -> String {
    build_live_chat_prompt(snapshot, hero_meta, store, enemy_heroes).to_flat_string()
}

/// 旧版单字符串入口（保持兼容）。
pub fn build_postgame_prompt(
    snapshot: &GameSnapshot,
    hero_meta: Option<&HeroMeta>,
    store: &MetaStore,
    enemy_heroes: &[String],
) -> String {
    build_postgame_chat_prompt(snapshot, hero_meta, store, enemy_heroes).to_flat_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2buddy_meta::MetaStore;

    fn test_store() -> MetaStore {
        MetaStore::load_from_str(
            r#"{"patch_version":"7.42a","valid_items":["bfury","manta","assault_cuirass","black_king_bar"],
                "items":{"bfury":{"display_name":"Battle Fury","cost":3900,
                        "attributes":["+ 50 Damage","+ 7.5 Health Regeneration"]},
                        "assault_cuirass":{"display_name":"Assault Cuirass","cost":5100,
                        "attributes":["+ 30 Armor"]},
                        "black_king_bar":{"display_name":"Black King Bar","cost":4050,
                        "attributes":["+ 24 Damage"],
                        "abilities":[{"type":"active","title":"Avatar","description":"60% magic resistance"}]}},
                "heroes":{"npc_dota_hero_antimage":{"display_name":"敌法师",
                "item_progression":{"core":["bfury","manta"]},"playstyle_notes":"先发育",
                "attributes":{"primary_attr":"agi","strength_base":21,"agility_base":25,
                              "intelligence_base":12,"base_attack_min":29,"base_attack_max":33,
                              "base_armor":2,"move_speed":315,"attack_range":150},
                "abilities":[{"name":"antimage_mana_void","display_name":"Mana Void",
                              "ultimate":true,"cooldowns":["100","85","70"],
                              "mana_costs":["225"],"description":"dmg per mana"}],
                "stats":{"win_rate":0.481,"pub_pick":365333,
                         "benchmarks":{"gold_per_min":608,"hero_damage_per_min":900},
                         "duration_win_rates":{"early":0.45,"mid":0.52,"late":0.55},
                         "lane_stats":[{"lane_role":1,"games":800,"win_rate":0.49},
                                       {"lane_role":2,"games":100,"win_rate":0.44}],
                         "item_popularity":[{"item":"bfury","stage":"mid","games":145},
                                            {"item":"manta","stage":"mid","games":94}]}},
                "npc_dota_hero_axe":{"display_name":"Axe",
                    "abilities":[
                      {"name":"axe_counter_helix","display_name":"Counter Helix","damage_type":"Physical","description":"spin damage"},
                      {"name":"axe_berserkers_call","display_name":"Berserker's Call","damage_type":"Physical","description":"taunt enemies to charge forward and blink nearby"}]}},
                "matchups":{"antimage>axe":{"games":62,"wins":27,"win_rate":0.435}}}"#,
        )
        .unwrap()
    }

    fn test_snapshot() -> GameSnapshot {
        let mut snap = GameSnapshot::default();
        snap.hero_name = Some("npc_dota_hero_antimage".into());
        snap.hero_level = Some(11);
        snap.clock_time = Some(720);
        snap.items = vec!["bfury".to_string()];
        snap
    }

    #[tokio::test]
    async fn mock_llm_returns_suggestion_with_summary() {
        let store = test_store();
        let enemies = vec!["npc_dota_hero_axe".to_string()];
        let prompt = build_live_prompt(&test_snapshot(), store.hero("npc_dota_hero_antimage"), &store, &enemies);
        assert!(prompt.contains("bfury"), "prompt must carry whitelist: {prompt}");
        let out = MockLlm.complete(&prompt).await.unwrap();
        assert!(out.contains("Mock教练"), "output: {out}");
        // 双消息路径经默认转发同样可用。
        let chat = build_live_chat_prompt(&test_snapshot(), store.hero("npc_dota_hero_antimage"), &store, &enemies);
        assert!(chat.system.contains("白名单"));
        assert!(chat.user.contains("局势摘要"));
        // 结构化属性/技能/当前装备属性都应注入 user prompt。
        assert!(chat.user.contains("主属性agi"), "user: {}", chat.user);
        assert!(chat.user.contains("Mana Void"), "user: {}", chat.user);
        assert!(chat.user.contains("Battle Fury"), "user: {}", chat.user);
        assert!(chat.user.contains("+ 50 Damage"), "user: {}", chat.user);
        assert!(chat.user.contains("胜率48.1%"), "user: {}", chat.user);
        assert!(chat.user.contains("较难打的对手"), "user: {}", chat.user);
        assert!(chat.user.contains("axe"), "user: {}", chat.user);
        // 分路分布 + 常见出装 + 敌方威胁（含克制装备）都应注入。
        assert!(chat.user.contains("分路分布"), "user: {}", chat.user);
        assert!(chat.user.contains("常见出装"), "user: {}", chat.user);
        assert!(chat.user.contains("敌方威胁"), "user: {}", chat.user);
        assert!(chat.user.contains("Assault Cuirass"), "user: {}", chat.user);
        assert!(chat.user.contains("目标计时"), "user: {}", chat.user);
        assert!(chat.user.contains("智慧神龛"), "user: {}", chat.user);
        let out2 = MockLlm.complete_chat(&chat).await.unwrap();
        assert!(out2.contains("Mock教练"));
    }

    #[test]
    fn bp_prompt_lists_candidates_excludes_banned() {
        let store = MetaStore::load_from_str(
            r#"{"patch_version":"7.42a","valid_items":[],
                "heroes":{
                  "npc_dota_hero_crystal_maiden":{"display_name":"Crystal Maiden",
                    "primary_roles":["Support"],"stats":{"win_rate":0.54,"pub_pick":1000}},
                  "npc_dota_hero_storm_spirit":{"display_name":"Storm Spirit",
                    "stats":{"win_rate":0.52,"pub_pick":1000}},
                  "npc_dota_hero_medusa":{"display_name":"Medusa",
                    "stats":{"win_rate":0.60,"pub_pick":1000}}
                },
                "matchups":{"crystal_maiden>axe":{"games":50,"wins":30,"win_rate":0.6}},
                "synergies":{"antimage+crystal_maiden":{"games":80,"wins":44,"win_rate":0.55}}}"#,
        )
        .unwrap();
        let snap = GameSnapshot {
            game_state: Some("DOTA_GAMERULES_STATE_HERO_SELECTION".into()),
            ..Default::default()
        };
        let prompt = build_bp_chat_prompt(
            &snap,
            &store,
            &["npc_dota_hero_antimage".into()],
            &["npc_dota_hero_axe".into()],
            &["npc_dota_hero_medusa".into()],
            "ranked",
            Some("我玩什么好"),
        );
        assert!(prompt.user.contains("Crystal Maiden"), "user: {}", prompt.user);
        assert!(prompt.user.contains("玩家语音提问: 我玩什么好"), "user: {}", prompt.user);
        let candidates_section = prompt
            .user
            .split("候选名单")
            .nth(1)
            .unwrap_or("");
        assert!(
            !candidates_section.contains("Medusa"),
            "banned hero must not be a candidate: {candidates_section}"
        );
    }

    #[tokio::test]
    async fn mock_stream_sends_one_chunk() {
        let (tx, mut rx) = mpsc::channel(4);
        let out = MockLlm.complete_stream("局势摘要:x", tx).await.unwrap();
        let chunk = rx.recv().await.unwrap();
        assert_eq!(chunk, out);
    }

    #[tokio::test]
    async fn unconfigured_llm_errors() {
        assert!(UnconfiguredLlm.complete("x").await.is_err());
        assert!(UnconfiguredLlm.complete_chat(&ChatPrompt::user_only("x")).await.is_err());
    }

    #[test]
    fn missing_env_key_is_clear_error() {
        let err = HttpLlmConfig::from_env(
            "http://127.0.0.1:9/v1",
            "test-model",
            Some("D2BUDDY_TEST_KEY_DEFINITELY_UNSET_X7Q9"),
        );
        assert!(err.is_err(), "missing env key must error, got {err:?}");
        // 不给环境变量名 = 免鉴权模式（本地 Ollama），允许构造。
        let cfg = HttpLlmConfig::from_env("http://127.0.0.1:11434/v1/", "llama3", None).unwrap();
        assert_eq!(cfg.base_url, "http://127.0.0.1:11434/v1", "trailing slash trimmed");
        assert!(cfg.api_key.is_none());
    }

    #[test]
    fn sse_delta_parsing() {
        assert_eq!(
            parse_sse_delta(r#"data: {"choices":[{"delta":{"content":"狂战"}}]}"#).as_deref(),
            Some("狂战")
        );
        assert_eq!(parse_sse_delta("data: [DONE]"), None);
        assert_eq!(parse_sse_delta(""), None);
        assert_eq!(parse_sse_delta(": keep-alive"), None);
        assert_eq!(parse_sse_delta("data: not-json"), None);
    }

    /// 本地假 LLM 服务器：按 stream 标志返回普通 JSON 或 SSE，并校验请求体。
    async fn spawn_fake_llm_server() -> String {
        use axum::{routing::post, Json, Router};
        async fn handler(Json(body): Json<serde_json::Value>) -> axum::response::Response {
            use axum::response::IntoResponse;
            assert_eq!(body["model"], "fake-model");
            if body["stream"] == true {
                let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"先出\"}}]}\n\n\
                           data: {\"choices\":[{\"delta\":{\"content\":\"狂战再说\"}}]}\n\n\
                           data: [DONE]\n\n";
                ([("content-type", "text/event-stream")], sse).into_response()
            } else {
                Json(serde_json::json!({
                    "choices": [{"message": {"content": "完整回答：先狂战"}}]
                }))
                .into_response()
            }
        }
        let app = Router::new().route("/v1/chat/completions", post(handler));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}/v1")
    }

    #[tokio::test]
    async fn http_llm_nonstream_and_stream_against_local_fake() {
        let base = spawn_fake_llm_server().await;
        let llm = HttpLlm::new(HttpLlmConfig {
            base_url: base,
            model: "fake-model".into(),
            api_key: None,
            timeout_secs: 10,
            temperature: 0.3,
        })
        .unwrap();

        let out = llm.complete_chat(&ChatPrompt::user_only("出什么装?")).await.unwrap();
        assert_eq!(out, "完整回答：先狂战");

        let (tx, mut rx) = mpsc::channel::<String>(16);
        let streamed = llm.complete_chat_stream(&ChatPrompt::user_only("出什么装?"), tx).await.unwrap();
        assert_eq!(streamed, "先出狂战再说");
        let mut collected = String::new();
        while let Ok(tok) = rx.try_recv() {
            collected.push_str(&tok);
        }
        assert_eq!(collected, streamed, "channel tokens must concatenate to the full text");
    }
}
