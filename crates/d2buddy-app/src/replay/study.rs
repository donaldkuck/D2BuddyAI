//! 只用录像核对前十分钟的行动。固定开局一塔坐标，塔倒之后仍用原位置。
use super::{
    int,
    pressure::{tower_target, Heroes, Pos},
    Track,
};
use serde::Serialize;
use source2_demo::prelude::Context;
use std::collections::BTreeMap;

const RADIUS: f32 = 2200.;
const START: usize = 120 * 2;
const SPLIT: usize = 300 * 2;
const END: usize = 600 * 2;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Place {
    #[default]
    Missing,
    Dead,
    Elsewhere,
    Lane(usize),
}

#[derive(Clone, Default)]
struct Frame {
    places: [Place; 10],
    // 己方线上兵是否靠近该路敌方一塔的初始位置。
    advanced: [[bool; 3]; 2],
}

#[derive(Default)]
pub(super) struct Study {
    towers: [[Option<Pos>; 2]; 3],
    frames: Vec<Frame>,
}

#[derive(Serialize)]
struct Departure {
    sec: usize,
    ally_home: bool,
    ally_other: bool,
    advanced: bool,
    controls: Controls,
    outcome: Option<Outcome>,
    matched_non_visit: Option<Outcome>,
}

/// 只写入离线报告。不能用结果选择对照点或参与实战检索。
#[derive(Serialize)]
struct Outcome {
    from_sec: usize,
    last_hits: i32,
    kills_assists: i32,
}

fn next_45(track: &Track, index: usize) -> Option<Outcome> {
    let counters = |i: usize| {
        let j = track
            .frames
            .binary_search_by_key(&(i as u64), |sample| sample.game_ms / 500)
            .ok()?;
        let p = &track.frames[j].player;
        Some((p.last_hits?, p.kills?, p.assists?))
    };
    let (lh, k, a) = counters(index)?;
    let (hits, kills, assists) = counters(index + 90)?;
    (hits >= lh && kills >= k && assists >= a).then_some(Outcome {
        from_sec: index / 2,
        last_hits: hits - lh,
        kills_assists: (kills - k) + (assists - a),
    })
}

#[derive(Default, Serialize)]
struct Controls {
    samples: usize,
    ally_other: usize,
    advanced: usize,
}

#[derive(Serialize)]
pub(super) struct Visit {
    lane: &'static str,
    first_other_sec: Option<usize>,
    departure: Option<Departure>,
    home_seconds: usize,
    lh5: i32,
    lh10: i32,
    kills_assists: i32,
}

impl Study {
    pub fn observe(&mut self, ms: u64, ctx: &Context, heroes: &Heroes, tracks: &[Track; 10]) {
        let index = (ms / 500) as usize;
        if index >= END {
            return;
        }
        if self.towers.iter().flatten().any(Option::is_none) {
            for tower in ctx
                .entities()
                .iter()
                .filter(|e| e.class().name() == "CDOTA_BaseNPC_Tower")
            {
                let lane = match tower_target(tower, ctx) {
                    ("上路", 1) => 0,
                    ("中路", 1) => 1,
                    ("下路", 1) => 2,
                    _ => continue,
                };
                if let Some(team @ 2..=3) = int(tower, "m_iTeamNum") {
                    self.towers[lane][team as usize - 2] = Pos::read(tower);
                }
            }
            if self.towers.iter().flatten().any(Option::is_none) {
                return;
            }
        }
        if index < START {
            return;
        }
        self.frames.resize_with(index + 1, Frame::default);
        let frame = &mut self.frames[index];
        for unit in ctx
            .entities()
            .iter()
            .filter(|u| u.class().name() == "CDOTA_BaseNPC_Creep_Lane")
        {
            if int(unit, "m_lifeState") != Some(0) || int(unit, "m_iHealth").is_none_or(|h| h <= 0)
            {
                continue;
            }
            let (Some(team @ 2..=3), Some(p)) = (int(unit, "m_iTeamNum"), Pos::read(unit)) else {
                continue;
            };
            let side = team as usize - 2;
            for (lane, towers) in self.towers.iter().enumerate() {
                if towers[1 - side].is_some_and(|t| p.within(t, 1000.)) {
                    frame.advanced[side][lane] = true;
                }
            }
        }
        for (i, hero) in heroes.iter().enumerate() {
            frame.places[i] = match hero {
                Some((_, pos)) => self
                    .towers
                    .iter()
                    .position(|pair| pair.iter().flatten().any(|&p| pos.within(p, RADIUS)))
                    .map_or(Place::Elsewhere, Place::Lane),
                None if tracks[i]
                    .frames
                    .last()
                    .is_some_and(|s| s.game_ms == ms && s.hero.alive == Some(false)) =>
                {
                    Place::Dead
                }
                None => Place::Missing,
            };
        }
    }

