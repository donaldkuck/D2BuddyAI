//! 文本与聆听模式共用的教练判断，不依赖语音设备。
mod alerts;
mod build;
#[cfg(any(feature = "voice-local", test))]
mod conversation;
mod growth;
mod lanes;
mod matchups;
mod panel;
mod practice;
mod rotations;
mod strategy;
mod tactics;
mod tempo;
pub(super) use alerts::{AlertQueue, Ticket};

pub(crate) fn write_dashboard(
    history: &Path,
    store: &MetaStore,
) -> anyhow::Result<(std::path::PathBuf, usize)> {
    practice::Practice::write_dashboard_files(history, store)
}

pub(crate) fn practice_record_count(path: &Path) -> usize {
    practice::practice_record_count(path)
}
use d2buddy_core::{
    GameEvent, GameSnapshot, StateMachine, TriggerConfig, STATE_HERO_SELECTION, STATE_POST_GAME,
};
use d2buddy_gsi::{DraftInfo, GsiPayload};
use d2buddy_llm::{
    build_bp_chat_prompt, build_live_chat_prompt, build_postgame_chat_prompt, ChatPrompt,
};
use d2buddy_meta::MetaStore;
use d2buddy_vision::Focus;
use std::path::Path;
use std::time::Instant;
#[cfg(feature = "replay")]
pub(super) use strategy::PlanKind;

pub(super) fn invalid_item(text: &str, store: &MetaStore) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("圆盾")
        || lower.contains("stout shield")
        || lower.contains("stout_shield")
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|id| id.starts_with("item_"))
            .any(|id| !store.is_valid_item(id.trim_start_matches("item_")))
}

pub(super) fn denies_skills(text: &str) -> bool {
    ["没学技能", "未学技能", "还没加点", "没有学习技能"]
        .iter()
        .any(|phrase| text.contains(phrase))
}

const OPENING_TOPIC: &str = "开局如何对线和加点";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CoachMode {
    #[default]
    Macro,
    Detailed,
}

#[derive(Debug)]
enum Reply {
    Purchase,
    Model,
    LevelOrItem,
    Plan(strategy::Plan),
    LaneLesson,
    Fight(tactics::FightCall),
    Guidance(tempo::Guidance),
    Counter(matchups::Reminder),
    #[cfg(any(feature = "voice-local", test))]
    Budget(conversation::Item),
    #[cfg(any(feature = "voice-local", test))]
    Scene {
        view: Option<matchups::View>,
        ask_cover: Option<&'static str>,
    },
    Report(String),
}

/// 一次建议最多需要一张截图。topic 仅用于教练追问后的一次简短补充。
#[derive(Debug)]
pub(super) struct Turn {
    pub prompt: ChatPrompt,
    pub focus: Option<Focus>,
    /// 玩家补充战况时不重复截图，但回答仍需在新的危险出现时取消。
    #[cfg_attr(not(any(feature = "voice-local", test)), allow(dead_code))]
    pub live_decision: bool,
    reply: Reply,
    #[cfg_attr(not(any(feature = "voice-local", test)), allow(dead_code))]
    pub topic: Option<String>,
}

impl Turn {
    #[cfg(feature = "replay")]
    pub(super) fn replay_plan(&self) -> Option<(&str, PlanKind, bool)> {
        let Reply::Plan(plan) = &self.reply else {
            return None;
        };
        Some((plan.line.as_deref()?, plan.kind, plan.from_cases))
    }

    pub(super) fn local(line: String) -> Self {
        Self {
            reply: Reply::Report(line.clone()),
            ..Self::plain(ChatPrompt::user_only(line))
        }
    }

    #[cfg(any(feature = "voice-local", test))]
    pub fn observe_enemies(&mut self, names: &[String]) {
        if let Reply::Scene {
            view: Some(view), ..
        } = &self.reply
        {
            if let Some(hint) = view.frame_hint(names) {
                self.prompt.user.push_str(&format!("\n{hint}"));
            }
        }
    }

    pub(super) fn plain(prompt: ChatPrompt) -> Self {
        Self {
            prompt,
            reply: Reply::Model,
            live_decision: false,
            focus: None,
            topic: None,
        }
    }

    pub fn observe_fight(&mut self, scene: d2buddy_vision::FightScene, tower_group: bool) {
        use d2buddy_vision::FightScene;
        use tactics::FightCall;
        if let Reply::Plan(plan) = &mut self.reply {
            plan.observe(scene, tower_group);
            return;
        }
        #[cfg(any(feature = "voice-local", test))]
        if let Reply::Scene { ask_cover, .. } = &mut self.reply {
            if scene != FightScene::Unknown || tower_group {
                *ask_cover = None;
            }
        }
        let Reply::Fight(call) = &mut self.reply else {
            return;
        };
        *call = match *call {
            FightCall::Position(_) => FightCall::Position(scene),
            FightCall::CheckTower
                if matches!(
                    scene,
                    FightScene::UnderAttack | FightScene::EnemyWithoutCover
                ) =>
            {
                FightCall::Position(scene)
            }
            FightCall::CheckTower if tower_group => FightCall::Pressure,
            _ => return,
        };
    }

    fn fight(desc: String, call: tactics::FightCall) -> Self {
        Self {
            prompt: ChatPrompt::user_only(desc),
            focus: matches!(
                call,
                tactics::FightCall::CheckTower | tactics::FightCall::Position(_)
            )
            .then_some(Focus::Scene),
            reply: Reply::Fight(call),
            live_decision: false,
            topic: None,
        }
    }

    pub(super) fn is_purchase(&self) -> bool {
        matches!(self.reply, Reply::Purchase)
    }

    pub(super) fn needs_model(&self) -> bool {
        match &self.reply {
            Reply::Purchase | Reply::Model | Reply::LevelOrItem | Reply::LaneLesson => true,
            #[cfg(any(feature = "voice-local", test))]
            Reply::Scene {
                ask_cover: None, ..
            } => true,
            _ => false,
        }
    }

    pub async fn stream(
        &self,
        llm: &dyn d2buddy_llm::TextLlm,
        tx: tokio::sync::mpsc::Sender<String>,
    ) -> anyhow::Result<String> {
        let line = match &self.reply {
            Reply::Plan(plan) => {
                let Some(line) = &plan.line else {
                    return Ok(String::new());
                };
                line.clone()
            }
            Reply::Purchase | Reply::Model | Reply::LevelOrItem | Reply::LaneLesson => {
                return llm.complete_chat_stream(&self.prompt, tx).await
            }
            Reply::Fight(call) => call.advice(),
            Reply::Guidance(guidance) => guidance.line(),
            Reply::Counter(hint) => hint.line.clone(),
            #[cfg(any(feature = "voice-local", test))]
            Reply::Budget(item) => format!("{}的全价已经够了，先确认还适合这局再买。", item.title),
            #[cfg(any(feature = "voice-local", test))]
            Reply::Scene {
                ask_cover: Some(question),
                ..
            } => (*question).into(),
            #[cfg(any(feature = "voice-local", test))]
            Reply::Scene { .. } => return llm.complete_chat_stream(&self.prompt, tx).await,
            Reply::Report(line) => line.clone(),
        };
        tx.send(line.clone()).await?;
        Ok(line)
    }

    #[cfg(any(feature = "voice-local", test))]
    pub fn allow_clarification(&mut self) {
        if self.topic.is_none() {
            return;
        }
        self.prompt.system.push_str(
            "先用实时数据和画面回答。只有关键信息仍缺失、会改变建议且玩家可能知道时，\
             先给保守动作，再用一个简短问题请玩家口头补充，最后以中文问号结尾。\
             不要反问原题，不要要求截图或操作菜单。信息足够就直接给建议。",
        );
        if self.topic.as_deref() == Some(OPENING_TOPIC)
            && self.prompt.user.contains("玩家尚未说明本局分工")
        {
            self.prompt.user.push_str("\n先说一句不依赖位置的安全站位建议，未知分工时不要叫玩家抢补刀。随后只问“你这局打几号位？”");
        } else if self.focus == Some(Focus::EnemyItems) {
            self.prompt.user.push_str(
                "\n这是可以直接对话的场景。如果没有目标英雄的 enemy_items 且我没提供装备证据，\
                 先说明无法确认并给一个保守动作，再问我一个能口头回答的具体问题，必须以问号结尾。\
                 例如询问我是否看到过目标开这个装备；不要让我去查物品栏。",
            );
        }
    }
}

