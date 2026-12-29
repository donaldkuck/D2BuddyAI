//! 本局补刀检查点、装备首次携带时间和首次确认的团队压力，换局清空。
#[cfg(any(feature = "voice-local", test))]
use super::conversation::Reference;
use super::lanes;
use super::strategy;
use d2buddy_core::GameSnapshot;
use d2buddy_meta::{Lane, MetaStore};
use std::{
    collections::{BTreeMap, VecDeque},
    time::Instant,
};

#[derive(Default)]
pub(super) struct Growth {
    hero: Option<String>,
    turbo: bool,
    pressure: Option<String>,
    pub(super) report: Option<String>,
    pub(super) recap: Option<Recap>,
    health: VecDeque<(i64, i32)>,
    death_review: Option<String>,
    ten_deaths: Option<i32>,
    checkpoints: [Option<(i32, Option<Lane>)>; 2],
    first: BTreeMap<String, i64>,
    received: Option<Instant>,
    last_hits: Option<i32>,
}

pub(super) struct Recap {
    pub summary: String,
    pub outlook: String,
    pub goal: String,
}

fn time(t: i64) -> String {
    format!("{}分{}秒", t / 60, t % 60)
}

#[derive(Default)]
pub(super) struct ReadyAtDeath {
    pub bkb: bool,
    pub charges: bool,
}

// 只描述最后一帧的观测值。冷却结束不能证明有机会使用，冷却中也不能推断使用时机。
fn defense_readings(s: &GameSnapshot, ready: &mut ReadyAtDeath) -> String {
    let mut readings = Vec::new();
    for (key, title) in [
        ("black_king_bar", "黑皇杖"),
        ("magic_wand", "魔杖"),
        ("magic_stick", "魔棒"),
    ] {
        let Some(slot) = s
            .status
            .active_slots
            .iter()
            .find(|slot| slot.name.as_deref() == Some(key))
        else {
            continue;
        };
        match slot.cooldown {
            Some(cd) if cd > 0 => readings.push(format!("{title}冷却还剩{cd}秒")),
            Some(0) if key == "black_king_bar" && slot.can_cast == Some(true) => {
                ready.bkb = true;
                readings.push(format!("{title}显示可用"));
            }
            Some(0) if key != "black_king_bar" => match slot.charges {
                Some(0) => readings.push(format!("{title}没有充能")),
                Some(n) if n > 0 && slot.can_cast == Some(true) => {
                    ready.charges = true;
                    readings.push(format!("{title}有{n}点充能，显示可用"));
                }
                _ => {}
            },
            _ => {}
        }
    }
    readings.join("，")
}

impl Growth {
    fn observe_health(
        &mut self,
        s: &GameSnapshot,
        previous: Option<&GameSnapshot>,
        t: i64,
        now: Instant,
    ) -> ReadyAtDeath {
        let mut ready = ReadyAtDeath::default();
        if self
            .received
            .is_none_or(|last| now.duration_since(last).as_secs() >= 3)
            || self.health.back().is_some_and(|&(at, _)| t - at > 2)
        {
            self.health.clear();
        }
        self.health.retain(|&(at, _)| t - at <= 3);
        if s.alive == Some(false) {
            // 只比较存活时的读数，阵亡帧的零血量不能说明掉血速度。
            if let (Some(&(start, before)), Some(&(end, after))) =
                (self.health.front(), self.health.back())
            {
                if start < end && before - after >= 20 {
                    let gear = previous
                        .filter(|p| {
                            p.alive == Some(true) && p.clock_time == Some(end) && t - end <= 1
                        })
                        .map(|p| defense_readings(p, &mut ready))
                        .filter(|line| !line.is_empty())
                        .map(|line| format!("{}时，{line}。", time(end)))
                        .unwrap_or_default();
                    self.death_review = Some(format!(
                        "{}观察到阵亡。{}至{}，血量从{before}%降到{after}%。{gear}这些读数无法确认死因，建议回看当时有没有撤退路线",
                        time(t), time(start), time(end)
                    ));
                }
            }
        }
        if let (Some(true), Some(hp @ 1..=100)) = (s.alive, s.status.health_pct) {
            if self.health.back().is_some_and(|&(at, _)| at == t) {
                self.health.pop_back();
            }
            self.health.push_back((t, hp));
        } else {
            self.health.clear();
        }
        ready
    }

