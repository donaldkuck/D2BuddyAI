//! 默认随进程保留，指定文件时才保存结构化对局指标、练习分类和讲解偏好。
use super::tempo::Outcome;
mod dashboard;
mod progress;
mod training;
use d2buddy_core::GameSnapshot;
use d2buddy_meta::{Lane, MetaStore};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_GAMES: usize = 500;
const MEMORY_GAMES: usize = 20;

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
enum Style {
    #[default]
    Normal,
    Brief,
    Explain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Drill {
    ProtectLife,
    LastHit5,
    LastHit10,
    NoFlag,
}

impl Drill {
    fn tip(self) -> Option<&'static str> {
        match self {
            Self::ProtectLife => Some("先找好退路，队友接不上就不要越过兵线。"),
            Self::LastHit5 => Some("前五分钟先稳正补，站安全侧等小兵剩一刀血再出手。"),
            Self::LastHit10 => Some("五到十分钟先看安全兵线再转场，有危险就放掉这波。"),
            Self::NoFlag => None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    patch: String,
    hero: String,
    lane: Lane,
    drill: Drill,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcome: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stats: Option<progress::Stats>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    version: u8,
    games: Vec<Record>,
    #[serde(default)]
    style: Style,
}

#[derive(Debug, Clone, Copy)]
struct Counts {
    clock: i64,
    hits: Option<i32>,
    denies: Option<i32>,
}

#[derive(Debug, Default)]
struct Round {
    hero: String,
    lane: Option<Lane>,
    two: Option<Counts>,
    five: Option<Counts>,
    ten: Option<Counts>,
    deaths: u8,
    taught: bool,
    stats: progress::Stats,
}

#[derive(Debug, Default)]
pub(super) struct Practice {
    round: Round,
    pub(super) death_pattern: Option<String>,
    last_tip: Option<&'static str>,
    pub(super) finished_goal: Option<String>,
    records: Vec<Record>,
    path: Option<PathBuf>,
    pub(super) dashboard: bool,
    style: Style,
}

impl Practice {
    pub fn open(path: Option<&Path>) -> Self {
        let Some(path) = path.filter(|p| !p.as_os_str().is_empty()) else {
            return Self::default();
        };
        let (records, style) = match fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<History>(&text) {
                Ok(h)
                    if matches!(h.version, 1..=3)
                        && h.games.len() <= MAX_GAMES
                        && h.games.iter().all(|r| {
                            r.stats.as_ref().is_none_or(|s| h.version == 3 && s.valid())
                        }) =>
                {
                    (h.games, h.style)
                }
                _ => {
                    eprintln!("[practice] 训练文件格式不符，保留原文件，仅使用内存");
                    return Self::default();
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (vec![], Style::Normal),
            Err(e) => {
                eprintln!("[practice] 无法读取记录，仅使用内存 {e}");
                return Self::default();
            }
        };
        Self {
            records,
            style,
            path: Some(path.into()),
            ..Default::default()
        }
    }

    fn save(&self, path: &Path) -> anyhow::Result<()> {
        #[derive(Serialize)]
        struct Output<'a> {
            version: u8,
            games: &'a [Record],
            style: Style,
        }
        let text = toml::to_string(&Output {
            version: 3,
            games: &self.records,
            style: self.style,
        })?;
        Self::write_private(path, &text)
    }

    fn open_checked(path: &Path) -> anyhow::Result<Self> {
        let (records, style) = match fs::read_to_string(path) {
            Ok(text) => {
                let h: History = toml::from_str(&text)
                    .map_err(|e| anyhow::anyhow!("训练档案格式不正确：{e}"))?;
                anyhow::ensure!(
                    matches!(h.version, 1..=3) && h.games.len() <= MAX_GAMES,
                    "训练档案版本或记录数不符合要求"
                );
                anyhow::ensure!(
                    h.games
                        .iter()
                        .all(|r| r.stats.as_ref().is_none_or(|s| h.version == 3 && s.valid())),
                    "训练档案包含无效读数"
                );
                (h.games, h.style)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (vec![], Style::Normal),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            records,
            style,
            path: Some(path.into()),
            ..Default::default()
        })
    }

    /// 把已有练习档案生成离线 HTML 看板，不修改练习档案本身。
    pub(crate) fn write_dashboard_files(
        history: &Path,
        store: &MetaStore,
    ) -> anyhow::Result<(PathBuf, usize)> {
        let practice = Self::open_checked(history)?;
        if let Some(parent) = history.parent() {
            fs::create_dir_all(parent)?;
        }
        practice.write_dashboard(history, store)?;
        Ok((history.with_file_name("growth-dashboard.html"), practice.records.len()))
    }

    fn write_private(path: &Path, text: &str) -> anyhow::Result<()> {
        use std::io::Write;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        let result = file
            .write_all(text.as_bytes())
            .and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = result.and_then(|_| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(tmp);
            return Err(e.into());
        }
        Ok(())
    }

