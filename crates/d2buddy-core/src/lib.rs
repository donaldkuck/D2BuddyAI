//! d2buddy-core: 核心大脑（Phase 1）。
//!
//! 职责（见方案 §3.2）：
//! 1. 状态差分：对比前后两帧快照生成 `GameEvent`（选人变更、升级、装备获得、
//!    阵亡、比赛结束等），LLM 不直接轮询原始帧。
//! 2. 事件过滤器：按事件类型冷却 + 全局最小间隔防刷屏。
//! 3. 上下文压缩：把快照提炼成一句话局势摘要，可选拼入 meta 知识。
//!
//! 待办（后续里程碑）：神符/肉山窗口提醒需要用 `meta` 的 `global_constants`
//! 做时钟窗口判断；BP 结构化解析依赖 Sprint 0 的真实 GSI 草稿样本。

mod status;
pub use status::HeroStatus;
use d2buddy_gsi::{draft_fingerprint, normalize_game_mode, normalize_team, parse_draft, GsiPayload};
use d2buddy_meta::{HeroMeta, Lane, LaneProfile};
use serde::Serialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const STATE_HERO_SELECTION: &str = "DOTA_GAMERULES_STATE_HERO_SELECTION";
pub const STATE_POST_GAME: &str = "DOTA_GAMERULES_STATE_POST_GAME";

/// 从一帧 GSI 推送提炼出的规范化快照（差分计算的输入）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameSnapshot {
    /// 仅在进程内用于识别换局，不能进入教练摘要。
    pub match_id: Option<String>,
    pub clock_time: Option<i64>,
    /// 两队记分板击杀数，顺序为天辉、夜魇。缺失的比分不能当作零。
    pub team_scores: Option<[i32; 2]>,
    pub game_state: Option<String>,
    pub hero_name: Option<String>,
    pub hero_level: Option<i32>,
    pub alive: Option<bool>,
    pub status: HeroStatus,
    pub kills: Option<i32>,
    pub deaths: Option<i32>,
    pub assists: Option<i32>,
    pub last_hits: Option<i32>,
    pub denies: Option<i32>,
    pub gpm: Option<i32>,
    pub xpm: Option<i32>,
    pub gold: Option<i32>,
    /// 已去除 `item_` 前缀的内部名，顺序与 GSI 槽位一致。
    pub items: Vec<String>,
    pub draft_fingerprint: Option<String>,
    /// 归一化后的己方队伍："radiant" / "dire"（无法识别为 None）。
    pub player_team: Option<String>,
    /// 归一化后的游戏模式："turbo" / "allpick" / "ranked"（GSI 未推送时为 None，由上层配置兜底）。
    pub game_mode: Option<String>,
    /// 草稿结构化结果（team2=Radiant, team3=Dire；未标注队伍归入 team2）。
    pub draft_team2_picks: Vec<String>,
    pub draft_team3_picks: Vec<String>,
    pub draft_bans: Vec<String>,
}

impl GameSnapshot {
    pub fn all_draft_picks(&self) -> Vec<String> {
        let mut out = self.draft_team2_picks.clone();
        out.extend(self.draft_team3_picks.iter().cloned());
        out
    }
}

impl From<&GsiPayload> for GameSnapshot {
    fn from(p: &GsiPayload) -> Self {
        let hero = p.hero.as_ref();
        let player = p.player.as_ref();
        Self {
            match_id: p
                .map
                .as_ref()
                .and_then(|m| m.matchid.clone())
                .filter(|id| !id.is_empty() && id != "0"),
            clock_time: p.map.as_ref().and_then(|m| m.clock_time.or(m.game_time)),
            team_scores: p.map.as_ref().and_then(|m| {
                Some([m.radiant_score.filter(|v| *v >= 0)?, m.dire_score.filter(|v| *v >= 0)?])
            }),
            game_state: p.map.as_ref().and_then(|m| m.game_state.clone()),
            hero_name: hero.and_then(|h| h.name.clone()),
            hero_level: hero.and_then(|h| h.level),
            alive: hero.and_then(|h| h.alive),
            status: hero.map(HeroStatus::from).unwrap_or_default(),
            kills: player.and_then(|pl| pl.kills).or_else(|| hero.and_then(|h| h.kills)),
            deaths: player.and_then(|pl| pl.deaths).or_else(|| hero.and_then(|h| h.deaths)),
            assists: player.and_then(|pl| pl.assists).or_else(|| hero.and_then(|h| h.assists)),
            last_hits: player.and_then(|pl| pl.last_hits).filter(|n| *n >= 0),
            denies: player.and_then(|pl| pl.denies).filter(|n| *n >= 0),
            gpm: player.and_then(|pl| pl.gpm),
            xpm: player.and_then(|pl| pl.xpm),
            gold: player.and_then(|pl| pl.gold),
            items: hero.map(|h| h.owned_items()).unwrap_or_default(),
            draft_fingerprint: draft_fingerprint(p),
            player_team: player
                .and_then(|pl| pl.team.as_ref())
                .and_then(normalize_team),
            game_mode: p
                .map
                .as_ref()
                .and_then(|m| m.game_mode.as_ref())
                .and_then(normalize_game_mode),
            draft_team2_picks: p
                .draft
                .as_ref()
                .map(|d| parse_draft(d).team2_picks)
                .unwrap_or_default(),
            draft_team3_picks: p
                .draft
                .as_ref()
                .map(|d| parse_draft(d).team3_picks)
                .unwrap_or_default(),
            draft_bans: p
                .draft
                .as_ref()
                .map(|d| parse_draft(d).bans)
                .unwrap_or_default(),
        }
    }
}

