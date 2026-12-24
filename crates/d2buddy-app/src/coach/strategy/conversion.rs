//! 只用当局可见的比分匹配历史片段。其它路也会改变比分，不能单独触发播报。
use super::{Gear, PlanKind, PLAYING, QUIET_SECONDS};
use d2buddy_core::GameSnapshot;
use d2buddy_meta::{FightStats, MetaStore};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Situation {
    Ahead,
    Behind,
}

#[derive(Default)]
pub(in crate::coach) struct Scores {
    team: Option<String>,
    points: VecDeque<(i64, [i32; 2])>,
    last_change: Option<i64>,
    received: Option<Instant>,
}

impl Scores {
    pub fn observe(&mut self, s: &GameSnapshot, t: i64, now: Instant) {
        let Some(score) = s.team_scores.filter(|scores| {
            s.game_mode.as_deref() != Some("turbo") && scores.iter().all(|&x| x >= 0)
        }) else {
            *self = Self::default();
            return;
        };
        if self.team != s.player_team {
            *self = Self::default();
        }
        if let Some(&(prev, old)) = self.points.back() {
            if !(0..=8).contains(&(t - prev))
                || (0..2).any(|i| score[i] < old[i])
                || self
                    .received
                    .is_some_and(|a| now.saturating_duration_since(a) > Duration::from_secs(8))
            {
                *self = Self::default();
            } else {
                if old != score {
                    self.last_change = Some(t);
                }
                if t == prev {
                    self.points.pop_back();
                }
            }
        }
        self.team.clone_from(&s.player_team);
        self.received = Some(now);
        self.points.push_back((t, score));
        while self.points.get(1).is_some_and(|(at, _)| *at <= t - 180) {
            self.points.pop_front();
        }
    }

    // 保留交战案例的 30 秒计算口径，另取不晚于三分钟前的最近一帧。
    pub(in crate::coach) fn previous_margin(&self, s: &GameSnapshot) -> Option<i32> {
        let t = s.clock_time?;
        if self.points.back() != Some(&(t, s.team_scores?)) || self.team != s.player_team {
            return None;
        }
        let &(at, [r, d]) = self.points.front()?;
        if !(180..=187).contains(&(t - at)) {
            return None;
        }
        match self.team.as_deref()? {
            "radiant" => Some(r - d),
            "dire" => Some(d - r),
            _ => None,
        }
    }

    fn recent(
        &self,
        s: &GameSnapshot,
        store: &MetaStore,
        now: Instant,
    ) -> Option<(Situation, FightStats)> {
        let t = s.clock_time?;
        let last = self.last_change?;
        if !((QUIET_SECONDS..=30).contains(&(t - last))
            && s.game_state.as_deref() == Some(PLAYING)
            && s.game_mode.as_deref() != Some("turbo")
            && s.alive == Some(true)
            && s.status.health_pct.is_some_and(|hp| hp > 40)
            && now.saturating_duration_since(self.received?) <= Duration::from_secs(8)
            && self.points.back() == Some(&(t, s.team_scores?)))
        {
            return None;
        }
        let side = match s.player_team.as_deref()? {
            "radiant" => 0,
            "dire" => 1,
            _ => return None,
        };
        let (_, before) = self.points.iter().rev().find(|(at, _)| *at <= last - 30)?;
        let score = s.team_scores?;
        let diff = (score[side] - before[side]) - (score[1 - side] - before[1 - side]);
        if diff.abs() < 2 {
            return None;
        }
        let at = last + QUIET_SECONDS;
        let (situation, stats) = if diff > 0 {
            (
                Situation::Ahead,
                store.fight_stats(at, s.match_id.as_deref())?,
            )
        } else {
            (
                Situation::Behind,
                store.loser_fight_stats(at, s.match_id.as_deref())?,
            )
        };
        Some((situation, stats))
    }

    pub fn advice(
        &self,
        s: &GameSnapshot,
        store: &MetaStore,
        now: Instant,
        support: bool,
        repeated_participation: bool,
    ) -> Option<(PlanKind, &'static str)> {
        let (situation, f) = self.recent(s, store, now)?;
        // 只有目标收益和自身掉塔频率相差至少 10 个百分点时才改变原有提醒。
        let (gain, loss) = match situation {
            Situation::Ahead => (f.enemy_tower, f.own_tower),
            Situation::Behind => (f.own_tower, f.enemy_tower),
        };
        if gain.saturating_sub(loss) * 10 < f.games {
            return None;
        }
        if situation == Situation::Behind {
            return Some((
                PlanKind::Regroup,
                "刚才对面多拿了人头。先分好谁清塔下的兵；这种局面很少能马上反推，守不住就退。",
            ));
        }
        if Gear::Aegis.equipped(s) {
            return None;
        }
        if support {
            return Some((
                PlanKind::Rotate,
                "先看队友能把哪路兵带到塔下，能一起过去再补入口视野。",
            ));
        }
        // 沿用个人连续参战的门槛。没有肉山存活证据时，只建议确认。
        if repeated_participation && f.roshan * 10 >= f.games && s.clock_time? >= 1200 {
            Some((
                PlanKind::CheckRoshan,
                "兵线和队友能一起到就争塔。没线再确认肉山还在不在、入口有没有视野。",
            ))
        } else {
            Some((
                PlanKind::Push,
                "先找兵线能到敌塔的一路，队友能来再一起推。没人能跟就分头收线。",
            ))
        }
    }

