//! 按需解读当前局势，不将单边建筑数据或击杀差换算成经济差。
use super::{GameContext, GameSnapshot, Gear, Instant, Lane, MetaStore, PLAYING};
use crate::coach::lanes;

#[cfg(any(feature = "voice-local", test))]
pub(in crate::coach) fn asks_outlook(text: &str) -> bool {
    let has = |words: &str| words.split_whitespace().any(|w| text.contains(w));
    !has("职业 上一局 上一波 刚才 复盘 优势路 劣势路 出装 为什么 反打 能打吗")
        && has("局势怎么样 局势如何 分析局势 看下局势 看看局势 什么局势 优势还是劣势 优势吗 劣势吗 顺风还是逆风 顺风吗 逆风吗 该推还是守 该攻还是守 推进还是防守 该推还是刷")
}

#[cfg(any(feature = "voice-local", test))]
pub(in crate::coach) fn asks_trend(text: &str) -> bool {
    !["复盘", "上一局", "职业", "经济差", "胜率"]
        .iter()
        .any(|w| text.contains(w))
        && [
            "局势变化",
            "局势趋势",
            "最近几分钟局势",
            "最近三分钟局势",
            "这几分钟局势",
            "最近三分钟怎么样",
            "最近几分钟怎么样",
            "最近三分钟人头",
            "最近三分钟比分",
            "最近三分钟掉塔",
            "最近三分钟丢塔",
            "优势扩大",
            "优势变大",
            "追回来了吗",
            "在追分吗",
            "被追分",
            "连续掉塔",
            "连续丢塔",
            "要不要改计划",
            "局势有变化",
            "局势变好",
            "局势变差",
        ]
        .iter()
        .any(|w| text.contains(w))
        && !["补刀", "出装", "技能", "眼位", "多少钱"]
            .iter()
            .any(|w| text.contains(w))
}

fn change(before: i32, after: i32) -> String {
    let label = |n: i32| match n.cmp(&0) {
        std::cmp::Ordering::Equal => "持平".into(),
        std::cmp::Ordering::Greater => format!("领先{n}个"),
        std::cmp::Ordering::Less => format!("落后{}个", -n),
    };
    if before == after {
        return format!("近三分钟人头差没变，己方仍{}", label(after));
    }
    format!("近三分钟己方人头从{}变成{}", label(before), label(after))
}

pub(in crate::coach) fn margin(s: &GameSnapshot) -> Option<i32> {
    let [r, d] = s.team_scores?;
    if r < 0 || d < 0 {
        return None;
    }
    match s.player_team.as_deref()? {
        "radiant" => Some(r - d),
        "dire" => Some(d - r),
        _ => None,
    }
}

fn farm_gap(s: &GameSnapshot, lane: Option<Lane>, store: &MetaStore, t: i64) -> Option<String> {
    let (role, profile) = lanes::sample(s, lane, store)?;
    if role.support() {
        return None;
    }
    let (minute, sample) = match t {
        300..=315 => (5, profile.lh5.as_ref()?),
        600..=615 => (10, profile.lh10.as_ref()?),
        _ => return None,
    };
    let hits = s.last_hits.filter(|&n| n >= 0 && n < sample.lower)?;
    Some(format!("你现在{hits}个正补，低于同英雄同位置职业样本的{minute}分钟参考值{}。先接安全线，有人接替再转场。",sample.lower))
}

impl GameContext {
    pub(crate) fn outlook(&self, store: &MetaStore, now: Instant) -> Option<String> {
        self.assess(store, now, None)
    }

