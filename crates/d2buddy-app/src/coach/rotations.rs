//! 录像只决定该优先核实什么。实战是否满足条件仍看本局的兵线和队友。
use super::lanes;
use d2buddy_core::GameSnapshot;
use d2buddy_meta::{Lane, MetaStore, RotationStats};

pub(super) fn lookup(
    s: &GameSnapshot,
    lane: Option<Lane>,
    store: &MetaStore,
) -> Option<RotationStats> {
    let (_, profile) = lanes::sample(s, lane, store)?;
    if s.match_id
        .as_ref()
        .and_then(|m| m.parse::<u64>().ok())
        .is_some_and(|id| profile.matches.contains(&id))
    {
        return None;
    }
    profile.rotations
}

pub(super) fn priority(stats: RotationStats, lane: Lane) -> &'static str {
    if stats.wave_comparison().is_some() {
        if lane == Lane::Mid {
            "转边前先看中线会漏多少兵，再看队友能不能接应。"
        } else {
            "先看本路的兵能不能送到对方塔下，再考虑换路。"
        }
    } else if stats.check_ally() {
        "先确认目标路有队友接应，再商量谁留在本路。"
    } else if stats.home_half * 4 >= stats.games * 3 {
        "先保住本路这波经验，别路有接应再考虑过去。"
    } else {
        "先确认谁收这波线，再看哪路有队友能配合。"
    }
}

#[cfg(any(feature = "voice-local", test))]
mod questions {
    use super::*;
    use crate::coach::Turn;
    use d2buddy_llm::ChatPrompt;

    fn has(text: &str, words: &str) -> bool {
        words.split_whitespace().any(|w| text.contains(w))
    }

    const ROTATE: &str = "转线 转边 转场 换路 游走 支援 留线 第一晚 第一个夜晚 带节奏";

    pub(crate) fn history(
        text: &str,
        s: Option<&GameSnapshot>,
        lane: Option<Lane>,
        store: &MetaStore,
    ) -> Option<Turn> {
        if !has(text, "职业 高手 高水平 高分 录像")
            || !has(text, ROTATE)
            || has(
                text,
                "这波 现在 此刻 眼下 截图 画面 对面 敌方 出装 加点 装备 中期 后期 十分钟后 10分钟后 十五分钟 15分钟 二十分钟 20分钟",
            )
            || super::super::combat_decision(text)
        {
            return None;
        }
        let Some(s) = s.filter(|s| s.hero_name.is_some()) else {
            return Some(Turn::local(
                "我还没读到这局的英雄，暂时没法匹配转线录像。".into(),
            ));
        };
        if s.game_mode.as_deref() == Some("turbo") {
            return Some(Turn::local(
                "这些转线录像来自常规比赛，加速模式的时间点不适用。".into(),
            ));
        }
        let Some(lane) = lane else {
            let mut turn = Turn::local("我按这局的英雄查转线录像。你打几号位？".into());
            turn.topic = Some(text.to_owned());
            return Some(turn);
        };
        let Some(stats) = lookup(s, Some(lane), store) else {
            return Some(Turn::local(
                "缺少这个英雄同位置的转线录像。先确认谁接线，再看哪路能配合。".into(),
            ));
        };
        let hero = s
            .hero_name
            .as_deref()
            .and_then(|id| store.guides().hero(id))
            .map_or("本局英雄", |h| h.zh.as_str());
        let facts = if has(text, "参战 击杀 助攻") && stats.visited < stats.games {
            format!(
                "{}场没看到去别路一塔附近，其中{}场有击杀或助攻",
                stats.games - stats.visited,
                stats.involved_without_visit
            )
        } else if has(text, "转线前 怎么判断 判断依据 看什么 决策 为什么") {
            if let Some((n, games, baseline)) = stats.wave_comparison() {
                format!("{games}场能对照，离开本路前有{n}场兵到敌方一塔附近，没转线时平均约百分之{baseline}")
            } else {
                format!("{}场能复原转线前的情况，没看出稳定的转线条件", stats.traced)
            }
        } else {
            format!(
                "{}场至少一半时间在原路一塔附近，{}场去过别路一塔附近",
                stats.home_half, stats.visited
            )
        };
        Some(Turn::local(format!(
            "{hero}同位置{}场，五到十分钟，{facts}。{}",
            stats.games,
            priority(stats, lane)
        )))
    }

    pub(crate) fn guide(
        prompt: &mut ChatPrompt,
        text: &str,
        s: Option<&GameSnapshot>,
        lane: Option<Lane>,
        store: &MetaStore,
    ) {
        if !has(text, ROTATE) && !has(text, "该去哪 下一波去哪 干嘛 该做什么 大局 节奏")
        {
            return;
        }
        let (Some(s), Some(role)) = (s, lane) else {
            return;
        };
        if s.game_state.as_deref() != Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
            || s.alive != Some(true)
            || !matches!(s.clock_time, Some(300..=599))
        {
            return;
        }
        if let Some(stats) = lookup(s, lane, store) {
            prompt.user.push_str(&format!("\n同英雄同位置录像，5至10分钟，{}场中{}场至少一半时间在原路一塔附近，{}场到过别路一塔附近，两项可重叠。{}",
                stats.games, stats.home_half, stats.visited, priority(stats, role)));
            prompt.system.push_str("录像只供选择要核实的条件，别据此推断现场、昼夜、动机或胜率。回答先说条件，不报统计，不假定人还在原路。");
        }
    }
}
#[cfg(any(feature = "voice-local", test))]
pub(super) use questions::{guide, history};
