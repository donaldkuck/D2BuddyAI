//! 结合比赛时钟和可见信息安排下一波目标，不发出瞬时操作口令。
pub(super) mod conversion;
mod farming;
mod next;
pub(super) mod outlook;
#[cfg(any(feature = "voice-local", test))]
pub(super) use outlook::{asks_outlook, asks_trend};
mod towers;
use super::{GameContext, Reply, Turn};
use d2buddy_core::{is_core_item, objective_countdowns, GameSnapshot};
use d2buddy_llm::ChatPrompt;
use d2buddy_meta::{Lane, MetaStore};
use d2buddy_vision::{FightScene, Focus};
pub(crate) use next::Gear;
use std::time::{Duration, Instant};

const PLAYING: &str = "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS";
const OPENING: &str = "这局的大局思路和转线计划";
const QUIET_SECONDS: i64 = 16;

#[cfg(any(feature = "voice-local", test))]
pub(super) fn wants_plan(text: &str) -> bool {
    let has = |words: &str| words.split_whitespace().any(|w| text.contains(w));
    !has("出装 买什么 多少钱 哪件 装备 学什么 加点 冷却 多少血 多少蓝 几秒 多少秒 多久 倒计时")
        && (conversion::about_fights(text) || has("大局 运营 节奏 下一波去哪 下一步去哪 该去哪 去哪里 该做什么 干嘛 干什么 做点什么 带线 抱团 转线 转边 换资源 守塔 推塔 收线 打盾 控符 游走 换路 留线 第一晚 第一个夜晚"))
}

