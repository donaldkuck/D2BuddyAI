//! Known kit capabilities, never a claim about learned spells, visibility or observed damage.
use super::{GameContext, Instant, MetaStore};

#[derive(Default)]
pub(super) struct Threats {
    pub magic: usize,
    pub physical: usize,
    pub recovery: usize,
    pub control: usize,
    stealth: usize,
    known: usize,
}

impl GameContext {
    pub(super) fn threats(&self, store: &MetaStore) -> Threats {
        let (allies, enemies, _) = self.sides();
        let hero = self.latest.as_ref().and_then(|s| s.hero_name.as_ref());
        let mut seen = std::collections::HashSet::new();
        let mut result = Threats::default();
        for enemy in enemies {
            if allies.contains(enemy) || Some(enemy) == hero || !seen.insert(enemy) {
                continue;
            }
            let Some(other) = store.hero(enemy) else {
                continue;
            };
            result.known += 1;
            let multiple = |kind: &str| {
                other
                    .abilities
                    .iter()
                    .filter(|a| a.damage_type.contains(kind))
                    .nth(1)
                    .is_some()
            };
            result.magic += usize::from(multiple("Magical"));
            result.physical += usize::from(multiple("Physical"));
            let has = |keys: &[&str]| {
                other
                    .abilities
                    .iter()
                    .any(|a| keys.contains(&a.name.as_str()))
            };
            result.stealth += usize::from(has(&[
                "riki_backstab",
                "bounty_hunter_wind_walk",
                "weaver_shukuchi",
                "clinkz_wind_walk",
                "nyx_assassin_vendetta",
                "invoker_ghost_walk",
                "mirana_invis",
            ]));
            result.recovery += usize::from(has(&[
                "huskar_berserkers_blood",
                "alchemist_chemical_rage",
                "necrolyte_death_pulse",
                "witch_doctor_voodoo_restoration",
                "omniknight_purification",
                "dazzle_shadow_wave",
                "oracle_purifying_flames",
                "treant_living_armor",
                "abaddon_death_coil",
            ]));
            // Only selected unit-targeted control. Do not generalize this to Black Hole or Duel.
            result.control += usize::from(has(&[
                "lion_voodoo",
                "shadow_shaman_voodoo",
                "shadow_shaman_shackles",
                "rubick_telekinesis",
                "vengefulspirit_magic_missile",
                "dragon_knight_dragon_tail",
                "chaos_knight_chaos_bolt",
                "skeleton_king_hellfire_blast",
                "windrunner_shackleshot",
            ]));
        }
        result
    }

    pub(crate) fn detection(&self, store: &MetaStore, now: Instant) -> String {
        let Some(s) = self.latest.as_ref() else {
            return "还没收到对局数据。".into();
        };
        if !self.strategy.towers.fresh(now) {
            return "数据已过期，等阵容和物品栏更新。".into();
        }
        if s.game_state.as_deref() != Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS") {
            return "等比赛开始后再检查反隐装备。".into();
        }
        let threat = self.threats(store);
        let risk = if threat.stealth > 0 {
            format!("已确认的敌方阵容中有{}名英雄具备隐身技能。", threat.stealth)
        } else if threat.known < 5 {
            "敌方阵容信息不足，无法排除隐身。".to_owned()
        } else {
            "未识别到已收录的隐身技能，仍需留意隐身装备。".to_owned()
        };
        let detect = |key: &String| matches!(key.as_str(), "dust" | "gem");
        let action = if s.status.main_items.iter().any(|k| k == "gem") {
            "主栏有真视宝石，跟队行动，注意阵亡会掉落。".to_owned()
        } else if s.status.main_items.iter().any(|k| k == "dust") {
            "主栏有显影之尘，接战前确认能用，目标在范围内再撒粉。".to_owned()
        } else if s.items.iter().any(detect) {
            "反隐物品不在主栏，检查背包，提前换入主栏并确认能用。".to_owned()
        } else if self.stash.iter().any(detect) {
            "反隐物品还在储藏处，集合前先运到身上并放入主栏。".to_owned()
        } else if !self.inventory_seen {
            "还没读到物品栏，先确认谁带反隐。".to_owned()
        } else if threat.stealth > 0 && store.is_valid_item("dust") {
            let mut line = "和队友确认谁带显影之尘，守固定区域可配合真眼。".to_owned();
            if let Some(cost) = store.item("dust").and_then(|m| m.cost).filter(|p| *p > 0) {
                line.push_str(&format!("显影之尘参考价{cost}金。"));
            }
            line
        } else {
            "集合前和队友核对反隐分工。".to_owned()
        };
        risk + &action
    }
}