    pub(super) fn observe(
        &mut self,
        s: &GameSnapshot,
        previous: Option<&GameSnapshot>,
        lane: Option<Lane>,
        now: Instant,
    ) -> ReadyAtDeath {
        let Some(t) = s.clock_time.filter(|&t| {
            t >= 0
                && s.hero_name.is_some()
                && s.game_state.as_deref() == Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
        }) else {
            self.received = None;
            return ReadyAtDeath::default();
        };
        self.hero.clone_from(&s.hero_name);
        self.turbo |= s.game_mode.as_deref() == Some("turbo");
        let ready = self.observe_health(s, previous, t, now);
        self.received = Some(now);
        if t == 600 {
            if let Some(n) = s.deaths.filter(|&n| n >= 0) {
                self.ten_deaths = Some(n);
            }
        }
        if let Some(hits) = s.last_hits.filter(|&h| h >= 0) {
            if self.last_hits.is_some_and(|last| hits < last) {
                self.checkpoints = [None; 2];
            }
            self.last_hits = Some(hits);
            // 只用整分钟该秒的最后一帧，不拿后来的累计补刀倒推。
            if let Some(i) = [300, 600].iter().position(|&at| at == t) {
                self.checkpoints[i] = Some((hits, lane));
            }
        }
        for name in &s.items {
            if !self.first.contains_key(name) {
                self.first.insert(name.clone(), t);
            }
        }
        ready
    }

    pub(super) fn catch_up(
        &self,
        s: &GameSnapshot,
        lane: Option<Lane>,
        store: &MetaStore,
    ) -> Option<String> {
        let (role, profile) = lanes::sample(s, lane, store)?;
        if role.support() || s.alive != Some(true) || s.status.health_pct? <= 25 {
            return None;
        }
        let (i, sample) = match s.clock_time? {
            300..=360 => (0, profile.lh5.as_ref()?),
            600..=660 => (1, profile.lh10.as_ref()?),
            _ => return None,
        };
        let (hits, observed) = self.checkpoints[i]?;
        if observed != lane || hits >= sample.lower || s.last_hits? >= sample.lower {
            return None;
        }
        Some(format!("{}分钟正补{hits}个，低于同位置职业样本的参考下限{}。先收附近安全线，队友要守塔且赶得上再集合。",5*(i+1),sample.lower))
    }