    pub fn panel_goal(&self, hero: &str, lane: Lane, patch: &str) -> Option<String> {
        let r = self
            .records
            .iter()
            .rev()
            .find(|r| r.hero == hero && r.lane == lane && r.patch == patch)?;
        Self::goal_for(r)
    }

    pub fn reset(&mut self) {
        self.round = Round::default();
    }

    pub fn observe(
        &mut self,
        s: &GameSnapshot,
        lane: Option<Lane>,
        died: bool,
        ready: super::growth::ReadyAtDeath,
    ) {
        if s.game_state.as_deref() != Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS") {
            return;
        }
        if s.game_mode.as_deref() == Some("turbo") {
            self.reset();
            return;
        }
        let (Some(clock), Some(hero)) = (s.clock_time, s.hero_name.as_ref()) else {
            return;
        };
        if self.round.hero != *hero || self.round.lane != lane {
            self.round = Round {
                hero: hero.clone(),
                lane,
                taught: self.round.taught,
                ..Default::default()
            };
        }
        self.round.stats.observe(s, clock);
        self.round.stats.bkb_ready_at_death |= ready.bkb;
        self.round.stats.wand_ready_at_death |= ready.charges;
        if died && (0..600).contains(&clock) {
            self.round.deaths = self.round.deaths.saturating_add(1);
            self.round.two = None;
        }
        let point = match clock {
            120..=135 if !died && s.alive == Some(true) => &mut self.round.two,
            300..=315 => &mut self.round.five,
            600..=615 => &mut self.round.ten,
            _ => return,
        };
        let hits = s.last_hits.filter(|&n| n >= 0);
        if hits.is_some() || s.denies.is_some() {
            if point.is_none_or(|x| x.hits.is_none() && hits.is_some()) {
                *point = Some(Counts {
                    clock,
                    hits,
                    denies: s.denies,
                });
            }
        }
    }

    fn repeat(&self, hero: &str, lane: Lane, patch: &str) -> Option<Drill> {
        let mut same = self
            .records
            .iter()
            .rev()
            .filter(|r| r.hero == hero && r.lane == lane && r.patch == patch);
        let last = same.next()?.drill;
        (last == same.next()?.drill && last != Drill::NoFlag).then_some(last)
    }

    /// 共享全局间隔，避免主提醒被训练打断。无视野时只教条件，不判断兵线位置。
    pub fn lane_tip(&mut self, s: &GameSnapshot, patch: &str, rolling: bool) -> Option<String> {
        let clock = s.clock_time?;
        let lane = self.round.lane?;
        if self.round.taught
            || !(180..=205).contains(&clock)
            || s.game_state.as_deref() != Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
            || s.game_mode.as_deref() == Some("turbo")
            || s.alive != Some(true)
            || s.status.health_pct? <= 25
            || s.hero_name.as_deref() != Some(&self.round.hero)
        {
            return None;
        }
        // 同一节点只安排一项。跨局的个人练习优先于本局的一分钟练习。
        if rolling
            && self.repeat(&self.round.hero, lane, patch).is_none()
            && self.adaptive_tip(&self.round.hero, lane, patch).is_none()
        {
            self.round.taught = true;
            return None;
        }
        let tip = self.choose_tip(s, lane, patch, clock)?;
        self.round.taught = true;
        Some(tip)
    }

    fn choose_tip(&self, s: &GameSnapshot, lane: Lane, patch: &str, clock: i64) -> Option<String> {
        if let Some(tip) = self.adaptive_tip(&self.round.hero, lane, patch) {
            return Some(format!("本局个人练习 {tip}"));
        }
        if let Some(tip) = self
            .repeat(&self.round.hero, lane, patch)
            .and_then(Drill::tip)
        {
            return Some(format!("本局个人练习 {tip} 只讲动作，不编造之前的细节。"));
        }
        if lane.support() {
            return Some("辅助对线练习。先看搭档能否安全单站。搭档受压就留下保护，兵线推远且搭档安全才考虑拉野。不要抢正补。".into());
        }
        let base = self.round.two?;
        let hits = s.last_hits?.checked_sub(base.hits?)?;
        if hits < 0 {
            return None;
        }
        let denies = s
            .denies
            .zip(base.denies)
            .and_then(|(n, old)| (n >= old).then_some(n - old));
        let task = match (hits, denies) {
            (0..=2, _) => "先稳正补。站安全侧等小兵剩一刀血，受压先保经验。不能猜漏刀原因。",
            (_, Some(0)) => "先保正补。两边小兵不会同时残血时，再找一次安全反补。",
            _ => "练习控线。如果想让兵线靠近己方，减少无目的普攻，留最后一下。",
        };
        let den = denies.map(|n| format!("、{n}次反补")).unwrap_or_default();
        Some(format!(
            "{}练习。过去{}秒新增{hits}个正补{den}。{task}",
            lane.label(),
            clock - base.clock
        ))
    }

