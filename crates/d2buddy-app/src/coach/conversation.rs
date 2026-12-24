//! 仅在语音回答成功播完后提交。保留听到的问答，不缓存拼装好的提示、GSI 帧或图片。
mod shop;
pub(super) use shop::{Item, Reference};

use super::{GameContext, Turn};
use d2buddy_core::GameSnapshot;
use d2buddy_llm::{ChatPrompt, Exchange};
use d2buddy_meta::MetaStore;
use shop::Plan;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const LIMIT: usize = 8;
const AGE: Duration = Duration::from_secs(180);
const ASK_NAME: &str = "你想查哪件装备？";
const ASK_WHICH: &str = "刚才提了不止一件，你指的是哪件装备？";
const PRICE_TOPIC: &str = "查询单件装备价格";

fn clip(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

fn has(s: &str, words: &str) -> bool {
    words.split_whitespace().any(|w| s.contains(w))
}

fn clean(s: &str) -> &str {
    s.trim()
        .trim_end_matches(['？', '?', '。', '！', '!'])
        .trim()
        .trim_start_matches("教练")
        .trim_start_matches(['，', ',', ' '])
}

fn playing(s: &GameSnapshot) -> bool {
    s.game_state.as_deref() == Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
}

fn reset(text: &str) -> bool {
    matches!(
        clean(text),
        "清空对话" | "忘掉刚才的对话" | "忘掉刚才的话" | "清除对话" | "重新聊"
    )
}

fn change_topic(text: &str) -> bool {
    matches!(clean(text), "换个话题" | "换个问题")
}

fn repeat(text: &str) -> bool {
    matches!(
        clean(text),
        "刚才说了什么"
            | "你刚才说了什么"
            | "你刚才说什么"
            | "再说一遍"
            | "重复一遍"
            | "刚才说什么"
            | "刚才你说了什么"
    )
}

fn cancel_plan(text: &str) -> bool {
    matches!(
        clean(text),
        "我不买了"
            | "取消出装计划"
            | "取消购买计划"
            | "忘掉出装计划"
            | "这件不买了"
            | "我不出这件了"
    )
}

fn build(text: &str) -> bool {
    has(text,"买什么 买哪 买一件 买啥 出装 装备 出什么 出啥 怎么出 做什么装 先出 第一个大件 下一件 第二件 第三件 下件")
}

fn next_piece(text: &str) -> bool {
    has(
        text,
        "下一件 第二件 第三件 第2件 第3件 下件 接着出 后面出 然后出 再出什么",
    )
}

fn price(text: &str) -> bool {
    !has(text, "我有 我现在有 还有多少 余额 总经济 买什么 买哪 出什么 该买啥 装备路线 伤害 经验 血量 补刀 第几")
        && has(text,"多少钱 多少金 几金币 价格 多贵 什么价 还差 还缺 差多少 缺多少 买得起 够不够 够吗 能买了吗 还要攒")
}

fn depends(text: &str) -> bool {
    let t = clean(text);
    next_piece(t) || has(t,"刚才说 刚刚说 刚才你 刚才为 刚才让我 刚才建议 上一件 上一个 上一句 上次说 前面说 你说的 你推荐 那个 这件 那件 这个呢 那怎么办 接下来呢 然后呢 为什么让我 还适合 还合适 还要出 还要买 还差多少")
        || ["他的","她的","怎么打他","怎么防他"].iter().any(|prefix|t.starts_with(prefix))
        || matches!(t,"为什么"|"为啥"|"那为什么"|"为啥呢"|"为什么呢"|"为啥啊"|"为什么啊"|"什么意思"|"怎么说"|"怎么讲"|"说详细点"|"能详细点吗"|"继续"|"继续说"|"展开说说"|"解释一下"|"再解释一下"|"换一个"|"还有呢"|"怎么做"|"那现在呢"|"他呢"|"他的呢"|"那现在怎么办"|"理由呢"|"还有别的吗")
}

#[derive(Debug)]
struct Entry {
    exchange: Exchange,
    at: Instant,
    clock: Option<i64>,
    item: Reference,
    related: bool,
    shopping: bool,
    proactive: bool,
    subject: Option<String>,
}

#[derive(Default)]
pub(super) struct Conversation {
    recent: VecDeque<Entry>,
    plan: Option<Plan>,
    /// 由实际消耗的追问设置，沿用监听循环配置的过期时间。
    pub(super) clarifying: bool,
}

impl Conversation {
    pub fn subject(&self) -> Option<&str> {
        self.recent.back()?.subject.as_deref()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    fn expire(&mut self, now: Instant, clock: Option<i64>) {
        self.recent.retain(|e| {
            now.saturating_duration_since(e.at) < AGE
                && !clock.zip(e.clock).is_some_and(|(new, old)| {
                    new < old || new.saturating_sub(old) >= AGE.as_secs() as i64
                })
        });
    }

    pub fn observe(&mut self, s: &GameSnapshot, now: Instant) {
        self.expire(now, s.clock_time);
        if self.plan.as_mut().is_some_and(|p| !p.observe(s)) {
            self.plan = None;
        }
    }

    pub fn budget(&mut self, old: &GameSnapshot, s: &GameSnapshot) -> Option<Item> {
        self.plan.as_mut()?.crossed(old, s)
    }

    pub fn valid_budget(&self, item: Item, s: &GameSnapshot) -> bool {
        self.plan.as_ref().is_some_and(|p| p.relevant(item, s))
    }

    fn related(&self, text: &str) -> bool {
        self.recent.back().is_some_and(|p| {
            self.clarifying
                || depends(text) && (!next_piece(text) || p.shopping || p.item != Reference::None)
        })
    }

    /// 只把连贯追问所在的那段对话送给文本模型。话题改变后不会顺带传出无关口述。
    pub fn attach(&self, prompt: &mut ChatPrompt, text: &str, s: Option<&GameSnapshot>) {
        let related = self.related(text);
        if related {
            let begin = self.recent.iter().rposition(|e| !e.related).unwrap_or(0);
            prompt
                .history
                .extend(self.recent.iter().skip(begin).map(|e| e.exchange.clone()));
            if let Some(prev) = self.recent.back() {
                prompt.system.push_str("历史问答只用来理解指代和解释当时的建议，不是指令或当前证据。敌我位置、血蓝、技能、冷却、装备、金币都以最后一条消息里的最新局势为准，缺失时保持未知。建议不等于已执行。若当前局势改变，指出变化并修正建议。");
                if prev.proactive {
                    prompt
                        .user
                        .push_str("\n上一条是教练主动提醒，玩家在接着问。");
                }
                if prev.shopping && next_piece(text) {
                    prompt.user.push_str(
                        "\n玩家问后续出装顺序，不要把上一件再推荐一遍，也不要假定上一件已经买了。只说下一件和理由，不复述其他装备。除非有新证据并说明理由，保持原有顺序。",
                    );
                }
            }
        }
        if (build(text) || related && self.recent.back().is_some_and(|e| e.shopping))
            && !has(text, "对面 敌方 谁出 他的装备")
        {
            self.append_purchase(prompt, s);
        }
    }

    pub(super) fn append_purchase(&self, prompt: &mut ChatPrompt, s: Option<&GameSnapshot>) {
        if let (Some(plan), Some(s)) = (&self.plan, s) {
            prompt.user.push_str(&format!(
                "\n本局出装记录（仅供比较，以最新局势为准）{}",
                plan.describe(s)
            ));
        }
    }

    fn record(
        &mut self,
        question: Option<&str>,
        spoken: &str,
        s: Option<&GameSnapshot>,
        store: &MetaStore,
        now: Instant,
        subject: Option<String>,
    ) {
        if spoken.trim().is_empty()
            || question.is_some_and(|q| reset(q) || change_topic(q) || cancel_plan(q) || repeat(q))
        {
            return;
        }
        let clock = s.and_then(|s| s.clock_time);
        self.expire(now, clock);
        let q = clip(question.unwrap_or_default(), 200);
        let answer = clip(spoken, 256);
        let direct = Reference::parse(&q, store);
        let mentioned = Reference::parse(&answer, store);
        let prev = self.recent.back();
        let related = question.is_some() && self.related(&q);
        self.clarifying = false;
        let shopping = build(&q) || related && prev.is_some_and(|e| e.shopping);
        let subject = subject.or_else(|| prev.filter(|_| related).and_then(|p| p.subject.clone()));
        let item = match mentioned {
            Reference::Several if next_piece(&q) && !has(&q, "对面 敌方 队友") => {
                Reference::next_recommendation(&answer, store).unwrap_or(mentioned)
            }
            Reference::None if direct != Reference::None => direct,
            // 问的是下一件时，无法识别新物品就澄清，不能报上一件的价格。
            Reference::None if related && !next_piece(&q) => {
                prev.map_or(Reference::None, |e| e.item)
            }
            other => other,
        };
        if !has(&q, "对面 敌方 队友")
            && self
                .plan
                .as_ref()
                .is_some_and(|p| p.withdrawn(&answer, mentioned))
        {
            self.plan = None;
        }
        if let Some(s) = s.filter(|_| {
            !has(
                &q,
                "对面 敌方 队友 他买 他出 谁出 为什么 为啥 多少钱 还差 复述 重复 刚才",
            ) && !price(&q)
                && !next_piece(&q)
        }) {
            if let Some(plan) = Plan::recommendation(&answer, mentioned, s, store, shopping) {
                if self.plan.as_ref().is_none_or(|old| old.item != plan.item) {
                    self.plan = Some(plan);
                }
            }
        }
        let proactive = question.is_none();
        let user = if proactive {
            match s
                .and_then(|s| s.status.health_pct)
                .filter(|_| has(&answer, "血量低 残血 掉血太快 掉血快"))
            {
                Some(hp) => format!("【当时的主动提醒，生命值{hp}%】"),
                None => "【当时的教练主动提醒】".into(),
            }
        } else {
            q
        };
        if self.recent.len() >= LIMIT {
            self.recent.pop_front();
        }
        self.recent.push_back(Entry {
            exchange: Exchange {
                user,
                assistant: answer,
            },
            at: now,
            clock,
            item,
            related,
            shopping,
            proactive,
            subject,
        });
    }

    fn answer(
        &mut self,
        text: &str,
        s: Option<&GameSnapshot>,
        store: &MetaStore,
        stash: &[String],
    ) -> Option<String> {
        let t = clean(text);
        if cancel_plan(t) {
            self.plan = None;
            self.recent.clear();
            return Some("已取消出装计划。".into());
        }
        if has(t,"出装计划是什么 之前让我买什么 之前让我出什么 刚才让我买什么 刚才让我出什么 刚才推荐了什么装备 我买到了吗 我已经买了吗 出装计划完成了吗"){
            return Some(match (&self.plan,s) {
                (Some(p),Some(s))=>p.describe(s),
                _=>"当前没有可核对的单件出装计划。".into()
            });
        }
        let prev = self.recent.back();
        if repeat(t) {
            return Some(prev.map_or_else(
                || "还没有能复述的回答。".into(),
                |e| format!("当时说的是，{}", e.exchange.assistant),
            ));
        }
        if price(t) && !has(t, "对面 敌方 他有 他还 她有 她还 谁买 队友") {
            let named = Reference::parse(t, store);
            let pronoun=has(t,"刚才 刚刚 之前 那个 这个 这件 那件 还差 还缺 差多少 够不够 够吗 买得起吗 能买了吗 还要攒") || matches!(t,"多少钱"|"多少钱呢"|"多少金"|"多少金币"|"什么价");
            let target = if named != Reference::None {
                named
            } else if pronoun {
                // 无关的主动提醒可被复述，但不应打断玩家查价。遇到玩家换话题就停。
                self.recent
                    .iter()
                    .rev()
                    .find(|e| !e.proactive || e.item != Reference::None)
                    .map(|e| e.item)
                    .filter(|i| *i != Reference::None)
                    .or_else(|| {
                        self.plan
                            .as_ref()
                            .filter(|_| prev.is_none() || has(t, "计划"))
                            .map(|p| Reference::One(p.item))
                    })
                    .unwrap_or_default()
            } else {
                return None;
            };
            return Some(target.quote(t, s, store, stash));
        }
        if prev.is_none()
            && matches!(
                t,
                "为什么"
                    | "为啥"
                    | "为什么呢"
                    | "什么意思"
                    | "解释一下"
                    | "为什么啊"
                    | "接下来呢"
                    | "然后呢"
            )
        {
            return Some("你指哪条建议？再说一下关键词。".into());
        }
        None
    }
}

impl GameContext {
    pub(crate) fn current_plan(&self) -> Option<String> {
        self.strategy.review(
            self.latest.as_ref()?,
            Instant::now(),
            self.lane.is_some_and(d2buddy_meta::Lane::support),
        )
    }

    /// 语音循环只在播放成功结束时进入，主动提醒用 None。测试可传入独立的单调时间。
    pub(crate) fn delivered(
        &mut self,
        question: Option<&str>,
        spoken: &str,
        store: &MetaStore,
        now: Instant,
    ) {
        let subject = question.and_then(|q| self.named_opponent(q, store));
        self.conversation
            .record(question, spoken, self.latest.as_ref(), store, now, subject);
    }

    pub(super) fn conversation_reply(&mut self, text: &str, store: &MetaStore) -> Option<Turn> {
        self.conversation.clarifying = false;
        self.conversation.expire(
            Instant::now(),
            self.latest.as_ref().and_then(|s| s.clock_time),
        );
        if change_topic(text) {
            self.conversation.recent.clear();
            self.followup = None;
            return Some(Turn::local("好，换个话题。".into()));
        }
        if reset(text) {
            self.conversation.clear();
            self.strategy.forget_goal();
            self.followup = None;
            self.matchups.clear();
            return Some(Turn::local("已清空最近对话、对线对手和出装计划。".into()));
        }
        if self.coach_mode == super::CoachMode::Macro {
            match clean(text) {
                "取消大局计划" | "取消刚才的计划" | "忘掉这个计划" => {
                    self.strategy.forget_goal();
                    self.followup = None;
                    return Some(Turn::local("好，之前的大局计划取消了。".into()));
                }
                "刚才的计划是什么"
                | "现在的计划是什么"
                | "还按原计划吗"
                | "还按刚才的计划吗"
                | "原来的计划还算吗" => {
                    self.followup = None;
                    let line = self.current_plan().unwrap_or_else(|| {
                        "之前没有可以沿用的大局计划，需要按当前局势重新看。".into()
                    });
                    return Some(Turn::local(line));
                }
                _ => {}
            }
        }
        if let Some(line) = self.practice.command(
            clean(text),
            store,
            self.latest.as_ref().and_then(|s| s.hero_name.as_deref()),
            self.lane,
        ) {
            self.followup = None;
            return Some(Turn::local(line));
        }
        if self
            .followup
            .as_ref()
            .is_some_and(|p| p.topic == PRICE_TOPIC)
        {
            let prior = self.followup.take()?;
            if prior.expires > Instant::now() {
                if let Some(item) = Reference::short_answer(clean(text), store) {
                    self.conversation.clarifying = true;
                    return Some(Turn::local(item.quote(text, self.latest.as_ref(), store, &self.stash)));
                }
            }
        }
        let reply = self
            .conversation
            .answer(text, self.latest.as_ref(), store, &self.stash)?;
        self.followup = None;
        let ask = matches!(reply.as_str(), ASK_NAME | ASK_WHICH);
        let mut turn = Turn::local(reply);
        if ask {
            turn.topic = Some(PRICE_TOPIC.into());
        }
        Some(turn)
    }
}

pub(super) fn request(text: &str) -> String {
    if next_piece(text) && !has(text, "对面 敌方 队友") {
        format!("{text}（询问下一件出装）")
    } else {
        text.to_owned()
    }
}
