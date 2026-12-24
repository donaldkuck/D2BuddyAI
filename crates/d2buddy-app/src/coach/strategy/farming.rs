//! On-demand only. No changes to alert scheduling or the last delivered plan.
use super::{farm_default, GameContext, GameSnapshot, Gear, Instant, Lane, MetaStore, PLAYING};

impl GameContext {
    pub(crate) fn farm_choice(&self, store: &MetaStore, now: Instant) -> String {
        let Some(s) = self.latest.as_ref() else {
            return "还没收到对局数据，暂时无法判断。".into();
        };
        if !self.strategy.towers.fresh(now) {
            return "对局数据已过期，先核对队友和兵线位置。".into();
        }
        if s.game_state.as_deref() != Some(PLAYING) || s.clock_time.is_none_or(|t| t < 0) {
            return "等比赛开始并收到有效时间后再判断。".into();
        }
        if let Some(line) = self.strategy.towers.answer("", s, now, true) {
            return line;
        }
        let Some(fallback) = farm_default(Some(s), self.lane) else {
            return "还缺存活或血量信息，先确认自身状态和队友位置。".into();
        };
        if s.alive != Some(true) || s.status.health_pct.is_none_or(|hp| hp <= 25) {
            return fallback.into();
        }
        if self.panel_focus.compact(now) {
            return "刚有参战或明显掉血的信号。先确认能安全脱身，队友还在附近争目标就互相接应，别独自追人或转去远线。".into();
        }
        if self.strategy.towers.recent_towers(s.clock_time.unwrap()) >= 2 {
            return "近三分钟己方连续掉塔。先和队友缩回有视野的一侧接线，别单独去远处刷野。".into();
        }
        if Gear::Aegis.equipped(s) {
            return "你带着不朽之守护。先约队友集合推线，能一起到塔下再推进，没人响应就近收安全线。".into();
        }
        if let Some(advice) = self.growth.catch_up(s, self.lane, store) {
            return advice;
        }
        if let Some(role) = self.lane {
            if let Some(line) = gear_choice(s, role) {
                return line.into();
            }
        }
        fallback.into()
    }
}

fn gear_choice(s: &GameSnapshot, role: Lane) -> Option<&'static str> {
    let ready = |gear: Gear| {
        let slot = s
            .status
            .active_slots
            .iter()
            .find(|slot| slot.name.as_deref() == Some(gear.key()))?;
        match (slot.cooldown, slot.can_cast) {
            (Some(0), Some(true)) => Some(true),
            (Some(1..), _) | (_, Some(false)) => Some(false),
            _ => None,
        }
    };
    if !role.support() && Gear::Bkb.equipped(s) {
        match ready(Gear::Bkb) {
            Some(false) => return Some("黑皇杖当前不可用。先收能回防的安全线，必须守塔就靠后接应，别先手冲进去。"),
            Some(true) => return Some("黑皇杖可用。先问队友要争哪座塔或肉山，目标明确、有人接应再停刷集合，否则就近收线。"),
            None => {}
        }
    }
    if Gear::Blink.equipped(s) {
        match ready(Gear::Blink) {
            Some(true) if role.support() => {
                return Some("跳刀可用。优先跟能接伤害的核心一起做视野，确认有人跟得上再先手。")
            }
            Some(true) if role != Lane::SafeCore => {
                return Some("跳刀可用。先约能跟伤害的队友集合，没人响应就收附近安全线，别单跳。")
            }
            Some(false) if role != Lane::SafeCore => {
                return Some(
                    "跳刀当前不可用。留在队友能接应的位置，先守住入口，等跳刀恢复再考虑先手。",
                )
            }
            _ => {}
        }
    }
    if !role.support() && Gear::Fury.equipped(s) && !Gear::Bkb.equipped(s) {
        return Some(
            "有狂战斧，先把安全线和附近野区连起来刷。队友要守塔且你能及时赶到，再停刷集合。",
        );
    }
    None
}