#[cfg(any(feature = "voice-local", test))]
struct Followup {
    topic: String,
    question: String,
    expires: Instant,
}

/// 提问时只补影响决策的缺口。明确要求看画面时优先，已有硬性限制时可直接答。
#[cfg(any(feature = "voice-local", test))]
fn question_focus(text: &str, snapshot: Option<&GameSnapshot>, guide: bool) -> Option<Focus> {
    let text = text.to_lowercase();
    let asks = |terms: &str| terms.split_whitespace().any(|term| text.contains(term));
    let hud_if = |missing: bool| missing.then_some(Focus::Hud);

    if asks("死因 怎么死 谁杀 伤害来源 死亡面板 怎么被秒") {
        return Some(Focus::Death);
    }
    if (asks("对面 敌方 敌人 他 谁出")
        && asks("装备 出装 出了 出没 什么装 黑皇 bkb 跳刀 物品 道具"))
        || asks("谁有黑皇 谁开过黑皇 谁开过bkb 谁有bkb 出了黑皇 出了bkb 有黑皇吗 有bkb吗")
    {
        return Some(Focus::EnemyItems);
    }
    if !asks("截图 看画面 屏幕 小地图 场上 视野 附近 tp 传送 回城")
        && tactics::Lesson::parse(&text).is_some()
    {
        let needs_scene =
            tactics::Lesson::live(&text) && snapshot.is_none_or(|s| s.alive != Some(false));
        return needs_scene.then_some(Focus::Scene);
    }
    if asks("截图 看画面 屏幕 小地图 场上 兵线 附近有 视野 在哪儿 在哪里 对面有谁")
    {
        return Some(Focus::Scene);
    }
    if asks("tp 回城 传送") {
        if let Some(s) = snapshot {
            if s.alive == Some(false) {
                return None;
            }
            let tp = s
                .status
                .active_slots
                .iter()
                .find(|i| i.name.as_deref() == Some("tpscroll"));
            if let Some(tp) = tp {
                if tp.cooldown.is_some_and(|cd| cd > 0)
                    || tp.charges == Some(0)
                    || tp.can_cast == Some(false)
                {
                    return None;
                }
                if tp.can_cast == Some(true) {
                    return asks("支援 救 安全 打团 守塔").then_some(Focus::Scene);
                }
            }
        }
        return Some(Focus::Hud);
    }
    // 只问历史路线时不因出现“中路”“技能”等字眼申请额外画面。
    if guide
        && !asks("血量 蓝量 冷却 多少蓝 这波 能打 开团 位置 附近 抢 游走 抓人 越塔 支援 该撤")
        && !(asks("对线 换血") && asks("现在 当前 眼下 这个"))
    {
        return None;
    }
    if asks("金币 多少钱 多少金 买什么 出什么 买哪 买得起 有多少钱 买啥 出啥")
    {
        return hud_if(snapshot.and_then(|s| s.gold).is_none());
    }
    // “这点血量能反打吗”需要现场，“我还有多少血”只查数字。
    if asks("血量低 低血量 残血 血少")
        && asks("一定 一般 总是 是不是都 什么时候 怎么判断")
        && !asks("这波 当前 现在 我该 眼下")
    {
        return None;
    }
    if combat_decision(&text) {
        return snapshot
            .is_none_or(|s| s.alive != Some(false))
            .then_some(Focus::Scene);
    }
    if asks("血量 多少血 多少蓝 魔法值 蓝量 生命值") {
        return hud_if(snapshot.is_none_or(|s| {
            (asks("血 生命") && s.status.health_pct.is_none())
                || (asks("蓝 魔法") && s.status.mana_pct.is_none())
        }));
    }
    if asks("复活") {
        return hud_if(snapshot.is_none_or(|s| {
            s.alive.is_none() || (s.alive == Some(false) && s.status.respawn_seconds.is_none())
        }));
    }
    if asks("几级 多少级 补刀多少 多少补刀 几分钟 游戏时间 反补多少 多少反补 反补几个 几个反补")
    {
        return hud_if(snapshot.is_none_or(|s| {
            (asks("级") && s.hero_level.is_none())
                || (asks("补刀") && s.last_hits.is_none())
                || (asks("反补") && s.denies.is_none())
                || (asks("几分钟 游戏时间") && s.clock_time.is_none())
        }));
    }
    if asks("冷却 转好 还有几秒 好了吗 cd好") || (asks("大招 技能") && !asks("开团 先手 进场"))
    {
        let known = asks("大招")
            && snapshot.is_some_and(|s| {
                s.status.abilities.iter().any(|slot| {
                    slot.ultimate == Some(true)
                        && (slot.level == Some(0)
                            || slot.cooldown.is_some_and(|n| n > 0)
                            || slot.can_cast.is_some())
                })
            });
        return hud_if(!known);
    }
    if snapshot.is_some_and(|s| s.alive == Some(false)) {
        return None;
    }
    if asks("阵容 选谁 禁了 选人 选什么英雄") {
        return Some(Focus::Draft);
    }
    let tactical = asks("队友 对面 能开 能不能 打团 干嘛 支援 先手 能打 要打 能上 能去 能救 该不该 要不要 能否")
        || (strategy::wants_plan(&text) && asks("这局 这把 接下来 下一步 现在 这波 该 哪路"))
        || asks("抓人 推进 该撤 抢 开团 该做什么 去哪里 该去哪 安全 越塔 这波 打盾 肉山 怎么打 怎么走 控符 游走 团战 gank")
        || asks("现在 这局 这边 当前 眼下 这把 中路 上路 下路");
    tactical.then_some(Focus::Scene)
}

#[cfg(any(feature = "voice-local", test))]
fn bare_fight_question(text: &str) -> bool {
    // 仅匹配没有提供现场细节的短问句，让含有敌我描述的口述继续由模型判断。
    let mut t = text.trim().trim_end_matches(['？', '?', '。', '！']);
    for prefix in [
        "教练",
        "你看看",
        "我",
        "现在",
        "面前",
        "这波",
        "这个血量",
        "这点血",
        "残血",
    ] {
        t = t
            .strip_prefix(prefix)
            .unwrap_or(t)
            .trim_start_matches(['，', ',', ' ']);
    }
    matches!(
        t,
        "能打吗"
            | "能不能打"
            | "还能打吗"
            | "打不打"
            | "能反打吗"
            | "能不能反打"
            | "还能反打吗"
            | "要不要反打"
            | "能上吗"
            | "能先手吗"
            | "要不要撤"
            | "该撤吗"
            | "要撤吗"
            | "要不要跑"
            | "该跑吗"
            | "要跑吗"
            | "要不要退"
    )
}

#[cfg(any(feature = "voice-local", test))]
pub(super) fn combat_decision(text: &str) -> bool {
    let asks = |terms: &str| terms.split_whitespace().any(|word| text.contains(word));
    bare_fight_question(text) || !asks("刚才为什么 刚才为啥 为什么让我 为什么叫我 上一波 复盘 什么时候 一般 如何判断")
        && (asks("能反打 反打吗 可以反打 能打吗 该撤 要撤 撤吗 撤不撤 要跑 该跑 跑吗 该退 要退 退吗 还能打 能上吗 能开团 能先手 能反杀 能不能打 打不打")
            || (asks("这波 现在 当前 眼下 我该 我要 队友在 残血 血量") && asks("反打 反杀 追不追 能打 怎么打 打团 先手 开团 进场 撤 跑 换血 留下 逃 留在 接团 继续打")))
}

