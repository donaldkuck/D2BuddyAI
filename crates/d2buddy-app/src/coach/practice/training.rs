//! Grade each attempt against the goal that was known before the game.
use super::progress::Stats;
use super::{Drill, Lane, Practice, Record};

#[derive(Clone, Copy, PartialEq)]
enum Metric {
    Five,
    Ten,
    Deaths,
}

struct Goal {
    metric: Metric,
    target: i32,
}

impl Goal {
    fn from(r: &Record) -> Option<Self> {
        let stats = r.stats.as_ref()?;
        let metric = if r.lane.support()
            || r.drill == Drill::ProtectLife
            || stats.deaths.is_some_and(|n| n >= 2)
        {
            Metric::Deaths
        } else {
            match r.drill {
                Drill::LastHit5 => Metric::Five,
                Drill::LastHit10 => Metric::Ten,
                _ if stats.ten.is_some() => Metric::Ten,
                _ => Metric::Five,
            }
        };
        let target = match metric {
            Metric::Deaths => (stats.deaths? - 1).max(0),
            Metric::Five => stats
                .five?
                .saturating_add(i32::from(r.drill != Drill::NoFlag)),
            Metric::Ten => stats
                .ten?
                .saturating_add(i32::from(r.drill != Drill::NoFlag)),
        };
        Some(Self { metric, target })
    }
    fn label(&self) -> String {
        let n = self.target;
        match self.metric {
            Metric::Five => format!("5 分钟正补至少 {n} 个"),
            Metric::Ten => format!("10 分钟正补至少 {n} 个"),
            Metric::Deaths => format!("10 分钟阵亡不超过 {n} 次"),
        }
    }
    fn met(&self, stats: &Stats) -> Option<bool> {
        Some(match self.metric {
            Metric::Five => stats.five? >= self.target,
            Metric::Ten => stats.ten? >= self.target,
            Metric::Deaths => stats.deaths? <= self.target,
        })
    }
}

impl Practice {
    pub(super) fn goal_for(r: &Record) -> Option<String> {
        Goal::from(r).map(|g| g.label())
    }

    pub(super) fn adaptive_tip(&self, hero: &str, lane: Lane, patch: &str) -> Option<&'static str> {
        let mut same = self
            .records
            .iter()
            .rev()
            .filter(|r| r.hero == hero && r.lane == lane && r.patch == patch);
        let (last, previous, first) = (same.next()?, same.next()?, same.next()?);
        let next = Goal::from(last)?;
        let a = Goal::from(first)?;
        let b = Goal::from(previous)?;
        if a.metric != next.metric || b.metric != next.metric {
            return None;
        }
        let met = b.met(last.stats.as_ref()?)?;
        if a.met(previous.stats.as_ref()?)? != met {
            return None;
        }
        Some(match (next.metric, met) {
            (Metric::Five, false) => {
                "连续两次未达标。前五分钟先稳正补，每波先盯一只最早残血的小兵，等最后一下。"
            }
            (Metric::Five, true) => "连续两次达标。保持正补节奏，再练出手后退回安全侧。",
            (Metric::Ten, false) => {
                "连续两次未达标。五到十分钟，每次转场前先看最近一波安全线有没有人接。"
            }
            (Metric::Ten, true) => "连续两次达标。收完安全线后，顺手看一次小地图再决定转场方向。",
            (Metric::Deaths, false) => {
                "连续两次未达标。先练一个动作，越过兵线前确认退路，队友接不上就停。"
            }
            (Metric::Deaths, true) => "连续两次达标。保持安全站位，离线前再和搭档确认谁来接线。",
        })
    }

    pub(in crate::coach) fn training_line(&self, hero: &str, lane: Lane, patch: &str) -> String {
        let Some(goal) = self.panel_goal(hero, lane, patch) else {
            return "还没有同版本、同英雄、同位置的完整目标读数。".into();
        };
        let tip = self
            .adaptive_tip(hero, lane, patch)
            .or_else(|| self.repeat(hero, lane, patch).and_then(Drill::tip));
        match tip {
            Some(tip) => format!("{goal}。{tip}"),
            None => format!("{goal}。暂时沿用最近一局的目标。"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(drill: Drill, five: Option<i32>, ten: Option<i32>, deaths: Option<i32>) -> Record {
        let mut stats = Stats::default();
        stats.five = five;
        stats.ten = ten;
        stats.deaths = deaths;
        Record {
            hero: "axe".into(),
            patch: "a".into(),
            lane: Lane::Mid,
            drill,
            stats: Some(stats),
            outcome: None,
        }
    }

    #[test]
    fn only_adjacent_matching_goals_are_graded() {
        let mut p = Practice::default();
        let five = |n| record(Drill::LastHit5, n, None, None);
        let read = |p: &Practice| p.adaptive_tip("axe", Lane::Mid, "a");
        p.records.push(five(Some(12)));
        p.records.push(five(Some(13)));
        assert!(read(&p).is_none());
        for changed in [0, 1, 2] {
            let mut other = five(Some(99));
            match changed {
                0 => other.patch = "b".into(),
                1 => other.hero = "other".into(),
                _ => other.lane = Lane::OffCore,
            }
            p.records.push(other);
        }
        p.records.push(five(Some(14)));
        assert!(read(&p).unwrap().contains("连续两次达标"));
        p.records.push(five(Some(14)));
        assert!(read(&p).is_none());
        p.records.push(five(Some(13)));
        assert!(read(&p).unwrap().contains("连续两次未达标"));
        p.records.push(five(None));
        p.records.push(five(Some(11)));
        assert!(read(&p).is_none());
        p.records.push(five(Some(10)));
        p.records
            .push(record(Drill::LastHit10, Some(9), Some(33), None));
        assert!(read(&p).is_none());
    }

    #[test]
    fn deaths_improve_downward_and_zero_is_a_valid_goal() {
        let mut p = Practice::default();
        for n in [2, 1, 0, 0] {
            let mut r = record(Drill::NoFlag, None, None, Some(n));
            r.lane = Lane::SafeSupport;
            p.records.push(r);
        }
        let line = p.training_line("axe", Lane::SafeSupport, "a");
        assert!(
            line.contains("不超过 0 次") && line.contains("连续两次达标"),
            "{line}"
        );
    }
}
