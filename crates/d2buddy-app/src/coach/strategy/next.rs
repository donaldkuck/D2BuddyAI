//! 单局短计划。候选不等于送达，只有队列确认播放完毕才允许用作追问依据。
#[cfg(any(feature = "voice-local", test))]
use super::PLAYING;
use super::{PlanKind, Strategy};
use d2buddy_core::GameSnapshot;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gear {
    Aegis,
    Bkb,
    Blink,
    Fury,
    Manta,
    Greaves,
    Pipe,
    Desolator,
}

impl Gear {
    pub(crate) const ALL: [Self; 8] = [
        Self::Aegis,
        Self::Bkb,
        Self::Blink,
        Self::Fury,
        Self::Manta,
        Self::Greaves,
        Self::Pipe,
        Self::Desolator,
    ];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Aegis => "aegis",
            Self::Bkb => "black_king_bar",
            Self::Blink => "blink",
            Self::Fury => "bfury",
            Self::Manta => "manta",
            Self::Greaves => "guardian_greaves",
            Self::Pipe => "pipe",
            Self::Desolator => "desolator",
        }
    }

    #[cfg(any(feature = "voice-local", test))]
    fn title(self) -> &'static str {
        match self {
            Self::Aegis => "不朽之守护",
            Self::Bkb => "黑皇杖",
            Self::Blink => "跳刀",
            Self::Fury => "狂战斧",
            Self::Manta => "分身斧",
            Self::Greaves => "卫士胫甲",
            Self::Pipe => "洞察烟斗",
            Self::Desolator => "黯灭",
        }
    }

    pub(crate) fn equipped(self, s: &GameSnapshot) -> bool {
        s.status.main_items.iter().any(|item| item == self.key())
    }

    fn active(self) -> bool {
        !matches!(self, Self::Aegis | Self::Fury | Self::Desolator)
    }

    fn blocked(self, s: &GameSnapshot) -> bool {
        if !self.active() {
            return false;
        }
        s.status.active_slots.iter().any(|slot| {
            slot.name.as_deref() == Some(self.key())
                && (slot.cooldown.is_some_and(|v| v > 0) || slot.can_cast == Some(false))
        })
    }

    fn advice(self, support: bool) -> &'static str {
        match self {
            Self::Aegis => "你带着盾，和队友选一路把线带过去。人没齐就先控周围视野。",
            Self::Bkb => "黑皇杖在主栏了。和队友约下一波集合，等装备能用、兵线到位再争目标。",
            Self::Blink if support => "有跳刀了，和能跟伤害的核心约好集合点，先一起做入口视野。",
            Self::Blink => "跳刀在主栏了。先和能跟伤害的队友约好下一波，没人能跟就先处理线。",
            Self::Fury => "有狂战斧了，下一轮把安全线和附近野区连起来刷。要守塔就留好回防路线。",
            Self::Manta => "有分身斧了，下一波可以用幻象处理远线，真身往队友能接应的位置靠。",
            Self::Greaves => "卫士胫甲在主栏了，下波跟需要续航的核心一起走，集合前先确认装备冷却。",
            Self::Pipe => "烟斗在主栏了，和前排约好一起控入口。队友分散时先等集合。",
            Self::Desolator => "有黯灭了，先看哪路兵线快进塔。队友能跟再一起磨塔。",
        }
    }
}

#[derive(Clone, Copy)]
struct Pending {
    item: Gear,
    at: i64,
    wall: Instant,
}

#[derive(Clone, Copy)]
struct Goal {
    #[cfg(any(feature = "voice-local", test))]
    start: i64,
    kind: PlanKind,
    end: i64,
    wall_end: Instant,
    #[cfg(any(feature = "voice-local", test))]
    scores: Option<[i32; 2]>,
}

#[derive(Default)]
pub(super) struct Next {
    seen: Vec<Gear>,
    pending: Option<Pending>,
    last_gear: Option<i64>,
    goal: Option<Goal>,
    last_aegis: Option<i64>,
    last_frame: Option<Instant>,
}

impl Next {
    pub(super) fn clear(&mut self) {
        self.pending = None;
        self.goal = None;
    }

    pub(super) fn observe(
        &mut self,
        prev: Option<&GameSnapshot>,
        s: &GameSnapshot,
        t: i64,
        now: Instant,
    ) {
        let timely = self
            .last_frame
            .replace(now)
            .is_some_and(|last| now.duration_since(last) <= Duration::from_secs(8));
        let continuous =
            timely && prev.is_some_and(|p| p.alive == Some(true)) && s.alive == Some(true);
        if !continuous {
            self.clear();
        }
        if self
            .goal
            .is_some_and(|g| now >= g.wall_end || t >= g.end || !g.kind.anchored(s))
        {
            self.goal = None;
        }
        if self.pending.is_some_and(|p| {
            t - p.at > 30
                || now.duration_since(p.wall) >= Duration::from_secs(30)
                || !p.item.equipped(s)
        }) {
            self.pending = None;
        }
        // 同一件背包换位不重报。盾会在不同轮次重新取得，长期离开主栏才允许再次识别。
        if Gear::Aegis.equipped(s) {
            if self.last_aegis.is_some_and(|a| t - a >= 120) {
                self.seen.retain(|&i| i != Gear::Aegis);
            }
            self.last_aegis = Some(t);
        }
        // 从中途连接、换英雄或丢帧恢复时，只建库存基线。背包换位不算新装备。
        let mut fresh = None;
        for item in Gear::ALL {
            if !item.equipped(s) || self.seen.contains(&item) {
                continue;
            }
            self.seen.push(item);
            if continuous
                && prev.is_some_and(|p| {
                    !p.status.main_items.is_empty() && !p.items.iter().any(|key| key == item.key())
                })
            {
                fresh.get_or_insert(item);
            }
        }
        if let Some(item) = fresh {
            self.pending = Some(Pending {
                item,
                at: t,
                wall: now,
            });
            self.goal = None;
        }
    }