/// 状态差分产生的高价值事件。只在命中这些事件时才唤醒推理/注入语音上下文。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum GameEvent {
    /// BP 阶段每次选人/禁人变更。
    DraftChanged,
    /// 英雄升级（含到 6 级强势期，见 `level == 6` 特判文案）。
    HeroLevelUp { from: i32, to: i32 },
    /// 获得一件之前没有的装备（内部名）。是否为核心大件由上层结合 meta 判断。
    ItemAcquired { item: String },
    /// 击杀数增加。
    Kill { kills: i32 },
    /// 20 秒内观察到至少两次助攻，不代表团战已结束。
    AssistChain,
    /// 英雄阵亡瞬间（alive: true -> false 或 deaths 增加）。
    HeroDied,
    /// 英雄复活。
    HeroRespawned,
    /// 连续观测到同一已学大招从冷却中转为可施放。
    UltimateReady { ability: String },
    /// 游戏阶段切换（如进入 POST_GAME 触发赛后复盘）。
    GameStateChanged { from: String, to: String },
}

impl GameEvent {
    /// 冷却分组键：同组事件共享冷却（例如任意升级都受升级冷却约束）。
    pub fn kind(&self) -> EventKind {
        match self {
            GameEvent::DraftChanged => EventKind::Draft,
            GameEvent::HeroLevelUp { .. } => EventKind::LevelUp,
            GameEvent::ItemAcquired { .. } => EventKind::ItemAcquired,
            GameEvent::Kill { .. } | GameEvent::AssistChain => EventKind::Kill,
            GameEvent::HeroDied => EventKind::Death,
            GameEvent::HeroRespawned => EventKind::Respawn,
            GameEvent::UltimateReady { .. } => EventKind::UltimateReady,
            GameEvent::GameStateChanged { .. } => EventKind::GameState,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventKind {
    Draft,
    LevelUp,
    ItemAcquired,
    Kill,
    Death,
    Respawn,
    UltimateReady,
    GameState,
}

/// 对比前后两帧得到原始事件列表（未过滤冷却）。
pub fn diff(prev: &GameSnapshot, next: &GameSnapshot) -> Vec<GameEvent> {
    let mut events = Vec::new();

    // 仅当新帧仍带 draft 且指纹变化时才视为一次新的选人/禁人；
    // draft 字段在选人结束消失（Some -> None）不算选人变更，避免误触发。
    if next.draft_fingerprint.is_some() && prev.draft_fingerprint != next.draft_fingerprint {
        events.push(GameEvent::DraftChanged);
    }

    if let (Some(from), Some(to)) = (prev.hero_level, next.hero_level) {
        if to > from {
            events.push(GameEvent::HeroLevelUp { from, to });
        }
    }

    for item in &next.items {
        if !prev.items.contains(item) {
            events.push(GameEvent::ItemAcquired { item: item.clone() });
        }
    }

    if let (Some(prev_kills), Some(kills)) = (prev.kills, next.kills) {
        if kills > prev_kills {
            events.push(GameEvent::Kill { kills });
        }
    }

    let died_by_alive = prev.alive == Some(true) && next.alive == Some(false);
    let died_by_count = matches!((prev.deaths, next.deaths), (Some(a), Some(b)) if b > a);
    if died_by_alive || died_by_count {
        events.push(GameEvent::HeroDied);
    } else if prev.alive == Some(false) && next.alive == Some(true) {
        events.push(GameEvent::HeroRespawned);
    }

    if let (Some(from), Some(to)) = (&prev.game_state, &next.game_state) {
        if from != to {
            events.push(GameEvent::GameStateChanged {
                from: from.clone(),
                to: to.clone(),
            });
        }
    }

    // 放在击杀、阵亡、升级等事件之后。首帧、换英雄、刚学技能、复活、缺蓝均不触发。
    if prev.game_state == next.game_state
        && next.game_state.as_deref() == Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
        && prev.hero_name == next.hero_name
        && next.hero_name.is_some()
        && prev.alive == Some(true)
        && next.alive == Some(true)
        && next.status.health_pct.is_some_and(|hp| hp > 25)
    {
        if let Some(name) = next.status.ready_ultimate() {
            if prev.status.abilities.iter().any(|slot| {
                slot.name.as_deref() == Some(name)
                    && slot.ultimate == Some(true)
                    && slot.level.is_some_and(|level| level > 0)
                    && slot.cooldown.is_some_and(|cd| cd > 0)
            }) {
                events.push(GameEvent::UltimateReady {
                    ability: name.into(),
                });
            }
        }
    }
    events
}

/// 防刷屏冷却配置。默认值来自方案 §3.2 事件表。
#[derive(Debug, Clone)]
pub struct TriggerConfig {
    /// BP 选人变更：每次变更触发 1 次，不设额外冷却。
    pub draft_cooldown: Duration,
    /// 对线期同类提醒冷却 ≥ 90s。
    pub level_up_cooldown: Duration,
    pub item_cooldown: Duration,
    pub kill_cooldown: Duration,
    /// 阵亡复盘冷却 ≥ 120s。
    pub death_cooldown: Duration,
    pub respawn_cooldown: Duration,
    pub ultimate_cooldown: Duration,
    pub game_state_cooldown: Duration,
    /// 全局最小间隔 ≥ 25s（任意两次教练输出之间）。
    pub global_min_interval: Duration,
}

impl Default for TriggerConfig {
    fn default() -> Self {
        Self {
            draft_cooldown: Duration::ZERO,
            level_up_cooldown: Duration::from_secs(90),
            item_cooldown: Duration::from_secs(90),
            kill_cooldown: Duration::from_secs(90),
            death_cooldown: Duration::from_secs(120),
            respawn_cooldown: Duration::from_secs(90),
            ultimate_cooldown: Duration::from_secs(120),
            game_state_cooldown: Duration::ZERO,
            global_min_interval: Duration::from_secs(25),
        }
    }
}

impl TriggerConfig {
    pub fn cooldown_for(&self, kind: EventKind) -> Duration {
        match kind {
            EventKind::Draft => self.draft_cooldown,
            EventKind::LevelUp => self.level_up_cooldown,
            EventKind::ItemAcquired => self.item_cooldown,
            EventKind::Kill => self.kill_cooldown,
            EventKind::Death => self.death_cooldown,
            EventKind::Respawn => self.respawn_cooldown,
            EventKind::UltimateReady => self.ultimate_cooldown,
            EventKind::GameState => self.game_state_cooldown,
        }
    }

    /// 演示/测试用：关闭全部冷却，让每个事件都直接输出。
    pub fn no_cooldown() -> Self {
        Self {
            draft_cooldown: Duration::ZERO,
            level_up_cooldown: Duration::ZERO,
            item_cooldown: Duration::ZERO,
            kill_cooldown: Duration::ZERO,
            death_cooldown: Duration::ZERO,
            respawn_cooldown: Duration::ZERO,
            ultimate_cooldown: Duration::ZERO,
            game_state_cooldown: Duration::ZERO,
            global_min_interval: Duration::ZERO,
        }
    }
}

/// 事件触发过滤器：持有每组事件的上次触发时间与全局上次输出时间。
#[derive(Debug, Clone)]
pub struct TriggerFilter {
    config: TriggerConfig,
    last_by_kind: HashMap<EventKind, Instant>,
    last_any: Option<Instant>,
}

impl TriggerFilter {
    pub fn new(config: TriggerConfig) -> Self {
        Self { config, last_by_kind: HashMap::new(), last_any: None }
    }

    pub fn config(&self) -> &TriggerConfig {
        &self.config
    }

    /// 过滤一批事件：命中分组冷却或全局最小间隔的事件被丢弃。
    /// 同一批内只放行能通过检查的事件，并立即更新时间戳（顺序即优先级）。
    pub fn filter(&mut self, events: Vec<GameEvent>, now: Instant) -> Vec<GameEvent> {
        let mut out = Vec::new();
        for event in events {
            let kind = event.kind();
            let cooldown = self.config.cooldown_for(kind);
            if let Some(last) = self.last_by_kind.get(&kind) {
                if now.duration_since(*last) < cooldown {
                    continue;
                }
            }
            if let Some(last) = self.last_any {
                if now.duration_since(last) < self.config.global_min_interval {
                    continue;
                }
            }
            self.last_by_kind.insert(kind, now);
            self.last_any = Some(now);
            out.push(event);
        }
        out
    }
}

/// 状态机：持有上一帧快照，逐帧输入并产出过滤后的事件。
/// 首帧只建立基准，不产生事件（避免开局把已有装备误报为"刚获得"）。
#[derive(Debug, Clone)]
pub struct StateMachine {
    prev: Option<GameSnapshot>,
    filter: TriggerFilter,
    advisor: PeriodicAdvisor,
    last_assist: Option<i64>,
}

impl StateMachine {
    pub fn new(config: TriggerConfig) -> Self {
        Self {
            prev: None,
            filter: TriggerFilter::new(config),
            advisor: PeriodicAdvisor::new(),
            last_assist: None,
        }
    }

    pub fn ingest(&mut self, snapshot: GameSnapshot, now: Instant) -> Vec<GameEvent> {
        self.ingest_if(snapshot, now, |_| true)
    }

    /// 不打算讲解的事件仍参与差分，但不占用下一次提示的冷却。
    pub fn ingest_if(
        &mut self,
        snapshot: GameSnapshot,
        now: Instant,
        select: impl FnMut(&GameEvent) -> bool,
    ) -> Vec<GameEvent> {
        let Some(prev) = self.prev.replace(snapshot.clone()) else {
            return Vec::new();
        };
        // 赛后帧也可能携带整场累计的等级、击杀和死亡差异。只复盘一次，
        // 不让最后一次局内提醒的冷却吞掉结算事件。
        if snapshot.game_state.as_deref() == Some(STATE_POST_GAME) {
            if prev.game_state.as_deref() == Some(STATE_POST_GAME) {
                return Vec::new();
            }
            return vec![GameEvent::GameStateChanged {
                from: prev.game_state.unwrap_or_default(),
                to: STATE_POST_GAME.into(),
            }];
        }
        if starts_new_match(&prev, &snapshot) {
            self.filter = TriggerFilter::new(self.filter.config.clone());
            self.advisor = PeriodicAdvisor::new();
            self.last_assist = None;
            return Vec::new();
        }
        let mut raw = diff(&prev, &snapshot);
        // 赛前第一批物品槽可能比英雄名晚到。初始回城卷只更新持有和冷却，
        // 不触发购买指导，也不占用真正的装备或开局提醒的冷却。
        if snapshot.game_state.as_deref() == Some("DOTA_GAMERULES_STATE_PRE_GAME") {
            raw.retain(|e| !matches!(e, GameEvent::ItemAcquired { item } if item == "tpscroll"));
        }
        if snapshot.alive == Some(false) || raw.contains(&GameEvent::HeroDied) {
            self.last_assist = None;
            raw.retain(|e| *e == GameEvent::HeroDied);
        } else if raw.iter().any(|e| matches!(e, GameEvent::Kill { .. })) {
            self.last_assist = None;
            // 同一帧升级或拿到物品时先讲交战决策。
            raw.sort_by_key(|e| !matches!(e, GameEvent::Kill { .. }));
        } else if self.assist_chain(&prev, &snapshot) {
            raw.insert(0, GameEvent::AssistChain);
        }
        raw.retain(select);
        self.filter.filter(raw, now)
    }

    fn assist_chain(&mut self, prev: &GameSnapshot, next: &GameSnapshot) -> bool {
        let last = self.last_assist.take();
        let (Some(t0), Some(t), Some(a0), Some(a)) =
            (prev.clock_time, next.clock_time, prev.assists, next.assists)
        else {
            return false;
        };
        if prev.hero_name.is_none()
            || prev.hero_name != next.hero_name
            || prev.alive != Some(true)
            || next.alive != Some(true)
            || prev.game_state != next.game_state
            || next.game_state.as_deref() != Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
            || t0 < 0
            || t < t0
            || t - t0 > 20
            || a0 < 0
            || a < a0
        {
            return false;
        }
        let recent = last.filter(|&s| (0..=20).contains(&(t - s)));
        if a > a0 && (a - a0 >= 2 || recent.is_some()) {
            return true;
        }
        self.last_assist = if a > a0 { Some(t) } else { recent };
        false
    }

    /// 周期提醒和事件共享全局间隔。被冷却挡下时不消费目标窗口。
    pub fn periodic(&mut self, now: Instant, benchmark: Option<f64>) -> Option<String> {
        self.periodic_with_lane(now, benchmark, None)
    }

    pub fn periodic_with_lane(
        &mut self,
        now: Instant,
        benchmark: Option<f64>,
        lane: Option<(Lane, &LaneProfile)>,
    ) -> Option<String> {
        self.periodic_with_practice(now, benchmark, lane, || None)
    }

    /// 训练提示排在目标和经济之后，仅在允许播报时生成，避免消费冷却期内的练习。
    pub fn periodic_with_practice(
        &mut self,
        now: Instant,
        benchmark: Option<f64>,
        lane: Option<(Lane, &LaneProfile)>,
        practice: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        if self
            .filter
            .last_any
            .is_some_and(|t| now.duration_since(t) < self.filter.config.global_min_interval)
        {
            return None;
        }
        let message = self
            .advisor
            .check_with_lane(self.prev.as_ref()?, benchmark, lane)
            .or_else(practice)?;
        self.filter.last_any = Some(now);
        Some(message)
    }

    /// 快速掉血有独立限频。发出后普通事件仍须等完全局间隔。
    pub fn note_urgent(&mut self, now: Instant) {
        self.filter.last_any = Some(now);
    }

    pub fn last_snapshot(&self) -> Option<&GameSnapshot> {
        self.prev.as_ref()
    }
}

pub fn starts_new_match(prev: &GameSnapshot, next: &GameSnapshot) -> bool {
    let old = prev.game_state.as_deref();
    let new = next.game_state.as_deref();
    matches!((&prev.match_id, &next.match_id), (Some(a), Some(b)) if a != b)
        || (old == Some(STATE_POST_GAME) && new.is_some() && new != old)
        || (old == Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
            && matches!(
                new,
                Some(STATE_HERO_SELECTION | "DOTA_GAMERULES_STATE_PRE_GAME")
            ))
}

/// 上下文压缩：把快照提炼为一句话高密度摘要（含可选的 meta 英雄信息）。
/// 输出将同时用于文本调试、喂给 LLM 以及（Phase 2）注入实时语音会话。
pub fn summarize(snapshot: &GameSnapshot, hero_meta: Option<&HeroMeta>) -> String {
    let clock = snapshot
        .clock_time
        .map(|s| {
            let sign = if s < 0 { "-" } else { "" };
            let secs = s.unsigned_abs();
            format!("{sign}{}:{:02}", secs / 60, secs % 60)
        })
        .unwrap_or_else(|| "??:??".into());
    let hero = snapshot.hero_name.as_deref().unwrap_or("未知英雄");
    let display = hero_meta
        .map(|m| m.display_name.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(hero);
    let level = snapshot.hero_level.map_or("?".into(), |l| l.to_string());
    let kda = match (snapshot.kills, snapshot.deaths, snapshot.assists) {
        (Some(k), Some(d), Some(a)) => format!("{k}/{d}/{a}"),
        _ => "?/?/?".into(),
    };
    let items = if snapshot.items.is_empty() {
        "无装备".to_string()
    } else {
        snapshot.items.join(", ")
    };
    let mut text = format!(
        "[{clock}] {display} {level}级 KDA {kda} GPM {} 当前金币 {} 装备: {items}",
        snapshot.gpm.map_or("?".into(), |g| g.to_string()),
        snapshot.gold.map_or("?".into(), |g| g.to_string())
    );
    if snapshot.hero_name.is_some() || snapshot.alive.is_some() {
        text.push_str(&format!(" 状态: {}", snapshot.status.describe(snapshot.alive)));
    }
    if let Some(lh) = snapshot.last_hits {
        text.push_str(&format!(" 补刀{lh}"));
    }
    if let Some(denies) = snapshot.denies {
        text.push_str(&format!(" 反补{denies}"));
    }
    if !snapshot.draft_team2_picks.is_empty()
        || !snapshot.draft_team3_picks.is_empty()
        || !snapshot.draft_bans.is_empty()
    {
        let short = |names: &[String]| -> String {
            names
                .iter()
                .map(|n| n.strip_prefix("npc_dota_hero_").unwrap_or(n))
                .collect::<Vec<_>>()
                .join("/")
        };
        let mut parts: Vec<String> = Vec::new();
        if !snapshot.draft_team2_picks.is_empty() {
            parts.push(format!("队伍2[{}]", short(&snapshot.draft_team2_picks)));
        }
        if !snapshot.draft_team3_picks.is_empty() {
            parts.push(format!("队伍3[{}]", short(&snapshot.draft_team3_picks)));
        }
        if !snapshot.draft_bans.is_empty() {
            parts.push(format!("禁用[{}]", short(&snapshot.draft_bans)));
        }
        text.push_str(&format!(" 阵容:{} ", parts.join(" ")));
    }
    // 旧的手填胜率、梯队和变更没有样本日期或补丁依据。统计由上层按模式单独提供。
    text
}

/// 目标刷新倒计时（秒）。规则按 7.42 现行版本：
/// 功能神符 6:00 起每 2 分钟；赏金符 0:00 起每 4 分钟；
/// 智慧之龛 7:00 起每 7 分钟；折磨者首刷 15:00（之后为阵亡后 10 分钟，GSI 无信息不推算）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectiveTimers {
    pub powerup_sec: i64,
    pub bounty_sec: i64,
    pub wisdom_sec: i64,
    pub tormentor_first_sec: Option<i64>,
}

fn next_spawn(clock: i64, first: i64, interval: i64) -> i64 {
    if clock < first {
        first
    } else {
        first + ((clock - first) / interval + 1) * interval
    }
}

pub fn objective_countdowns(clock: i64) -> ObjectiveTimers {
    ObjectiveTimers {
        powerup_sec: next_spawn(clock, 360, 120) - clock,
        bounty_sec: next_spawn(clock, 0, 240) - clock,
        wisdom_sec: next_spawn(clock, 420, 420) - clock,
        tormentor_first_sec: if clock <= 900 { Some(900 - clock) } else { None },
    }
}

/// 目标与经济提示分别去重，避免 5:00 的经济提示挡住 6:40 的智慧之龛。
#[derive(Debug, Clone, Default)]
pub struct PeriodicAdvisor {
    last_objective: Option<i64>,
    last_economy: Option<i64>,
}

impl PeriodicAdvisor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check(
        &mut self,
        snap: &GameSnapshot,
        bench_gold_per_min: Option<f64>,
    ) -> Option<String> {
        self.check_with_lane(snap, bench_gold_per_min, None)
    }

    fn check_with_lane(
        &mut self,
        snap: &GameSnapshot,
        bench_gold_per_min: Option<f64>,
        lane: Option<(Lane, &LaneProfile)>,
    ) -> Option<String> {
        let clock = snap.clock_time?;
        if snap.game_state.as_deref() != Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
            || snap.alive != Some(true)
            || clock < 0
        {
            return None;
        }
        let critical = snap.status.health_pct.is_some_and(|hp| hp <= 25);
        let timers = objective_countdowns(clock);
        if self.last_objective.is_none_or(|t| clock - t >= 120) {
            let objective = if timers.tormentor_first_sec.is_some_and(|t| t <= 30) {
                Some("折磨者首刷临近，先看队友能否集结，别单打".to_string())
            } else if timers.wisdom_sec <= 20 {
                Some(format!(
                    "智慧之龛还有{}秒，提醒附近队友看视野再拿",
                    timers.wisdom_sec
                ))
            } else {
                None
            };
            if let Some(message) = objective {
                self.last_objective = Some(clock);
                return Some(if critical {
                    format!("{message}。自己血量低，留在能接应的位置，别单独探路")
                } else {
                    message
                });
            }
        }
        if clock < 300
            || clock % 300 > 15
            || critical
            || self.last_economy.is_some_and(|t| clock - t < 120)
            || snap.game_mode.as_deref() == Some("turbo")
        {
            return None;
        }

        // 前期优先处理直接看得见的等级问题。总体 GPM 没有同分钟、同位置或同段位口径。
        let message = if clock < 600 && matches!(snap.hero_level, Some(1 | 2)) {
            format!(
                "已到5分钟，只有{}级，跟队友去安全兵线吃经验，别单独深入",
                snap.hero_level?
            )
        } else if let Some((lane, profile)) = lane.filter(|_| clock <= 615) {
            // 只有同英雄、玩家指定的分工、同一时间点才能比较。辅助没有补刀目标。
            if lane.support() || snap.status.health_pct.is_none() || snap.hero_level.is_none() {
                return None;
            }
            let benchmark = if clock < 600 {
                &profile.lh5
            } else {
                &profile.lh10
            };
            let benchmark = benchmark.as_ref()?;
            let hits = snap.last_hits.filter(|&n| n >= 0 && n < benchmark.lower)?;
            format!(
                "约{}分钟补刀{hits}，同英雄{}职业样本{}场的下四分位为{}。\
                仅作练习参考。提醒下一波站安全侧，等小兵剩一刀血再补，受压先保经验。别报排名、猜原因或催追数字",
                clock / 60, lane.label(), profile.games, benchmark.lower
            )
        } else {
            if clock < 600 {
                return None;
            }
            let gpm = snap.gpm.filter(|v| *v > 0)?;
            let bench = bench_gold_per_min.filter(|v| *v > 0.0)?;
            let ratio = gpm as f64 / bench;
            if ratio < 0.75 {
                format!("当前GPM{gpm}，检查附近是否有没人收的安全兵线可补发育；辅助优先跟队，不抢核心刷钱")
            } else if ratio > 1.25 && snap.hero_level.is_some_and(|l| l >= 6) {
                format!("当前GPM{gpm}，检查关键技能和队友位置，条件合适再一起推进")
            } else {
                return None;
            }
        };
        self.last_economy = Some(clock);
        Some(message)
    }
}

/// 判断某件装备是否为该英雄在 meta 中的核心出装（用于决定是否值得语音提醒）。
pub fn is_core_item(hero_meta: Option<&HeroMeta>, item: &str) -> bool {
    hero_meta
        .map(|m| m.item_progression.core.iter().any(|i| i == item))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2buddy_gsi::parse_payload;

    fn snap(json: &str) -> GameSnapshot {
        GameSnapshot::from(&parse_payload(json.as_bytes()).unwrap())
    }

    #[test]
    fn scoreboard_needs_two_nonnegative_counts() {
        let both = snap(r#"{"map":{"radiant_score":10,"dire_score":0}}"#);
        assert_eq!(both.team_scores, Some([10, 0]));
        let missing = snap(r#"{"map":{"radiant_score":10}}"#);
        assert_eq!(missing.team_scores, None);
        let invalid = snap(r#"{"map":{"radiant_score":10,"dire_score":-1}}"#);
        assert_eq!(invalid.team_scores, None);
    }

    fn base(level: i32, alive: bool, items: &[&str]) -> GameSnapshot {
        let mut items_obj = serde_json::Map::new();
        for (i, item) in items.iter().enumerate() {
            items_obj.insert(
                format!("item{i}"),
                serde_json::json!({ "name": format!("item_{item}") }),
            );
        }
        let v = serde_json::json!({
            "map": {"clock_time": 720, "game_state": "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS"},
            "player": {"kills": 2, "deaths": 1, "assists": 3, "gpm": 512},
            "hero": {
                "name": "npc_dota_hero_antimage",
                "level": level,
                "alive": alive,
                "items": items_obj
            }
        });
        snap(&v.to_string())
    }

    #[test]
    fn detects_level_up_item_and_death() {
        let a = base(5, true, &["power_treads"]);
        let b = base(6, true, &["power_treads", "bfury"]);
        let events = diff(&a, &b);
        assert!(events.contains(&GameEvent::HeroLevelUp { from: 5, to: 6 }));
        assert!(events.contains(&GameEvent::ItemAcquired { item: "bfury".into() }));

        let c = base(6, false, &["power_treads", "bfury"]);
        assert!(diff(&b, &c).contains(&GameEvent::HeroDied));
    }

    #[test]
    fn draft_disappearance_is_not_a_pick_change() {
        let mut a = base(1, true, &[]);
        a.draft_fingerprint = Some("draft-v1".into());
        let b = base(1, true, &[]); // 无 draft 字段的帧
        assert!(!diff(&a, &b).contains(&GameEvent::DraftChanged));
        let mut c = base(1, true, &[]);
        c.draft_fingerprint = Some("draft-v2".into());
        assert!(diff(&a, &c).contains(&GameEvent::DraftChanged));
    }

    #[test]
    fn first_frame_sets_baseline_without_events() {
        let mut sm = StateMachine::new(TriggerConfig::no_cooldown());
        let now = Instant::now();
        assert!(sm.ingest(base(5, true, &[]), now).is_empty());
        let events = sm.ingest(base(6, true, &["bfury"]), now);
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn delayed_starting_scroll_does_not_consume_the_item_cooldown() {
        let mut sm = StateMachine::new(TriggerConfig::default());
        let pre = |items: &[&str]| {
            let mut frame = base(1, true, items);
            frame.game_state = Some("DOTA_GAMERULES_STATE_PRE_GAME".into());
            frame.clock_time = Some(-85);
            frame
        };
        let now = Instant::now();
        sm.ingest(pre(&[]), now);
        assert!(sm.ingest(pre(&["tpscroll"]), now).is_empty());
        assert_eq!(sm.last_snapshot().unwrap().items, ["tpscroll"]);
        assert_eq!(
            sm.ingest(pre(&["tpscroll", "boots"]), now),
            [GameEvent::ItemAcquired { item: "boots".into() }]
        );
    }

    #[test]
    fn cooldown_suppresses_repeat_level_up() {
        let mut sm = StateMachine::new(TriggerConfig::default());
        let t0 = Instant::now();
        sm.ingest(base(5, true, &[]), t0);
        // 10s 后升级：通过（首次）。注意全局 25s 间隔也在起作用，下面用 +95s 的死亡事件隔离测试分组冷却。
        let ev = sm.ingest(base(6, true, &[]), t0 + Duration::from_secs(10));
        assert!(ev.iter().any(|e| matches!(e, GameEvent::HeroLevelUp { .. })));
        // 20s 后再升级（距上次触发 10s < 90s 冷却）：应被压掉。
        let ev = sm.ingest(base(7, true, &[]), t0 + Duration::from_secs(20));
        assert!(ev.is_empty(), "expected cooldown suppression, got {ev:?}");
        // 110s 后再次升级（距上次触发 100s > 90s）：应放行。
        let ev = sm.ingest(base(8, true, &[]), t0 + Duration::from_secs(110));
        assert!(ev.iter().any(|e| matches!(e, GameEvent::HeroLevelUp { to: 8, .. })));
    }

    #[test]
    fn global_interval_suppresses_other_kinds() {
        let mut sm = StateMachine::new(TriggerConfig::default());
        let t0 = Instant::now();
        sm.ingest(base(5, true, &[]), t0);
        // t+5s 升级触发；t+10s 获得装备（不同分组但全局间隔 25s 未到）应被压掉。
        assert_eq!(sm.ingest(base(6, true, &[]), t0 + Duration::from_secs(5)).len(), 1);
        let ev = sm.ingest(base(6, true, &["bfury"]), t0 + Duration::from_secs(10));
        assert!(ev.is_empty(), "global interval should suppress, got {ev:?}");
    }

    #[test]
    fn draft_parsed_into_snapshot() {
        let s = snap(
            r#"{"map":{"game_state":"DOTA_GAMERULES_STATE_HERO_SELECTION","clock_time":0},
                "player":{"team":2},
                "draft":{"team2":{"picks":["npc_dota_hero_antimage"],"bans":["npc_dota_hero_medusa"]},
                         "team3":{"picks":["npc_dota_hero_axe"]}}}"#,
        );
        assert_eq!(s.player_team.as_deref(), Some("radiant"));
        assert_eq!(s.draft_team2_picks, vec!["npc_dota_hero_antimage"]);
        assert_eq!(s.draft_team3_picks, vec!["npc_dota_hero_axe"]);
        assert_eq!(s.draft_bans, vec!["npc_dota_hero_medusa"]);
        let text = summarize(&s, None);
        assert!(text.contains("队伍2[antimage]"), "{text}");
        assert!(text.contains("禁用[medusa]"), "{text}");
    }

    #[test]
    fn objective_countdowns_follow_current_timings() {
        // 0:00 时：赏金下一次在 4:00，功能神符 6:00，智慧之龛 7:00，折磨者 15:00。
        let t0 = objective_countdowns(0);
        assert_eq!(t0.bounty_sec, 240);
        assert_eq!(t0.powerup_sec, 360);
        assert_eq!(t0.wisdom_sec, 420);
        assert_eq!(t0.tormentor_first_sec, Some(900));
        // 6:00 整：功能神符刚刷新，下一次在 8:00。
        assert_eq!(objective_countdowns(360).powerup_sec, 120);
        // 15:00 后不再推算折磨者（依赖阵亡时间，GSI 无信息）。
        assert_eq!(objective_countdowns(901).tormentor_first_sec, None);
    }

    #[test]
    fn periodic_advisor_triggers_and_cools_down() {
        let mut advisor = PeriodicAdvisor::new();
        // base() 的时钟是 720、状态 IN_PROGRESS、无 GPM 字段冲突：改 GPM 模拟落后。
        let mut behind = base(6, true, &[]);
        behind.gpm = Some(400);
        behind.clock_time = Some(885); // 折磨者首刷前 15 秒窗口内
        let msg = advisor.check(&behind, Some(608.0)).unwrap();
        assert!(msg.contains("折磨者"), "{msg}");
        // 冷却内（<120s 游戏时钟）同类检查不再触发。
        let mut soon = behind.clone();
        soon.clock_time = Some(960);
        assert!(advisor.check(&soon, Some(608.0)).is_none());
        // 5 分钟检查点经济落后（绕开折磨者/智慧窗口选 1200 = 20:00，智慧下次 1260 在 60 秒外）。
        let mut adv2 = PeriodicAdvisor::new();
        let mut behind2 = base(8, true, &[]);
        behind2.gpm = Some(400);
        behind2.clock_time = Some(1200);
        let msg2 = adv2.check(&behind2, Some(608.0)).unwrap();
        assert!(msg2.contains("刷钱"), "{msg2}");
        // 经济正常时不打扰。
        let mut adv3 = PeriodicAdvisor::new();
        let mut normal = base(8, true, &[]);
        normal.gpm = Some(600);
        normal.clock_time = Some(1200);
        assert!(adv3.check(&normal, Some(608.0)).is_none());
    }

    #[test]
    fn summary_keeps_countdown_sign_and_available_gold() {
        for (seconds, clock) in [(-74, "-1:14"), (-9, "-0:09"), (0, "0:00"), (65, "1:05")] {
            let snapshot = GameSnapshot {
                clock_time: Some(seconds),
                gold: Some(600),
                ..Default::default()
            };
            let text = summarize(&snapshot, None);
            assert!(text.starts_with(&format!("[{clock}]")));
            assert!(text.contains("当前金币 600"));
        }
    }

    #[test]
    fn summary_uses_hero_name_but_omits_unverified_manual_stats() {
        let s = base(11, true, &["bfury", "manta"]);
        let meta = HeroMeta {
            display_name: "敌法师".into(),
            tier: Some("T1".into()),
            win_rate: Some(0.524),
            recent_change: "护盾抗性上调".into(),
            ..Default::default()
        };
        let text = summarize(&s, Some(&meta));
        assert!(text.contains("敌法师"));
        assert!(text.contains("11级"));
        assert!(text.contains("bfury"));
        assert!(!text.contains("52.4%") && !text.contains("护盾抗性上调"), "{text}");
        assert!(is_core_item(Some(&HeroMeta {
            item_progression: d2buddy_meta::ItemProgression {
                core: vec!["bfury".into()],
                ..Default::default()
            },
            ..Default::default()
        }), "bfury"));
    }
}