    pub(crate) fn assess(
        &self,
        store: &MetaStore,
        now: Instant,
        question: Option<&str>,
    ) -> Option<String> {
        let s = self.latest.as_ref()?;
        let t = s
            .clock_time
            .filter(|&t| t >= 0 && s.game_state.as_deref() == Some(PLAYING))?;
        let towers = &self.strategy.towers;
        if !towers.fresh(now) {
            return Some("对局数据已过期，先核对小地图和队友位置。".into());
        }
        let diff = margin(s);
        let score = match diff {
            Some(0) => "双方击杀持平".into(),
            Some(n) if n > 0 => format!("己方多拿了{n}个人头"),
            Some(n) => format!("己方少拿了{}个人头", -n),
            None => "暂时看不到双方击杀差".into(),
        };
        let trend = question.is_some();
        let before = self.strategy.scores.previous_margin(s);
        let movement = before.zip(diff);
        let falls = towers.recent_towers(t);
        let mut facts = Vec::new();
        if let Some((a, b)) = movement {
            if trend || a != b {
                facts.push(change(a, b));
            }
        } else if trend {
            facts.push("缺少连续三分钟的可比比分".into());
        }
        if falls > 0 {
            facts.push(format!("近三分钟确认己方掉了{falls}座塔"));
        }
        if falls == 0 && question.is_some_and(|q| q.contains("掉塔") || q.contains("丢塔")) {
            facts.push("近三分钟没观测到己方塔血归零".into());
        }
        let prefix = if facts.is_empty() {
            String::new()
        } else {
            format!("{}。", facts.join("，"))
        };
        let score = if prefix.is_empty() {
            score
        } else {
            prefix.trim_end_matches('。').to_owned()
        };
        let active = towers.current(now);
        let pressure = active
            .map(|(lane, name)| format!("己方{lane}{name}掉血很快。"))
            .unwrap_or_default();
        if s.alive == Some(false) {
            return Some(format!(
                "{prefix}{pressure}复活前先和队友确认谁能清线，复活后再决定集合点。"
            ));
        }
        if s.status.health_pct.is_some_and(|hp| hp <= 25) {
            return Some(format!(
                "{prefix}{pressure}先补状态，让附近队友接线，别残血转场。"
            ));
        }
        if let Some(key) = active {
            return Some(prefix + &super::towers::Towers::line(key));
        }
        if let Some((lane, name)) = towers.exposed() {
            return Some(format!(
                "{prefix}己方{lane}{name}已掉，先安排人清基地附近的兵线，再决定是否出门集合。"
            ));
        }
        if falls >= 2 {
            return Some(format!(
                "{score}。先缩回有视野的区域，分好谁清线，再决定是否出门。"
            ));
        }
        if movement.is_some_and(|(a, b)| a.saturating_sub(b) >= 3) {
            return Some(format!("{score}。先缓一波，等队友集合再决定是否推进。"));
        }
        let losses = towers.outer_losses();
        if losses >= 2 {
            return Some(format!(
                "{score}，己方已掉{losses}座外塔。先在有视野的一侧接线，和队友一起往外走。"
            ));
        }
        if let Some(line) = farm_gap(s, self.lane, store, t) {
            return Some(prefix + &line);
        }
        if movement.is_some_and(|(a, b)| b.saturating_sub(a) >= 3 && b < 0) {
            return Some(format!(
                "{score}。人头差正在缩小，继续靠队友接线，别急着单独深入。"
            ));
        }
        if s.alive != Some(true) || s.status.health_pct.is_none() || diff.is_none() {
            return Some(format!(
                "{score}，信息不足以判断整体优劣，先确认队友和兵线位置。"
            ));
        }
        if t < 600 && s.game_mode.as_deref() != Some("turbo") {
            return Some(format!(
                "{score}，还在前十分钟。先保线上经验，转场前确认有人接线。"
            ));
        }
        if diff.is_some_and(|n| n <= -3) {
            return Some(format!("{score}，先靠近队友收安全线，等人齐再争目标。"));
        }
        let gear = if Gear::Aegis.equipped(s) {
            Some("不朽之守护")
        } else if Gear::Desolator.equipped(s) {
            Some("黯灭")
        } else {
            None
        };
        if let Some(item) = gear.filter(|_| {
            diff.is_some_and(|n| n >= 3) && s.status.health_pct.is_some_and(|hp| hp >= 50)
        }) {
            return Some(format!(
                "{score}，你带着{item}。兵线到塔、队友能跟时再一起推外塔，别直接上高。"
            ));
        }
        let action = if self.lane.is_some_and(Lane::support) {
            "跟能接应的队友一起补视野，先别单独探路。"
        } else if Gear::Fury.equipped(s) {
            "狂战斧在主栏，先收附近安全线，有明确目标再集合。"
        } else {
            "先处理安全线，队友能集合再争目标。"
        };
        Some(format!("{score}，仅凭人头看不出经济差。{action}"))
    }
}