/// 只给打法问题补机制。买装、传送和查数字各有自己的判断依据。
#[cfg(any(feature = "voice-local", test))]
fn asks_for_tactics(text: &str) -> bool {
    let text = text.to_lowercase();
    let asks = |terms: &str| terms.split_whitespace().any(|term| text.contains(term));
    !asks("tp 传送 回城 买 装备 出装 出什么 出啥 怎么出 金币 多少钱 只报 多少秒 几秒")
        && (combat_decision(&text) || asks("技能 加点 大招 连招 打法 怎么用 怎么打 怎么玩 怎么走 干嘛 干啥 该做什么 该去哪 要不要上")
            || asks("先手 开团 团战 打团 进场 能上 能打 抓人 游走 支援 对线 控符 该撤 这波 gank"))
}

#[cfg(any(feature = "voice-local", test))]
fn immediate_purchase(transcript: &str) -> bool {
    transcript.contains("买得起")
        || (["现在", "目前", "眼下"]
            .iter()
            .any(|s| transcript.contains(s))
            && ["买什么", "买啥", "买哪", "出什么", "出啥", "买一件"]
                .iter()
                .any(|s| transcript.contains(s)))
}

/// 构建玩家提问的语音回答 prompt（可选带入当前局势摘要）。
#[cfg(any(feature = "voice-local", test))]
pub(super) fn build_question_prompt(
    transcript: &str,
    snapshot: Option<&GameSnapshot>,
    store: &MetaStore,
    mode: CoachMode,
) -> ChatPrompt {
    let gold = snapshot.and_then(|s| s.gold);
    let buy_now = immediate_purchase(transcript);
    let items = &store.data().valid_items;
    let rules = if let Some(budget) = gold.filter(|_| buy_now) {
        // 当前购买只给出按完整价格可买的单件候选。后期出装规划仍保留完整白名单。
        let choices = items
            .iter()
            .filter_map(|name| {
                if name == "boots" && snapshot.is_some_and(|s| s.items.contains(name)) {
                    return None;
                }
                let price = store.item(name)?.cost?;
                (price > 0 && price <= i64::from(budget)).then(|| format!("{name}={price}"))
            })
            .collect::<Vec<_>>();
        if choices.is_empty() {
            format!("当前只有{budget}金币，没有价格已知且在预算内的付费候选。只回答“先攒钱。”，不要推荐装备。")
        } else {
            format!("当前有{budget}金币。只从下列候选中推荐一件，禁止组合购买。第一句说先买哪件，第二句只说明原因，不提其他物品或后续出装。没有合适的就攒钱。装备代号及价格（金币）：{}", choices.join(", "))
        }
    } else if [
        "买",
        "装备",
        "出装",
        "出什么",
        "出啥",
        "怎么出",
        "合成",
        "下一件",
    ]
    .iter()
    .any(|word| transcript.contains(word))
    {
        format!("推荐装备只能从当前版本白名单中选择: {}", items.join(", "))
    } else {
        "只回答所问的行动，不额外推荐买装。".to_string()
    };
    let planning = mode == CoachMode::Macro
        && strategy::wants_plan(transcript)
        && !combat_decision(transcript);
    let context = snapshot
        .map(|s| {
            let hero = s.hero_name.as_deref().and_then(|n| store.hero(n));
            let mut text = d2buddy_core::summarize(s, hero);
            // 大局提问由 strategy 补充一个按比赛分钟标记的目标。
            if planning {
                return text;
            }
            if let Some(info) = d2buddy_llm::upcoming_objectives(s) {
                text.push_str(&format!("\n{info}"));
            }
            if let Some(meta) = hero.filter(|_| asks_for_tactics(transcript)) {
                d2buddy_llm::append_tactical_context(&mut text, s, meta, store.patch_version());
            }
            text
        })
        .unwrap_or_else(|| "没有当前对局数据，不要推断本局状态。".into());
    let lead = if planning {
        "先说下一波要争取的地图目标，再说转场条件。限两句共45个汉字，别展开反补、换血、技能细节或报秒数。"
    } else if mode == CoachMode::Macro
        && combat_decision(transcript)
        && snapshot.is_none_or(|s| s.alive != Some(false))
    {
        "语音有延迟。第一句必须以“如果”开头，先说玩家此刻能核实的前提，再给有条件的建议。\
         只讲选择依据，禁止先下能打、撤退之类的结论。不指挥即时操作，局势不清时可再问一个问题。"
    } else {
        "第一句只给一个明确结论，尽量用4到6个字，以句号结尾。无需寒暄，第二句简短解释原因。"
    };
    ChatPrompt {
        history: Vec::new(),
        system: format!(
            "你是 Dota 2 语音教练。用简短口语化的一到两句话回答玩家的问题。{lead}\
             给出能执行的下一步和一个局势依据，不超过两句，不要指责玩家。装备只说中文名称，不念英文代号。玩家要求只报数字时只输出数字。{} {rules}",
             d2buddy_llm::LIVE_EVIDENCE_RULES
        ),
        user: format!("玩家提问: {transcript}\n当前局势: {context}"),
    }
}

/// 对局上下文：持有核心状态机与最新快照，把 GSI 帧转成主动提醒 prompt。
/// 事件经 TriggerFilter 冷却后至多每 25 秒一条（全局间隔），不会刷屏。
pub(super) struct GameContext {
    pub(super) local_only: bool,
    sm: StateMachine,
    coach_mode: CoachMode,
    strategy: strategy::Strategy,
    growth: growth::Growth,
    #[cfg(any(feature = "voice-local", test))]
    danger: bool,
    notes: std::collections::VecDeque<String>,
    latest: Option<GameSnapshot>,
    inventory_seen: bool,
    stash: Vec<String>,
    lane: Option<d2buddy_meta::Lane>,
    practice: practice::Practice,
    panel_focus: panel::PanelFocus,
    tempo: tempo::Tempo,
    matchups: matchups::Matchups,
    /// 用户显式指定的模式口径（CLI --game-mode 或配置 game_mode，非 auto 时优先）。
    mode_override: Option<String>,
    /// 最近一次非空草稿的双方阵容（draft 结束后 GSI 不再推送，靠它保持敌方信息）。
    last_draft: DraftInfo,
    #[cfg(any(feature = "voice-local", test))]
    followup: Option<Followup>,
    #[cfg(any(feature = "voice-local", test))]
    conversation: conversation::Conversation,
    #[cfg(any(feature = "voice-local", test))]
    pub(super) dialogue_epoch: u64,
}

fn describe_game_event(event: &GameEvent, snap: &GameSnapshot) -> String {
    let hero = snap.hero_name.as_deref().unwrap_or("玩家英雄");
    match event {
        GameEvent::DraftChanged => "选人阶段敌我选人发生变化".into(),
        GameEvent::HeroLevelUp { to, .. } => {
            if *to == 6 {
                format!("{hero}刚到6级，先看大招是否已学且可用，不默认能开团")
            } else {
                format!("{hero}升级到{to}级")
            }
        }
        GameEvent::ItemAcquired { item } => format!("{hero}获得装备{item}"),
        GameEvent::Kill { .. } => format!("{hero}完成击杀"),
        GameEvent::AssistChain => format!("{hero}在20秒内至少新增两次助攻"),
        GameEvent::HeroDied => format!("{hero}阵亡，给一条复活前可做的检查，不能推断死因"),
        GameEvent::HeroRespawned => format!("{hero}复活"),
        GameEvent::UltimateReady { ability } => format!(
            "{hero}的大招{ability}刚转好且可用。结合这个大招的机制，教玩家下一波要等什么条件再用，\
             缺条件就先保留。不要只报冷却或直接喊开团，不建议买装"
        ),
        GameEvent::GameStateChanged { to, .. } => format!("游戏阶段切换到{to}"),
    }
}

impl GameContext {
    pub(super) fn new(mode_override: Option<String>) -> Self {
        Self {
            sm: StateMachine::new(TriggerConfig::default()),
            local_only: false,
            coach_mode: CoachMode::default(),
            strategy: Default::default(),
            growth: Default::default(),
            #[cfg(any(feature = "voice-local", test))]
            danger: false,
            notes: Default::default(),
            latest: None,
            inventory_seen: false,
            stash: Vec::new(),
            lane: None,
            practice: Default::default(),
            panel_focus: Default::default(),
            tempo: Default::default(),
            matchups: Default::default(),
            mode_override,
            last_draft: Default::default(),
            #[cfg(any(feature = "voice-local", test))]
            followup: None,
            #[cfg(any(feature = "voice-local", test))]
            conversation: Default::default(),
            #[cfg(any(feature = "voice-local", test))]
            dialogue_epoch: 0,
        }
    }

