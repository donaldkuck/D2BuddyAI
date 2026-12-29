//! 接收 GSI 的循环持有提醒凭据。这样识图、模型请求、合成和播放期间都能取消旧提醒。
use super::{
    strategy::PlanKind,
    tactics::FightCall,
    tempo::{Exercise, Guidance},
    GameContext, Reply, Turn,
};
use d2buddy_core::STATE_POST_GAME;
use d2buddy_gsi::GsiPayload;
use d2buddy_meta::{Lane, MetaStore};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Plan(PlanKind),
    Falling {
        limit: i32,
        option: Option<&'static str>,
    },
    Fight(Option<i32>),
    Teaching,
    LevelOrItem,
    Normal,
    Review,
}

#[derive(Debug)]
pub(crate) struct Ticket {
    kind: Kind,
    plan_revision: u64,
    expires_at_clock: Option<i64>,
    deadline: Option<Instant>,
    lane: Option<Lane>,
    exercise: Option<Exercise>,
    counter: Option<super::matchups::Reminder>,
    #[cfg(any(feature = "voice-local", test))]
    budget: Option<super::conversation::Item>,
}

impl Ticket {
    pub(crate) fn new(ctx: &GameContext, turn: &Turn, now: Instant) -> Self {
        let s = ctx.latest.as_ref().expect("GSI alert requires a snapshot");
        let (kind, seconds) = match &turn.reply {
            Reply::Plan(plan) => (
                Kind::Plan(plan.kind),
                plan.until - s.clock_time.expect("plan requires a game clock"),
            ),
            Reply::Fight(FightCall::Falling(option)) => {
                let hp = s.status.health_pct.unwrap_or_default();
                let limit = (hp + 4).min(if hp > 25 {
                    super::tempo::FALLING_HP_LIMIT
                } else {
                    25
                });
                (
                    Kind::Falling {
                        limit,
                        option: *option,
                    },
                    5,
                )
            }
            Reply::Fight(_) => (Kind::Fight(s.status.health_pct), 7),
            Reply::Guidance(_) | Reply::LaneLesson => (Kind::Teaching, 12),
            Reply::LevelOrItem => (Kind::LevelOrItem, 15),
            Reply::Counter(_) => (Kind::Teaching, 10),
            #[cfg(any(feature = "voice-local", test))]
            Reply::Budget(_) => (Kind::Teaching, 10),
            _ if s.game_state.as_deref() == Some(STATE_POST_GAME) => (Kind::Review, 0),
            _ => (Kind::Normal, 15),
        };
        let exercise = match turn.reply {
            Reply::Guidance(Guidance::Start(exercise)) => Some(exercise),
            _ => None,
        };
        Self {
            kind,
            plan_revision: ctx.strategy.revision,
            exercise,
            #[cfg(any(feature = "voice-local", test))]
            budget: match turn.reply {
                Reply::Budget(item) => Some(item),
                _ => None,
            },
            counter: match &turn.reply {
                Reply::Counter(hint) => Some(hint.clone()),
                _ => None,
            },
            lane: ctx.lane,
            expires_at_clock: s.clock_time.and_then(|t| t.checked_add(seconds)),
            deadline: (seconds > 0).then(|| now + Duration::from_secs(seconds as u64)),
        }
    }

    pub(crate) fn valid(&self, ctx: &GameContext, now: Instant) -> bool {
        let Some(s) = &ctx.latest else { return false };
        if self.kind == Kind::Review {
            return s.game_state.as_deref() == Some(STATE_POST_GAME);
        }
        if self.deadline.is_some_and(|t| now >= t)
            || self
                .expires_at_clock
                .zip(s.clock_time)
                .is_some_and(|(end, t)| t >= end)
        {
            return false;
        }
        match self.kind {
            Kind::Plan(kind) => {
                ctx.lane == self.lane
                    && self.plan_revision == ctx.strategy.revision
                    && s.clock_time.is_some()
                    && kind.still_useful(s)
                    && (matches!(kind, PlanKind::Tower(_) | PlanKind::Respawn)
                        || !ctx.strategy.towers.base_under_attack(now))
                    && !matches!(kind, PlanKind::Tower(key) if ctx.strategy.towers.current(now) != Some(key))
                    && if kind == PlanKind::Respawn {
                        s.alive == Some(false) && s.status.respawn_seconds.is_some_and(|v| v >= 3)
                    } else {
                        ctx.tempo.safe_to_plan(s)
                    }
            }
            Kind::Falling { limit, option } => {
                s.alive == Some(true)
                    && (option.is_none() || option == super::tactics::defensive_option(s))
                    && s.status
                        .health_pct
                        .is_some_and(|hp| (1..=limit).contains(&hp))
            }
            // 识图期间又掉了一截血，不能按旧画面继续劝玩家留下或点塔。
            Kind::Fight(Some(before)) => s.status.health_pct.is_some_and(|hp| before - hp < 10),
            // 升级和新装备可以等交战结束后再由玩家追问，极速模式也适用。
            Kind::LevelOrItem => ctx.tempo.safe_to_plan(s),
            Kind::Teaching => {
                #[cfg(any(feature = "voice-local", test))]
                if self
                    .budget
                    .is_some_and(|item| !ctx.conversation.valid_budget(item, s))
                {
                    return false;
                }
                ctx.lane == self.lane
                    && ctx.tempo.safe_to_teach(s)
                    && self
                        .counter
                        .as_ref()
                        .is_none_or(|hint| ctx.matchups.valid(hint, s))
            }
            _ => true,
        }
    }
}

