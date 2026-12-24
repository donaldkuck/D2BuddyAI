//! 来自 scripts/sync_pro.py 的可选赛事参考。分组仅描述所走的路和补刀分工。
use crate::MetaStore;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Debug, Clone, Copy, Deserialize, serde::Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    SafeCore,
    Mid,
    OffCore,
    OffSupport,
    SafeSupport,
}

impl Lane {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mid => "中路",
            Self::SafeCore => "优势路主补刀",
            Self::OffCore => "劣势路主补刀",
            Self::OffSupport => "劣势路辅助",
            Self::SafeSupport => "优势路辅助",
        }
    }

    pub fn support(self) -> bool {
        matches!(self, Self::OffSupport | Self::SafeSupport)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SkillPick {
    pub name: String,
    pub games: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ItemTiming {
    pub name: String,
    pub games: usize,
    pub median_sec: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LastHits {
    pub lower: i32,
    pub median: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LaneProfile {
    pub games: usize,
    pub first: Option<SkillPick>,
    pub twice_by_third: Option<SkillPick>,
    pub items: Vec<ItemTiming>,
    pub lh5: Option<LastHits>,
    pub lh10: Option<LastHits>,
    pub matches: Vec<u64>,
    #[serde(skip)]
    pub rotations: Option<RotationStats>,
}

/// 同一局既可能以原路为主，也可能短暂去过别路。只计比赛场数。
#[derive(Debug, Clone, Copy, Default)]
pub struct RotationStats {
    pub games: usize,
    pub home_half: usize,
    pub visited: usize,
    pub involved_without_visit: usize,
    pub traced: usize,
    wave: Comparison,
    ally: Comparison,
}

impl RotationStats {
    pub fn wave_comparison(&self) -> Option<(usize, usize, u32)> {
        self.wave.stands_out().then(|| {
            (
                self.wave.observed,
                self.wave.games,
                (100.0 * self.wave.baseline / self.wave.games as f64).round() as u32,
            )
        })
    }

    pub fn check_ally(&self) -> bool {
        self.ally.stands_out()
    }
}

// 每局同权。只用差异较明显的线索安排提问顺序，不能据此推算胜率。
#[derive(Debug, Clone, Copy, Default)]
struct Comparison {
    games: usize,
    observed: usize,
    baseline: f64,
}

impl Comparison {
    fn add(&mut self, observed: bool, count: u32, samples: u32) {
        if samples > 0 {
            self.games += 1;
            self.observed += usize::from(observed);
            self.baseline += f64::from(count) / f64::from(samples);
        }
    }

    fn stands_out(self) -> bool {
        self.games >= 6
            && self.observed * 4 >= self.games * 3
            && self.observed as f64 - self.baseline >= self.games as f64 * 0.25
    }
}

#[derive(Deserialize)]
struct RotationBook {
    patch: String,
    source: String,
    version: u32,
    groups: Vec<RotationGroup>,
}

#[derive(Deserialize)]
struct RotationGroup {
    hero: String,
    role: Lane,
    matches: Vec<Visit>,
}

#[derive(Deserialize)]
struct Visit {
    id: u64,
    lane: String,
    home_seconds: u32,
    // 显式 null 表示未观察到。缺字段不能计为没去过别路。
    #[serde(deserialize_with = "Deserialize::deserialize")]
    first_other_sec: Option<u32>,
    departure: Option<Departure>,
    kills_assists: u32,
}

#[derive(Deserialize)]
struct Departure {
    sec: u32,
    ally_other: bool,
    advanced: bool,
    controls: Controls,
}

#[derive(Deserialize)]
struct Controls {
    samples: u32,
    advanced: u32,
    ally_other: u32,
}

impl RotationGroup {
    fn summarize(&self, profile: &LaneProfile) -> Option<RotationStats> {
        let mut remaining: HashSet<_> = profile.matches.iter().copied().collect();
        let lane = match self.role {
            Lane::Mid => "mid",
            Lane::SafeCore | Lane::SafeSupport => "safe",
            Lane::OffCore | Lane::OffSupport => "off",
        };
        let mut stats = RotationStats::default();
        for m in &self.matches {
            if !remaining.remove(&m.id) || m.lane != lane || m.home_seconds > 300 {
                return None;
            }
            stats.games += 1;
            stats.home_half += usize::from(m.home_seconds >= 150);
            if let Some(t) = m.first_other_sec {
                if !(300..=595).contains(&t) || m.home_seconds > 295 {
                    return None;
                }
                stats.visited += 1;
                if let Some(d) = &m.departure {
                    let c = &d.controls;
                    if !(t - 45..=t).contains(&d.sec)
                        || c.samples > 26
                        || c.advanced > c.samples
                        || c.ally_other > c.samples
                    {
                        return None;
                    }
                    stats.traced += 1;
                    stats.wave.add(d.advanced, c.advanced, c.samples);
                    stats.ally.add(d.ally_other, c.ally_other, c.samples);
                }
            } else if m.departure.is_some() {
                return None;
            } else if m.kills_assists > 0 {
                stats.involved_without_visit += 1;
            }
        }
        remaining.is_empty().then_some(stats)
    }
}

#[derive(Deserialize)]
struct Book {
    patch: String,
    source: String,
    profiles: HashMap<String, HashMap<Lane, LaneProfile>>,
}

impl MetaStore {
    pub(super) fn load_lanes(&mut self, path: &Path) -> anyhow::Result<()> {
        self.set_lane_profiles(&std::fs::read(path)?)
    }

    pub fn set_lane_profiles(&mut self, data: &[u8]) -> anyhow::Result<()> {
        let book: Book = serde_json::from_slice(data)?;
        anyhow::ensure!(
            book.patch == self.patch_version() && book.source == "OpenDota Explorer",
            "赛事来源或补丁不匹配"
        );
        self.lanes.clear();
        self.fights = Default::default();
        for (hero, roles) in book.profiles {
            let Some(meta) = self.hero(&hero) else {
                continue;
            };
            let mut accepted = HashMap::new();
            for (role, mut p) in roles {
                if p.games < 10
                    || p.games != p.matches.len()
                    || p.matches.iter().collect::<HashSet<_>>().len() != p.games
                {
                    continue;
                }
                for skill in [&mut p.first, &mut p.twice_by_third] {
                    *skill = skill.take().filter(|s| {
                        s.games <= p.games
                            && s.games * 5 >= p.games * 3
                            && meta
                                .abilities
                                .iter()
                                .any(|a| a.name == s.name && !a.description.is_empty())
                    });
                }
                p.items.retain(|i| {
                    i.games <= p.games
                        && i.games * 2 >= p.games
                        && i.median_sec <= 900
                        && self.is_valid_item(&i.name)
                });
                for hits in [&mut p.lh5, &mut p.lh10] {
                    *hits = hits
                        .take()
                        .filter(|h| !role.support() && h.lower >= 0 && h.lower <= h.median);
                }
                accepted.insert(role, p);
            }
            if !accepted.is_empty() {
                self.lanes.insert(hero, accepted);
            }
        }
        Ok(())
    }

    pub fn lane_profile(&self, hero: &str, lane: Lane) -> Option<&LaneProfile> {
        self.lanes.get(hero)?.get(&lane)
    }

    pub fn set_rotations(&mut self, data: &[u8]) -> anyhow::Result<()> {
        let book: RotationBook = serde_json::from_slice(data)?;
        anyhow::ensure!(
            book.patch == self.patch_version() && book.source == "Valve .dem" && book.version == 1,
            "录像来源、格式或补丁不匹配"
        );
        for p in self.lanes.values_mut().flat_map(|roles| roles.values_mut()) {
            p.rotations = None;
        }
        for group in book.groups {
            if let Some(p) = self
                .lanes
                .get_mut(&group.hero)
                .and_then(|r| r.get_mut(&group.role))
            {
                p.rotations = group.summarize(p);
            }
        }
        Ok(())
    }

    pub fn lane_count(&self) -> usize {
        self.lanes.values().map(HashMap::len).sum()
    }

    /// 同一场可覆盖多个英雄，启动日志只统计不同的比赛编号。
    pub fn rotation_counts(&self) -> (usize, usize) {
        let mut ids = HashSet::new();
        let mut groups = 0;
        for p in self
            .lanes
            .values()
            .flat_map(|r| r.values())
            .filter(|p| p.rotations.is_some())
        {
            ids.extend(p.matches.iter().copied());
            groups += 1;
        }
        (groups, ids.len())
    }

    pub fn has_lanes(&self, hero: &str) -> bool {
        self.lanes.contains_key(hero)
    }
}

#[cfg(test)]
mod rotation_tests {
    use super::*;

    #[test]
    fn a_common_signal_needs_a_difference_from_the_same_matches() {
        let mut signal = Comparison::default();
        for _ in 0..5 {
            signal.add(true, 1, 2);
        }
        signal.add(true, 0, 0);
        assert!(!signal.stands_out());
        signal.add(true, 1, 2);
        assert!(signal.stands_out());
        let mut ordinary = Comparison::default();
        for _ in 0..10 {
            ordinary.add(true, 9, 10);
        }
        assert!(!ordinary.stands_out());
    }

    #[test]
    fn complete_same_role_and_match_ids_required() {
        let profile = LaneProfile {
            games: 10,
            matches: (1..=10).collect(),
            items: vec![],
            first: None,
            twice_by_third: None,
            lh5: None,
            lh10: None,
            rotations: None,
        };
        let mut group = RotationGroup {
            hero: "hero".into(),
            role: Lane::OffCore,
            matches: (1..=10)
                .map(|id| Visit {
                    id,
                    lane: "off".into(),
                    home_seconds: 180,
                    kills_assists: 1,
                    first_other_sec: (id % 2 == 0).then_some(390),
                    departure: None,
                })
                .collect(),
        };
        let stats = group.summarize(&profile).unwrap();
        assert_eq!(
            (
                stats.games,
                stats.visited,
                stats.home_half,
                stats.involved_without_visit
            ),
            (10, 5, 10, 5)
        );
        group.matches[0].lane = "safe".into();
        assert!(group.summarize(&profile).is_none());
        group.matches[0].lane = "off".into();
        for id in [2, 99] {
            group.matches[0].id = id;
            assert!(group.summarize(&profile).is_none());
        }
        group.matches.remove(0);
        assert!(group.summarize(&profile).is_none());
    }
}
