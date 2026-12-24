use super::{GameSnapshot, Instant, PLAYING};
use d2buddy_gsi::GsiPayload;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

type Key = (&'static str, &'static str);
type Sample = (i64, Instant, u32);
#[derive(Default)]
pub(in crate::coach) struct Towers {
    team: Option<String>,
    observed: Option<Instant>,
    tracks: BTreeMap<Key, (u32, VecDeque<Sample>)>,
    active: Option<(Key, Instant)>,
    announced: Option<i64>,
    base_alert: Option<(i64, u8)>,
    lost: BTreeSet<Key>,
    falls: BTreeMap<Key, i64>,
}

fn priority(key: Key) -> u8 {
    match key.1 {
        "遗迹" => 4,
        "基地塔" => 3,
        "近战兵营" | "远程兵营" => 2,
        "高地塔" => 1,
        _ => 0,
    }
}

fn building(team: &str, name: &str) -> Option<Key> {
    let (prefix, rax) = match team {
        "radiant" => ("dota_goodguys_", "good_rax_"),
        "dire" => ("dota_badguys_", "bad_rax_"),
        _ => return None,
    };
    let (kind, lane) = if let Some(rest) = name.strip_prefix(rax) {
        let (kind, lane) = rest.split_once('_')?;
        (
            match kind {
                "melee" => "近战兵营",
                "range" => "远程兵营",
                _ => return None,
            },
            lane,
        )
    } else {
        let rest = name.strip_prefix(prefix)?;
        if rest == "fort" {
            return Some(("", "遗迹"));
        }
        let (tier, lane) = rest.strip_prefix("tower")?.split_once('_')?;
        if tier == "4" {
            return Some((
                match lane {
                    "top" => "上侧",
                    "bot" => "下侧",
                    _ => return None,
                },
                "基地塔",
            ));
        }
        (
            match tier {
                "1" => "一塔",
                "2" => "二塔",
                "3" => "高地塔",
                _ => return None,
            },
            lane,
        )
    };
    Some((
        match lane {
            "top" => "上路",
            "mid" => "中路",
            "bot" => "下路",
            _ => return None,
        },
        kind,
    ))
}

impl Towers {
    pub(in crate::coach) fn observe(&mut self, p: &GsiPayload, s: &GameSnapshot, now: Instant) {
        self.active = None;
        if self.team != s.player_team {
            *self = Self {
                team: s.player_team.clone(),
                ..Default::default()
            };
        }
        self.observed = Some(now);
        let Some(t) = s
            .clock_time
            .filter(|&t| t >= 0 && s.game_state.as_deref() == Some(PLAYING))
        else {
            self.tracks.clear();
            return;
        };
        let mut previous = std::mem::take(&mut self.tracks);
        let mut worst = (0, 0);
        for (side, name, hp) in p.buildings() {
            if Some(side) != self.team.as_deref() {
                continue;
            }
            let Some(key) = building(side, name) else {
                continue;
            };
            if hp.health == 0 {
                // 首帧已归零只说明建筑已掉，不能给它补一个刚刚发生的时间。
                if self.lost.insert(key)
                    && previous.get(&key).is_some_and(|(max, q)| {
                        *max == hp.max_health
                            && q.back().is_some_and(|&(at, wall, _)| {
                                (0..=4).contains(&(t - at))
                                    && now.saturating_duration_since(wall).as_secs() < 5
                            })
                    })
                {
                    self.falls.insert(key, t);
                }
                continue;
            }
            self.lost.remove(&key);
            self.falls.remove(&key);
            let mut samples = previous
                .remove(&key)
                .filter(|(max, q)| {
                    *max == hp.max_health
                        && q.back().is_some_and(|&(at, wall, h)| {
                            (0..=4).contains(&(t - at))
                                && now.duration_since(wall).as_secs() < 5
                                && h >= hp.health
                        })
                })
                .map(|(_, q)| q)
                .unwrap_or_default();
            while samples.front().is_some_and(|&(at, wall, _)| {
                t - at > 6 || now.duration_since(wall) > std::time::Duration::from_secs(6)
            }) {
                samples.pop_front();
            }
            // 同一游戏秒只保留首尾，暂停时也能限制队列长度。
            if samples.back().is_some_and(|x| x.0 == t)
                && samples.len() > 1
                && samples[samples.len() - 2].0 == t
            {
                samples.pop_back();
            }
            samples.push_back((t, now, hp.health));
            let loss = u64::from(samples[0].2 - hp.health) * 100 / u64::from(hp.max_health);
            let rank = (priority(key), loss);
            let threshold = if rank.0 >= 3 { 5 } else { 10 };
            if loss >= threshold && rank > worst {
                worst = rank;
                self.active = Some((key, now));
            }
            self.tracks.insert(key, (hp.max_health, samples));
        }
    }

