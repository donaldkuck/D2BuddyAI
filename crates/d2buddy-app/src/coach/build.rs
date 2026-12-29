//! On-demand next purchase. Never infer recipe balance or shop access from gold.
mod threats;
use super::GameContext;
use d2buddy_meta::MetaStore;
use std::time::Instant;

#[cfg(any(feature = "voice-local", test))]
pub(super) fn asks(text: &str) -> bool {
    let text = text.trim().trim_end_matches(['？', '?', '。']);
    [
        "下一件出什么",
        "下一件买什么",
        "下一件推荐什么",
        "下一件装备出什么",
        "推荐下一件装备",
        "下一件装备买什么",
    ]
    .iter()
    .any(|q| text == *q || text.strip_prefix("我") == Some(*q))
}

pub(super) fn label(key: &str) -> Option<&'static str> {
    include_str!("../../../../data/item_names.tsv")
        .lines()
        .find_map(|row| {
            let mut cols = row.split('\t');
            (cols.next()? == key).then(|| cols.next()).flatten()
        })
}

fn purpose(key: &str, support: bool) -> Option<&'static str> {
    Some(match key {
        "phase_boots" if !support => "方便近身追击和调整站位",
        "power_treads" if !support => "补攻速和属性，方便收线",
        "arcane_boots" => "给自己和队友补蓝",
        "tranquil_boots" => "改善游走途中的续航",
        "blink" => "缩短切入距离，等队友能跟上再先手",
        "force_staff" => "帮自己或队友拉开距离",
        "glimmer_cape" => "给被集火的队友争取撤退时间",
        "pipe" => "集合前先和队友确认谁负责团队魔法防护",
        "lotus_orb" if support => {
            "提前给可能被先手的队友套盾，能反弹多数指向性技能，原技能仍会生效"
        }
        "spirit_vessel" => "先确认队友没在做同一件，有能量后对高回复目标使用",
        "cyclone" => "留一个打断或自保手段",
        "guardian_greaves" => "跟队补给，延长推进时间",
        "solar_crest" if support => "给被集火的队友补护甲和物理护盾",
        "assault" if !support => "提高自身和附近队友的护甲",
        "pavise" => "给被物理伤害集火的队友套盾",
        "black_king_bar" if !support => "给自己争取进场后的输出时间",
        "blade_mail" if !support => "让对手集火你时承担反伤",
        "bfury" | "maelstrom" if !support => "加快收线和清野",
        "manta" if !support => "用幻象处理危险线",
        "desolator" if !support => "配合队友的物理输出和推塔",
        "shivas_guard" if !support => "提高护甲并限制对方攻速",
        "skadi" | "abyssal_blade" if !support => "限制目标逃离，方便持续输出",
        "dragon_lance" if !support => "保持远程输出距离",
        _ => return None,
    })
}

