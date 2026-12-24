//! 只供赛后评估。教练和 GSI 不接收这里的坐标或未来帧。
use super::{float, int, PlanKind};
use source2_demo::prelude::{Context, Entity};
use std::{collections::BTreeMap, fmt};

const DISTANCE: f32 = 1000.0;

#[derive(Clone, Copy)]
pub(super) struct Pos(f32, f32);

impl Pos {
    pub fn read(unit: &Entity) -> Option<Self> {
        // 该版本的录像把 256 单位的格子编码为偶数，格内偏移为 0..256。
        macro_rules! axis {
            ($axis:literal) => {{
                let cell = int(
                    unit,
                    concat!(
                        "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cell",
                        $axis
                    ),
                )?;
                let offset = float(
                    unit,
                    concat!("CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vec", $axis),
                )?;
                if cell % 2 != 0 || !(0.0..=256.0).contains(&offset) {
                    return None;
                }
                (cell / 2) as f32 * 256.0 + offset
            }};
        }
        Some(Self(axis!("X"), axis!("Y")))
    }

    pub(super) fn within(self, other: Self, distance: f32) -> bool {
        (self.0 - other.0).powi(2) + (self.1 - other.1).powi(2) <= distance * distance
    }
}

const HERO_DISTANCE: f32 = 1500.;
pub(super) type Heroes = [Option<(usize, Pos)>; 10];

