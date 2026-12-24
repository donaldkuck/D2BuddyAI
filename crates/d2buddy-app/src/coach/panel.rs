//! Display-only pressure signal. Scoreboard changes alone say nothing about this hero.
use d2buddy_core::GameSnapshot;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct PanelFocus {
    peaks: VecDeque<(i64, i32)>,
    last: Option<(i64, Instant, Option<i32>, Option<i32>)>,
    trigger: Option<(i64, Instant)>,
}

impl PanelFocus {
    pub(super) fn observe(&mut self, s: &GameSnapshot, now: Instant) {
        let Some(t) = s.clock_time.filter(|t| {
            *t >= 0
                && s.alive == Some(true)
                && s.hero_name.is_some()
                && s.game_state.as_deref() == Some("DOTA_GAMERULES_STATE_GAME_IN_PROGRESS")
        }) else {
            *self = Self::default();
            return;
        };
        let mut engaged = false;
        if let Some((old, at, kills, assists)) = self.last {
            if t < old || t - old >= 8 || now.duration_since(at) >= Duration::from_secs(8) {
                *self = Self::default();
            } else if t - old <= 3 {
                engaged = kills.zip(s.kills).is_some_and(|(a, b)| b > a)
                    || assists.zip(s.assists).is_some_and(|(a, b)| b > a);
            }
        }
        self.last = Some((t, now, s.kills, s.assists));
        self.peaks.retain(|(clock, _)| t - clock <= 3);
        if let Some(hp) = s.status.health_pct {
            if self.peaks.iter().any(|(_, peak)| peak - hp >= 20) {
                engaged = true;
                // Consume the drop once. Stable low HP must not keep extending the timer.
                self.peaks.clear();
            }
            if let Some((_, peak)) = self.peaks.back_mut().filter(|(clock, _)| *clock == t) {
                *peak = (*peak).max(hp);
            } else {
                self.peaks.push_back((t, hp));
            }
        } else {
            self.peaks.clear();
        }
        if engaged {
            self.trigger = Some((t, now));
        }
    }

    pub(super) fn compact(&self, now: Instant) -> bool {
        self.trigger
            .zip(self.last)
            .is_some_and(|((start, at), (t, ..))| {
                t - start < 8 && now.duration_since(at) < Duration::from_secs(8)
            })
    }
}