    pub(super) fn live(
        mode_override: Option<String>,
        path: Option<&std::path::Path>,
        coach_mode: CoachMode,
    ) -> Self {
        println!("[coach] 主动指导模式 {coach_mode:?}");
        Self {
            coach_mode,
            practice: practice::Practice::open(path),
            ..Self::new(mode_override)
        }
    }

    pub(super) fn purchase_answer(&self, text: &str, store: &MetaStore, now: Instant) -> String {
        if let Some((id, why)) = text.split_once('|') {
            let id = id.trim();
            if store.is_valid_item(id) && !why.trim().is_empty() && !why.contains('|') {
                if let Some(title) = build::label(id) {
                    return self.checked_line(
                        &format!("下一件优先{title}。{}", why.trim()),
                        store,
                        now,
                    );
                }
            }
        }
        self.next_purchase(store, now)
    }

    pub(super) fn checked_line(&self, text: &str, store: &MetaStore, now: Instant) -> String {
        if invalid_item(text, store) {
            return self.next_purchase(store, now);
        }
        if self.has_learned_skill() && denies_skills(text) {
            return self.farm_choice(store, now);
        }
        text.replace("**", "")
    }

    pub(super) fn has_learned_skill(&self) -> bool {
        self.latest.as_ref().is_some_and(|s| {
            s.status
                .abilities
                .iter()
                .any(|a| a.level.is_some_and(|level| level > 0))
        })
    }

    fn facts(&self, prompt: &mut ChatPrompt) {
        if let Some(s) = &self.latest {
            let learned = s
                .status
                .abilities
                .iter()
                .filter_map(|a| {
                    let level = a.level.filter(|l| *l > 0)?;
                    Some(format!("{} {}级", a.name.as_deref()?, level))
                })
                .collect::<Vec<_>>();
            prompt.user.push_str(&format!("\n已确认学过的技能：{}。缺失不代表没学。不能推断剩余技能点、护甲或未观测到的威胁。只用中文装备名，禁止圆盾等已移除装备，不复述规则，最多两句共55字。",if learned.is_empty(){"未知".into()}else{learned.join("、")}));
        }
    }

    pub(super) fn panel_question(
        &self,
        key: &str,
        store: &MetaStore,
        now: Instant,
    ) -> Option<Turn> {
        let s = self.latest.as_ref()?;
        let hero = s.hero_name.as_deref().and_then(|id| store.hero(id));
        if key == "r" {
            if s.game_state.as_deref() != Some(STATE_POST_GAME) {
                return None;
            }
            let mut prompt = build_postgame_chat_prompt(s, hero, store, self.sides().1);
            prompt
                .user
                .push_str(&format!("\n本地复盘记录：{}", self.local_review()));
            return Some(Turn::plain(prompt));
        }
        if s.hero_name.is_none() || s.game_state.as_deref() == Some(STATE_POST_GAME) {
            return None;
        }
        let mut prompt = build_live_chat_prompt(s, hero, store, self.sides().1);
        lanes::append_role(&mut prompt.user, self.lane);
        let (question, hint) = match key {
            "i" => (
                "下一件装备优先买什么？只选一件，说明它具体解决哪项威胁，别把全价当成剩余合成价。",
                self.next_purchase(store, now),
            ),
            "f" => (
                "这波该发育还是跟团？先给结论，再说一个能让我改变选择的条件。",
                self.farm_choice(store, now),
            ),
            _ => return None,
        };
        prompt.user.push_str(&format!(
            "\n本地参考（不是新观测）：{hint}\n玩家问：{question}依据实测局势回答，未知信息不要猜，限两句中文。"
        ));
        self.facts(&mut prompt);
        if key == "i" {
            prompt.user.push_str("\n严格输出一行：装备英文内部代号|中文理由。代号必须在白名单中，理由中不提其他装备，不用 Markdown。");
        }
        let mut turn = Turn::plain(prompt);
        if key == "i" {
            turn.reply = Reply::Purchase;
        }
        turn.focus = Some(Focus::Scene);
        Some(turn)
    }

    /// Keep the original alert ticket for expiry. Only tactical decisions go online.
    pub(super) fn for_model(&self, mut turn: Turn, store: &MetaStore) -> Turn {
        let Some(s) = self.latest.as_ref() else {
            return turn;
        };
        match &turn.reply {
            Reply::Plan(plan) if !matches!(plan.kind, strategy::PlanKind::Tower(_)) => {
                let Some(hint) = &plan.line else { return turn };
                let hero = s.hero_name.as_deref().and_then(|id| store.hero(id));
                let mut prompt = build_live_chat_prompt(s, hero, store, self.sides().1);
                strategy::guide(&mut prompt, Some(s), self.lane);
                let recent = self
                    .notes
                    .iter()
                    .rev()
                    .take(4)
                    .rev()
                    .cloned()
                    .collect::<Vec<_>>();
                if !recent.is_empty() {
                    prompt.user.push_str(&format!(
                        "
近期观测（首次见到不等于购买）{}",
                        recent.join("；")
                    ));
                }
                prompt.user.push_str(&format!(
                    "
本地候选思路（仅作参考，不能当成事实）：{hint}。结合本局实测信息独立判断，给一个具体行动、依据和改变计划的条件。不要复述候选、泛泛提醒或猜测视野外情况。限两句中文，60字以内。"
                ));
                turn.prompt = prompt;
                turn.reply = Reply::Model;
            }
            Reply::Report(_) if s.game_state.as_deref() == Some(STATE_POST_GAME) => {
                turn.reply = Reply::Model;
            }
            _ => (),
        }
        if turn.needs_model()
            && !self.is_draft_phase()
            && s.game_state.as_deref() != Some(STATE_POST_GAME)
        {
            self.facts(&mut turn.prompt);
            turn.focus.get_or_insert(Focus::Scene);
        }
        turn
    }

    pub(super) fn panel_compact(&self, now: Instant) -> bool {
        self.panel_focus.compact(now)
    }

    pub(super) fn training_line(&self, store: &MetaStore) -> String {
        let Some(s) = self.latest.as_ref() else {
            return "还没收到对局数据。".into();
        };
        if s.game_mode.as_deref() == Some("turbo") {
            return "极速模式不套用常规训练目标。".into();
        }
        if s.game_state.as_deref() == Some(STATE_POST_GAME) {
            return self.local_review().to_owned();
        }
        let Some(hero) = s.hero_name.as_deref() else {
            return "等待确认英雄。".into();
        };
        let Some(lane) = self.lane else {
            return "请先确认本局位置。".into();
        };
        self.practice
            .training_line(hero, lane, store.patch_version())
    }

    pub(super) fn local_review(&self) -> &str {
        if self.latest.as_ref().and_then(|s| s.game_state.as_deref()) != Some(STATE_POST_GAME) {
            return "还未收到本局结算，暂时没有赛后复盘。";
        }
        self.growth
            .report
            .as_deref()
            .unwrap_or("这局没有足够的观测记录，无法生成本地复盘。")
    }

