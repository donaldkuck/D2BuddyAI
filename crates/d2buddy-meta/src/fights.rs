//! 同一场每阶段只取第一个明确击杀差窗口和第一个互换窗口。结果归到队伍，不能归因于某名英雄。
use crate::MetaStore;
use anyhow::{ensure, Result};
use serde::Deserialize;
use std::collections::HashSet;

const MIN_GAMES: usize = 25;
const STAGES: [&str; 3] = ["10到20分钟", "20到35分钟", "35分钟后"];

fn stage(clock: i64) -> Option<usize> {
    match clock {
        600..=1199 => Some(0),
        1200..=2099 => Some(1),
        2100.. => Some(2),
        _ => None,
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct FightStats {
    pub stage: &'static str,
    pub games: usize,
    // 字段相对所取视角：enemy_tower 是对面掉塔，own_tower 是自己掉塔。
    pub enemy_tower: usize,
    pub own_tower: usize,
    pub roshan: usize,
    pub enemy_roshan: usize,
    pub ward: usize,
    pub both_sides: usize,
}

/// 人头互换窗口按视角统计。每一方都算一次，因此 `sides` 是 `games` 的两倍。
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TradeStats {
    pub stage: &'static str,
    pub games: usize,
    pub sides: usize,
    pub own_tower: usize,
    pub roshan: usize,
    pub ward: usize,
    pub both_sides: usize,
}

#[derive(Default, Debug)]
pub(super) struct Fights {
    // 每场每阶段第一个净差至少两个人头的窗口，同时保存两侧视角和赢家。
    decisive: [Vec<(u64, [Outcome; 2], usize)>; 3],
    // 每场每阶段第一个双方人头相同的窗口。
    trade: [Vec<(u64, [Outcome; 2])>; 3],
    games: usize,
}

#[derive(Debug, Clone, Copy)]
struct Outcome {
    enemy_tower: bool,
    own_tower: bool,
    roshan: bool,
    enemy_roshan: bool,
    ward: bool,
}

impl Outcome {
    fn of(c: &Case, side: usize) -> Self {
        Self {
            enemy_tower: c.towers_lost[1 - side] > 0,
            own_tower: c.towers_lost[side] > 0,
            roshan: c.roshan[side] > 0,
            enemy_roshan: c.roshan[1 - side] > 0,
            ward: c.wards[side] > 0,
        }
    }

    /// 这一方在随后一分钟拿到的目标收益，只算拆塔和肉山。
    fn gained(self) -> bool {
        self.enemy_tower || self.roshan
    }
}

#[derive(Deserialize)]
struct Book {
    source: String,
    patch: String,
    version: u32,
    from: u64,
    cutoff: u64,
    matches: Vec<Match>,
}

#[derive(Deserialize)]
struct Match {
    id: u64,
    start: u64,
    duration: u32,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    at: u32,
    score: [u16; 2],
    burst: [u16; 2],
    towers_lost: [u8; 2],
    roshan: [u8; 2],
    wards: [u8; 2],
}

impl MetaStore {
    pub fn set_fights(&mut self, data: &[u8]) -> Result<()> {
        let book: Book = serde_json::from_slice(data)?;
        ensure!(
            book.version == 1
                && book.patch == self.patch_version()
                && book.source == "OpenDota Explorer"
                && book.from < book.cutoff,
            "交战案例来源、格式或补丁不匹配"
        );
        let mut allowed: HashSet<_> = self
            .lanes
            .values()
            .flat_map(|r| r.values())
            .flat_map(|p| p.matches.iter().copied())
            .collect();
        let mut fights = Fights::default();
        for m in book.matches {
            ensure!(
                m.id > 0
                    && allowed.remove(&m.id)
                    && m.start >= book.from
                    && m.duration >= 900
                    && m.start
                        .checked_add(u64::from(m.duration))
                        .is_some_and(|end| end <= book.cutoff),
                "交战案例有重复、未入选或超出时间范围的比赛 {}",
                m.id
            );
            let mut first_decisive = [true; 3];
            let mut first_trade = [true; 3];
            let mut last_end = 600;
            let mut score = [0; 2];
            let mut used = false;
            for c in m.cases {
                ensure!(
                    c.at >= last_end
                        && c.at <= m.duration - 60
                        && (0..2).all(|i| c.score[i]
                            .checked_sub(score[i])
                            .is_some_and(|v| v >= c.burst[i])
                            && c.towers_lost[i] <= 11)
                        && u16::from(c.roshan[0]) + u16::from(c.roshan[1]) <= 1,
                    "交战案例时间、比分或资源记录异常 {}",
                    m.id
                );
                last_end = c.at + 60;
                score = c.score;
                let slot = stage(i64::from(c.at)).unwrap();
                let [r, d] = c.burst;
                let sides = [Outcome::of(&c, 0), Outcome::of(&c, 1)];
                if r == d {
                    // 互换窗口要求双方都有人头，避免把单个击杀当成交换。
                    ensure!(r + d >= 2, "交战案例时间、比分或资源记录异常 {}", m.id);
                    if first_trade[slot] {
                        first_trade[slot] = false;
                        fights.trade[slot].push((m.id, sides));
                        used = true;
                    }
                } else if r.abs_diff(d) >= 2 && first_decisive[slot] {
                    first_decisive[slot] = false;
                    fights.decisive[slot].push((m.id, sides, usize::from(d > r)));
                    used = true;
                }
            }
            fights.games += usize::from(used);
        }
        ensure!(
            fights.decisive.iter().any(|v| v.len() >= MIN_GAMES),
            "交战案例不足"
        );
        self.fights = fights.into();
        Ok(())
    }

    /// 返回（参与统计的比赛数，分阶段击杀差案例数，互换案例数）。
    pub fn fight_counts(&self) -> (usize, usize, usize) {
        (
            self.fights.games,
            self.fights.decisive.iter().map(Vec::len).sum(),
            self.fights.trade.iter().map(Vec::len).sum(),
        )
    }

    pub fn fight_stats(&self, clock: i64, current_match: Option<&str>) -> Option<FightStats> {
        self.decisive_stats(clock, current_match, false)
    }

    /// 同一批窗口里净少拿至少两个人头的一侧。与 `fight_stats` 互为镜像，不是独立样本。
    pub fn loser_fight_stats(&self, clock: i64, current_match: Option<&str>) -> Option<FightStats> {
        self.decisive_stats(clock, current_match, true)
    }

    fn decisive_stats(
        &self,
        clock: i64,
        current_match: Option<&str>,
        loser: bool,
    ) -> Option<FightStats> {
        let stage = stage(clock)?;
        let exclude = current_match.and_then(|id| id.parse::<u64>().ok());
        let mut stats = FightStats {
            stage: STAGES[stage],
            ..FightStats::default()
        };
        for (id, sides, winner) in &self.fights.decisive[stage] {
            if Some(*id) == exclude {
                continue;
            }
            let o = &sides[if loser { 1 - *winner } else { *winner }];
            stats.games += 1;
            stats.enemy_tower += usize::from(o.enemy_tower);
            stats.own_tower += usize::from(o.own_tower);
            stats.roshan += usize::from(o.roshan);
            stats.enemy_roshan += usize::from(o.enemy_roshan);
            stats.ward += usize::from(o.ward);
            stats.both_sides +=
                usize::from((o.enemy_tower || o.roshan) && (o.own_tower || o.enemy_roshan));
        }
        (stats.games >= MIN_GAMES).then_some(stats)
    }

    pub fn trade_stats(&self, clock: i64, current_match: Option<&str>) -> Option<TradeStats> {
        let stage = stage(clock)?;
        let exclude = current_match.and_then(|id| id.parse::<u64>().ok());
        let mut stats = TradeStats {
            stage: STAGES[stage],
            ..TradeStats::default()
        };
        for (id, sides) in &self.fights.trade[stage] {
            if Some(*id) == exclude {
                continue;
            }
            stats.games += 1;
            for o in sides {
                stats.sides += 1;
                stats.own_tower += usize::from(o.own_tower);
                stats.roshan += usize::from(o.roshan);
                stats.ward += usize::from(o.ward);
            }
            stats.both_sides += usize::from(sides[0].gained() && sides[1].gained());
        }
        (stats.games >= MIN_GAMES).then_some(stats)
    }
}