    #[cfg(any(feature = "voice-local", test))]
    pub(super) fn answer(
        &self,
        text: &str,
        s: &GameSnapshot,
        lane: Option<Lane>,
        store: &MetaStore,
        now: Instant,
        recent: Option<i32>,
    ) -> Option<String> {
        let has = |words: &str| words.split_whitespace().any(|w| text.contains(w));
        if has(
            "上局 上一局 对面 队友 一分钟 60秒 1分钟 反补 多少钱 该买 出什么 下一件 还是 跟团 参团",
        ) {
            return None;
        }
        let farm=has("发育算快 发育算慢 发育太慢 发育是不是太慢 发育快吗 发育快不快 发育慢吗 发育是不是慢 发育怎么样 发育如何 发育曲线 补刀曲线 补刀跟得上 补刀跟上 补刀算快 发育跟得上");
        let gear=has("装备是不是出得太慢 出得太慢 出装是不是太慢 出装是不是慢 出装速度 出得快吗 装备慢吗 装备出得慢 装备出得快 出装慢 出装快 装备节奏 出装节奏 装备进度 出慢了 出晚了 出得慢 出得晚 出得早 几分钟出的 什么时候出的");
        if !farm && !gear {
            return None;
        }
        if now.saturating_duration_since(self.received?).as_secs() >= 8 {
            return Some("数据已过期，等对局推送恢复后再看发育。".into());
        }
        let profile = lanes::sample(s, lane, store).map(|(_, p)| p);
        if gear {
            let requested = match Reference::parse(text, store) {
                Reference::Several => return Some("一次可以核对一件装备，你想先看哪件？".into()),
                Reference::One(item) => Some((item.key, item.title)),
                Reference::None => None,
            };
            let candidate = profile.and_then(|p| {
                p.items
                    .iter()
                    .filter_map(|i| {
                        let at = *self.first.get(&i.name)?;
                        Some((at, i))
                    })
                    .max_by_key(|x| x.0)
            });
            let (key, title) = if let Some(item) = requested {
                item
            } else if has("装备 出装") {
                let Some((_, i)) = candidate else {
                    return Some(
                        if lane.is_none() {
                            "先告诉我你打几号位，或者直接说装备名。"
                        } else {
                            "暂时没有能对照的装备记录。说出具体装备名，可以查本局首次携带时间。"
                        }
                        .into(),
                    );
                };
                let title = Reference::title_for(&i.name)
                    .or_else(|| store.item(&i.name).map(|x| x.display_name.as_str()))
                    .filter(|v| !v.is_empty())
                    .unwrap_or(&i.name);
                (i.name.as_str(), title)
            } else {
                return None;
            };
            let Some(&at) = self.first.get(key) else {
                return Some(format!("还没看到你携带{title}，无法判断购买时间。"));
            };
            let seen = format!("本局{}首次看到你携带{title}。", time(at));
            let Some(item) = profile.and_then(|p| p.items.iter().find(|i| i.name == key)) else {
                return Some(format!(
                    "{seen}没有可比的同位置记录，首次看到不代表购买时间。"
                ));
            };
            let median = i64::from(item.median_sec);
            let note = if at <= median {
                "你在参考时间内就已携带，首次看到不代表购买时间。"
            } else {
                "首次看到不代表购买时间，不能据此断定出得慢。"
            };
            return Some(format!(
                "{seen}同英雄同位置前十五分钟有购买记录的{}场，中位时间是{}。{note}",
                item.games,
                time(median)
            ));
        }
        let t = s.clock_time?;
        let (mut facts, comparable) = self.farm_facts(profile, lane);
        if facts.is_empty() {
            if let Some(n) = s.last_hits.filter(|&n| n >= 0) {
                facts.push(format!("{}正补{n}个", time(t)))
            }
            facts.push(
                if t < 300 {
                    "还没到五分钟，先不判断快慢"
                } else {
                    "没有记录到五或十分钟的正补，不能倒推当时的进度"
                }
                .into(),
            );
        }
        if let Some(n) = recent.filter(|_| t > 660 || self.checkpoints.iter().all(Option::is_none))
        {
            facts.push(format!("最近一分钟新增{n}个正补"));
        }
        if lane.is_some_and(Lane::support) {
            facts.push("辅助不按核心的补刀标准评估".into())
        } else if lane.is_none() {
            facts.push("你这局打几号位？".into())
        } else if s.game_mode.as_deref() == Some("turbo") {
            facts.push("极速模式不对照常规职业样本".into())
        } else if !comparable && self.checkpoints.iter().any(Option::is_some) {
            facts.push("没有匹配的同位置样本，暂时不能判断快慢".into())
        }
        Some(facts.join("。"))
    }
}

impl Growth {
    pub(super) fn track_pressure(&mut self, s: &GameSnapshot, state: &strategy::Strategy) {
        if self.pressure.is_some() || self.received.is_none() {
            return;
        }
        let Some(t) = s.clock_time else { return };
        if state.towers.recent_towers(t) >= 2 {
            self.pressure = Some(format!("到{}，近三分钟内己方至少掉了两座塔。", time(t)));
        } else if let Some((before, after)) = state
            .scores
            .previous_margin(s)
            .zip(strategy::outlook::margin(s))
        {
            let swing = before.saturating_sub(after);
            if swing >= 3 {
                self.pressure = Some(format!(
                    "到{}，近三分钟己方比对面少拿了{swing}个人头。",
                    time(t)
                ));
            }
        }
    }