    pub(super) fn take(
        &mut self,
        s: &GameSnapshot,
        t: i64,
        support: bool,
    ) -> Option<(PlanKind, String)> {
        let pending = self.pending?;
        // 主动装备可能一到手就投入交战，先等一个完整的安静窗口。
        let settle = if pending.item.active() {
            super::QUIET_SECONDS
        } else {
            6
        };
        if t - pending.at < settle
            || pending.item.blocked(s)
            || s.status.health_pct.is_none_or(|v| v <= 40)
            || self.last_gear.is_some_and(|last| t - last < 120)
        {
            return None;
        }
        self.pending = None;
        Some((
            PlanKind::Equipment(pending.item),
            pending.item.advice(support).into(),
        ))
    }
}

impl PlanKind {
    pub(in crate::coach) fn anchored(self, s: &GameSnapshot) -> bool {
        match self {
            Self::Equipment(item) => item.equipped(s),
            Self::CarryAegis => Gear::Aegis.equipped(s),
            Self::CheckRoshan => !Gear::Aegis.equipped(s),
            Self::Objective(at) => s.clock_time.is_some_and(|t| t < at),
            _ => true,
        }
    }

    pub(in crate::coach) fn still_useful(self, s: &GameSnapshot) -> bool {
        self.anchored(s)
            && !matches!(self, Self::Equipment(item) if item.blocked(s)
            || s.status.health_pct.is_none_or(|hp|hp<=40))
    }
}

impl Strategy {
    #[cfg(any(feature = "voice-local", test))]
    pub(in crate::coach) fn forget_goal(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.next.clear();
    }

    pub(in crate::coach) fn delivered(&mut self, kind: PlanKind, s: &GameSnapshot, now: Instant) {
        let Some(t) = s.clock_time else {
            return;
        };
        self.next.pending = None;
        // 只有送达的集合建议才压掉后续通用提示。专属装备提示仍按自己的冷却判断。
        if matches!(
            kind,
            PlanKind::CoreRally
                | PlanKind::Equipment(
                    Gear::Bkb
                        | Gear::Blink
                        | Gear::Greaves
                        | Gear::Pipe
                        | Gear::Desolator
                        | Gear::Aegis
                )
        ) {
            self.last_rally = Some(t);
        }
        let end = match kind {
            PlanKind::Objective(at) => at,
            PlanKind::Equipment(_) => {
                self.next.last_gear = Some(t);
                t + 90
            }
            PlanKind::Push
            | PlanKind::CarryAegis
            | PlanKind::CheckRoshan
            | PlanKind::Regroup
            | PlanKind::Rotate => t + 60,
            _ => {
                self.next.goal = None;
                return;
            }
        };
        self.next.goal = Some(Goal {
            #[cfg(any(feature = "voice-local", test))]
            start: t,
            kind,
            end,
            wall_end: now + Duration::from_secs(90),
            #[cfg(any(feature = "voice-local", test))]
            scores: s.team_scores,
        });
    }

    #[cfg(any(feature = "voice-local", test))]
    pub(in crate::coach) fn review(
        &self,
        s: &GameSnapshot,
        now: Instant,
        support: bool,
    ) -> Option<String> {
        let goal = self.next.goal?;
        let t = s.clock_time?;
        if now.duration_since(self.next.last_frame?) > Duration::from_secs(8)
            || s.game_state.as_deref() != Some(PLAYING)
            || s.alive != Some(true)
            || t >= goal.end
            || now >= goal.wall_end
            || !goal.kind.anchored(s)
        {
            return None;
        }
        if s.status.health_pct.is_none_or(|hp| hp <= 40) {
            return Some("原计划先缓一缓。先确认谁能接下一波线，补好状态再约集合。".into());
        }
        if self.towers.base_under_attack(now) || self.towers.loss_since(goal.start) {
            return Some(
                "先暂停原计划。己方建筑有变化，先看哪路需要清线，确认有人接应再出门。".into(),
            );
        }
        if goal.scores.zip(s.team_scores).is_some_and(|(a, b)| a != b) {
            return Some(
                "刚才的计划要重新看了，双方比分有变化。先确认谁能集合，再决定接线还是争目标。"
                    .into(),
            );
        }
        Some(match goal.kind {
            PlanKind::Equipment(item) if item.blocked(s) => format!(
                "{}现在用不了。先安排接线，等装备可用再跟队友确认集合。",
                item.title()
            ),
            PlanKind::Equipment(item) => item.advice(support).into(),
            PlanKind::Objective(at) => {
                let name = match at {
                    360 => "功能神符",
                    420 | 840 => "智慧之龛",
                    900 => "折磨者",
                    _ => return None,
                };
                format!(
                    "刚才准备的是{}分钟的{name}。先确认谁能一起到，没人能跟就优先保线。",
                    at / 60
                )
            }
            PlanKind::CheckRoshan => {
                "先确认兵线和推塔条件。没有合适的塔再核对肉山和入口视野，不能确定肉山还在。".into()
            }
            PlanKind::CarryAegis => Gear::Aegis.advice(support).into(),
            PlanKind::Push => "刚才的目标是处理兵线。重新看谁能来集合，人不齐就先接安全线。".into(),
            PlanKind::Rotate => "先确认原来的线有人接，再跟能配合的队友转场。".into(),
            PlanKind::Regroup => "先分好谁接线、谁需要补给，再约下一波集合。".into(),
            _ => return None,
        })
    }
}