impl GameContext {
    pub(crate) fn next_purchase(&self, store: &MetaStore, now: Instant) -> String {
        let Some(s) = self.latest.as_ref() else {
            return "还没收到对局数据。".into();
        };
        if !self.strategy.towers.fresh(now) {
            return "对局数据已过期，等装备和金币更新后再判断。".into();
        }
        let Some(clock) = s.clock_time.filter(|&t| {
            t >= 0 && s.game_state.as_deref() == Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
        }) else {
            return "等比赛开始后再规划下一件装备。".into();
        };
        let Some(role) = self.lane else {
            return "你打几号位？先确认位置再规划下一件。".into();
        };
        let Some(hero) = s.hero_name.as_deref().and_then(|name| store.hero(name)) else {
            return "还没确认英雄。".into();
        };
        if !self.inventory_seen {
            return "还没读到物品栏，暂时不推荐下一件。".into();
        }
        let support = role.support();
        let mut owned = s.items.clone();
        owned.extend(self.stash.iter().cloned());
        // Skip components already consumed by upgrades, including upgraded boots/blinks.
        let mut i = 0;
        while i < owned.len() {
            if let Some(meta) = store.item(&owned[i]) {
                for part in &meta.components {
                    if !owned.contains(part) {
                        owned.push(part.clone());
                    }
                }
            }
            i += 1;
        }
        let boots = |key: &str| {
            matches!(
                key,
                "phase_boots"
                    | "power_treads"
                    | "arcane_boots"
                    | "tranquil_boots"
                    | "travel_boots"
                    | "travel_boots_2"
                    | "boots_of_bearing"
                    | "guardian_greaves"
            )
        };
        let upgraded = owned.iter().any(|key| boots(key));
        let valid = |key: &str| {
            store.is_valid_item(key)
                && store.item(key).and_then(|m| m.cost).is_some_and(|v| v > 0)
                && !owned.iter().any(|k| k == key)
                && !(boots(key) && upgraded)
                && label(key).is_some()
        };
        let threats = self.threats(store);
        let (magic, physical) = (threats.magic, threats.physical);
        let stage = if clock < 600 {
            "early"
        } else if clock < 1800 {
            "mid"
        } else {
            "late"
        };
        let stats = hero
            .stats
            .as_ref()
            .map(|h| h.item_popularity.as_slice())
            .unwrap_or_default();
        let regular = s.game_mode.as_deref() != Some("turbo");
        let fits = |key: &str| {
            hero.item_progression.core.iter().any(|k| k == key)
                || (regular && stats.iter().any(|x| x.item == key && x.games >= 10))
        };
        let has_urn = s
            .items
            .iter()
            .chain(&self.stash)
            .any(|k| k == "urn_of_shadows");
        let mut choice = None;
        if clock >= 600 {
            // A player with an urn can finish the upgrade. Otherwise prioritize targeted control.
            let upgrade = has_urn && threats.recovery > 0 && valid("spirit_vessel");
            let control_item = if support {
                "lotus_orb"
            } else {
                "black_king_bar"
            };
            if upgrade {
                choice = Some((
                    "spirit_vessel",
                    "已有影之灵龛，对面有治疗或高回复技能".into(),
                ));
            } else if threats.control >= 2 && valid(control_item) && (support || fits(control_item))
            {
                choice = Some((
                    control_item,
                    format!("对面有{}名英雄具备指向性控制", threats.control),
                ));
            } else if threats.recovery >= 2 {
                let key = if support || fits("spirit_vessel") {
                    "spirit_vessel"
                } else {
                    "skadi"
                };
                if (support || fits(key)) && valid(key) {
                    choice = Some((
                        key,
                        format!("对面有{}名英雄具备治疗或高回复技能", threats.recovery),
                    ));
                }
            }
        }
        if choice.is_none() && clock >= 600 && magic >= 2 && magic > physical {
            let key = if support {
                "glimmer_cape"
            } else {
                "black_king_bar"
            };
            if valid(key) && (support || fits(key)) {
                choice = Some((key, format!("已知对面有{magic}名英雄各有多个魔法伤害技能")));
            }
        }
        if choice.is_none() && clock >= 600 && physical >= 2 && physical > magic {
            let armor = |key: &str| matches!(key, "blade_mail" | "shivas_guard" | "assault");
            let candidate = if support {
                // Solar Crest already contains Pavise. Never recommend its component again.
                let has_shield = s.items.iter().chain(&self.stash).any(|k| k == "pavise");
                let key = if has_shield { "solar_crest" } else { "pavise" };
                valid(key).then_some(key)
            } else {
                hero.item_progression
                    .core
                    .iter()
                    .map(String::as_str)
                    .find(|k| armor(k) && valid(k))
                    .or_else(|| {
                        if !regular {
                            return None;
                        }
                        stats
                            .iter()
                            .filter(|x| {
                                x.stage == stage
                                    && x.games >= 10
                                    && armor(&x.item)
                                    && valid(&x.item)
                            })
                            .max_by_key(|x| x.games)
                            .map(|x| x.item.as_str())
                    })
            };
            if let Some(key) = candidate {
                choice = Some((
                    key,
                    format!("已知对面有{physical}名英雄各有多个物理伤害技能"),
                ));
            }
        }
        if choice.is_none() && !support && clock >= 600 {
            if let Some(key) = hero
                .item_progression
                .core
                .iter()
                .find(|k| valid(k) && purpose(k, false).is_some())
            {
                choice = Some((key.as_str(), "按本地英雄核心出装顺序".into()));
            }
        }
        if choice.is_none() && regular {
            if let Some(row) = stats
                .iter()
                .filter(|x| {
                    x.stage == stage
                        && x.games >= 10
                        && valid(&x.item)
                        && purpose(&x.item, support).is_some()
                })
                .max_by_key(|x| x.games)
            {
                choice = Some((
                    row.item.as_str(),
                    format!("同英雄这个阶段有{}场购买记录", row.games),
                ));
            }
        }
        if choice.is_none() && support && clock >= 600 {
            if let Some(key) = ["force_staff", "glimmer_cape"]
                .into_iter()
                .find(|k| valid(k))
            {
                choice = Some((key, "按辅助保护队友的需求".into()));
            }
        }
        let Some((key, reason)) = choice else {
            return "当前没有足够依据推荐下一件成装。先核对已有装备和队伍需求。".into();
        };
        let title = label(key).unwrap();
        let item = store.item(key).unwrap();
        let cost = item.cost.unwrap();
        let action = match key {
            "skadi" if threats.recovery >= 2 => "用普攻压低目标的生命恢复",
            "black_king_bar" if threats.control >= 2 => {
                "预计要吃控制时提前开，仍要避开能穿透减益免疫的技能"
            }
            "blade_mail" if physical >= 2 && physical > magic => "补护甲，进场被集火时可以开反伤",
            _ => purpose(key, support).unwrap(),
        };
        let credit = component_credit(key, s, &self.stash, store);
        let mut budget = format!("整件参考价{cost}金，");
        if credit > 0 && credit < cost {
            budget.push_str(&format!("扣掉已读到的直接配件还需约{}金，", cost - credit));
        }
        match s.gold.filter(|g| *g >= 0).map(i64::from) {
            None => budget.push_str("当前金币未知。"),
            Some(g) if g >= cost - credit => budget.push_str(&format!("现有{g}金足够。")),
            Some(g) => {
                budget.push_str(&format!("现有{g}金，按此估算还差{}金。", cost - credit - g))
            }
        }
        format!("下一件建议出{title}。{reason}，{action}。{budget}")
    }
}

// Match one loose item per direct recipe entry. Already assembled items cannot be spent twice.
pub(super) fn component_credit(
    key: &str,
    s: &d2buddy_core::GameSnapshot,
    stash: &[String],
    store: &MetaStore,
) -> i64 {
    let Some(item) = store.item(key) else {
        return 0;
    };
    let mut loose: Vec<_> = s.items.iter().chain(stash).collect();
    let mut credit = 0_i64;
    for part in &item.components {
        if let Some(index) = loose.iter().position(|k| *k == part) {
            loose.swap_remove(index);
            if let Some(cost) = store.item(part).and_then(|m| m.cost).filter(|v| *v > 0) {
                credit = credit.saturating_add(cost);
            }
        }
    }
    if credit < item.cost.unwrap_or_default() {
        credit
    } else {
        0
    }
}