    pub(in crate::coach) fn fresh(&self, now: Instant) -> bool {
        self.observed
            .is_some_and(|at| now.saturating_duration_since(at).as_secs() < 8)
    }

    pub(super) fn exposed(&self) -> Option<Key> {
        self.lost
            .iter()
            .copied()
            .filter(|&k| matches!(priority(k), 1..=3))
            .max_by_key(|&k| priority(k))
    }

    pub(in crate::coach) fn recent_towers(&self, t: i64) -> usize {
        self.falls
            .iter()
            .filter(|(key, at)| {
                matches!(priority(**key), 0 | 1 | 3) && (0..180).contains(&(t - **at))
            })
            .count()
    }

    #[cfg(any(feature = "voice-local", test))]
    pub(super) fn loss_since(&self, start: i64) -> bool {
        self.falls.values().any(|&at| at >= start)
    }

    pub(super) fn outer_losses(&self) -> usize {
        self.lost.iter().filter(|&&k| priority(k) == 0).count()
    }

    pub(in crate::coach) fn current(&self, now: Instant) -> Option<Key> {
        self.active
            .filter(|(_, at)| now.saturating_duration_since(*at).as_secs() < 5)
            .map(|x| x.0)
    }

    pub(in crate::coach) fn base_under_attack(&self, now: Instant) -> bool {
        self.current(now).is_some_and(|key| priority(key) > 0)
    }

    pub(super) fn urgent(&self, t: i64, now: Instant) -> bool {
        let Some(key) = self.current(now) else {
            return false;
        };
        let level = priority(key);
        level > 0
            && self
                .base_alert
                .is_none_or(|(last, old)| level > old || t - last >= 30)
    }

    pub(super) fn alert(&mut self, t: i64, now: Instant) -> Option<Key> {
        let key = self.current(now)?;
        if priority(key) > 0 {
            if !self.urgent(t, now) {
                return None;
            }
            self.base_alert = Some((t, priority(key)));
        } else if self.announced.is_some_and(|last| t - last < 90) {
            return None;
        }
        self.announced = Some(t);
        Some(key)
    }

    pub(super) fn line(key: Key) -> String {
        let (lane, kind) = key;
        let advice = match priority(key) {
            4 => "优先保遗迹，和队友分好谁清兵、谁保护清线的人。",
            3 => "先看基地兵线，和队友一起清兵，别追出基地。",
            1 | 2 => "先和队友分好谁清这路兵，别单独下高地追人。",
            _ => "先看谁能清线，没人接应别单独回防。",
        };
        format!("己方{lane}{kind}掉血很快，{advice}")
    }