    pub(super) fn panel_state(
        &self,
        store: &MetaStore,
        now: Instant,
        advice: &str,
    ) -> serde_json::Value {
        let snapshot = self.latest.as_ref();
        if snapshot.and_then(|s| s.game_state.as_deref()) == Some(STATE_POST_GAME) {
            let (summary, outlook, goal) = self
                .growth
                .recap
                .as_ref()
                .map(|r| (r.summary.as_str(), r.outlook.as_str(), r.goal.as_str()))
                .unwrap_or((self.local_review(), "—", "—"));
            return serde_json::json!({"clock":"赛后复盘","advice":summary,"outlook":outlook,"goal":goal,"compact":false});
        }
        let goal = match (self.lane, snapshot.and_then(|s| s.hero_name.as_deref())) {
            (None, _) => "在 D2Buddy 主窗口点「本局位置」".into(),
            (Some(lane), Some(hero))
                if snapshot.and_then(|s| s.game_mode.as_deref()) != Some("turbo") =>
            {
                let label = self
                    .practice
                    .panel_goal(hero, lane, store.patch_version())
                    .unwrap_or_else(|| "暂无同位置可比记录".into());
                format!("{} · {label}", lane.label())
            }
            _ => "等待常规对局".into(),
        };
        let clock = snapshot
            .and_then(|s| s.clock_time)
            .filter(|t| *t >= 0)
            .map(|t| format!("{:02}:{:02}", t / 60, t % 60))
            .unwrap_or_default();
        let outlook = self.outlook(store, now).unwrap_or_default();
        serde_json::json!({
            "advice": advice, "outlook": outlook, "goal": goal, "clock": clock,
            "compact": self.panel_compact(now),
        })
    }

    pub(super) fn watch_role(&mut self, number: &str) {
        use d2buddy_meta::Lane::*;
        let role = match number {
            "0" => None,
            "1" => Some(SafeCore),
            "2" => Some(Mid),
            "3" => Some(OffCore),
            "4" => Some(OffSupport),
            "5" => Some(SafeSupport),
            _ => return,
        };
        self.lane = role;
        self.tempo.change_role(role);
        println!("[联动] 本局位置 {}", role.map_or("未指定", |l| l.label()));
    }

    pub(super) fn enable_dashboard(&mut self, enabled: bool) {
        self.practice.dashboard = enabled;
    }

    pub(super) fn demo() -> Self {
        Self {
            // 演示逐个回放所有差分事件，不使用实战的大局提醒间隔。
            coach_mode: CoachMode::Detailed,
            sm: StateMachine::new(TriggerConfig::no_cooldown()),
            ..Self::new(None)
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

    /// 仅缺失游戏状态时用阵容推断，避免进入对局后残留的阵容误触发 BP。
    pub(super) fn is_draft_phase(&self) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|s| match s.game_state.as_deref() {
                Some(state) => state == STATE_HERO_SELECTION,
                None => !s.all_draft_picks().is_empty(),
            })
    }

    /// 选人时可能还不知道自己在哪一队。缓存原始阵容，直到有阵营或英雄证据再归队。
    fn sides(&self) -> (&[String], &[String], &[String]) {
        Self::sides_for(&self.last_draft, self.latest.as_ref())
    }