    pub fn report<'a>(&self, tracks: &'a [Track; 10]) -> BTreeMap<&'a str, Visit> {
        let mut out = BTreeMap::new();
        for (i, track) in tracks.iter().enumerate() {
            let sample = |ms: u64| {
                track
                    .frames
                    .iter()
                    .find(|s| (ms..ms + 1000).contains(&s.game_ms))
                    .map(|s| &s.player)
            };
            let (Some(a), Some(b)) = (sample(300_000), sample(600_000)) else {
                continue;
            };
            let (Some(lh5), Some(lh10), Some(k), Some(k2), Some(h), Some(h2)) = (
                a.last_hits,
                b.last_hits,
                a.kills,
                b.kills,
                a.assists,
                b.assists,
            ) else {
                continue;
            };
            if lh5 < 0 || lh10 < lh5 || k2 < k || h2 < h || self.frames.len() < END {
                continue;
            }
            let places: Vec<_> = self.frames.iter().map(|frame| frame.places[i]).collect();
            if let Some((home, first, home_seconds)) = classify(&places) {
                let lane = match (track.team, home) {
                    (_, 1) => "mid",
                    (0, 0) | (1, 2) => "off",
                    _ => "safe",
                };
                let departure = first.and_then(|arrival| {
                    let at = departure_at(&places, home, arrival)?;
                    let ally = |t: usize, place| {
                        self.frames[t]
                            .places
                            .iter()
                            .enumerate()
                            .any(|(j, &p)| i != j && p == place && tracks[j].team == track.team)
                    };
                    let advanced = |t: usize| {
                        self.frames[t - 39..=t]
                            .iter()
                            .any(|f| f.advanced[track.team][home])
                    };
                    // 同人同局每 10 秒取一个对照点。接下来 45 秒未去别路，且一直存活可见。
                    let mut controls = Controls::default();
                    let conditions = |t| {
                        (
                            advanced(t),
                            ally(t, Place::Lane(home)),
                            ally(t, places[arrival]),
                        )
                    };
                    let (wave, ally_home, ally_other) = conditions(at);
                    let mut matched: Option<usize> = None;
                    for t in (SPLIT..END - 90).step_by(20) {
                        if places[t] != Place::Lane(home)
                            || places[t..=t + 90]
                                .iter()
                                .any(|p| *p != Place::Lane(home) && *p != Place::Elsewhere)
                        {
                            continue;
                        }
                        let state = conditions(t);
                        controls.samples += 1;
                        controls.ally_other += usize::from(state.2);
                        controls.advanced += usize::from(state.0);
                        if state == (wave, ally_home, ally_other)
                            && t.abs_diff(at) >= 90
                            && matched.is_none_or(|prev| t.abs_diff(at) < prev.abs_diff(at))
                        {
                            matched = Some(t);
                        }
                    }
                    Some(Departure {
                        sec: at / 2,
                        ally_home,
                        ally_other,
                        advanced: wave,
                        controls,
                        outcome: next_45(track, at),
                        matched_non_visit: matched.and_then(|t| next_45(track, t)),
                    })
                });
                out.insert(
                    track.hero.as_str(),
                    Visit {
                        lane,
                        first_other_sec: first.map(|n| n / 2),
                        departure,
                        home_seconds,
                        lh5,
                        lh10,
                        kills_assists: (k2 - k) + (h2 - h),
                    },
                );
            }
        }
        out
    }
}

// 用 2 至 5 分钟的位置独立确定原路，不能用之后的路线反推。连续 10 个半秒格才记一次到访。
fn classify(places: &[Place]) -> Option<(usize, Option<usize>, usize)> {
    let before = places.get(START..SPLIT)?;
    let after = places.get(SPLIT..END)?;
    if [before, after]
        .iter()
        .any(|part| part.iter().filter(|&&p| p == Place::Missing).count() * 20 > part.len())
    {
        return None;
    }
    let mut counts = [0; 3];
    for p in before {
        if let Place::Lane(i) = p {
            counts[*i] += 1;
        }
    }
    let home = counts
        .iter()
        .position(|&n| n >= 120 && n * 2 > counts.iter().sum::<usize>())?;
    let first = after
        .windows(10)
        .position(|w| matches!(w[0],Place::Lane(i) if i != home) && w.iter().all(|&p| p == w[0]))
        .map(|i| SPLIT + i);
    let home_seconds = after.iter().filter(|&&p| p == Place::Lane(home)).count() / 2;
    Some((home, first, home_seconds))
}

// 只还原到达前 45 秒内最后一次出现在原路的画面。中途死亡或断帧不能算直接转场。
fn departure_at(places: &[Place], home: usize, arrival: usize) -> Option<usize> {
    let at = places[..arrival]
        .iter()
        .rposition(|&p| p == Place::Lane(home))?;
    (arrival - at <= 90
        && places[at..arrival]
            .iter()
            .all(|p| !matches!(p, Place::Missing | Place::Dead)))
    .then_some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_comes_from_before_five_minutes_and_contacts_can_overlap() {
        let mut path = vec![Place::Lane(0); END];
        path[SPLIT..SPLIT + 9].fill(Place::Lane(1));
        path[SPLIT + 9..SPLIT + 17].fill(Place::Lane(2));
        assert_eq!(classify(&path), Some((0, None, 291)));
        path[END - 10..].fill(Place::Lane(2));
        assert_eq!(classify(&path), Some((0, Some(END - 10), 286)));
        path[SPLIT..].fill(Place::Lane(2));
        assert_eq!(classify(&path), Some((0, Some(SPLIT), 0)));
        path[START..SPLIT].fill(Place::Elsewhere);
        assert_eq!(classify(&path), None);
    }

    #[test]
    fn never_fill_gaps_or_attribute_deaths_to_a_rotation() {
        let mut path = vec![Place::Lane(1); END];
        let arrival = SPLIT + 110;
        path[arrival - 89..arrival].fill(Place::Elsewhere);
        path[arrival..].fill(Place::Lane(2));
        assert_eq!(departure_at(&path, 1, arrival), Some(arrival - 90));
        for gap in [Place::Missing, Place::Dead] {
            path[arrival - 1] = gap;
            assert_eq!(departure_at(&path, 1, arrival), None);
        }
        path[arrival - 90..arrival].fill(Place::Elsewhere);
        assert_eq!(departure_at(&path, 1, arrival), None);
        path[START..START + 19].fill(Place::Missing);
        assert_eq!(classify(&path), None);
        assert_eq!(classify(&path[..END - 1]), None);
    }
}