    #[cfg(any(feature = "voice-local", test))]
    pub(in crate::coach) fn guide(
        &self,
        prompt: &mut d2buddy_llm::ChatPrompt,
        text: &str,
        s: Option<&GameSnapshot>,
        store: &MetaStore,
    ) {
        if !about_fights(text)
            && ![
                "下一波去哪",
                "该去哪",
                "干嘛",
                "该做什么",
                "打盾",
                "推塔",
                "换资源",
                "守塔",
            ]
            .iter()
            .any(|w| text.contains(w))
        {
            return;
        }
        let Some((situation, f)) = s.and_then(|s| self.recent(s, store, Instant::now())) else {
            return;
        };
        match situation {
            Situation::Ahead => prompt.user.push_str(&format!("\n全图比分最近一段变化里己方净多拿至少两次击杀。{}的{}场职业比赛里，多拿击杀一侧随后一分钟有{}场看到对方掉塔，{}场拿到肉山，{}场自己也掉塔。各项可重叠。",f.stage,f.games,f.enemy_tower,f.roshan,f.own_tower)),
            Situation::Behind => prompt.user.push_str(&format!("\n全图比分最近一段变化里对方净多拿至少两次击杀。{}的{}场职业比赛里，少拿击杀一侧随后一分钟有{}场自己掉塔，只有{}场拆到对面塔，{}场对面拿到肉山。各项可重叠。",f.stage,f.games,f.own_tower,f.enemy_tower,f.enemy_roshan)),
        }
        prompt.system.push_str("全图击杀差可能来自别路，不能断言团战胜负、经济或人员位置。只用历史频率选择先核实的条件，不报数字。先确认兵线和谁能集合，再考虑守塔、推塔或换资源，不假定塔或肉山还在。");
    }
}

#[cfg(any(feature = "voice-local", test))]
pub(in crate::coach) fn about_fights(text: &str) -> bool {
    [
        "打完团",
        "团战后",
        "团战结束",
        "团打完",
        "打赢团",
        "打赢后",
        "打赢了",
        "打赢以后",
        "打赢之后",
        "打输",
        "团赢",
        "输团",
        "团输了",
        "赢团",
        "扩大优势",
        "怎么止损",
        "怎么转化",
        "团后",
    ]
    .iter()
    .any(|w| text.contains(w))
}

#[cfg(any(feature = "voice-local", test))]
pub(in crate::coach) fn history(
    text: &str,
    s: Option<&GameSnapshot>,
    store: &MetaStore,
) -> Option<String> {
    let has = |words: &str| words.split_whitespace().any(|w| text.contains(w));
    if !has("职业 高手 高水平 高分 录像")
        || !about_fights(text)
        || has("现在 这波 刚才 我们 此刻 截图 出装 装备 加点 对面 敌方 反打 怎么打赢")
        || super::super::combat_decision(text)
    {
        return None;
    }
    let Some(s) = s.filter(|s| {
        s.game_mode.as_deref() != Some("turbo") && s.game_state.as_deref() == Some(PLAYING)
    }) else {
        return Some("这份交战参考按常规比赛的时间分组，目前没有可比的比赛阶段。".into());
    };
    let Some(t) = s.clock_time else {
        return Some("这个阶段的交战样本不足。先看哪路兵要进塔，再确认谁能来。".into());
    };
    let asks_trade = has("换资源 互换资源");
    let loser = has("止损 输团 打输 团输");
    let winner = has("打赢 团赢 赢团");
    if asks_trade && !winner && !loser {
        let Some(trade) = store.trade_stats(t, s.match_id.as_deref()) else {
            return Some(
                "这个阶段的人头互换样本不足。先确认兵线和谁还能动，再决定要不要换。".into(),
            );
        };
        return Some(format!("{}的{}场职业赛里，人头互换后一分钟共{}个视角，{}个掉塔、{}个拿到肉山、{}个插眼；两边都拿到目标收益的只有{}场。互换本身不保证能换到资源，先确认兵线和谁还能动。",trade.stage,trade.games,trade.sides,trade.own_tower,trade.roshan,trade.ward,trade.both_sides));
    }
    let stats = if loser {
        store.loser_fight_stats(t, s.match_id.as_deref())
    } else {
        store.fight_stats(t, s.match_id.as_deref())
    };
    let Some(f) = stats else {
        return Some("这个阶段的交战样本不足。先看哪路兵要进塔，再确认谁能来。".into());
    };
    let result = if loser {
        format!("净少拿至少两个人头的一方，随后一分钟有{}场自己掉塔，只有{}场拆到对面塔，{}场对面拿到肉山。先分好谁清线，别把反推当成默认选项。",f.own_tower,f.enemy_tower,f.enemy_roshan)
    } else if asks_trade {
        format!("净多拿至少两个人头的一方，随后一分钟有{}场对面掉塔，{}场自己也掉塔，两边都出现目标变化的只有{}场。先看保塔成本，再看另一边有没有兵线。",f.enemy_tower,f.own_tower,f.both_sides)
    } else if has("视野 插眼 做眼") {
        format!(
            "净多拿至少两个人头的一方，随后一分钟有{}场插了侦查眼。先看下一波队友想控哪个入口。",
            f.ward
        )
    } else {
        format!("净多拿至少两个人头的一方，随后一分钟有{}场对面掉塔，{}场拿肉山。先看兵线和队友能否一起到。",f.enemy_tower,f.roshan)
    };
    Some(format!("{}的{}场职业赛里，{result}", f.stage, f.games))
}