    fn sides_for<'a>(
        draft: &'a DraftInfo,
        snapshot: Option<&GameSnapshot>,
    ) -> (&'a [String], &'a [String], &'a [String]) {
        let r = draft.team2_picks.as_slice();
        let d = draft.team3_picks.as_slice();
        let team = snapshot.and_then(|s| {
            s.player_team.as_deref().or_else(|| {
                let hero = s.hero_name.as_ref()?;
                match (r.contains(hero), d.contains(hero)) {
                    (true, false) => Some("radiant"),
                    (false, true) => Some("dire"),
                    _ => None,
                }
            })
        });
        match team {
            Some("radiant") => (r, d, &draft.bans),
            Some("dire") => (d, r, &draft.bans),
            _ => (&[], &[], &draft.bans),
        }
    }

    #[cfg(any(feature = "voice-local", test))]
    pub(super) fn remember_question(
        &mut self,
        topic: Option<String>,
        spoken: &str,
        expires: Instant,
    ) -> bool {
        let Some(topic) = topic else {
            return false;
        };
        let line =
            spoken.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '”' | '"' | '。'));
        if !line.ends_with(['？', '?']) {
            return false;
        }
        let question = line.rsplit(['。', '！', '!', '\n']).next().unwrap_or(line);
        self.followup = Some(Followup {
            topic,
            question: question.chars().take(96).collect(),
            expires,
        });
        true
    }

    #[cfg(any(feature = "voice-local", test))]
    pub(super) fn question(&mut self, text: &str, store: &MetaStore) -> Turn {
        let turn = self.route_question(text, store);
        if self.local_only && turn.needs_model() {
            return Turn::local(
                "这个问题需要 AI 模型。可以先问下一件买什么，或现在发育还是跟团。".into(),
            );
        }
        turn
    }

    #[cfg(any(feature = "voice-local", test))]
    fn route_question(&mut self, text: &str, store: &MetaStore) -> Turn {
        if self.latest.as_ref().and_then(|s| s.game_state.as_deref()) == Some(STATE_POST_GAME)
            && ["复盘这局", "这局复盘", "赛后复盘", "这局总结"]
                .iter()
                .any(|q| text.contains(q))
        {
            if let Some(line) = &self.growth.report {
                return Turn::local(line.clone());
            }
        }
        if matches!(
            text.trim().trim_end_matches(['？', '?', '。']),
            "要带粉吗" | "要买粉吗" | "需要反隐吗" | "谁带反隐" | "我有反隐吗"
        ) {
            return Turn::local(self.detection(store, Instant::now()));
        }
        if build::asks(text) {
            return Turn::local(self.next_purchase(store, Instant::now()));
        }
        if let Some(reply) = self.conversation_reply(text, store) {
            return reply;
        }
        let prior = self.followup.take().filter(|prev| {
            prev.expires > Instant::now()
                && ![
                    "什么",
                    "多少",
                    "怎么",
                    "谁能",
                    "能不能",
                    "该不该",
                    "要不要",
                    "换个问题",
                    "算了",
                    "取消",
                    "？",
                    "?",
                ]
                .iter()
                .any(|w| text.contains(w))
        });
        self.conversation.clarifying = prior.is_some();
        let role_reply = prior.as_ref().is_some_and(|prev| {
            ["几号位", "什么位置", "哪条路", "哪路", "分路"]
                .iter()
                .any(|s| prev.question.contains(s))
        });
        let declared = lanes::declaration(text, role_reply);
        let previous_role = self.lane;
        match declared {
            lanes::Declaration::Set(role) => self.lane = Some(role),
            lanes::Declaration::Clear => self.lane = None,
            lanes::Declaration::Keep => {}
        }
        self.tempo.change_role(self.lane);
        if self.lane != previous_role {
            self.strategy.forget_goal();
            self.matchups.clear();
            if !role_reply {
                self.conversation.clear();
            }
        }
        if !self.is_draft_phase() {
            let opponent_reply = prior
                .as_ref()
                .is_some_and(|p| p.question.contains("和谁对线"));
            if let Some(answer) = self.matchup_question(text, store, opponent_reply) {
                return answer;
            }
            if prior.is_none() && self.coach_mode == CoachMode::Macro {
                let trend = strategy::asks_trend(text);
                if trend || strategy::asks_outlook(text) {
                    if let Some(line) = self.assess(store, Instant::now(), trend.then_some(text)) {
                        return Turn::local(line);
                    }
                }
                if strategy::asks_farm(text) {
                    return Turn::local(self.farm_choice(store, Instant::now()));
                }
                if let Some(line) = self
                    .latest
                    .as_ref()
                    .and_then(|s| self.strategy.towers.answer(text, s, Instant::now(), false))
                {
                    return Turn::local(line);
                }
            }
            if prior.is_none() {
                if let Some(line) = self.latest.as_ref().and_then(|s| {
                    self.growth.answer(
                        text,
                        s,
                        self.lane,
                        store,
                        Instant::now(),
                        self.tempo.minute_hits(),
                    )
                }) {
                    return Turn::local(line);
                }
            }
            if let Some(line) = self.tempo.report(text) {
                return Turn {
                    reply: Reply::Report(line),
                    ..Turn::plain(ChatPrompt::user_only(text))
                };
            }
        }
        let request = match &prior {
            Some(prev) => format!(
                "原问题或提醒「{}」。教练刚才问「{}」。玩家口头补充「{}」。结合最新局势继续回答原问题。\
                 玩家目击只作为口述依据，不推断精确冷却，不把刚用过当成效果已结束。若玩家不知道则给保守建议。",
                prev.topic, prev.question, text
            ),
            None => conversation::request(text),
        };
        let original = prior.as_ref().map_or(text, |p| p.topic.as_str());
        if !self.is_draft_phase() {
            if let Some(answer) =
                strategy::conversion::history(original, self.latest.as_ref(), store)
            {
                return Turn::local(answer);
            }
            if let Some(answer) =
                rotations::history(original, self.latest.as_ref(), self.lane, store)
            {
                return answer;
            }
        }
        let planning = self.coach_mode == CoachMode::Macro
            && strategy::wants_plan(original)
            && !combat_decision(original);
        let guide = if planning {
            None
        } else {
            lanes::topic(original, matches!(declared, lanes::Declaration::Set(_)))
        };
        let mut prompt = if self.is_draft_phase() {
            self.bp_prompt(store, Some(&request))
        } else {
            let mut p =
                build_question_prompt(&request, self.latest.as_ref(), store, self.coach_mode);
            if planning {
                strategy::guide(&mut p, self.latest.as_ref(), self.lane);
                self.strategy
                    .scores
                    .guide(&mut p, original, self.latest.as_ref(), store);
                rotations::guide(&mut p, original, self.latest.as_ref(), self.lane, store);
                if let Some(goal) = self.current_plan() {
                    p.user.push_str(&format!(
                        "\n上次已播报的大局计划按最新状态复核后供参考，尚未确认玩家执行。{goal}"
                    ));
                }
                self.conversation
                    .append_purchase(&mut p, self.latest.as_ref());
            } else {
                lanes::append_role(&mut p.user, self.lane);
            }
            if let Some(s) = self.latest.as_ref().filter(|s| {
                !planning
                    && s.alive == Some(true)
                    && (asks_for_tactics(original)
                        || tactics::Lesson::parse(original).is_some()
                        || original.contains("视野"))
            }) {
                if let Some([a, b, hp]) = self.tempo.recent_health() {
                    p.user.push_str(&format!("\n最近两秒生命值依次为{a}%、{b}%、{hp}%。只反映变化，伤害来源和后续趋势未知。"));
                }
                if let Some(name) = tactics::defensive_option(s) {
                    p.user.push_str(&format!(
                        "\n已确认可用的应急手段有{name}，不能当作已施放或正在生效。"
                    ));
                }
                p.system.push_str("区分脱离伤害、留在后排接应和离开战场。结合最新血量变化、对方威胁、队友能否接应和当前可用手段。\
                    正被集火或敌人贴身且缺少接应时先躲伤害，退路危险时不要叫人盲跑。\
                    有人掩护且能安全施法时可留在后排接技能。只有对方破绽、己方接应和可用手段都有依据时才建议有条件反打，不盲追。\
                    单帧不能证明技能已交、附近无人或能完成击杀。没看见队友只能说没看见，不能说没有接应。信息不全就给条件判断，必要时问一句谁在接应。");
            }
            if let Some(s) = self
                .latest
                .as_ref()
                .filter(|_| !planning && asks_for_tactics(original) && !original.contains("大招"))
            {
                matchups::append_skill_hint(&mut p, s, store, None);
            }
            if let (Some(snap), Some(lesson)) = (&self.latest, tactics::Lesson::parse(original)) {
                lesson.append(&mut p.user, snap, self.lane);
            }
            if let (Some(snap), Some(topic)) = (&self.latest, guide) {
                lanes::append(&mut p.user, snap, store, self.lane, topic);
                if (request.contains("职业") || request.contains("高分"))
                    && lanes::sample(snap, self.lane, store).is_none()
                {
                    p.system.push_str("玩家明确询问高水平比赛，但没有对应样本。第一句必须说“缺少同位置样本。”第二句只给一条普通练习建议，不能冠以职业打法。");
                }
            }
            let (_, enemies, _) = self.sides();
            if !enemies.is_empty() {
                p.user.push_str(&format!(
                    "\n选人时确认的敌方英雄（不代表实时位置或装备） {}",
                    enemies.join(", ")
                ));
            }
            p
        };
        self.conversation
            .attach(&mut prompt, text, self.latest.as_ref());
        self.practice.apply_style(&mut prompt);
        if let Some(prev) = prior {
            prompt
                .system
                .push_str("这是上一轮的补充，直接给出建议，不再追问。");
            return Turn {
                live_decision: combat_decision(&prev.topic)
                    && self.latest.as_ref().is_none_or(|s| s.alive != Some(false))
                    && !self.is_draft_phase(),
                ..Turn::plain(prompt)
            };
        }
        let focus = if self.is_draft_phase() {
            (self.sides().1.is_empty() || self.sides().0.is_empty()).then_some(Focus::Draft)
        } else {
            question_focus(text, self.latest.as_ref(), guide.is_some())
        };
        let reply = if focus == Some(Focus::Scene) {
            let ask_cover = bare_fight_question(text)
                && self
                    .tempo
                    .recent_health()
                    .is_some_and(|[a, b, hp]| (1..=25).contains(&hp) && a <= b && b <= hp);
            Reply::Scene {
                view: if planning {
                    None
                } else {
                    self.scene_view(text, store)
                },
                ask_cover: ask_cover.then_some(match self.coach_mode {
                    CoachMode::Macro => "关键看有没有掩护。你身边有队友能接应吗？",
                    CoachMode::Detailed => "先别往前顶。你身边有队友能接应吗？",
                }),
            }
        } else {
            Reply::Model
        };
        Turn {
            prompt,
            focus,
            live_decision: focus == Some(Focus::Scene) && combat_decision(text),
            reply,
            topic: Some(text.chars().take(200).collect()),
        }
    }

    fn bp_prompt(&self, store: &MetaStore, question: Option<&str>) -> ChatPrompt {
        let (ally, enemy, banned) = self.sides();
        let snap = self
            .latest
            .as_ref()
            .expect("bp prompt requires latest snapshot");
        build_bp_chat_prompt(
            snap,
            store,
            ally,
            enemy,
            banned,
            &self.effective_mode(),
            question,
        )
    }

    pub(super) fn player_team(&self) -> Option<String> {
        self.latest.as_ref().and_then(|s| s.player_team.clone())
    }

    pub(super) fn summary(&self, store: &MetaStore) -> Option<String> {
        self.latest.as_ref().map(|s| {
            let hero = s.hero_name.as_deref().and_then(|n| store.hero(n));
            d2buddy_core::summarize(s, hero)
        })
    }

    pub(super) fn invalidates_alert(&self, payload: &GsiPayload) -> bool {
        let next = GameSnapshot::from(payload);
        self.latest.as_ref().is_some_and(|prev| {
            if prev.game_state.as_deref() == Some(STATE_POST_GAME)
                && prev.game_state == next.game_state
            {
                return d2buddy_core::starts_new_match(prev, &next);
            }
            d2buddy_core::starts_new_match(prev, &next)
                || matches!((prev.clock_time, next.clock_time), (Some(a), Some(b)) if b < a)
                || prev.hero_name != next.hero_name
                || prev.alive != next.alive
                || prev.game_state != next.game_state
                || (prev.status.ready_ultimate().is_some()
                    && prev.status.ready_ultimate() != next.status.ready_ultimate())
                || (prev.status.health_pct.is_some_and(|v| v >= 50)
                    && next.status.health_pct.is_none_or(|v| v < 50))
        })
    }

    #[cfg(test)]
    pub(super) fn process(&mut self, payload: &GsiPayload, store: &MetaStore) -> Option<Turn> {
        self.process_at(payload, store, Instant::now())
            .into_iter()
            .next()
    }

    /// 控制台、对局监听和回放都走相同的差分、提醒筛选和教练提示。
    pub(super) fn process_at(
        &mut self,
        payload: &GsiPayload,
        store: &MetaStore,
        now: Instant,
    ) -> Vec<Turn> {
        let mut snap = GameSnapshot::from(payload);
        if let Some(mode) = &self.mode_override {
            snap.game_mode = Some(mode.clone());
        }
        let hero_meta = snap.hero_name.as_deref().and_then(|name| store.hero(name));
        let mut died = false;
        if let Some(prev) = self.latest.as_ref() {
            // 选人阶段切到赛前倒计时也可能回拨，保留已锁定阵容和玩家分工。
            let rewound = prev
                .clock_time
                .zip(snap.clock_time)
                .is_some_and(|(a, b)| b < a);
            let new_match = d2buddy_core::starts_new_match(prev, &snap);
            let hero_changed = prev.hero_name.is_some()
                && snap.hero_name.is_some()
                && prev.hero_name != snap.hero_name;
            if new_match || hero_changed || rewound {
                self.panel_focus = Default::default();
            }
            if new_match
                || hero_changed
                || (rewound && snap.game_state.as_deref() != Some(STATE_POST_GAME))
            {
                self.strategy = Default::default();
                self.growth = Default::default();
            }
            #[cfg(any(feature = "voice-local", test))]
            if new_match || hero_changed || rewound {
                self.dialogue_epoch = self.dialogue_epoch.wrapping_add(1);
                self.followup = None;
                self.conversation.clear();
            }
            if new_match {
                self.last_draft = DraftInfo::default();
                self.lane = None;
                self.practice.reset();
                self.matchups.clear();
                self.tempo = Default::default();
                self.notes.clear();
            } else {
                if hero_changed || rewound {
                    self.tempo = Default::default();
                }
                if snap.match_id.is_none() {
                    snap.match_id.clone_from(&prev.match_id);
                }
                if snap.player_team.is_none() {
                    snap.player_team.clone_from(&prev.player_team);
                }
                if snap.game_state.as_deref() == Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS") {
                    // 记下实际观察到的节点，即使当时正处于提醒冷却。不要从结算帧倒推发生时间。
                    if let Some(clock) = snap.clock_time.filter(|t| *t >= 0) {
                        for event in d2buddy_core::diff(prev, &snap) {
                            let fact = match event {
                                GameEvent::HeroDied => {
                                    died = true;
                                    "观察到阵亡".to_string()
                                }
                                GameEvent::HeroLevelUp { to: 6, .. } => "观察到升至6级".to_string(),
                                GameEvent::ItemAcquired { item }
                                    if d2buddy_core::is_core_item(hero_meta, &item) =>
                                {
                                    format!("观察到携带{item}")
                                }
                                _ => continue,
                            };
                            if self.notes.len() == 10 {
                                self.notes.pop_front();
                            }
                            self.notes.push_back(format!(
                                "{}:{:02} {fact}",
                                clock / 60,
                                clock % 60
                            ));
                        }
                    }
                }
            }
        }
        if snap.clock_time.is_none()
            || snap.game_state.as_deref() != Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
            || snap.hero_name.is_none()
        {
            self.strategy.scores = Default::default();
        } else if let Some(t) = snap.clock_time.filter(|&t| t >= 0) {
            self.strategy.scores.observe(&snap, t, now);
        }
        self.strategy.towers.observe(payload, &snap, now);
        let ready = self
            .growth
            .observe(&snap, self.latest.as_ref(), self.lane, now);
        self.growth.track_pressure(&snap, &self.strategy);
        self.practice.observe(&snap, self.lane, died, ready);
        self.panel_focus.observe(&snap, now);
        let danger = self.tempo.observe(&snap, self.lane, died);
        #[cfg(any(feature = "voice-local", test))]
        {
            // 大局模式不播放紧急口令，取消过时判断也不必等紧急提醒的冷却结束。
            self.danger = danger
                || (self.coach_mode == CoachMode::Macro
                    && self
                        .latest
                        .as_ref()
                        .and_then(|p| p.status.health_pct)
                        .zip(snap.status.health_pct)
                        .is_some_and(|(a, b)| a - b >= 10));
        }
        let events = self.sm.ingest_if(snap.clone(), now, |e| {
            self.coach_mode == CoachMode::Detailed
                || matches!(
                    e,
                    GameEvent::DraftChanged | GameEvent::Kill { .. } | GameEvent::AssistChain
                )
                || matches!(e, GameEvent::GameStateChanged { to, .. } if to == STATE_HERO_SELECTION)
        });
        self.stash.clear();
        self.inventory_seen = payload.hero.as_ref().is_some_and(|hero| {
            self.stash.extend(
                hero.items
                    .iter()
                    .filter(|(k, _)| k.starts_with("stash"))
                    .filter_map(|(_, slot)| slot.name.as_deref())
                    .map(d2buddy_gsi::normalize_item_name),
            );
            hero.items
                .keys()
                .any(|k| k.starts_with("slot") || k.starts_with("item"))
        });
        let previous = self.latest.replace(snap.clone());
        if !snap.all_draft_picks().is_empty() || !snap.draft_bans.is_empty() {
            self.last_draft = DraftInfo {
                team2_picks: snap.draft_team2_picks.clone(),
                team3_picks: snap.draft_team3_picks.clone(),
                bans: snap.draft_bans.clone(),
            };
        }

        let (allies, enemies, _) = Self::sides_for(&self.last_draft, Some(&snap));
        self.matchups.observe(&snap, allies, enemies);
        #[cfg(any(feature = "voice-local", test))]
        {
            self.conversation.observe(&snap, now);
        }

        if self.coach_mode == CoachMode::Macro
            && !self.is_draft_phase()
            && snap.game_state.as_deref() != Some(STATE_POST_GAME)
        {
            let fight = events
                .iter()
                .any(|event| matches!(event, GameEvent::Kill { .. } | GameEvent::AssistChain));
            return self
                .plan(previous.as_ref(), fight, store, now)
                .into_iter()
                .collect();
        }

        if danger {
            self.sm.note_urgent(now);

            return vec![Turn::fight(
                "血量快速下降".into(),
                tactics::FightCall::Falling(tactics::defensive_option(&snap)),
            )];
        }

        if events.is_empty() {
            let benchmark = hero_meta
                .and_then(|h| h.stats.as_ref())
                .and_then(|s| s.benchmarks.gold_per_min);
            let reference = lanes::sample(&snap, self.lane, store);
            let mut guidance = None;
            let mut lane_lesson = false;
            let mut counter = None;
            #[cfg(any(feature = "voice-local", test))]
            let mut budget = None;
            let Some(desc) = self
                .sm
                .periodic_with_practice(now, benchmark, reference, || {
                    if !self.tempo.safe_to_teach(&snap) {
                        return None;
                    }
                    let clock = snap.clock_time?;
                    let candidate = self.tempo.propose(&snap);
                    if let Some(tip) =
                        self.practice
                            .lane_tip(&snap, store.patch_version(), candidate.is_some())
                    {
                        self.tempo.defer(clock);
                        lane_lesson = true;
                        return Some(tip);
                    }
                    let Some(selected) = candidate else {
                        let old = previous.as_ref()?;
                        if let Some(hint) = self.matchups.newly_ready(old, &snap, store.guides()) {
                            let line = hint.line.clone();
                            counter = Some(hint);
                            return Some(line);
                        }
                        #[cfg(any(feature = "voice-local", test))]
                        if let Some(item) = self.conversation.budget(old, &snap) {
                            budget = Some(item);
                            return Some(format!("{}的全价已够", item.title));
                        }
                        return None;
                    };
                    self.tempo.issued(&selected, clock);
                    let line = selected.line();
                    guidance = Some(selected);
                    Some(line)
                })
            else {
                return vec![];
            };
            if self.local_only
                && !lane_lesson
                && (desc.contains("智慧之龛")
                    || desc.contains("折磨者")
                    || desc.starts_with("已到5分钟"))
            {
                return vec![Turn::local(desc)];
            }
            #[cfg(any(feature = "voice-local", test))]
            if let Some(item) = budget {
                return vec![Turn {
                    reply: Reply::Budget(item),
                    ..Turn::plain(ChatPrompt::user_only(desc))
                }];
            }
            if let Some(hint) = counter {
                return vec![Turn {
                    reply: Reply::Counter(hint),
                    ..Turn::plain(ChatPrompt::user_only(desc))
                }];
            }
            if let Some(guidance) = guidance {
                return vec![Turn {
                    reply: Reply::Guidance(guidance),
                    ..Turn::plain(ChatPrompt::user_only(desc))
                }];
            }
            let mut prompt = build_live_chat_prompt(&snap, hero_meta, store, self.sides().1);
            lanes::append_role(&mut prompt.user, self.lane);
            prompt.user.push_str(&format!("\n时机提醒: {desc}。只说一个现在能做的动作和依据，限一句简短中文。不扩展出装、不猜分路、不念英文。"));
            let focus = if (desc.contains("智慧之龛") || desc.contains("折磨者"))
                && snap.status.health_pct.is_none_or(|hp| hp > 25)
            {
                Some(Focus::Scene)
            } else {
                None
            };
            return vec![Turn {
                prompt,
                focus,
                live_decision: false,
                reply: if lane_lesson {
                    Reply::LaneLesson
                } else {
                    Reply::Model
                },
                topic: focus.map(|_| desc),
            }];
        }

        let review = if snap.game_state.as_deref() == Some(STATE_POST_GAME) {
            let facts = self.practice.finish(store, self.tempo.outcome());
            self.growth.finish(
                store,
                self.lane,
                self.practice.finished_tip(),
                self.tempo.review(),
                self.practice.finished_goal.as_deref(),
                self.practice.death_pattern.as_deref(),
            );
            facts
        } else {
            None
        };
        let (_, enemy, _) = self.sides();
        events
            .iter()
            .map(|event| {
                let core = matches!(event, GameEvent::ItemAcquired { item }
                if d2buddy_core::is_core_item(hero_meta, item));
                let badge = if core { " ★核心装备成型" } else { "" };
                if matches!(event, GameEvent::GameStateChanged { to, .. } if to == STATE_POST_GAME)
                {
                    let mut prompt = build_postgame_chat_prompt(&snap, hero_meta, store, enemy);
                    if let Some(result) = self.tempo.review() {
                        prompt.user.push_str(&format!("\n本局最近一次完整练习 {result}只对比读数，不能断定原因或是否采纳。"));
                    }
                    if let Some(facts) = &review {
                        prompt.user.push_str(&format!("\n对线阶段实测节点 {facts} 仅复盘已记录的时间点和一项练习。"));
                    }
                    if !self.notes.is_empty() {
                        let history = self.notes.iter().cloned().collect::<Vec<_>>().join("，");
                        prompt.user.push_str(&format!(
                            "\n本局观测记录（最多十条，物品首次看到并非购买时刻） {history}"
                        ));
                    }
                    if let Some(line) = &self.growth.report {
                        prompt.user.push_str(&format!("\n本地赛后复盘 {line}"));
                        return Turn { reply: Reply::Report(line.clone()), ..Turn::plain(prompt) };
                    }
                    return Turn::plain(prompt);
                }
                if self.is_draft_phase() {
                    return Turn::plain(self.bp_prompt(store, None));
                }
                let desc = describe_game_event(event, &snap);
                if matches!(event, GameEvent::Kill { .. } | GameEvent::AssistChain) {
                    let call = tactics::FightCall::from_snapshot(&snap);
                    return Turn::fight(desc, call);
                }
                let mut prompt = build_live_chat_prompt(&snap, hero_meta, store, enemy);
                lanes::append_role(&mut prompt.user, self.lane);
                if let GameEvent::UltimateReady { ability } = event {
                    if self.local_only && self.tempo.safe_to_teach(&snap) {
                        if let Some(skill) = matchups::ready_lesson(&snap, store, Some(ability)) {
                            return Turn::local(format!("{}可用，{}", skill.title, skill.play));
                        }
                    }
                    matchups::append_skill_hint(&mut prompt, &snap, store, Some(ability));
                }
                let opening = matches!(event, GameEvent::GameStateChanged { to, .. }
                    if to == "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
                    && snap.clock_time.is_some_and(|t| (0..=60).contains(&t))
                    && snap.game_mode.as_deref() != Some("turbo")
                    && snap.hero_name.is_some();
                let early_level = matches!(event, GameEvent::HeroLevelUp { to: 2 | 3, .. });
                if opening && self.lane.is_some() && snap.hero_level == Some(1) {
                    // GSI 不报告剩余技能点。已有能用的教学技能时直接讲用法。
                    if let Some(skill) = matchups::ready_lesson(&snap, store, None) {
                        return Turn::local(format!("{}，{}", skill.title, skill.play));
                    }
                    if self.lane.is_some_and(|lane| lane.support())
                        && lanes::sample(&snap, self.lane, store).is_none()
                    {
                        return Turn::local("先站在能保护搭档的位置，搭档能稳补就帮忙反补。".into());
                    }
                }
                let lane_opening = opening && (self.lane.is_none()
                    || snap.hero_name.as_deref().is_some_and(|h| store.has_lanes(h)));
                if lane_opening || (self.lane.is_some() && early_level) {
                    lanes::append(&mut prompt.user, &snap, store, self.lane, lanes::Topic::Skills);
                }
                if early_level && self.tempo.safe_to_teach(&snap) {
                    self.matchups.append_level_tip(&mut prompt, &snap, store);
                }
                prompt.user.push_str(&format!(
                    "\n教练主动提醒事件: {desc}{badge}。只用一句简短中文给出下一步动作和一个关键判断条件，别只复述事件。\
                 不要复述英文名称或猜测分路。升级提醒只谈加点或技能，不建议买装。"
                ));
                let focus = match event {
                    GameEvent::HeroDied => Some(Focus::Death),
                    GameEvent::HeroLevelUp { to: 6, .. } if snap.status.abilities.is_empty() => {
                        Some(Focus::Hud)
                    }
                    _ if core && snap.alive == Some(true) => Some(Focus::Scene),
                    _ => None,
                };
                let topic = if opening && self.lane.is_none() {
                    Some(OPENING_TOPIC.to_string())
                } else {
                    focus.map(|_| desc)
                };
                let reply = match event {
                    GameEvent::HeroLevelUp { .. } | GameEvent::ItemAcquired { .. } => {
                        Reply::LevelOrItem
                    }
                    _ => Reply::Model,
                };
                Turn { prompt, focus, topic, live_decision: false, reply }
            })
            .collect()
    }
}