    fn farm_facts(
        &self,
        profile: Option<&d2buddy_meta::LaneProfile>,
        lane: Option<Lane>,
    ) -> (Vec<String>, bool) {
        let mut facts = Vec::new();
        let mut gaps = [None; 2];
        for (i, point) in self.checkpoints.iter().enumerate() {
            let Some((hits, role)) = *point else { continue };
            let minute = 5 * (i + 1);
            let sample = profile
                .filter(|_| role == lane && lane.is_some_and(|l| !l.support()))
                .and_then(|p| {
                    if i == 0 {
                        p.lh5.as_ref()
                    } else {
                        p.lh10.as_ref()
                    }
                });
            let mut line = format!("{minute}分钟正补{hits}个");
            if let Some(sample) = sample {
                gaps[i] = Some(i64::from(hits) - i64::from(sample.median));
                line.push_str(&format!("，同位置职业中位数{}个", sample.median));
            }
            facts.push(line);
        }
        if let [Some(first), Some(second)] = gaps {
            if first < 0 && second >= 0 {
                facts.push("十分钟时已经追上参考中位数".into());
            } else if first < 0 && second < 0 && second > first {
                facts.push(format!("和参考中位数的差距缩小了{}个", second - first));
            } else if first < 0 && second < first {
                facts.push(format!("和参考中位数的差距扩大了{}个", first - second));
            } else if second < 0 && second < first {
                facts.push(format!("十分钟时比参考中位数少{}个", -second));
            }
        }
        (facts, gaps != [None; 2])
    }

    pub(super) fn finish(
        &mut self,
        store: &MetaStore,
        lane: Option<Lane>,
        tip: Option<&str>,
        exercise: Option<&str>,
        goal: Option<&str>,
        pattern: Option<&str>,
    ) {
        if self.report.is_some() {
            return;
        }
        let Some(hero) = self.hero.as_deref() else {
            return;
        };
        let profile = lane
            .filter(|_| !self.turbo)
            .and_then(|l| store.lane_profile(hero, l));
        let (mut facts, _) = self.farm_facts(profile, lane);
        if let Some(n) = self.ten_deaths {
            facts.push(format!("前10分钟阵亡{n}次"));
        }
        if let Some(review) = &self.death_review {
            facts.push(review.clone());
        }
        if let Some(pattern) = pattern {
            facts.push(pattern.to_owned());
        }
        // The panel has three lines. Leave benchmarks and gear details in the full report.
        let mut summary = Vec::new();
        for (i, point) in self.checkpoints.iter().enumerate() {
            if let Some((hits, _)) = point {
                summary.push(format!("{}分钟正补{hits}个", 5 * (i + 1)));
            }
        }
        if let Some(n) = self.ten_deaths {
            summary.push(format!("前10分钟阵亡{n}次"));
        }
        if let Some((at, item)) = profile.and_then(|p| {
            p.items
                .iter()
                .filter_map(|i| Some((*self.first.get(&i.name)?, i)))
                .max_by_key(|x| x.0)
        }) {
            let name = include_str!("../../../../data/item_names.tsv")
                .lines()
                .filter_map(|l| l.split_once('\t'))
                .find(|(key, _)| *key == item.name)
                .and_then(|(_, rest)| rest.split('\t').next());
            if let Some(name) = name {
                facts.push(format!(
                    "{}首次看到你携带{name}，职业样本购买中位时间为{}，无法确认你的购买时间",
                    time(at),
                    time(i64::from(item.median_sec))
                ));
            }
        }
        if facts.is_empty() && self.pressure.is_none() && exercise.is_none() && tip.is_none() {
            return;
        }
        let mut line = if facts.is_empty() {
            String::new()
        } else {
            format!("{}。", facts.join("；"))
        };
        if let Some(event) = &self.pressure {
            line.push_str(event)
        }
        if let Some(result) = exercise {
            line.push_str(result);
        }
        let drill = tip.unwrap_or(if self.pressure.is_some() {
            "每次转场前，先确认谁接最危险的兵线。"
        } else if lane.is_some_and(Lane::support) {
            "每次离线前，先确认搭档能否单独站线。"
        } else {
            "转场前先确认这波兵由谁来收。"
        });
        let target = goal.map_or_else(|| drill.to_owned(), |g| format!("{g}。{drill}"));
        self.recap = Some(Recap {
            summary: if summary.is_empty() {
                "在 D2Buddy 主窗口点「赛后复盘」".into()
            } else {
                summary.join("，")
            },
            outlook: self
                .pressure
                .clone()
                .unwrap_or_else(|| "未记录到连续掉塔或人头差扩大节点".into()),
            goal: goal.unwrap_or(drill).into(),
        });
        self.report = Some(format!("{line}下局练一件事，{target}"));
    }
}