#[derive(Default)]
struct Frame {
    near: [bool; 2],
    // 只保留既有兵线又有至少两名同队主英雄的目标，不存坐标。
    grouped: [Option<(&'static str, i32)>; 10],
    roshan: bool,
    at_roshan: [bool; 10],
    tormentor: bool,
    lanes_observed: bool,
}

impl Frame {
    fn group(side: usize, target: Pos, heroes: &Heroes) -> [bool; 10] {
        let members = heroes
            .map(|h| h.is_some_and(|(team, p)| team == side && p.within(target, HERO_DISTANCE)));
        if members.iter().filter(|&&hit| hit).take(2).count() == 2 {
            members
        } else {
            [false; 10]
        }
    }

    fn check_tower(
        &mut self,
        side: usize,
        tower: Pos,
        target: (&'static str, i32),
        creeps: &[Pos],
        heroes: &Heroes,
    ) {
        if !creeps.iter().any(|p| p.within(tower, DISTANCE)) {
            return;
        }
        self.near[side] = true;
        for (i, present) in Self::group(side, tower, heroes).into_iter().enumerate() {
            if present {
                self.grouped[i] = Some(target);
            }
        }
    }
}

pub(super) fn tower_target(unit: &Entity, ctx: &Context) -> (&'static str, i32) {
    let tier = int(unit, "m_iCurrentLevel").unwrap_or_default();
    if tier == 4 {
        return ("基地", tier);
    }
    let name = int(unit, "m_pEntity.m_nameStringTableIndex")
        .and_then(|index| {
            ctx.string_tables()
                .get_by_name("EntityNames")
                .ok()?
                .get_row(usize::try_from(index).ok()?)
                .ok()
        })
        .map(|row| row.key())
        .unwrap_or_default();
    let lane = match name.rsplit('_').next() {
        Some("top") => "上路",
        Some("mid") => "中路",
        Some("bot") => "下路",
        _ => "路线未知",
    };
    (lane, tier)
}

#[derive(Default)]
pub(super) struct TowerLog(BTreeMap<u64, Frame>);

impl TowerLog {
    pub fn observe(&mut self, ms: u64, ctx: &Context, heroes: &Heroes) {
        let mut towers = Vec::new();
        let mut creeps = [Vec::new(), Vec::new()];
        let mut frame = Frame::default();
        for unit in ctx.entities().iter() {
            let class = unit.class().name();
            if !matches!(
                class,
                "CDOTA_BaseNPC_Creep_Lane"
                    | "CDOTA_BaseNPC_Tower"
                    | "CDOTA_Unit_Roshan"
                    | "CDOTA_Unit_Miniboss"
            ) {
                continue;
            }
            if int(unit, "m_lifeState") != Some(0) || int(unit, "m_iHealth").is_none_or(|n| n <= 0)
            {
                continue;
            }
            match class {
                "CDOTA_Unit_Roshan" => {
                    frame.roshan = true;
                    if let Some(pos) = Pos::read(unit) {
                        for side in 0..2 {
                            for (i, present) in
                                Frame::group(side, pos, heroes).into_iter().enumerate()
                            {
                                frame.at_roshan[i] |= present;
                            }
                        }
                    }
                    continue;
                }
                "CDOTA_Unit_Miniboss" => {
                    frame.tormentor = true;
                    continue;
                }
                _ => {}
            }
            let Some(team @ 2..=3) = int(unit, "m_iTeamNum") else {
                continue;
            };
            let side = team as usize - 2;
            let Some(pos) = Pos::read(unit) else { continue };
            if class == "CDOTA_BaseNPC_Tower" {
                towers.push((side, pos, unit));
            } else {
                creeps[side].push(pos);
            }
        }
        frame.lanes_observed = !towers.is_empty() && creeps.iter().any(|c| !c.is_empty());
        for (owner, pos, tower) in towers {
            frame.check_tower(
                1 - owner,
                pos,
                tower_target(tower, ctx),
                &creeps[1 - owner],
                heroes,
            );
        }
        self.0.insert(ms / 500, frame);
    }

    // 连续四个半秒格。靠近目标不表示已攻击目标，也可能只是经过。
    pub fn follow(&self, ms: u64, player: usize) -> (bool, bool) {
        let start = ms / 500;
        let at = |tick: u64| self.0.get(&tick);
        let tower = (start..=start + 117).any(|t| {
            let Some(key) = at(t).and_then(|f| f.grouped[player]) else {
                return false;
            };
            (1..4).all(|offset| at(t + offset).is_some_and(|f| f.grouped[player] == Some(key)))
        });
        let roshan = (start..=start + 117)
            .any(|t| (0..4).all(|offset| at(t + offset).is_some_and(|f| f.at_roshan[player])));
        (tower, roshan)
    }

    pub fn resource(&self, ms: u64, kind: PlanKind) -> &'static str {
        match kind {
            PlanKind::CheckRoshan if self.0.get(&(ms / 500)).is_some_and(|f| f.roshan) => {
                " 〔录像确认当时肉山存活〕"
            }
            PlanKind::CheckRoshan => " 〔录像未确认当时肉山存活〕",
            PlanKind::Objective(900) if self.0.range(1800..=1820).any(|(_, f)| f.tormentor) => {
                " 〔录像确认15分钟后十秒内有折磨者〕"
            }
            _ => "",
        }
    }
}

#[derive(Default)]
pub(super) struct LaneCheck {
    total: usize,
    now: usize,
    later: usize,
    unknown: usize,
    together: usize,
    joined: usize,
}

impl LaneCheck {
    pub fn check(&mut self, log: &TowerLog, ms: u64, team: usize, player: usize) -> String {
        let text = self.wave(log, ms, team);
        let start = ms / 500;
        for (&tick, f) in log.0.range(start..=start + 60) {
            if let Some((lane, tier)) = f.grouped[player] {
                let when = if tick == start {
                    self.together += 1;
                    "当时"
                } else {
                    self.joined += 1;
                    "随后30秒内"
                };
                let tower = match tier {
                    1 => "一塔",
                    2 => "二塔",
                    3 => "高地塔",
                    4 => "四塔",
                    _ => "防御塔",
                };
                return format!("{text} 〔{when}本人和队友、兵线同到{lane}{tower}附近〕");
            }
        }
        text.to_owned()
    }

    fn wave(&mut self, log: &TowerLog, ms: u64, team: usize) -> &'static str {
        self.total += 1;
        let start = ms / 500;
        if log.0.get(&start).is_some_and(|e| e.near[team]) {
            self.now += 1;
            return " 〔复核时已见兵线近塔〕";
        }
        let mut samples = 0;
        for (_, near) in log.0.range(start..=start + 60) {
            if !near.lanes_observed {
                continue;
            }
            if near.near[team] {
                self.later += 1;
                return " 〔随后 30 秒内见兵线近塔〕";
            }
            samples += 1;
        }
        if samples < 61 {
            self.unknown += 1;
            " 〔兵线样本不足〕"
        } else {
            " 〔30 秒内未见兵线近塔〕"
        }
    }
}

impl fmt::Display for LaneCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "推进建议 {}，开口时己方小兵距任一敌塔不超过 {DISTANCE} 单位 {}，随后 30 秒才观察到 {}，样本不足 {}。本人和另一名队友同在这座塔 {HERO_DISTANCE} 单位内，开口时 {}，随后 30 秒新增 {}",
            self.total, self.now, self.later, self.unknown,self.together,self.joined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_requires_two_allies_and_a_wave_at_the_same_tower() {
        let mut frame = Frame::default();
        let mut heroes = [None; 10];
        heroes[0] = Some((0, Pos(20., 0.)));
        heroes[1] = Some((0, Pos(5010., 0.)));
        heroes[2] = Some((1, Pos(1., 1.)));
        let tower = Pos(0., 0.);
        let target = ("上路", 2);
        frame.check_tower(0, tower, target, &[Pos(2., 0.)], &heroes);
        assert!(frame.near[0] && frame.grouped.iter().all(Option::is_none));
        heroes[3] = Some((0, Pos(1500., 0.)));
        frame.check_tower(0, tower, target, &[Pos(5000., 0.)], &heroes);
        assert!(frame.grouped.iter().all(Option::is_none));
        frame.check_tower(0, tower, target, &[Pos(700., 0.)], &heroes);
        assert_eq!(frame.grouped[0], Some(target));
        assert_eq!(frame.grouped[3], Some(target));
        assert_eq!(frame.grouped[1], None);
        assert_eq!(frame.grouped[2], None);
        let log = TowerLog(BTreeMap::from([(61, frame)]));
        let mut score = LaneCheck::default();
        assert!(!score.check(&log, 0, 0, 0).contains("上路"));
        assert!(score.check(&log, 500, 0, 0).contains("上路二塔"));
        assert_eq!((score.together, score.joined), (0, 1));
    }