#[cfg(test)]
#[test]
fn immediate_purchase_uses_current_gold_and_one_priced_item() {
    let store = MetaStore::load_from_str(r#"{
        "patch_version":"test",
        "valid_items":["boots","magic_stick","bottle","unknown"],
        "items":{"boots":{"cost":500},"magic_stick":{"cost":200},"bottle":{"cost":675},"other":{"cost":20}}
    }"#).unwrap();
    let ask = |q, gold| {
        build_question_prompt(
            q,
            Some(&GameSnapshot {
                gold,
                ..Default::default()
            }),
            &store,
            CoachMode::default(),
        )
        .system
    };
    let q = "小布丁，我现在应该买什么装备？";
    let prompt = ask(q, Some(645));
    assert!(prompt.contains("boots=500") && prompt.contains("magic_stick=200"));
    assert!(prompt.contains("一件") && !prompt.contains("bottle"));
    assert!(!prompt.contains("unknown") && !prompt.contains("other"));
    assert!(ask(q, Some(675)).contains("bottle=675"));
    for gold in [0, 2, 4] {
        let advice = ask(q, Some(gold));
        assert!(advice.contains("先攒钱") && advice.contains("不要推荐装备"));
    }
    assert!(ask(q, None).contains("bottle"));
    assert!(ask("后期买什么装备？", Some(645)).contains("bottle"));
}

#[cfg(test)]
#[test]
fn live_game_with_picks_uses_live_questions() {
    let mut ctx = GameContext::new(None);
    let mut snapshot = GameSnapshot {
        draft_team2_picks: vec!["npc_dota_hero_lina".to_string()],
        ..Default::default()
    };
    ctx.latest = Some(snapshot.clone());
    assert!(ctx.is_draft_phase());
    snapshot.game_state = Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS".to_string());
    ctx.latest = Some(snapshot);
    assert!(!ctx.is_draft_phase());
}
