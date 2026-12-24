//! 离线实测大局提醒。逐个视角推进正式的 GSI 教练，录像不触发识图、语音或模型。
mod pressure;
mod study;
use crate::coach::{AlertQueue, GameContext, PlanKind};
use anyhow::{bail, ensure, Context as _, Result};
use d2buddy_gsi::{GsiHero, GsiMap, GsiPayload, GsiPlayer, ItemSlot};
use d2buddy_meta::MetaStore;
use pressure::{LaneCheck, Pos, TowerLog};
use source2_demo::prelude::*;
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const PLAYING: &str = "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS";
const SPEECH_MS: u64 = 6000;

fn resolve(path: &Path) -> Result<PathBuf> {
    if path != Path::new("latest") {
        return Ok(path.to_owned());
    }
    d2buddy_gsi::candidate_cfg_paths()
        .into_iter()
        .filter_map(|p| Some(p.ancestors().nth(3)?.join("replays")))
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dem"))
                && p.is_file()
        })
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        .context("Dota 2 的 replays 目录没有 .dem 录像。可在客户端先下载一场，或直接指定文件。")
}

fn int(e: &Entity, key: &str) -> Option<i32> {
    use FieldValue::*;
    match e.get_property(key).ok()? {
        Signed32(n) => Some(*n),
        Unsigned32(n) => i32::try_from(*n).ok(),
        Unsigned16(n) => Some(i32::from(*n)),
        Unsigned8(n) => Some(i32::from(*n)),
        _ => None,
    }
}

fn float(e: &Entity, key: &str) -> Option<f32> {
    match e.get_property(key).ok()? {
        FieldValue::Float(n) if n.is_finite() => Some(*n),
        _ => None,
    }
}

// 使用比赛时钟判断目标窗口，用录像播放时间模拟播报超时。暂停不重复采样。
fn game_ms(net: u32, paused: i32, start: f32, rate: u32) -> Option<u64> {
    if paused < 0 || start <= 0.0 || rate == 0 {
        return None;
    }
    let elapsed = i64::from(net) - i64::from(paused) - (start * rate as f32).round() as i64;
    Some(u64::try_from(elapsed).ok()? * 1000 / u64::from(rate))
}

#[derive(Default)]
struct Track {
    hero: String,
    team: usize,
    frames: Vec<Sample>,
    inventory: Inventory,
}
struct Sample {
    wall_ms: u64,
    game_ms: u64,
    scores: [Option<i32>; 2],
    hero: GsiHero,
    player: GsiPlayer,
    items: Arc<BTreeMap<String, ItemSlot>>,
    cooldowns: [Option<i32>; 6],
}

// 主装备栏 0..5 和背包 6..8。名称从当帧 EntityNames 读取，不能把录像类名当作物品 ID。
#[derive(Default)]
struct Inventory {
    handles: Option<[i32; 9]>,
    slots: Arc<BTreeMap<String, ItemSlot>>,
}

impl Inventory {
    // 录像中的 m_fCooldown 是剩余秒数。物品句柄相同也要重新读取，零冷却不代表能施放。
    fn cooldowns(&self, ctx: &Context) -> [Option<i32>; 6] {
        std::array::from_fn(|i| {
            let handle = self.handles?[i];
            if handle == 0x00ff_ffff {
                return None;
            }
            let item = ctx
                .entities()
                .get_by_handle(usize::try_from(handle).ok()?)
                .ok()?;
            if item.handle() != handle as u32 {
                return None;
            }
            let left = float(item, "m_fCooldown")?;
            (left >= 0.0).then(|| left.ceil() as i32)
        })
    }