pub(super) fn guide(prompt: &mut ChatPrompt, s: Option<&GameSnapshot>, lane: Option<Lane>) {
    prompt.system.push_str("这次讲大局，规划接下来一两波兵。按玩家分工给一个优先目标和改变计划的条件。\
        从兵线、集合、视野、资源和装备进度里只选最相关的依据。没有路线证据就教玩家怎么选路，不指定哪条路，不假定仍在对线。\
        时钟只代表预计刷新，别读相对倒计时，不根据旧画面指挥追逃或施法。");
    if let Some(role) = lane {
        let position = match role {
            Lane::SafeCore => "一号位",
            Lane::Mid => "二号位",
            Lane::OffCore => "三号位",
            Lane::OffSupport => "四号位",
            Lane::SafeSupport => "五号位",
        };
        let priority = if role.support() {
            "辅助优先确认谁需要保护、谁能一起做视野，不能仅因正补少就要求抢核心补刀"
        } else {
            "核心优先权衡接线发育与跟队集合"
        };
        prompt.user.push_str(&format!(
            "\n玩家自报分工为{position}，不代表当前位置。{priority}。"
        ));
    }
    if let Some(s) = s.filter(|s| s.alive == Some(true) && s.game_state.as_deref() == Some(PLAYING))
    {
        if let Some((_, action)) = s.clock_time.and_then(|t| objective(s, lane, t)) {
            prompt.user.push_str(&format!(
                "\n近期目标参考（仍须结合玩家的问题和现场） {action}"
            ));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlanKind {
    Routine,
    CoreRally,
    Tower((&'static str, &'static str)),
    Objective(i64),
    Equipment(Gear),
    Respawn,
    Regroup,
    Rotate,
    Push,
    CarryAegis,
    CheckRoshan,
}

impl PlanKind {
    pub(crate) fn post_fight(self) -> bool {
        matches!(
            self,
            Self::Regroup | Self::Rotate | Self::Push | Self::CarryAegis | Self::CheckRoshan
        )
    }

    fn check_scene(self) -> bool {
        matches!(
            self,
            Self::Push | Self::Rotate | Self::CarryAegis | Self::CheckRoshan
        )
    }
}

#[derive(Debug)]
pub(super) struct Plan {
    pub line: Option<String>,
    pub until: i64,
    pub kind: PlanKind,
    #[cfg_attr(not(feature = "replay"), allow(dead_code))]
    pub from_cases: bool,
}

impl Plan {
    pub fn observe(&mut self, scene: FightScene, tower_group: bool) {
        if !self.kind.check_scene() {
            return;
        }
        if matches!(
            scene,
            FightScene::UnderAttack | FightScene::EnemyWithoutCover
        ) {
            self.line = None;
        } else if tower_group {
            self.line = Some("如果队友和兵线还在塔下，交战结束后优先一起推塔。".into());
        }
    }
}

#[derive(Default)]
pub(super) struct Strategy {
    pub(super) towers: towers::Towers,
    next: next::Next,
    pub(super) scores: conversion::Scores,
    pub(super) revision: u64,
    last: Option<(i64, Instant)>,
    score_quiet_until: i64,
    last_objective: Option<i64>,
    participation: Option<Participation>,
    last_conversion: Option<i64>,
    last_rally: Option<i64>,
    died_at: Option<i64>,
    last_death: Option<(i64, &'static str)>,
}

struct Participation {
    start: i64,
    wall: Instant,
    last: i64,
    before: Option<[i32; 2]>,
}

impl Strategy {
    pub(super) fn score_stable(&self, t: i64) -> bool {
        t >= self.score_quiet_until
    }

    // 第一次参战确定有效期。后续击杀或助攻只延后开口，不能把旧计划无限延期。
    fn observe(
        &mut self,
        prev: Option<&GameSnapshot>,
        s: &GameSnapshot,
        fight: bool,
        t: i64,
        now: Instant,
    ) {
        self.next.observe(prev, s, t, now);

        let Some(p) = prev else {
            self.died_at = None;
            self.participation = None;
            return;
        };
        // 比分可能来自另一条路，变化时推迟计划。只有个人参战才触发交战后建议。
        if let (Some([a, b]), Some([x, y])) = (p.team_scores, s.team_scores) {
            if x >= a && y >= b && (x > a || y > b) {
                self.score_quiet_until = t.saturating_add(QUIET_SECONDS);
            }
        }
        if s.alive == Some(false) && p.alive == Some(true) {
            self.died_at = Some(t);
        } else if s.alive != Some(false) || p.alive.is_none() {
            self.died_at = None;
        }
        if p.alive != Some(true) || s.alive != Some(true) {
            self.participation = None;
            return;
        }
        if self.participation.as_ref().is_some_and(|a| {
            t - a.start > 30 || now.duration_since(a.wall) >= Duration::from_secs(30)
        }) {
            self.participation = None;
        }
        if let Some(a) = self.participation.as_mut() {
            // 即使事件去重挡住了播报，个人计数变化仍代表新的参战证据。
            if fight
                || p.kills.zip(s.kills).is_some_and(|(a, b)| b > a)
                || p.assists.zip(s.assists).is_some_and(|(a, b)| b > a)
            {
                a.last = t;
            }
        } else if fight {
            self.participation = Some(Participation {
                start: t,
                wall: now,
                last: t,
                before: p.team_scores,
            });
        }
    }
}

/// 只用已有的版本时钟。用比赛分钟标明目标，避免读出请求时的旧倒计时。
fn objective(s: &GameSnapshot, lane: Option<Lane>, t: i64) -> Option<(i64, String)> {
    if s.game_mode.as_deref() == Some("turbo") {
        return None;
    }
    let timers = objective_countdowns(t);
    let soon = |left| (18..=45).contains(&left);
    let support = lane.is_some_and(Lane::support);
    let (left, name, plan) = if soon(timers.wisdom_sec) {
        let action = if t >= 900 {
            "先看哪路线要守，有队友顺路再考虑去拿"
        } else if t >= 600 {
            "提前分好谁收线、谁跟队控视野"
        } else if support {
            "搭档能单站再约队友一起做入口视野"
        } else if lane == Some(Lane::SafeCore) {
            "提前和辅助说好谁守线，别两个人都走"
        } else {
            "先处理兵线，再约队友一起控入口视野"
        };
        (timers.wisdom_sec, "智慧之龛", action)
    } else if let Some(left) = timers.tormentor_first_sec.filter(|&v| soon(v)) {
        let action = if support {
            "先和队友确认能否集合，再一起做入口视野"
        } else {
            "先处理边线，队友能集合再考虑一起打"
        };
        (left, "折磨者首刷", action)
    } else if (300..360).contains(&t)
        && soon(timers.powerup_sec)
        && (support || lane == Some(Lane::Mid))
    {
        let action = if support {
            "先看搭档能否单站，再决定要不要帮中路控符"
        } else {
            "提前处理好中线，再和辅助商量控哪一侧"
        };
        (timers.powerup_sec, "功能神符", action)
    } else {
        return None;
    };
    let at = t + left;
    Some((at, format!("{}分钟看{name}，{plan}。", at / 60)))
}

impl GameContext {
    pub(super) fn plan(
        &mut self,
        previous: Option<&GameSnapshot>,
        fight: bool,
        store: &MetaStore,
        now: Instant,
    ) -> Option<Turn> {
        let s = self.latest.as_ref()?;
        let t = s.clock_time.filter(|&t| {
            t >= 0 && s.hero_name.is_some() && s.game_state.as_deref() == Some(PLAYING)
        })?;
        let state = &mut self.strategy;
        let prev = previous.filter(|p| {
            p.hero_name == s.hero_name
                && p.game_state == s.game_state
                && !d2buddy_core::starts_new_match(p, s)
                && p.clock_time.is_some_and(|a| a <= t && t - a <= 8)
        });
        state.observe(prev, s, fight, t, now);
        // 后期智慧之龛只在玩家提问时提供，避免整局每七分钟重复同一句。
        let target = objective(s, self.lane, t).filter(|(at, _)| {
            s.alive == Some(true) && *at <= 900 && Some(*at) != state.last_objective
        });
        let gap = if target.is_some() { 25 } else { 45 };
        if !(s.alive == Some(true) && state.towers.urgent(t, now))
            && state.last.is_some_and(|(a, wall)| {
                t - a < gap || now.duration_since(wall) < Duration::from_secs(25)
            })
        {
            return None;
        }
        let support = self.lane.is_some_and(Lane::support);
        let mut until = t + 12;
        let mut kind = PlanKind::Routine;
        let mut topic = None;
        let mut from_cases = false;
        let line = if s.alive == Some(false) {
            let left = s.status.respawn_seconds?;
            if self.local_only && !state.towers.base_under_attack(now) {
                return None;
            }
            if !(5..=12).contains(&(t - state.died_at?)) || left < 10 {
                return None;
            }
            state.died_at = None;
            let advice = if left >= 50 {
                "复活前先看哪路兵最接近高地，和队友确认谁能清线拖到人齐。"
            } else if left >= 30 {
                "复活前先看哪路可能进塔，和队友分好谁守线、在哪儿集合。"
            } else if support {
                "复活前看看哪个核心要接危险线，提前和他约好在哪儿碰头。"
            } else {
                "复活前先看哪路兵线快进己方塔，没人收再考虑去接。"
            };
            if state
                .last_death
                .is_some_and(|(a, last)| t - a < 300 || (last == advice && t - a < 900))
            {
                return None;
            }
            state.last_death = Some((t, advice));
            kind = PlanKind::Respawn;
            if self.local_only {
                let (lane, building) = state.towers.current(now)?;
                format!("己方{lane}{building}正在掉血，你还有{left}秒复活，提醒队友先清兵。")
            } else {
                advice.into()
            }
        } else if !self.tempo.safe_to_plan(s)
            || state
                .participation
                .as_ref()
                .is_some_and(|a| t - a.last < QUIET_SECONDS || !state.score_stable(t))
        {
            return None;
        } else if let Some(key) = state.towers.alert(t, now) {
            kind = PlanKind::Tower(key);
            until = t + 6;
            towers::Towers::line(key)
        } else if state.towers.base_under_attack(now) {
            // 防守提醒还在冷却时，避免给出相反的转场计划。
            return None;
        } else if let Some((at, action)) = target {
            state.last_objective = Some(at);
            kind = PlanKind::Objective(at);
            until = until.min(at - 8);
            action
        } else if let Some(a) = state
            .participation
            .as_ref()
            .filter(|_| state.last_conversion.is_none_or(|a| t - a >= 150))
        {
            let case = state
                .scores
                .advice(s, store, now, support, a.last > a.start);
            if self.local_only
                && (s.status.health_pct.is_none_or(|hp| hp <= 40)
                    || (case.is_none() && !Gear::Aegis.equipped(s)))
            {
                state.participation = None;
                return None;
            }
            state.last_conversion = Some(t);
            if s.status.health_pct.is_some_and(|hp| hp <= 40) {
                kind = PlanKind::Regroup;
                "交战结束后，先和队友分好谁接线、谁补给，再约下一波集合。".into()
            } else if let Some((goal, advice)) = case {
                from_cases = true;
                kind = goal;
                advice.into()
            } else if self.local_only {
                kind = PlanKind::CarryAegis;
                "你身上有盾。等兵线和队友到塔下再上前点塔。".into()
            } else if a
                .before
                .zip(s.team_scores)
                .is_some_and(|([r, d], [x, y])| x > r && y > d)
            {
                kind = PlanKind::Regroup;
                "刚才双方都有击杀，先确认谁能集合。人不齐就分好谁接线。".into()
            } else if support {
                kind = PlanKind::Rotate;
                "交战结束后，看哪路有队友带线，跟队补那一路的视野。".into()
            } else if t < 600 {
                kind = PlanKind::Rotate;
                "交战结束后先看兵线。有人接线，再考虑转到别路帮队友。".into()
            } else if Gear::Aegis.equipped(s) {
                kind = PlanKind::CarryAegis;
                "交战结束后，趁盾还在先和队友选一路带线。人不齐就先控周围视野。".into()
            } else if t >= 1200 && a.last > a.start {
                kind = PlanKind::CheckRoshan;
                "交战结束后先看兵线。线带出去了，再和队友确认肉山还在不在、入口有没有视野。".into()
            } else {
                kind = PlanKind::Push;
                "交战结束后先看兵线。先接没人管的安全线，队友能靠过来再一起往前带。".into()
            }
        } else if !self.local_only && t < 35 {
            match self.lane {
                None => {
                    topic = Some(OPENING.to_owned());
                    "先和队友分好谁收线、谁保护。你这局打几号位？".into()
                }
                Some(Lane::Mid) => "对线先稳住中路经验，转边路前先看中线会不会进塔。".into(),
                Some(_) if support => "对线优先保搭档吃经验，等他能单站再考虑游走。".into(),
                Some(_) => "对线先把兵线留在安全侧，给辅助留出游走的机会。".into(),
            }
        } else if !self.local_only && (175..=195).contains(&t) {
            if support {
                "下一波看搭档能不能单站。能就和中路商量游走，不能就先护线。".into()
            } else {
                "转线前先看这波兵谁来收。没人接线，就先保住这波经验。".into()
            }
        } else if let Some(line) = farm_plan(s, self.lane, store, t) {
            line
        } else {
            let p = prev.filter(|p| p.alive == Some(true))?;
            let hero = s.hero_name.as_deref().and_then(|h| store.hero(h));
            if let Some((gear, advice)) = state
                .score_stable(t)
                .then(|| state.next.take(s, t, support))
                .flatten()
            {
                kind = gear;
                advice
            } else if !self.local_only
                && state.last_rally.is_none_or(|last| t - last >= 120)
                && s.status.main_items.iter().any(|id| {
                    !p.items.contains(id)
                        && is_core_item(hero, id)
                        && !Gear::ALL.iter().any(|g| g.key() == id)
                })
            {
                kind = PlanKind::CoreRally;
                if support {
                    "关键装到手，先和队友选好下一座要推的塔，再一起补周围视野。".into()
                } else {
                    "关键装到手，下一波看哪路有兵线和队友，优先围绕那座塔集合。".into()
                }
            } else if !self.local_only
                && matches!((p.hero_level, s.hero_level), (Some(1..=5), Some(6)))
            {
                "到六级了。先看大招和队友能否配合，再决定要不要转线。".into()
            } else {
                // 仅提醒对话中已经明确选定的装备，沿用预算变化和撤销检查。
                #[cfg(any(feature = "voice-local", test))]
                if self.tempo.safe_to_teach(s) {
                    if let Some(item) = self.conversation.budget(p, s) {
                        state.last = Some((t, now));
                        return Some(Turn {
                            reply: Reply::Budget(item),
                            ..Turn::plain(ChatPrompt::user_only(format!(
                                "{}的全价已够",
                                item.title
                            )))
                        });
                    }
                }
                return None;
            }
        };
        state.last = Some((t, now));
        state.participation = None;
        let prompt = ChatPrompt::user_only(line.clone());
        Some(Turn {
            focus: kind.check_scene().then_some(Focus::Scene),
            topic,
            reply: Reply::Plan(Plan {
                line: Some(line),
                until,
                kind,
                from_cases,
            }),
            ..Turn::plain(prompt)
        })
    }
}

// 只在真实样本可比时建议调整接线顺序，不把职业选手的补刀当作硬指标。
fn farm_plan(s: &GameSnapshot, lane: Option<Lane>, store: &MetaStore, t: i64) -> Option<String> {
    if !matches!(t, 300..=315 | 600..=615) || s.game_mode.as_deref() == Some("turbo") {
        return None;
    }
    if t < 600 && matches!(s.hero_level, Some(1 | 2)) {
        return Some("五分钟还没到三级，先找队友能保护的一路补经验，再安排转线。".into());
    }
    let (role, profile) = super::lanes::sample(s, lane, store)?;
    let sample = if t < 600 { &profile.lh5 } else { &profile.lh10 };
    if role.support() || s.last_hits? >= sample.as_ref()?.lower {
        return None;
    }
    let hits = s.last_hits?;
    let lower = sample.as_ref()?.lower;
    let prefix = format!(
        "{}分钟{hits}刀，比同位置样本下四分位少{}刀。",
        t / 60,
        lower - hits
    );
    if t < 600 {
        if let Some(stats) = super::rotations::lookup(s, lane, store) {
            return Some(format!(
                "{prefix}{}",
                super::rotations::priority(stats, role)
            ));
        }
    }
    Some(format!(
        "{prefix}下一波优先收塔前兵补发育，没人接线就别转场。"
    ))
}

/// 只回答明确的二选一。没有队友位置和交战距离，不能断言赶得上。
#[cfg(any(feature = "voice-local", test))]
pub(super) fn asks_farm(text: &str) -> bool {
    let has = |terms: &str| terms.split_whitespace().any(|w| text.contains(w));
    has("刷钱 发育 补经济 打钱 收线 带线 补刀 刷野 继续刷 先刷 刷还是")
        && has("参团 跟团 打团 抱团 跟队 集合 接团")
        && has("还是 或者 该不该 要不要")
        && !has("职业 高手 复盘 上一波 刚才 为什么 买什么 出装 传送 反打 撤退")
}

fn farm_default(s: Option<&GameSnapshot>, lane: Option<Lane>) -> Option<&'static str> {
    let s = s.filter(|s| s.game_state.as_deref() == Some(PLAYING))?;
    Some(match (s.alive?, lane) {
        (false, _) => "复活前先问队友准备守哪座塔。复活后能赶上就去集合，已经散了再接安全线。",
        _ if s.status.health_pct? <= 25 => {
            "先补状态，别残血赶团或去远线。恢复后再看队友是否还在争目标。"
        }
        (_, Some(role)) if role.support() => {
            "优先跟能一起行动的队友，先问要守哪座塔或控哪片视野。没人集合再补核心不收的安全线。"
        }
        (_, Some(Lane::SafeCore)) => {
            "先收附近安全线。队友要守塔或争肉山，确认能及时到场再停刷集合，别追已经散掉的团。"
        }
        (_, Some(_)) if s.status.ready_ultimate().is_some() => {
            "大招已就绪，先问队友能否一起争塔或肉山。有人响应就集合，否则先收安全线。"
        }
        (_, Some(_)) => {
            "先确认队友要争什么。能赶上守塔或推塔就跟队，否则就近收线，别刷到离队太远。"
        }
        (_, None) => {
            "队友有明确目标、你也赶得上就集合。否则核心收安全线，辅助跟人做视野。你打几号位？"
        }
    })
}

#[test]
fn farm_choice_respects_health_and_role() {
    let mut s = GameSnapshot {
        game_state: Some(PLAYING.into()),
        alive: Some(true),
        ..Default::default()
    };
    let q = "现在该刷钱还是跟团";
    assert!(asks_farm(q));
    assert_eq!(farm_default(Some(&s), None), None);
    s.status.health_pct = Some(80);
    assert!(farm_default(Some(&s), Some(Lane::SafeCore))
        .unwrap()
        .contains("安全线"));
    assert!(farm_default(Some(&s), Some(Lane::OffSupport))
        .unwrap()
        .contains("视野"));
    assert!(!asks_farm("职业选手刷钱还是跟团"));
    s.status.health_pct = Some(20);
    assert!(farm_default(Some(&s), None).unwrap().contains("补状态"));
}