    fn repeated_defense(&self) -> Option<(String, &'static str)> {
        let current = self.records.last()?;
        let stats = current.stats.as_ref()?;
        let mut counts = [0; 2];
        for record in self
            .records
            .iter()
            .rev()
            .filter(|r| {
                r.hero == current.hero && r.lane == current.lane && r.patch == current.patch
            })
            .take(5)
        {
            if let Some(s) = &record.stats {
                counts[0] += usize::from(s.bkb_ready_at_death);
                counts[1] += usize::from(s.wand_ready_at_death);
            }
        }
        let (n, item, tip) = if stats.bkb_ready_at_death && counts[0] >= 2 {
            (counts[0], "黑皇杖", "进场前先想好要用黑皇杖防哪个技能。")
        } else if stats.wand_ready_at_death && counts[1] >= 2 {
            (
                counts[1],
                "魔棒或魔杖",
                "接战前先看魔棒或魔杖的充能和冷却。",
            )
        } else {
            return None;
        };
        Some((
            format!("近期同英雄同位置有{n}局在阵亡前看到{item}显示可用，不能据此判断漏用"),
            tip,
        ))
    }

    /// 结算只处理实际观测过的节点，不能从最终补刀或死亡次数倒推对线情况。
    pub fn finished_tip(&self) -> Option<&'static str> {
        self.last_tip
    }

    pub fn finish(&mut self, store: &MetaStore, outcome: Option<Outcome>) -> Option<String> {        self.death_pattern = None;
        self.last_tip = None;
        self.finished_goal = None;
        let mut r = std::mem::take(&mut self.round);
        r.stats.items.retain(|key, _| store.is_valid_item(key));
        if r.five.is_none()
            && r.ten.is_none()
            && r.deaths == 0
            && outcome.is_none()
            && !r.stats.has_data()
        {
            return None;
        }
        let mut facts = String::new();
        for point in [r.five, r.ten].into_iter().flatten() {
            facts.push_str(&format!(" {}:{:02}", point.clock / 60, point.clock % 60));
            if let Some(n) = point.hits {
                facts.push_str(&format!(" 补刀{n}"));
            }
            if let Some(n) = point.denies {
                facts.push_str(&format!(" 反补{n}"));
            }
        }
        if r.deaths > 0 {
            facts.push_str(&format!(" 前10分钟观察到{}次阵亡，死因未知。", r.deaths));
        }
        let Some(lane) = r.lane else {
            return Some(facts);
        };
        if store.hero(&r.hero).is_none() {
            return Some(facts);
        }
        let profile = store
            .lane_profile(&r.hero, lane)
            .filter(|_| !lane.support());
        let below = |point: Option<Counts>, lower: Option<i32>| {
            point
                .and_then(|p| p.hits)
                .zip(lower)
                .is_some_and(|(n, floor)| n < floor)
        };
        let drill = if r.deaths >= 2 || r.stats.deaths.is_some_and(|n| n >= 2) {
            Drill::ProtectLife
        } else if below(
            r.five,
            profile.and_then(|p| p.lh5.as_ref()).map(|v| v.lower),
        ) {
            Drill::LastHit5
        } else if below(
            r.ten,
            profile.and_then(|p| p.lh10.as_ref()).map(|v| v.lower),
        ) {
            Drill::LastHit10
        } else {
            Drill::NoFlag
        };
        let patch = store.patch_version().to_owned();
        self.records.push(Record {
            hero: r.hero,
            lane,
            patch,
            drill,
            outcome,
            stats: Some(r.stats),
        });
        // Use only the record just finalized, never a previous match's goal.
        self.finished_goal = self.records.last().and_then(Self::goal_for);
        let defense_tip = self.repeated_defense().map(|(fact, tip)| {
            self.death_pattern = Some(fact);
            tip
        });
        self.last_tip = self
            .records
            .last()
            .and_then(|record| self.adaptive_tip(&record.hero, lane, &record.patch))
            .or_else(|| drill.tip())
            .or(defense_tip);
        if let Some(tip) = self.last_tip {
            facts.push_str(&format!(" 下一局练习建议 {tip} 不把职业补刀当及格线。"));
        }
        if self.records.len()
            > if self.path.is_some() {
                MAX_GAMES
            } else {
                MEMORY_GAMES
            }
        {
            self.records.remove(0);
        }
        if self.persist() && self.dashboard {
            if let Some(path) = self.path.as_deref() {
                if let Err(error) = self.write_dashboard(path, store) {
                    eprintln!("[practice] 档案已保存，看板更新失败 {error}");
                }
            }
        }
        Some(facts)
    }

