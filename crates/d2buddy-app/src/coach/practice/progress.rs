//! 只保存已结束对局的结构化读数。旧档案的缺失项不参与均值。
use super::GameSnapshot;
#[cfg(any(feature = "voice-local", test))]
use super::{Lane, MetaStore, Practice, Record};
#[cfg(any(feature = "voice-local", test))]
use crate::coach::conversation::Reference;
use std::collections::BTreeMap;

#[derive(Default, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Stats {
    pub(super) five: Option<i32>,
    pub(super) ten: Option<i32>,
    pub(super) deaths: Option<i32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) bkb_ready_at_death: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) wand_ready_at_death: bool,
    #[serde(skip)]
    previous: Option<i64>,
    #[serde(skip)]
    interrupted: bool,
    pub(super) items: BTreeMap<String, i64>,
}

impl Stats {
    pub(super) fn valid(&self) -> bool {
        [self.five, self.ten, self.deaths]
            .into_iter()
            .flatten()
            .all(|n| n >= 0)
            && self.items.iter().all(|(name, t)| {
                (0..=900).contains(t)
                    && !name.is_empty()
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
    }

    pub(super) fn has_data(&self) -> bool {
        self.deaths.is_some()
            || self.five.is_some()
            || self.ten.is_some()
            || self.bkb_ready_at_death
            || self.wand_ready_at_death
    }

    pub(super) fn observe(&mut self, s: &GameSnapshot, t: i64) {
        if t < 0 {
            return;
        }
        let hits = s.last_hits.filter(|&n| n >= 0);
        if t == 300 && hits.is_some() {
            self.five = hits;
        }
        if t == 600 {
            if hits.is_some() {
                self.ten = hits;
            }
            if let Some(n) = s.deaths.filter(|&n| n >= 0) {
                self.deaths = Some(n);
            }
        }
        // 只记从开局附近持续看到的前十五分钟装备，断流后不补首次时间。
        self.interrupted |= self
            .previous
            .map_or(t > 30, |old| !(0..=8).contains(&(t - old)));
        self.previous = Some(t);
        if !self.interrupted && t <= 900 {
            for item in &s.items {
                if !self.items.contains_key(item) {
                    self.items.insert(item.clone(), t);
                }
            }
        }
    }
}

#[cfg(any(feature = "voice-local", test))]
fn compare(
    games: &[&Stats],
    label: &str,
    unit: &str,
    read: impl Fn(&Stats) -> Option<i64>,
) -> Option<String> {
    let latest = read(games.first()?)?;
    let prior: Vec<_> = games
        .iter()
        .skip(1)
        .filter_map(|g| read(g))
        .take(5)
        .collect();
    if prior.is_empty() {
        return None;
    }
    let mean = prior.iter().sum::<i64>() as f64 / prior.len() as f64;
    Some(format!(
        "{label}最近一局{latest}{unit}，此前{}局平均{mean:.1}{unit}。",
        prior.len()
    ))
}

#[cfg(any(feature = "voice-local", test))]
impl Practice {
    fn death_answer(
        &self,
        store: &MetaStore,
        hero: Option<&str>,
        lane: Option<Lane>,
    ) -> String {
        let Some(last) = self.records.iter().rev().find(|r| {
            r.patch == store.patch_version()
                && store.hero(&r.hero).is_some()
                && hero.is_none_or(|h| r.hero == h)
                && lane.is_none_or(|l| r.lane == l)
        }) else {
            return "当前版本还没有匹配的已结束对局，无法分析阵亡情况。".into();
        };
        let games: Vec<_> = self
            .records
            .iter()
            .rev()
            .filter(|r| {
                r.patch == last.patch
                    && r.hero == last.hero
                    && r.lane == last.lane
            })
            .filter_map(|r| r.stats.as_ref())
            .take(5)
            .collect();
        if games.is_empty() {
            return "最近匹配的对局缺少阵亡和保命装备记录，无法分析阵亡情况。".into();
        }
        let name = store
            .guides()
            .hero(&last.hero)
            .map_or("这个英雄", |h| h.zh.as_str());
        let early = games
            .iter()
            .filter(|g| g.deaths.is_some_and(|d| d >= 2))
            .count();
        let bkb = games.iter().filter(|g| g.bkb_ready_at_death).count();
        let wand = games.iter().filter(|g| g.wand_ready_at_death).count();
        let mut line = format!(
            "最近同版本{name}打{}的{}局里，有{early}局在十分钟时已至少阵亡两次",
            last.lane.label(),
            games.len()
        );
        if bkb > 0 || wand > 0 {
            line.push_str(&format!(
                "；阵亡前黑皇杖显示可用{bkb}局，魔棒或魔杖显示可用{wand}局"
            ));
        }
        line.push_str("。这些读数不能确认死因或漏用。");
        if let Some(tip) = self
            .repeat(&last.hero, last.lane, &last.patch)
            .and_then(|d| d.tip())
            .or_else(|| self.adaptive_tip(&last.hero, last.lane, &last.patch))
        {
            line.push_str("下一局先练：");
            line.push_str(tip);
        }
        line
    }

    pub(super) fn progress(
        &self,
        text: &str,
        store: &MetaStore,
        hero: Option<&str>,
        lane: Option<Lane>,
    ) -> Option<String> {
        let why_deaths = [
            "为什么总死",
            "为什么老死",
            "为什么总是死",
            "为什么老是死",
            "怎么总死",
            "怎么老死",
            "总是阵亡",
            "经常阵亡",
            "为什么一直死",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
            || (["为什么", "为啥", "怎么"]
                .iter()
                .any(|word| text.contains(word))
                && [
                    "总死",
                    "老死",
                    "老是死",
                    "总是死",
                    "一直死",
                    "经常死",
                    "总是阵亡",
                    "经常阵亡",
                ]
                .iter()
                .any(|word| text.contains(word)));
        if why_deaths {
            return Some(self.death_answer(store, hero, lane));
        }
        let gear = ["最近几局装备节奏", "最近几局出装快了吗", "装备成型变快了吗"].contains(&text);
        let deaths = ["最近几局死亡次数", "最近几局死得少了吗", "我最近死得少了吗"].contains(&text);
        let plan = ["下局练什么", "下一局练什么", "下局练什么好"].contains(&text);
        let hits = [
            "最近几局补刀怎么样",
            "我的补刀有进步吗",
            "最近几局补刀有进步吗",
        ]
        .contains(&text);
        if !gear
            && !deaths
            && !plan
            && !hits
            && ![
                "跨局分析",
                "最近几局表现怎么样",
                "最近几局有进步吗",
                "我最近有什么进步",
                "最近有什么进步",
                "我最近进步了吗",
                "最近进步了吗",
            ]
            .contains(&text)
        {
            return None;
        }
        let relevant = |r: &&Record| {
            r.patch == store.patch_version()
                && store.hero(&r.hero).is_some()
                && hero.is_none_or(|h| r.hero == h)
                && lane.is_none_or(|l| r.lane == l)
        };
        let Some(last) = self.records.iter().rev().find(relevant) else {
            return Some("当前版本还没有匹配的已结束对局。".into());
        };
        let name = store
            .guides()
            .hero(&last.hero)
            .map(|h| h.zh.as_str())
            .unwrap_or_else(|| store.hero(&last.hero).unwrap().display_name.as_str());
        let who = format!("{name}打{}，", last.lane.label());
        let games: Vec<_> = self
            .records
            .iter()
            .rev()
            .filter(relevant)
            .filter(|r| r.hero == last.hero && r.lane == last.lane)
            .filter_map(|r| r.stats.as_ref())
            .collect();
        if plan {
            if self
                .adaptive_tip(&last.hero, last.lane, &last.patch)
                .is_some()
            {
                return Some(who + &self.training_line(&last.hero, last.lane, &last.patch));
            }
            let repeated = self
                .repeat(&last.hero, last.lane, &last.patch)
                .and_then(|d| d.tip());
            let tip = if games.len() >= 2
                && games[..2].iter().all(|g| g.deaths.is_some_and(|d| d >= 2))
            {
                "最近两局十分钟时都至少阵亡两次。下局越过兵线前，先确认退路和队友位置。"
            } else if let Some(tip) = repeated {
                tip
            } else if last.lane.support() {
                "下局每次游走前先确认搭档能否单独站线。"
            } else {
                "下局先练安全接线，五分钟时记一次正补。"
            };
            return Some(who + tip);
        }
        let missing = "还没有两局可比读数，缺失的数据不按零计算。";
        if games.len() < 2 {
            return Some(who + missing);
        }
        if gear {
            let Some(profile) = store.lane_profile(&last.hero, last.lane) else {
                return Some(who + "没有匹配的职业装备样本，暂不比较。");
            };
            let result = profile
                .items
                .iter()
                .filter_map(|item| {
                    let title = Reference::title_for(&item.name)?;
                    let at = *games[0].items.get(&item.name)?;
                    let line = compare(
                        &games,
                        &format!("{title}首次携带时间，"),
                        "秒",
                        |g| g.items.get(&item.name).copied(),
                    )?;
                    Some((at, line))
                })
                .max_by_key(|x| x.0);
            return Some(match result {
                Some((_, line)) => who + &line + "只比较首次看到的时间，不能推断购买时刻。",
                None => who + "没有连续观测到的同件装备可供比较。",
            });
        }
        let mut lines = Vec::new();
        if !deaths && !last.lane.support() {
            lines.extend(compare(&games, "五分钟正补，", "个", |g| {
                g.five.map(i64::from)
            }));
            lines.extend(compare(&games, "十分钟正补，", "个", |g| {
                g.ten.map(i64::from)
            }));
        }
        if hits && last.lane.support() {
            return Some(who + "辅助不按核心的正补标准评价，建议看前十分钟阵亡次数。");
        }
        if !hits {
            lines.extend(compare(&games, "十分钟累计阵亡，", "次", |g| {
                g.deaths.map(i64::from)
            }));
        }
        Some(if lines.is_empty() {
            who + missing
        } else {
            who + &lines.concat()
        })
    }
}
