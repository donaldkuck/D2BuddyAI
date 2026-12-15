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

use d2buddy_gsi::{draft_fingerprint, normalize_game_mode, normalize_team, parse_draft, GsiPayload};
use d2buddy_meta::HeroMeta;
use serde::Serialize;
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const STATE_HERO_SELECTION: &str = "DOTA_GAMERULES_STATE_HERO_SELECTION";
pub const STATE_POST_GAME: &str = "DOTA_GAMERULES_STATE_POST_GAME";

/// 从一帧 GSI 推送提炼出的规范化快照（差分计算的输入）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameSnapshot {
    pub clock_time: Option<i64>,
    pub game_state: Option<String>,
    pub hero_name: Option<String>,
    pub hero_level: Option<i32>,
    pub alive: Option<bool>,
    pub kills: Option<i32>,
    pub deaths: Option<i32>,
    pub assists: Option<i32>,
    pub last_hits: Option<i32>,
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
            clock_time: p.map.as_ref().and_then(|m| m.clock_time.or(m.game_time)),
            game_state: p.map.as_ref().and_then(|m| m.game_state.clone()),
            hero_name: hero.and_then(|h| h.name.clone()),
            hero_level: hero.and_then(|h| h.level),
            alive: hero.and_then(|h| h.alive),
            kills: player.and_then(|pl| pl.kills).or_else(|| hero.and_then(|h| h.kills)),
            deaths: player.and_then(|pl| pl.deaths).or_else(|| hero.and_then(|h| h.deaths)),
            assists: player.and_then(|pl| pl.assists).or_else(|| hero.and_then(|h| h.assists)),
            last_hits: player.and_then(|pl| pl.last_hits),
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
    /// 英雄阵亡瞬间（alive: true -> false 或 deaths 增加）。
    HeroDied,
    /// 英雄复活。
    HeroRespawned,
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
            GameEvent::Kill { .. } => EventKind::Kill,
            GameEvent::HeroDied => EventKind::Death,
            GameEvent::HeroRespawned => EventKind::Respawn,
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
}

impl StateMachine {
    pub fn new(config: TriggerConfig) -> Self {
        Self {
            prev: None,
            filter: TriggerFilter::new(config),
        }
    }

    pub fn ingest(&mut self, snapshot: GameSnapshot, now: Instant) -> Vec<GameEvent> {
        let Some(prev) = self.prev.replace(snapshot.clone()) else {
            return Vec::new();
        };
        let raw = diff(&prev, &snapshot);
        self.filter.filter(raw, now)
    }

    pub fn last_snapshot(&self) -> Option<&GameSnapshot> {
        self.prev.as_ref()
    }
}

/// 上下文压缩：把快照提炼为一句话高密度摘要（含可选的 meta 英雄信息）。
/// 输出将同时用于文本调试、喂给 LLM 以及（Phase 2）注入实时语音会话。
pub fn summarize(snapshot: &GameSnapshot, hero_meta: Option<&HeroMeta>) -> String {
    let clock = snapshot
        .clock_time
        .map(|s| format!("{}:{:02}", s / 60, s.rem_euclid(60)))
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
        "[{clock}] {display} {level}级 KDA {kda} GPM {} 装备: {items}",
        snapshot.gpm.map_or("?".into(), |g| g.to_string())
    );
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
    if let Some(meta) = hero_meta {
        if let Some(wr) = meta.win_rate {
            text.push_str(&format!(" meta={}级胜率{:.1}%", meta.tier.as_deref().unwrap_or("?"), wr * 100.0));
        }
        if !meta.recent_change.is_empty() {
            text.push_str(&format!(" 本patch变更: {}", meta.recent_change));
        }
    }
    text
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
    fn summary_mentions_hero_items_and_meta() {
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
        assert!(text.contains("52.4%"), "summary: {text}");
        assert!(is_core_item(Some(&HeroMeta {
            item_progression: d2buddy_meta::ItemProgression {
                core: vec!["bfury".into()],
                ..Default::default()
            },
            ..Default::default()
        }), "bfury"));
    }
}