    fn persist(&self) -> bool {
        if let Some(path) = &self.path {
            if let Err(e) = self.save(path) {
                eprintln!("[practice] 训练记录未能写入，仍可在本次运行使用 {e}");
                return false;
            }
            return true;
        }
        false
    }
}

#[cfg(any(feature = "voice-local", test))]
impl Practice {
    pub fn apply_style(&self, prompt: &mut d2buddy_llm::ChatPrompt) {
        match self.style {
            Style::Normal => (),
            Style::Brief => prompt
                .system
                .push_str("玩家偏好简短提示。无须澄清时尽量一句话说完动作和理由。"),
            Style::Explain => prompt
                .system
                .push_str("玩家希望多讲原因，给出动作后用第二句解释一个可核实的局势依据。"),
        }
    }

    pub fn command(
        &mut self,
        text: &str,
        store: &MetaStore,
        hero: Option<&str>,
        lane: Option<Lane>,
    ) -> Option<String> {
        if let Some(answer) = self.progress(text, store, hero, lane) {
            return Some(answer);
        }
        let preference = match text {
            "说短点" | "以后说短点" | "以后说简短点" | "以后简短点" | "只说重点" => {
                Some((Style::Brief, "好，回答尽量只说重点。"))
            }
            "多讲点原因" | "以后多讲原因" | "多讲原因" | "以后多解释一下" => {
                Some((Style::Explain, "好，回答时会多解释一个依据。"))
            }
            "恢复默认讲法" | "恢复默认风格" => {
                Some((Style::Normal, "已恢复默认讲法。"))
            }
            _ => None,
        };
        if let Some((style, line)) = preference {
            self.style = style;
            self.persist();
            return Some(line.to_owned());
        }

        let games = || {
            self.records
                .iter()
                .rev()
                .filter(|r| r.patch == store.patch_version() && store.hero(&r.hero).is_some())
        };
        match text {
            "我常玩什么"
            | "我常玩什么英雄"
            | "我常用什么英雄"
            | "我常打几号位"
            | "我最常打什么位置" => {
                let lane = text.contains("号位") || text.contains("位置");
                let label = |r: &Record| {
                    if lane {
                        r.lane.label().to_owned()
                    } else {
                        store
                            .guides()
                            .hero(&r.hero)
                            .map(|h| h.zh.clone())
                            .unwrap_or_else(|| store.hero(&r.hero).unwrap().display_name.clone())
                    }
                };
                let mut counts = Vec::<(String, usize)>::new();
                for r in games() {
                    let name = label(r);
                    if let Some((_, n)) = counts.iter_mut().find(|(old, _)| *old == name) {
                        *n += 1;
                    } else {
                        counts.push((name, 1));
                    }
                }
                counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
                Some(match counts.first() {
                    None => "这个版本还没有可用的对局记录。".into(),
                    Some((name, n)) => {
                        format!("本版本记录的{}局里，{}有{}局。", games().count(), name, n)
                    }
                })
            }
            "我的短板是什么" | "我有什么短板" | "我该练什么" | "我最近该练什么" =>
            {
                let repeated = games().find_map(|g| {
                    self.repeat(&g.hero, g.lane, store.patch_version())
                        .and_then(|d| d.tip())
                        .map(|tip| (g, tip))
                });
                Some(if let Some((game, tip)) = repeated {
                    let name = store
                        .guides()
                        .hero(&game.hero)
                        .map_or("这个英雄", |h| h.zh.as_str());
                    format!(
                        "{}打{}，最近两局有相同练习方向。{tip}",
                        name,
                        game.lane.label()
                    )
                } else {
                    "同版本、同英雄和位置的记录还看不出反复出现的问题。".into()
                })
            }
            "我的训练有进步吗" | "我最近有进步吗" | "之前练习有进步吗" | "最近练习效果怎么样" =>
            {
                let Some(last) = games().find(|g| g.outcome.is_some()) else {
                    return Some("这个版本还没有已结束对局的完整练习对比。".into());
                };
                let label = last.outcome?.label();
                let samples = games()
                    .filter(|g| g.hero == last.hero && g.lane == last.lane)
                    .filter_map(|g| g.outcome)
                    .filter(|o| o.label() == label);
                let (n, better) =
                    samples.fold((0, 0), |(n, b), o| (n + 1, b + usize::from(o.improved())));
                let name = store
                    .guides()
                    .hero(&last.hero)
                    .map_or("这个英雄", |h| h.zh.as_str());
                Some(format!("{}打{}的{n}次{label}对比里，{better}次练习后一分钟更多。只看这两分钟，不能判断长期水平。",name,last.lane.label()))
            }
            _ => None,
        }
    }
}

pub(crate) fn practice_record_count(path: &std::path::Path) -> usize {
    Practice::open_checked(path).map_or(0, |p| p.records.len())
}
