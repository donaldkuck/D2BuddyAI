//! 条件建议只确定检查顺序，现场条件来自 GSI、口述或可见画面。
use d2buddy_core::GameSnapshot;
use d2buddy_vision::FightScene;

/// 只报一项 GSI 明示可用的手段。不能从英雄名推断已学、从持有推断有充能。
pub(super) fn defensive_option(s: &GameSnapshot) -> Option<&'static str> {
    if s.alive != Some(true) {
        return None;
    }
    for (id, name) in [
        ("dazzle_shallow_grave", "薄葬"),
        ("faceless_void_time_walk", "时间漫游"),
        ("abaddon_aphotic_shield", "无光之盾"),
        ("oracle_false_promise", "虚妄之诺"),
        ("puck_phase_shift", "相位转移"),
        ("huskar_inner_fire", "心炎"),
    ] {
        if super::matchups::castable(s, id) {
            return Some(name);
        }
    }
    s.status.active_slots.iter().find_map(|item| {
        if item.can_cast != Some(true) || item.cooldown != Some(0) || item.charges? <= 0 {
            return None;
        }
        match item.name.as_deref()? {
            "magic_wand" => Some("魔杖"),
            "magic_stick" => Some("魔棒"),
            _ => None,
        }
    })
}

#[cfg(any(feature = "voice-local", test))]
fn after_fight(text: &mut String) {
    text.push_str(
        "\n击杀和助攻只能证明自己参与过交战。不能推断团战已经结束、对方团灭或其他人在哪里。",
    );
    text.push_str("己方小兵和队友都已到同一敌塔下，且自身状态允许、眼前没有明显威胁时，才建议跟队点塔并留退路。\
        缺队友或兵线证据就先跟队看线。看不到敌人不能保证安全，不要要求确认没人埋伏。别喊追击、另开团、打盾或购物。");
}

#[derive(Debug, Clone, Copy)]
pub(super) enum FightCall {
    Falling(Option<&'static str>),
    Position(FightScene),
    Regroup,
    CheckTower,
    Pressure,
}

impl FightCall {
    pub fn from_snapshot(s: &GameSnapshot) -> Self {
        match (s.alive, s.status.health_pct) {
            (Some(true), Some(50..)) => Self::CheckTower,
            (Some(true), Some(1..=49)) => Self::Position(FightScene::Unknown),
            _ => Self::Regroup,
        }
    }

    pub fn advice(self) -> String {
        match self {
            Self::Falling(Some(name)) => return format!("掉血快，{name}可用！"),
            Self::Falling(None) => "掉血快，先躲伤害！",
            Self::Position(FightScene::UnderAttack) => "先躲伤害，别追深。",
            Self::Position(FightScene::EnemyWithoutCover) => "敌人贴近，没看见接应，先拉开。",
            Self::Position(FightScene::AllyNearby) => "队友在旁，站后排，能接技能再接。",
            Self::Position(FightScene::Unknown) => "先看队友能否接应，别追深。",
            Self::Regroup | Self::CheckTower => "别追深，先跟队友看最近的兵线。",
            Self::Pressure => "兵线和队友都到了，安全就一起点塔，留好退路。",
        }
        .into()
    }
}

#[cfg(any(feature = "voice-local", test))]
mod questions {
    use super::*;
    use d2buddy_meta::Lane;

    #[derive(Clone, Copy)]
    pub(crate) enum Lesson {
        Pull,
        Equilibrium,
        Deny,
        Trade,
        Rotate,
        Push,
        Exchange,
        Roshan,
    }

    impl Lesson {
        pub(crate) fn parse(text: &str) -> Option<Self> {
            let asks = |terms: &str| terms.split_whitespace().any(|w| text.contains(w));
            if asks("买什么 买得起 出装 多少金 装备 复活 死因 反补多少 多少反补 几个反补 反补几个")
            {
                return None;
            }
            Some(if asks("拉野 拉小野 拉大野") {
                Self::Pull
            } else if asks("肉山 打盾 拿盾 开盾") {
                Self::Roshan
            } else if asks("换塔 换路推 换资源") {
                Self::Exchange
            } else if asks("推塔 拆塔 压塔 点塔 打塔 破高 上高地 推进 团后 打赢团 杀完")
            {
                Self::Push
            } else if asks("游走 转线 支援边路") {
                Self::Rotate
            } else if asks("控线 控兵线 拉兵线 卡线 控住线") {
                Self::Equilibrium
            } else if asks("反补") {
                Self::Deny
            } else if asks("换血 耗血 对线消耗") {
                Self::Trade
            } else {
                return None;
            })
        }

        pub(crate) fn live(text: &str) -> bool {
            "现在 这波 眼下 当下 刚刚 刚杀 杀完 当前 能不能 能去 能打 能推 要不要 该不该 可以吗 吗"
                .split_whitespace()
                .any(|w| text.contains(w))
        }

        pub(crate) fn append(self, text: &mut String, s: &GameSnapshot, lane: Option<Lane>) {
            if let Some(lane) = lane {
                text.push_str(&format!(
                    "\n本局口述分工对应{}，不代表实时站位。",
                    lane.label()
                ));
            }
            if s.alive == Some(false) {
                text.push_str("\n先等复活，别建议当前去操作英雄。");
                return;
            }
            if s.status.health_pct.is_some_and(|hp| hp <= 25) {
                text.push_str(
                    "\n低血量时不要为了练习冒险上前，先核对自己有没有被盯上、队友能否接应。",
                );
            }
            text.push_str("\n只讲所问的一个判断条件和动作，没看到的条件用假设语气。");
            text.push_str(match self {
                Self::Pull => "先看同线搭档能否安全独处。搭档被压或敌兵已进己塔就先留下保护。只有线推远、搭档安全、野点可用时才考虑拉野。不能猜营地有野或编拉野秒数。",
                Self::Equilibrium => "想让线留在己方安全侧时少做无目的普攻，留最后一下。如需快速推线转场先确认队友意图。单帧无法判断线正往哪推。",
                Self::Deny if lane.is_some_and(Lane::support) => "让核心拿正补，在不影响队友安全时盯己方残血小兵找反补，别抢核心正补。",
                Self::Deny => "先判断双方小兵是否会同时残血。冲突时优先安全正补，错开时再反补己方残血小兵。",
                Self::Trade => "看敌方是否正准备补刀。只在己方有接应、有退路时短暂消耗，被集火或敌方小兵集中时先躲伤害，别越线追。",
                Self::Rotate if lane.is_some_and(Lane::support) => "游走前先确认同线搭档能单站、目的地队友能接。缺一个条件先护线，不默认传送可用。",
                Self::Rotate => "支援前看自己这波线能否安全处理和目的地有没有队友接应。条件不清别放弃一整波兵去追人，不默认传送可用。",
                Self::Push => { after_fight(text); return; },
                Self::Exchange => "先看能否赶上防守和队友意图。来不及支援才考虑在安全侧处理兵线。没有己方兵线和撤退路线就别单人深入换塔，不能推断敌人全在另一边。",
                Self::Roshan => "先核实肉山是否存活、打盾队友是否齐备、入口有没有视野。缺证据先集合控入口，不能从击杀或时钟判定肉山还在，别让玩家独自探坑。",
            });
        }
    }
}
#[cfg(any(feature = "voice-local", test))]
pub(super) use questions::Lesson;