    fn read(&mut self, ctx: &Context, hero: &Entity) -> Arc<BTreeMap<String, ItemSlot>> {
        const EMPTY: i32 = 0x00ff_ffff;
        let mut handles = [EMPTY; 9];
        for (i, slot) in handles.iter_mut().enumerate() {
            let Some(h) = int(hero, &format!("m_Inventory.m_hItems.{i:04}")) else {
                return Arc::default();
            };
            *slot = h;
        }
        if self.handles != Some(handles) {
            let resolve = |handle: i32| -> Option<String> {
                let entity = ctx
                    .entities()
                    .get_by_handle(usize::try_from(handle).ok()?)
                    .ok()?;
                if entity.handle() != handle as u32 {
                    return None;
                }
                let index = int(entity, "m_pEntity.m_nameStringTableIndex")?;
                let row = ctx
                    .string_tables()
                    .get_by_name("EntityNames")
                    .ok()?
                    .get_row(usize::try_from(index).ok()?)
                    .ok()?;
                row.key().starts_with("item_").then(|| row.key().to_owned())
            };
            let mut slots = BTreeMap::new();
            for (i, h) in handles.iter().enumerate() {
                if *h == EMPTY {
                    continue;
                }
                let Some(name) = resolve(*h) else {
                    return Arc::default();
                };
                slots.insert(
                    format!("slot{i}"),
                    ItemSlot {
                        name: Some(name),
                        ..Default::default()
                    },
                );
            }
            self.handles = Some(handles);
            self.slots = Arc::new(slots);
        }
        Arc::clone(&self.slots)
    }
}

struct Reader {
    rate: u32,
    bucket: Option<u64>,
    tracks: [Track; 10],
    towers: TowerLog,
    study: Option<study::Study>,
}

impl Observer for Reader {
    fn interests(&self) -> Interests {
        Interests::ENTITY_STATE | Interests::TICK_END | Interests::STRING_TABLE_STATE
    }

    fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
        let entities = ctx.entities();
        let Ok(rules) = entities.get_by_class_name("CDOTAGamerulesProxy") else {
            return Ok(());
        };
        if int(rules, "m_pGameRules.m_nGameState") != Some(5)
            || !matches!(
                rules.get_property("m_pGameRules.m_bGamePaused"),
                Ok(FieldValue::Boolean(false))
            )
        {
            return Ok(());
        }
        let Some(paused) = int(rules, "m_pGameRules.m_nTotalPausedTicks") else {
            return Ok(());
        };
        let Some(start) = float(rules, "m_pGameRules.m_flGameStartTime") else {
            return Ok(());
        };
        let Some(ms) = game_ms(ctx.net_tick(), paused, start, self.rate) else {
            return Ok(());
        };
        if self.bucket.is_some_and(|last| ms / 500 <= last)
            || (self.study.is_some() && ms >= 646_000)
        {
            return Ok(());
        }
        self.bucket = Some(ms / 500);
        let mut positions = [None; 10];
        let Ok(players) = entities.get_by_class_name("CDOTA_PlayerResource") else {
            return Ok(());
        };
        let radiant = entities.get_by_class_name("CDOTA_DataRadiant").ok();
        let dire = entities.get_by_class_name("CDOTA_DataDire").ok();
        // 与 GSI 的两队总分一致。个人击杀相加会遗漏未记到具体英雄的击杀。
        let mut scores = [None; 2];
        for e in entities.iter().filter(|e| e.class().name() == "CDOTATeam") {
            if let Some(team @ 2..=3) = int(e, "m_iTeamNum") {
                scores[team as usize - 2] = int(e, "m_iHeroKills");
            }
        }
        for (i, track) in self.tracks.iter_mut().enumerate() {
            let read = |k: &str| int(players, &format!("m_vecPlayerTeamData.{i:04}.{k}"));
            // 只跟随被选中的主英雄，核验序列号避免槽位复用、幻象和复制体。
            let Some(handle) = read("m_hSelectedHero").filter(|v| *v > 0) else {
                continue;
            };
            let Ok(unit) = entities.get_by_handle(handle as usize) else {
                continue;
            };
            if unit.handle() != handle as u32 {
                continue;
            }
            let Some(class) = unit.class().name().strip_prefix("CDOTA_Unit_Hero_") else {
                continue;
            };
            if track.hero.is_empty() {
                let id = class.to_ascii_lowercase().replace('_', "");
                let Some(name) = ctx
                    .replay_info()
                    .game_info
                    .as_ref()
                    .and_then(|x| x.dota.as_ref())
                    .into_iter()
                    .flat_map(|x| &x.player_info)
                    .filter_map(|p| p.hero_name.as_deref())
                    .find(|n| {
                        n.strip_prefix("npc_dota_hero_")
                            .is_some_and(|short| short.replace('_', "") == id)
                    })
                else {
                    continue;
                };
                track.hero = name.to_owned();
            }
            let (team, data) = match int(unit, "m_iTeamNum") {
                Some(2) => (0, radiant),
                Some(3) => (1, dire),
                _ => continue,
            };
            track.team = team;
            let stat = |key: &str| {
                int(
                    data?,
                    &format!("m_vecDataTeam.{:04}.{key}", read("m_iTeamSlot")?),
                )
            };
            let health = int(unit, "m_iHealth");
            let Some(alive) = int(unit, "m_lifeState").map(|v| v == 0) else {
                continue;
            };
            if alive && health.is_some_and(|hp| hp > 0) {
                positions[i] = Pos::read(unit).map(|pos| (team, pos));
            }
            let items = track.inventory.read(ctx, unit);
            track.frames.push(Sample {
                wall_ms: u64::from(ctx.tick()) * 1000 / u64::from(self.rate),
                game_ms: ms,
                scores,
                cooldowns: track.inventory.cooldowns(ctx),
                items,
                hero: GsiHero {
                    alive: Some(alive),
                    level: read("m_iLevel"),
                    health,
                    max_health: int(unit, "m_iMaxHealth"),
                    respawn_seconds: read("m_iRespawnSeconds").filter(|&v| v > 0),
                    ..Default::default()
                },
                player: GsiPlayer {
                    team: Some(if team == 0 { "radiant" } else { "dire" }.into()),
                    kills: read("m_iKills"),
                    deaths: read("m_iDeaths"),
                    assists: read("m_iAssists"),
                    gold: stat("m_iReliableGold")
                        .zip(stat("m_iUnreliableGold"))
                        .and_then(|(r, u)| r.checked_add(u))
                        .filter(|v| *v >= 0),
                    last_hits: stat("m_iLastHitCount"),
                    denies: stat("m_iDenyCount"),
                    ..Default::default()
                },
            });
        }
        if let Some(study) = &mut self.study {
            study.observe(ms, ctx, &positions, &self.tracks);
        } else {
            self.towers.observe(ms, ctx, &positions);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Score {
    compact_samples: usize,
    compact_starts: usize,
    frames: usize,
    equipped: usize,
    plans: usize,
    interrupted: usize,
    incomplete: usize,
    post_fight: usize,
    post_fight_cancelled: usize,
    matched: usize,
    matched_cancelled: usize,
    gear: usize,
    gear_cancelled: usize,
    lanes: LaneCheck,
}

fn audit(
    index: usize,
    track: Track,
    store: &MetaStore,
    score: &mut Score,
    towers: &TowerLog,
    match_id: u64,
) {
    let base = Instant::now();
    let mut coach = GameContext::new(None);
    let mut queue = AlertQueue::default();
    let mut speaking = None;
    let mut post_fight = false;
    let mut matched = false;
    let mut equipment = false;
    let mut payload = GsiPayload::default();
    let name = track.hero.trim_start_matches("npc_dota_hero_");
    let mut was_compact = false;
    let mut frames = track.frames.into_iter();
    while let Some(sample) = frames.next() {
        let now = base + Duration::from_millis(sample.wall_ms);
        let clock = sample.game_ms as i64 / 1000;
        score.frames += 1;
        score.equipped += usize::from(!sample.items.is_empty());
        payload.map = Some(GsiMap {
            matchid: (match_id > 0).then(|| match_id.to_string()),
            clock_time: Some(clock),
            radiant_score: sample.scores[0],
            dire_score: sample.scores[1],
            game_state: Some(PLAYING.to_owned()),
            ..Default::default()
        });
        let mut items = (*sample.items).clone();
        for (i, cooldown) in sample.cooldowns.into_iter().enumerate() {
            if let Some(slot) = items.get_mut(&format!("slot{i}")) {
                slot.cooldown = cooldown;
            }
        }
        payload.hero = Some(GsiHero {
            name: Some(track.hero.clone()),
            items,
            ..sample.hero
        });
        payload.player = Some(sample.player);
        if speaking.is_some_and(|end| now >= end) {
            queue.complete(&mut coach, now);
            speaking = None;
        }
        if queue.update(&mut coach, &payload, store, now) {
            score.interrupted += 1;
            score.post_fight_cancelled += usize::from(post_fight);
            score.matched_cancelled += usize::from(matched);
            score.gear_cancelled += usize::from(equipment);
            speaking = None;
            println!("[{:02}:{:02}] {name} 取消", clock / 60, clock % 60);
        }
        let compact = coach.panel_compact(now);
        score.compact_samples += usize::from(compact);
        score.compact_starts += usize::from(compact && !was_compact);
        was_compact = compact;
        if speaking.is_none() {
            if let Some(turn) = queue.start(&coach, now) {
                let Some((line, kind, from_cases)) = turn.replay_plan() else {
                    queue.complete(&mut coach, now);
                    continue;
                };
                post_fight = kind.post_fight();
                matched = from_cases;
                score.matched += usize::from(matched);
                equipment = matches!(kind, PlanKind::Equipment(_));
                score.gear += usize::from(equipment);
                score.post_fight += usize::from(post_fight);
                score.plans += 1;
                // 只在教练已经给出推进建议后核验兵线，所见的全图和后续帧永不传入教练。
                let label = if matches!(
                    kind,
                    PlanKind::Push | PlanKind::CarryAegis | PlanKind::CheckRoshan
                ) {
                    score.lanes.check(towers, sample.game_ms, track.team, index)
                } else {
                    String::new()
                };
                let resource = towers.resource(sample.game_ms, kind);
                let review = if matched {
                    follow_through(
                        sample.game_ms,
                        index,
                        towers,
                        payload.player.as_ref(),
                        frames.as_slice(),
                    )
                } else {
                    String::new()
                };
                let tag = if post_fight {
                    "〔交战后〕"
                } else if equipment {
                    "〔装备计划〕"
                } else {
                    ""
                };
                println!(
                    "[{:02}:{:02}] {name} {tag}{line}{label}{resource}{review}",
                    clock / 60,
                    clock % 60
                );
                speaking = Some(now + Duration::from_millis(SPEECH_MS));
            }
        }
    }
    if speaking.is_some() {
        score.incomplete += 1
    }
}

// 只有已经通过播报队列的计划才会调用。后续帧只写入回放标签。
fn follow_through(
    ms: u64,
    index: usize,
    towers: &TowerLog,
    player: Option<&GsiPlayer>,
    rest: &[Sample],
) -> String {
    let end = ms + 60_000;
    let later = rest
        .get(rest.partition_point(|s| s.game_ms < end))
        .filter(|s| s.game_ms < end + 1000);
    let counters = |p: &GsiPlayer| Some((p.last_hits?, p.kills?, p.assists?));
    let Some(((h, k, a), (next_h, next_k, next_a))) = player
        .and_then(counters)
        .zip(later.and_then(|s| counters(&s.player)))
        .filter(|(old, new)| new.0 >= old.0 && new.1 >= old.1 && new.2 >= old.2)
    else {
        return " 〔交战案例，后续60秒数据不足〕".into();
    };
    let (tower, roshan) = towers.follow(ms, index);
    let group = match (tower, roshan) {
        (true, true) => "敌塔和肉山",
        (true, false) => "敌塔",
        (false, true) => "肉山",
        _ => "未观测到",
    };
    format!(
        " 〔交战案例，随后60秒本人正补+{}，击杀助攻+{}，与队友连续约2秒靠近目标 {}〕",
        next_h - h,
        (next_k - k) + (next_a - a),
        group
    )
}

pub fn run(path: &Path, store: Option<&MetaStore>) -> Result<()> {
    let path = resolve(path)?;
    let mut file = fs::File::open(&path).context("无法打开录像")?;
    let mut header = [0; 8];
    file.read_exact(&mut header).context("录像头不完整")?;
    ensure!(&header == b"PBDEMS2\0", "需要解压后的 Dota 2 .dem 文件");
    file.rewind()?;
    let mut parser = Parser::from_reader(file)?;
    let info = parser.replay_info();
    let meta = info
        .game_info
        .as_ref()
        .and_then(|g| g.dota.as_ref())
        .context("这不是 Dota 2 录像")?;
    if meta.game_mode == Some(23) {
        bail!("大局回放目前按常规模式计时，不适用于加速模式");
    }
    let match_id = meta.match_id.unwrap_or_default();
    let mode = meta.game_mode;
    let rate = (info.playback_ticks() as f32 / info.playback_time()).round() as u32;
    ensure!((1..=128).contains(&rate), "无法确认录像采样频率");
    let observer = parser.add_observer(Reader {
        rate,
        bucket: None,
        tracks: Default::default(),
        towers: TowerLog::default(),
        study: store.is_none().then(study::Study::default),
    });
    parser.run_to_end()?;
    let Some(store) = store else {
        let reader = observer.borrow();
        let study = reader.study.as_ref().context("未采集到分路数据")?;
        let players = study.report(&reader.tracks);
        ensure!(
            match_id > 0 && !players.is_empty(),
            "缺少比赛编号或完整的十分钟分路记录"
        );
        println!(
            "{}",
            serde_json::json!({"id":match_id,"mode":mode,"players":players})
        );
        return Ok(());
    };
    let mut score = Score::default();
    let mut count = 0;
    println!("离线大局回放，每秒两次采样，模拟每条播报持续 6 秒。未启用截图、语音或模型。");
    let mut reader = observer.borrow_mut();
    for (index, track) in std::mem::take(&mut reader.tracks).into_iter().enumerate() {
        if !track.frames.is_empty() {
            count += 1;
            audit(index, track, store, &mut score, &reader.towers, match_id);
        }
    }
    ensure!(count > 0, "未读到有效英雄视角，请检查录像版本和比赛阶段");
    println!(
        "交战后提醒 {}，其中中途取消 {}",
        score.post_fight, score.post_fight_cancelled
    );
    println!(
        "交战案例采用 {}，其中中途取消 {}",
        score.matched, score.matched_cancelled
    );
    println!(
        "面板自动精简 {} 次，覆盖 {}/{} 个英雄视角样本",
        score.compact_starts, score.compact_samples, score.frames
    );
    println!("主装备栏或背包读到物品的样本 {}", score.equipped);
    println!(
        "装备计划 {}，其中中途取消 {}",
        score.gear, score.gear_cancelled
    );
    println!("{}", score.lanes);
    println!(
        "英雄视角 {count}，样本 {}，提醒 {}，中途取消 {}，片尾未完成 {}",
        score.frames, score.plans, score.interrupted, score.incomplete
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_clock_ignores_pause_and_pre_horn() {
        assert_eq!(game_ms(28791, 1646, 904.8334, 30), Some(0));
        assert_eq!(game_ms(28790, 1646, 904.8334, 30), None);
        assert_eq!(game_ms(28806, 1646, 904.8334, 30), Some(500));
        assert_eq!(game_ms(34806, 7646, 904.8334, 30), Some(500));
        assert_eq!(game_ms(20, 0, 0., 30), None);
        assert_eq!(game_ms(20, 0, 1., 0), None);
    }
}