    #[cfg(any(feature = "voice-local", test))]
    pub(in crate::coach) fn answer(
        &self,
        text: &str,
        s: &GameSnapshot,
        now: Instant,
        farm: bool,
    ) -> Option<String> {
        if s.game_state.as_deref() != Some(PLAYING)
            || (!farm
                && ![
                    "要不要守塔",
                    "该不该守塔",
                    "该守哪",
                    "哪路塔在掉血",
                    "哪座塔在掉血",
                    "要守塔吗",
                    "守不守塔",
                    "怎么守高",
                    "要不要回防",
                    "基地怎么样",
                    "兵营掉了没",
                    "破路了吗",
                    "哪路破了",
                ]
                .iter()
                .any(|q| text.contains(q)))
            || [
                "上路",
                "中路",
                "下路",
                "刚才",
                "职业",
                "上一波",
                "对面",
                "敌方",
            ]
            .iter()
            .any(|q| text.contains(q))
        {
            return None;
        }
        let loss_query = ["兵营掉了没", "破路了吗", "哪路破了"]
            .iter()
            .any(|q| text.contains(q));
        if let Some(key @ (lane, kind)) = self.current(now).filter(|_| !loss_query) {
            return Some(match (s.alive, s.status.health_pct) {
                (Some(false), _) => {
                    format!("己方{lane}{kind}刚才掉血很快。先提醒队友清线，复活后再确认局势。")
                }
                (_, Some(0..=25)) => format!(
                    "己方{lane}{kind}刚才掉血很快。先补状态，让附近队友安全清线，别残血回防。"
                ),
                _ => Self::line(key),
            });
        }
        let mut lines = Vec::new();
        for lane in ["上路", "中路", "下路"] {
            let melee = self.lost.contains(&(lane, "近战兵营"));
            let ranged = self.lost.contains(&(lane, "远程兵营"));
            let fact = match (melee, ranged) {
                (true, true) => "两座兵营都已掉",
                (true, false) => "近战兵营已掉",
                (false, true) => "远程兵营已掉",
                _ if !loss_query && self.lost.contains(&(lane, "高地塔")) => "高地塔已掉",
                _ => continue,
            };
            lines.push(format!("{lane}{fact}"));
        }
        if !loss_query {
            for side in ["上侧", "下侧"] {
                if self.lost.contains(&(side, "基地塔")) {
                    lines.push(format!("{side}基地塔已掉"));
                }
            }
        }
        if lines.is_empty() {
            return loss_query.then(|| "还没看到己方兵营血量归零，不能确认破路。".to_owned());
        }
        let advice = if loss_query {
            ""
        } else if s.alive == Some(false) {
            "复活前先和队友分好谁清线。"
        } else if s.status.health_pct.is_some_and(|hp| hp <= 25) {
            "先补状态，让队友接线。"
        } else {
            "先确认基地附近有人清线，再跟队出门，别独自刷远线。"
        };
        Some(format!("己方{}。{advice}", lines.join("，")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coach::{AlertQueue, CoachMode, GameContext};
    use d2buddy_meta::MetaStore;
    use std::time::Duration;
    fn frame(t: i64, hp: Option<u32>) -> GsiPayload {
        let mut data = serde_json::json!({
            "map":{"clock_time":t,"game_state":PLAYING,"matchid":"111"},
            "hero":{"name":"npc_dota_hero_axe","alive":true,"health":700,"max_health":900},
            "player":{"team_name":"radiant"},
            "buildings":{"dire":{"dota_badguys_tower1_top":{"health":if t==700 {1800}else{200},"max_health":1800}}}
        });
        if let Some(h) = hp {
            data["buildings"]["radiant"] =
                serde_json::json!({"dota_goodguys_tower1_mid":{"health":h,"max_health":1800}});
        }
        d2buddy_gsi::parse_payload(&serde_json::to_vec(&data).unwrap()).unwrap()
    }
    #[test]
    fn tower_queue_and_question() {
        let mut ctx = GameContext::new(None);
        ctx.coach_mode = CoachMode::Macro;
        let store =
            MetaStore::load_from_str(r#"{"patch_version":"test","valid_items":[]}"#).unwrap();
        let mut q = AlertQueue::default();
        let now = Instant::now();
        for (i, hp) in [1800, 1621, 1620].into_iter().enumerate() {
            let at = now + Duration::from_secs(i as u64);
            q.update(&mut ctx, &frame(700 + i as i64, Some(hp)), &store, at);
            let turn = q.start(&ctx, at);
            if i < 2 {
                assert!(turn.is_none());
            } else {
                assert!(turn.unwrap().prompt.user.contains("中路一塔"));
            }
        }
        assert!(ctx
            .question("现在要不要守塔", &store)
            .prompt
            .user
            .contains("中路一塔"));
        assert!(q.update(
            &mut ctx,
            &frame(703, None),
            &store,
            now + Duration::from_secs(3)
        ));
        assert_eq!(ctx.strategy.towers.current(now), None);
        for (i, hp) in [(4, 1200), (5, 900)] {
            let at = now + Duration::from_secs(i);
            q.update(&mut ctx, &frame(700 + i as i64, Some(hp)), &store, at);
            assert!(q.start(&ctx, at).is_none());
        }
        assert!(ctx
            .strategy
            .towers
            .current(now + Duration::from_secs(11))
            .is_none());
        let mut next = frame(706, Some(450));
        next.map.as_mut().unwrap().matchid = Some("222".into());
        ctx.process_at(&next, &store, now + Duration::from_secs(6));
        assert_eq!(ctx.strategy.towers.current(now), None);
    }

    #[test]
    fn tower_gaps_healing_and_destruction_reset_history() {
        let mut towers = Towers::default();
        let start = Instant::now();
        for (i, hp, active) in [
            (0, 1800, false),
            (5, 1500, false),
            (6, 1300, true),
            (7, 1301, false),
            (8, 1100, true),
            (9, 0, false),
        ] {
            let p = frame(700 + i, Some(hp));
            let at = start + Duration::from_secs(i as u64);
            towers.observe(&p, &GameSnapshot::from(&p), at);
            assert_eq!(towers.current(at).is_some(), active);
        }
    }

    #[test]
    fn base_alert_escalates_and_cancels_outer_tower() {
        let store =
            MetaStore::load_from_str(r#"{"patch_version":"test","valid_items":[]}"#).unwrap();
        let mut ctx = GameContext::new(None);
        ctx.coach_mode = CoachMode::Macro;
        let mut queue = AlertQueue::default();
        let start = Instant::now();
        for (i, expected) in [
            None,
            Some("中路一塔"),
            Some("上路高地塔"),
            Some("下路近战兵营"),
            Some("上侧基地塔"),
            Some("遗迹"),
            None,
        ]
        .into_iter()
        .enumerate()
        {
            let mut p = frame(700 + i as i64, Some(if i == 0 { 1800 } else { 1400 }));
            let b = &mut p.extra.get_mut("buildings").unwrap()["radiant"];
            for (j, (name, max)) in [
                ("dota_goodguys_tower3_top", 2500),
                ("good_rax_melee_bot", 2200),
                ("dota_goodguys_tower4_top", 2600),
                ("dota_goodguys_fort", 4500),
            ]
            .into_iter()
            .enumerate()
            {
                let hp = if i >= j + 2 {
                    max - max / (if j >= 2 { 20 } else { 10 })
                } else {
                    max
                };
                b[name] = serde_json::json!({"health":hp,"max_health":max});
            }
            let at = start + Duration::from_secs(i as u64);
            let stop = queue.update(&mut ctx, &p, &store, at);
            if (2..=5).contains(&i) {
                assert!(stop);
            }
            let turn = queue.start(&ctx, at);
            if let Some(label) = expected {
                assert!(turn.unwrap().prompt.user.contains(label));
            } else {
                assert!(turn.is_none())
            }
        }
        assert!(ctx
            .question("刷钱还是跟团", &store)
            .prompt
            .user
            .contains("遗迹"));
    }

    #[test]
    fn only_explicit_zero_confirms_barracks_loss() {
        let store =
            MetaStore::load_from_str(r#"{"patch_version":"test","valid_items":[]}"#).unwrap();
        let mut ctx = GameContext::new(None);
        ctx.coach_mode = CoachMode::Macro;
        let now = Instant::now();
        for (i, expected) in [
            "不能确认",
            "近战兵营已掉",
            "近战兵营已掉",
            "两座兵营都已掉",
            "不能确认",
        ]
        .into_iter()
        .enumerate()
        {
            let mut p = frame(700 + i as i64, Some(1800));
            let b = &mut p.extra.get_mut("buildings").unwrap()["radiant"];
            if i == 1 {
                b["good_rax_melee_mid"] = serde_json::json!({"health":0,"max_health":2200});
            }
            if i == 3 {
                b["good_rax_range_mid"] = serde_json::json!({"health":0,"max_health":1300});
            }
            if i == 4 {
                p.map.as_mut().unwrap().matchid = Some("222".into());
            }
            ctx.process_at(&p, &store, now + Duration::from_secs(i as u64));
            assert!(ctx
                .question("哪路破了", &store)
                .prompt
                .user
                .contains(expected));
            if i == 3 {
                assert!(ctx
                    .question("现在该发育还是跟团", &store)
                    .prompt
                    .user
                    .contains("中路两座兵营"));
            }
        }
        assert_eq!(
            building("dire", "bad_rax_range_top"),
            Some(("上路", "远程兵营"))
        );
        assert_eq!(building("dire", "dota_badguys_fort"), Some(("", "遗迹")));
        assert_eq!(building("dire", "dota_goodguys_fort"), None);
    }
}
