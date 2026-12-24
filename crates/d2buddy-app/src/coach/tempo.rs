//! 只在内存保留最近一分钟的局内读数。所有教学比较都用比赛时钟。
use d2buddy_core::GameSnapshot;
use d2buddy_meta::Lane;
use std::collections::VecDeque;

const PLAYING: &str = "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS";
const WINDOW: i64 = 60;
const MAX_GAP: i64 = 8;
pub(super) const FALLING_HP_LIMIT: i32 = 40;

#[derive(Debug, Clone, Copy)]
struct Sample {
    clock: i64,
    hp: Option<i32>,
    hits: Option<i32>,
    denies: Option<i32>,
    kills: Option<i32>,
    assists: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Metric {
    LastHit,
    Deny,
}

/// 一局只保留最后一次完整练习的对比方向，不存逐秒读数。
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Outcome {
    metric: Metric,
    change: Change,
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
enum Change {
    More,
    Same,
    Less,
}

#[cfg(any(feature = "voice-local", test))]
impl Outcome {
    pub fn label(self) -> &'static str {
        self.metric.label()
    }
    pub fn improved(self) -> bool {
        matches!(self.change, Change::More)
    }
}

impl Metric {
    fn value(self, sample: Sample) -> Option<i32> {
        match self {
            Self::LastHit => sample.hits,
            Self::Deny => sample.denies,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::LastHit => "正补",
            Self::Deny => "反补",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Exercise {
    metric: Metric,
    before: i32,
}

impl Exercise {
    fn instruction(self) -> String {
        match self.metric {
            Metric::LastHit => format!(
                "刚才一分钟正补{}个，接下来站安全侧，等小兵残血再补最后一下。",
                self.before
            ),
            Metric::Deny => "刚才一分钟没有反补，接下来先保正补，有余力再反补一个。".into(),
        }
    }

    fn feedback(self, after: i32) -> String {
        let delta = after - self.before;
        let result = if delta > 0 {
            format!("比练习前一分钟多了{delta}个")
        } else if delta == 0 {
            "和练习前一分钟一样".into()
        } else {
            format!("比练习前一分钟少了{}个", -delta)
        };
        let action = match (self.metric, delta > 0) {
            (_, true) => "继续稳住",
            (Metric::LastHit, false) => "受压先保经验",
            (Metric::Deny, false) => "不用为了反补冒险",
        };
        format!(
            "练习这一分钟{}{}个，{result}，{action}。",
            self.metric.label(),
            after
        )
    }
}

#[derive(Debug)]
pub(super) enum Guidance {
    Start(Exercise),
    Feedback(String),
}

impl Guidance {
    pub fn line(&self) -> String {
        match self {
            Self::Start(exercise) => exercise.instruction(),
            Self::Feedback(line) => line.clone(),
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Tempo {
    samples: VecDeque<Sample>,
    lane: Option<Lane>,
    last_warning: Option<i64>,
    quiet_until: i64,
    next_drill: i64,
    drills: u8,
    tracking: Option<(Exercise, Sample)>,
    feedback: Option<(i64, String)>,
    review: Option<String>,
    outcome: Option<Outcome>,
}

fn increased(old: Option<i32>, new: Option<i32>) -> bool {
    matches!((old, new), (Some(a), Some(b)) if b > a)
}

impl Tempo {
    fn break_series(&mut self) {
        self.samples.clear();
        self.tracking = None;
        self.feedback = None;
    }

    pub fn change_role(&mut self, lane: Option<Lane>) {
        if self.lane != lane {
            self.lane = lane;
            // 分工只影响补刀统计。保留刚才的血量和参战记录，以免漏掉口述期间的风险。
            for sample in &mut self.samples {
                sample.hits = None;
                sample.denies = None;
            }
            self.tracking = None;
            self.feedback = None;
            self.review = None;
            self.outcome = None;
        }
    }

    /// 每局内秒至多存一条。返回值只说明出现快速掉血，不据此判断战斗胜负。
    pub fn observe(&mut self, s: &GameSnapshot, lane: Option<Lane>, died: bool) -> bool {
        self.change_role(lane);
        let Some(clock) = s.clock_time.filter(|t| {
            *t >= 0
                && s.game_state.as_deref() == Some(PLAYING)
                && s.alive == Some(true)
                && s.hero_name.is_some()
                && !died
        }) else {
            self.break_series();
            return false;
        };
        let current = Sample {
            clock,
            hp: s.status.health_pct,
            hits: s.last_hits,
            denies: s.denies,
            kills: s.kills,
            assists: s.assists,
        };
        if let Some(last) = self.samples.back().copied() {
            if clock < last.clock {
                *self = Self {
                    lane,
                    ..Default::default()
                };
            } else if clock - last.clock > MAX_GAP
                || increased(current.hits, last.hits)
                || increased(current.denies, last.denies)
            {
                self.break_series();
            } else if increased(last.kills, current.kills)
                || increased(last.assists, current.assists)
            {
                self.quiet_until = clock.saturating_add(10);
                self.tracking = None;
                self.feedback = None;
            }
        }
        let losing = matches!((self.samples.back().and_then(|p| p.hp), current.hp),
            (Some(previous), Some(hp)) if hp < previous);
        let recent = self
            .samples
            .iter()
            .rev()
            .take_while(|p| clock - p.clock <= 5)
            .filter(|p| p.clock < clock);
        let last = recent
            .clone()
            .find(|p| p.clock == clock - 1)
            .and_then(|p| p.hp);
        let peak = recent.filter_map(|p| p.hp).max();
        let falling = peak.zip(current.hp).map_or(0, |(a, b)| a - b);
        // 持续失血可以提前标记风险。要求上一秒已比峰值低至少 10 点，且这一秒又掉了至少 3 点。
        // 单次伤害、缺中间读数或正在回血时仍走原来的低血量条件。
        let sustained = matches!((peak, last, current.hp),
            (Some(high), Some(prev), Some(hp @ 26..=FALLING_HP_LIMIT))
                if falling >= 25 && high - prev >= 10 && prev - hp >= 3
        );
        let critical = falling >= 20 && current.hp.is_some_and(|hp| (1..=25).contains(&hp));
        let urgent =
            losing && (critical || sustained) && self.last_warning.is_none_or(|t| clock - t >= 45);
        if urgent {
            self.last_warning = Some(clock);
        }
        let sudden = self
            .samples
            .back()
            .and_then(|p| p.hp)
            .zip(current.hp)
            .is_some_and(|(prev, hp)| prev - hp >= 10);
        if falling >= 10 || sudden || current.hp.is_none_or(|hp| hp <= 25) {
            self.quiet_until = self.quiet_until.max(clock.saturating_add(8));
        }
        if sustained
            || current.hp.is_some_and(|hp| hp <= 25)
            || s.game_mode.as_deref() == Some("turbo")
        {
            self.tracking = None;
            self.feedback = None;
        }
        if self.samples.back().is_some_and(|p| p.clock == clock) {
            self.samples.pop_back();
        }
        while self
            .samples
            .front()
            .is_some_and(|p| clock - p.clock > WINDOW)
        {
            self.samples.pop_front();
        }
        self.samples.push_back(current);
        self.evaluate(current);
        urgent
    }

    #[cfg(any(feature = "voice-local", test))]
    pub fn recent_health(&self) -> Option<[i32; 3]> {
        // 必须是三个相邻比赛秒，每秒只保留最后一帧。
        let mut samples = self.samples.iter().rev();
        let (now, prev, first) = (samples.next()?, samples.next()?, samples.next()?);
        (now.clock - first.clock == 2).then_some([first.hp?, prev.hp?, now.hp?])
    }

    fn minute(&self) -> Option<(Sample, Sample)> {
        let a = *self.samples.front()?;
        let b = *self.samples.back()?;
        (b.clock - a.clock == WINDOW).then_some((a, b))
    }

    pub fn safe_to_plan(&self, s: &GameSnapshot) -> bool {
        s.alive == Some(true)
            && s.status.health_pct.is_some_and(|hp| hp > 25)
            && s.clock_time.is_some_and(|t| t >= self.quiet_until)
            && s.game_state.as_deref() == Some(PLAYING)
    }

    pub fn safe_to_teach(&self, s: &GameSnapshot) -> bool {
        self.safe_to_plan(s) && s.game_mode.as_deref() != Some("turbo")
    }

    pub fn defer(&mut self, clock: i64) {
        self.next_drill = clock.saturating_add(150);
    }

    // 调用方先检查常规事件和全局间隔。每次只教一件事，不把辅助按核心考核。
    pub fn propose(&self, s: &GameSnapshot) -> Option<Guidance> {
        if !self.safe_to_teach(s) || self.lane?.support() {
            return None;
        }
        let clock = s.clock_time?;
        if let Some((end, line)) = &self.feedback {
            if (0..=12).contains(&(clock - end)) {
                return Some(Guidance::Feedback(line.clone()));
            }
        }
        // 预留普通提醒的 25 秒间隔，尽量不挡住五分钟经济检查和智慧之龛提醒。
        if self.drills >= 2
            || self.tracking.is_some()
            || clock < self.next_drill
            || !(180..=530).contains(&clock)
            || (275..=315).contains(&clock)
            || (375..=420).contains(&clock)
        {
            return None;
        }
        let (a, b) = self.minute()?;
        let hits = b.hits?.checked_sub(a.hits?)?;
        let exercise = if (0..=2).contains(&hits) {
            Exercise {
                metric: Metric::LastHit,
                before: hits,
            }
        } else if hits >= 3 && b.denies.is_some() && b.denies == a.denies {
            Exercise {
                metric: Metric::Deny,
                before: 0,
            }
        } else {
            return None;
        };
        Some(Guidance::Start(exercise))
    }

    pub fn issued(&mut self, guidance: &Guidance, clock: i64) {
        match guidance {
            Guidance::Feedback(_) => self.feedback = None,
            Guidance::Start(_) => self.defer(clock),
        }
    }

    // 只有完整打印或播完的练习才开始计时，排队、合成或插话取消均不算送达。
    pub fn delivered(&mut self, exercise: Exercise) {
        if let Some(start) = self.samples.back().copied() {
            if exercise.metric.value(start).is_some() {
                self.tracking = Some((exercise, start));
                self.drills += 1;
            }
        }
    }

    fn evaluate(&mut self, current: Sample) {
        let Some((exercise, start)) = self.tracking else {
            return;
        };
        let elapsed = current.clock - start.clock;
        if elapsed < WINDOW {
            return;
        }
        if elapsed > WINDOW {
            self.tracking = None;
            return;
        }
        let Some((end, begin)) = exercise
            .metric
            .value(current)
            .zip(exercise.metric.value(start))
        else {
            return;
        };
        self.tracking = None;
        if end < begin {
            return;
        }
        let after = end - begin;
        self.outcome = Some(Outcome {
            metric: exercise.metric,
            change: match after.cmp(&exercise.before) {
                std::cmp::Ordering::Greater => Change::More,
                std::cmp::Ordering::Equal => Change::Same,
                std::cmp::Ordering::Less => Change::Less,
            },
        });
        self.review = Some(format!(
            "{}:{:02}练习{}，提示前一分钟{}个，提示后一分钟{}个。",
            start.clock / 60,
            start.clock % 60,
            exercise.metric.label(),
            exercise.before,
            after
        ));
        self.feedback = Some((current.clock, exercise.feedback(after)));
    }

    pub fn review(&self) -> Option<&str> {
        self.review.as_deref()
    }

    pub fn outcome(&self) -> Option<Outcome> {
        self.outcome
    }

    #[cfg(any(feature = "voice-local", test))]
    pub fn minute_hits(&self) -> Option<i32> {
        let (a, b) = self.minute()?;
        b.hits?.checked_sub(a.hits?).filter(|&n| n >= 0)
    }

    #[cfg(any(feature = "voice-local", test))]
    pub fn report(&self, text: &str) -> Option<String> {
        let asks = |terms: &str| terms.split_whitespace().any(|term| text.contains(term));
        if asks("截图 看画面 对面 敌人 队友") {
            return None;
        }
        if asks("练得怎么样 练的怎么样 练习效果 刚才练得 练得如何 练习得怎么样")
        {
            return Some(if self.tracking.is_some() {
                "这次练习还没满一分钟。".into()
            } else if let Some(facts) = &self.review {
                facts.clone()
            } else {
                "这局还没有完整的练习对比。".into()
            });
        }
        if !asks("最近一分钟 过去一分钟 上一分钟 刚才一分钟 最近60秒 过去60秒 最近1分钟 过去1分钟")
            || !asks("补刀 正补 反补 发育")
        {
            return None;
        }
        let Some((a, b)) = self.minute() else {
            return Some("还没有完整的一分钟读数。".into());
        };
        let describe = |metric: Metric| {
            let label = metric.label();
            match (metric.value(a), metric.value(b)) {
                (Some(begin), Some(end)) if end >= begin => format!("{label}{}个", end - begin),
                _ => format!("{label}读数不全"),
            }
        };
        let counts = if asks("反补") && !asks("补刀 正补 发育") {
            describe(Metric::Deny)
        } else {
            format!("{}，{}", describe(Metric::LastHit), describe(Metric::Deny))
        };
        Some(format!("最近一分钟{counts}。"))
    }
}
