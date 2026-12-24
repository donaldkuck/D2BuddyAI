//! 玩家视角能直接确认的状态。缺失的槽位、血蓝和冷却保持未知。
use d2buddy_gsi::{normalize_item_name, AbilitySlot, GsiHero, ItemSlot};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeroStatus {
    pub health_pct: Option<i32>,
    pub mana_pct: Option<i32>,
    pub respawn_seconds: Option<i32>,
    pub abilities: Vec<AbilitySlot>,
    /// 主栏内实际携带的装备，含被动。位于主栏不能证明现在可以使用。
    pub main_items: Vec<String>,
    pub active_slots: Vec<ItemSlot>,
}

fn percent(reported: Option<i32>, value: Option<i32>, max: Option<i32>) -> Option<i32> {
    reported.filter(|v| (0..=100).contains(v)).or_else(|| {
        let max = max.filter(|v| *v > 0)?;
        let value = value.filter(|v| (0..=max).contains(v))?;
        Some((value as f64 / max as f64 * 100.).round() as i32)
    })
}

impl From<&GsiHero> for HeroStatus {
    fn from(hero: &GsiHero) -> Self {
        let abilities = hero
            .abilities
            .values()
            .filter(|slot| {
                slot.passive != Some(true)
                    && slot.ability_active != Some(false)
                    && slot
                        .name
                        .as_deref()
                        .is_some_and(|s| !matches!(s, "" | "empty" | "generic_hidden"))
            })
            .cloned()
            .collect();
        // 只看主物品栏和回城卷轴格。背包、储藏处等物品不能据此判为可以立即使用。
        let mut main_items = Vec::new();
        let active_slots = hero
            .items
            .iter()
            .filter_map(|(key, slot)| {
                let main_slot = key
                    .strip_prefix("slot")
                    .or_else(|| key.strip_prefix("item"))
                    .and_then(|i| i.parse::<u8>().ok())
                    .is_some_and(|i| i < 6);
                let name = normalize_item_name(slot.name.as_deref()?);
                if (!main_slot && !key.starts_with("teleport"))
                    || name.is_empty()
                    || name == "empty"
                {
                    return None;
                }
                if main_slot {
                    main_items.push(name.clone());
                }
                if slot.passive == Some(true) {
                    return None;
                }
                Some(ItemSlot {
                    name: Some(name),
                    ..slot.clone()
                })
            })
            .collect();
        Self {
            health_pct: percent(hero.health_percent, hero.health, hero.max_health),
            mana_pct: percent(hero.mana_percent, hero.mana, hero.max_mana),
            respawn_seconds: hero.respawn_seconds.filter(|s| *s > 0),
            abilities,
            main_items,
            active_slots,
        }
    }
}

// 即使冷却已归零，也可能未学、缺蓝、被沉默或没有可用次数。
fn availability(cooldown: Option<i32>, can_cast: Option<bool>) -> Option<String> {
    if let Some(left) = cooldown.filter(|s| *s > 0) {
        return Some(format!("冷却剩{left}秒"));
    }
    can_cast.map(|ok| {
        if ok {
            "当前可用"
        } else {
            "当前不可用"
        }
        .into()
    })
}

impl HeroStatus {
    /// 只认 GSI 明示的大招。静态库里根据基础冷却推断的标记不能用来触发提醒。
    pub fn ready_ultimate(&self) -> Option<&str> {
        self.abilities
            .iter()
            .find(|slot| {
                slot.ultimate == Some(true)
                    && slot.level.is_some_and(|level| level > 0)
                    && slot.cooldown == Some(0)
                    && slot.can_cast == Some(true)
            })?
            .name
            .as_deref()
    }

    pub fn describe(&self, alive: Option<bool>) -> String {
        let mut facts = Vec::new();
        if alive == Some(false) {
            facts.push(match self.respawn_seconds {
                Some(n) => format!("已阵亡，{n}秒后复活"),
                None => "已阵亡，复活时间未知".into(),
            });
        } else {
            if alive == Some(true) {
                facts.push("存活".into());
            }
            if let Some(hp) = self.health_pct {
                facts.push(format!("生命{hp}%"));
            }
            if let Some(mp) = self.mana_pct {
                facts.push(format!("魔法{mp}%"));
            }
            for ability in &self.abilities {
                let Some(name) = &ability.name else { continue };
                let label = if ability.ultimate == Some(true) {
                    "大招"
                } else {
                    ""
                };
                let status = if ability.level == Some(0) {
                    "未学习".into()
                } else if let Some(state) = availability(ability.cooldown, ability.can_cast) {
                    state
                } else {
                    continue;
                };
                facts.push(format!("{label}{name} {status}"));
            }
            let mut tp_known = false;
            for slot in &self.active_slots {
                let Some(name) = slot.name.as_deref() else {
                    continue;
                };
                let tp = name == "tpscroll";
                let status = if matches!(name, "magic_wand" | "magic_stick") {
                    match slot.charges {
                        Some(0) => "没有充能".into(),
                        Some(n) if n > 0 => {
                            let usable = slot
                                .cooldown
                                .filter(|&v| v >= 0)
                                .and_then(|cd| availability(Some(cd), slot.can_cast))
                                .unwrap_or_else(|| "可用性未知".into());
                            format!("{n}层充能，{usable}")
                        }
                        _ => "充能未知，不能确认可用".into(),
                    }
                } else if tp && slot.charges == Some(0) {
                    "无次数".into()
                } else if let Some(state) = availability(slot.cooldown, slot.can_cast) {
                    state
                } else {
                    continue;
                };
                tp_known |= tp;
                facts.push(format!(
                    "{} {status}",
                    if tp { "回城卷轴(TP)" } else { name }
                ));
            }
            if !tp_known {
                facts.push("TP可用性未知".into());
            }
        }
        facts.join("，")
    }
}