    #[test]
    fn subsequent_grouping_requires_consecutive_frames_and_same_objective() {
        let mut log = TowerLog::default();
        for tick in [9, 10, 12, 13, 14, 15, 118, 119, 120, 121] {
            let mut f = Frame::default();
            f.grouped[0] = Some((if tick == 14 { "上路" } else { "中路" }, 1));
            f.at_roshan[0] = tick >= 118;
            log.0.insert(tick, f);
        }
        assert_eq!(log.follow(0, 0), (false, false));
        log.0.get_mut(&14).unwrap().grouped[0] = Some(("中路", 1));
        assert_eq!(log.follow(500, 0), (true, true));
        assert_eq!(log.follow(500, 1), (false, false));
    }

    #[test]
    fn tower_proximity_uses_same_team_and_a_bounded_future() {
        assert!(Pos(0., 0.).within(Pos(600., 800.), DISTANCE));
        assert!(!Pos(0., 0.).within(Pos(601., 800.), DISTANCE));
        let log = TowerLog(
            (0..=61)
                .map(|tick| {
                    (
                        tick,
                        Frame {
                            near: [tick == 61, tick == 0],
                            lanes_observed: true,
                            ..Default::default()
                        },
                    )
                })
                .collect(),
        );
        let mut score = LaneCheck::default();
        score.wave(&log, 0, 0);
        score.wave(&log, 0, 1);
        score.wave(&log, 500, 0);
        score.wave(&log, 30000, 1);
        assert_eq!(
            (score.total, score.now, score.later, score.unknown),
            (4, 1, 1, 1)
        );
    }
}