#[derive(Default)]
pub(crate) struct AlertQueue {
    pending: Option<(Ticket, Turn)>,
    active: Option<Ticket>,
}

impl AlertQueue {
    /// 每一帧先推进对局。返回 true 时调用方必须停止当前主动提醒和已入队的音频。
    pub fn update(
        &mut self,
        ctx: &mut GameContext,
        data: &GsiPayload,
        store: &MetaStore,
        now: Instant,
    ) -> bool {
        let changed =
            (self.pending.is_some() || self.active.is_some()) && ctx.invalidates_alert(data);
        let hp = |ctx: &GameContext| ctx.latest.as_ref().and_then(|s| s.status.health_pct);
        let previous_hp = hp(ctx);
        let next = ctx.process_at(data, store, now).into_iter().find(|turn| {
            !ctx.local_only
                || !(turn.needs_model()
                    || matches!(
                        turn.reply,
                        Reply::Fight(
                            FightCall::CheckTower | FightCall::Regroup | FightCall::Position(_)
                        )
                    ))
        });
        // 跨入低血量档时取消其他提示，保留仍然有效的快速掉血提醒。
        let critical = matches!((previous_hp, hp(ctx)), (Some(26..), Some(..=25)));
        let stale = |ticket: &mut Ticket| {
            // 按提醒发出之后的最低点判断是否已经回血，同一秒内的多帧也算。
            if let (Kind::Falling { limit, .. }, Some(current)) = (&mut ticket.kind, hp(ctx)) {
                *limit = (*limit).min(current + 4);
            }
            changed
                || (critical && !matches!(ticket.kind, Kind::Falling { .. }))
                || !ticket.valid(ctx, now)
        };
        if self
            .pending
            .as_mut()
            .is_some_and(|(ticket, _)| stale(ticket))
        {
            self.pending = None;
        }
        let mut stop = self.active.as_mut().is_some_and(stale);
        if let Some(turn) = next {
            let ticket = Ticket::new(ctx, &turn, now);
            if self.active.is_some() && matches!(ticket.kind, Kind::Falling { .. } | Kind::Review) {
                stop = true;
            }
            self.pending = Some((ticket, turn));
        }
        if stop {
            self.active = None;
        }
        stop
    }

    pub fn request(&mut self, ctx: &GameContext, turn: Turn, now: Instant) -> bool {
        if self.pending.is_some() || self.active.is_some() {
            return false;
        }
        self.pending = Some((Ticket::new(ctx, &turn, now), turn));
        true
    }

    pub fn start(&mut self, ctx: &GameContext, now: Instant) -> Option<Turn> {
        let (ticket, turn) = self.pending.take()?;
        if !ticket.valid(ctx, now) {
            return None;
        }
        // 另一条路也可能改变比分。只挡住未开始的交战后计划，播放中仍按个人状态取消。
        if matches!(ticket.kind, Kind::Plan(kind) if kind.post_fight() || matches!(kind, PlanKind::Equipment(_)))
        {
            let clock = ctx.latest.as_ref()?.clock_time?;
            if !ctx.strategy.score_stable(clock) {
                return None;
            }
        }
        self.active = Some(ticket);
        Some(turn)
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.active.as_ref()?.deadline
    }

    #[cfg(any(feature = "voice-local", test))]
    pub fn supersedes_live_decision(&self, ctx: &GameContext) -> bool {
        ctx.danger
            || ctx.latest.as_ref().is_some_and(|s| s.alive == Some(false))
            || self
                .pending
                .as_ref()
                .is_some_and(|(ticket, _)| matches!(ticket.kind, Kind::Falling { .. }))
    }

    pub fn cancel(&mut self) {
        self.active = None;
    }

    pub fn complete(&mut self, ctx: &mut GameContext, now: Instant) {
        if let Some(ticket) = self.active.take().filter(|t| t.valid(ctx, now)) {
            if let (Kind::Plan(kind), Some(s)) = (ticket.kind, ctx.latest.as_ref()) {
                ctx.strategy.delivered(kind, s, now);
            }
            if let Some(exercise) = ticket.exercise {
                ctx.tempo.delivered(exercise);
            }
        }
    }
}
