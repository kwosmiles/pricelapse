//! 回放时钟：决定"现在回放到哪个 tick 了"。

use std::ops::Range;

use pricelapse_core::{MS_PER_MINUTE, Tick, TimeMs};

/// 回放的粒度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepUnit {
    /// 逐 tick：每个报价都单独显示出来。
    Tick,
    /// 逐分钟：一分钟走完才一起显示，图上看到的是一根根完整的 1 分钟线。
    Minute,
}

/// 两次报价之间隔了这么久，就认为是休市（午休、周末），回放时直接跳过去。
const SKIP_GAP_MS: TimeMs = 5 * MS_PER_MINUTE;

/// 一次推进最多处理多少个 tick，防止速度开得极大时卡住界面。
const MAX_TICKS_PER_ADVANCE: usize = 250_000;

#[derive(Clone, Debug)]
pub struct ReplayClock {
    /// 下一个还没显示的 tick 的下标。已经显示的是 `[0, revealed)`。
    revealed: usize,
    /// 回放里的"现在"。
    sim_time_ms: f64,
    pub speed: f64,
    pub playing: bool,
    pub unit: StepUnit,
}

impl Default for ReplayClock {
    fn default() -> Self {
        Self {
            revealed: 0,
            sim_time_ms: 0.0,
            speed: 60.0,
            playing: false,
            unit: StepUnit::Tick,
        }
    }
}

impl ReplayClock {
    pub fn revealed(&self) -> usize {
        self.revealed
    }

    pub fn sim_time_ms(&self) -> TimeMs {
        self.sim_time_ms as TimeMs
    }

    pub fn is_finished(&self, ticks: &[Tick]) -> bool {
        self.revealed >= ticks.len()
    }

    /// 直接跳到"已显示 `revealed` 个 tick"的位置。
    pub fn jump_to(&mut self, ticks: &[Tick], revealed: usize) {
        self.revealed = revealed.min(ticks.len());
        self.sim_time_ms = match self.revealed {
            0 => ticks.first().map_or(0.0, |tick| tick.time_ms as f64),
            count => ticks[count - 1].time_ms as f64,
        };
    }

    /// 按当前粒度，`sim_time_ms` 时刻之前哪些 tick 应该已经显示。
    fn visible_until(&self) -> f64 {
        match self.unit {
            StepUnit::Tick => self.sim_time_ms,
            // 逐分钟：只显示已经走完的分钟。减一毫秒是因为下面用"小于等于"比较。
            StepUnit::Minute => {
                (self.sim_time_ms / MS_PER_MINUTE as f64).floor() * MS_PER_MINUTE as f64 - 1.0
            }
        }
    }

    /// 真实时间过去了 `real_elapsed_ms` 毫秒，回放相应前进。返回这次新显示的 tick 范围。
    pub fn advance(&mut self, ticks: &[Tick], real_elapsed_ms: f64) -> Range<usize> {
        let start = self.revealed;
        if !self.playing || self.is_finished(ticks) {
            if self.is_finished(ticks) {
                self.playing = false;
            }
            return start..start;
        }
        self.sim_time_ms += real_elapsed_ms.max(0.0) * self.speed.max(0.0);

        loop {
            let limit = self.visible_until();
            while self.revealed < ticks.len()
                && (ticks[self.revealed].time_ms as f64) <= limit
                && self.revealed - start < MAX_TICKS_PER_ADVANCE
            {
                self.revealed += 1;
            }
            let Some(next) = ticks.get(self.revealed) else {
                self.playing = false;
                break;
            };
            // 这次什么都没显示出来，而且下一个报价还很远：休市，直接跳过去。
            let gap = next.time_ms as f64 - self.sim_time_ms;
            if self.revealed == start && gap > SKIP_GAP_MS as f64 {
                self.sim_time_ms = match self.unit {
                    StepUnit::Tick => next.time_ms as f64,
                    StepUnit::Minute => {
                        ((next.time_ms.div_euclid(MS_PER_MINUTE) + 1) * MS_PER_MINUTE) as f64
                    }
                };
                continue;
            }
            break;
        }
        start..self.revealed
    }

    /// 手动走一步：逐 tick 时走一个报价，逐分钟时走完下一分钟。
    pub fn step(&mut self, ticks: &[Tick]) -> Range<usize> {
        let start = self.revealed;
        let Some(first) = ticks.get(start) else {
            return start..start;
        };
        match self.unit {
            StepUnit::Tick => {
                self.revealed += 1;
                self.sim_time_ms = first.time_ms as f64;
            }
            StepUnit::Minute => {
                let minute = first.time_ms.div_euclid(MS_PER_MINUTE);
                while ticks
                    .get(self.revealed)
                    .is_some_and(|tick| tick.time_ms.div_euclid(MS_PER_MINUTE) == minute)
                {
                    self.revealed += 1;
                }
                self.sim_time_ms = ((minute + 1) * MS_PER_MINUTE) as f64;
            }
        }
        start..self.revealed
    }

    /// 后退一步应该回到哪个位置：逐 tick 时退一个报价，逐分钟时退到上一分钟的结尾。
    pub fn step_back_target(&self, ticks: &[Tick]) -> usize {
        if self.revealed == 0 {
            return 0;
        }
        match self.unit {
            StepUnit::Tick => self.revealed - 1,
            StepUnit::Minute => {
                let minute = ticks[self.revealed - 1].time_ms.div_euclid(MS_PER_MINUTE);
                ticks[..self.revealed]
                    .partition_point(|tick| tick.time_ms.div_euclid(MS_PER_MINUTE) < minute)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticks_at(times: &[TimeMs]) -> Vec<Tick> {
        times
            .iter()
            .map(|&time| Tick::new(time, 100.0, 100.2))
            .collect()
    }

    fn playing_clock(ticks: &[Tick], speed: f64, unit: StepUnit) -> ReplayClock {
        let mut clock = ReplayClock {
            speed,
            unit,
            playing: true,
            ..ReplayClock::default()
        };
        clock.jump_to(ticks, 0);
        clock
    }

    #[test]
    fn paused_clock_does_not_move() {
        let ticks = ticks_at(&[0, 100, 200]);
        let mut clock = ReplayClock::default();
        clock.jump_to(&ticks, 0);
        assert_eq!(clock.advance(&ticks, 1000.0), 0..0);
    }

    #[test]
    fn speed_scales_how_many_ticks_are_revealed() {
        let ticks = ticks_at(&[0, 100, 200, 300, 400, 500]);
        let mut clock = playing_clock(&ticks, 1.0, StepUnit::Tick);
        // 起点在第一个 tick 的时间：过 0 毫秒就能看到它
        assert_eq!(clock.advance(&ticks, 0.0), 0..1);
        assert_eq!(clock.advance(&ticks, 250.0), 1..3);

        let mut fast = playing_clock(&ticks, 10.0, StepUnit::Tick);
        assert_eq!(fast.advance(&ticks, 30.0), 0..4);
    }

    #[test]
    fn playback_stops_at_the_end_of_the_data() {
        let ticks = ticks_at(&[0, 100]);
        let mut clock = playing_clock(&ticks, 1.0, StepUnit::Tick);
        assert_eq!(clock.advance(&ticks, 10_000.0), 0..2);
        assert!(!clock.playing);
        assert!(clock.is_finished(&ticks));
        assert_eq!(clock.advance(&ticks, 10_000.0), 2..2);
    }

    #[test]
    fn long_gaps_are_skipped_instead_of_waited_out() {
        // 第二个 tick 在两天之后（周末）
        let ticks = ticks_at(&[0, 172_800_000, 172_800_100]);
        let mut clock = playing_clock(&ticks, 1.0, StepUnit::Tick);
        assert_eq!(clock.advance(&ticks, 0.0), 0..1);
        // 只过了 16 毫秒真实时间，但下一个 tick 应该立刻出现
        assert_eq!(clock.advance(&ticks, 16.0), 1..2);
        assert_eq!(clock.sim_time_ms(), 172_800_000);
    }

    #[test]
    fn short_gaps_are_waited_out() {
        let ticks = ticks_at(&[0, 60_000]);
        let mut clock = playing_clock(&ticks, 1.0, StepUnit::Tick);
        assert_eq!(clock.advance(&ticks, 0.0), 0..1);
        assert_eq!(clock.advance(&ticks, 16.0), 1..1);
        assert_eq!(clock.advance(&ticks, 60_000.0), 1..2);
    }

    #[test]
    fn minute_unit_reveals_whole_minutes_only() {
        let ticks = ticks_at(&[1_000, 30_000, 59_000, 61_000, 119_000, 121_000]);
        let mut clock = playing_clock(&ticks, 1.0, StepUnit::Minute);
        // 第一分钟还没走完：什么都不显示
        assert_eq!(clock.advance(&ticks, 50_000.0), 0..0);
        // 走过 60 秒：第一分钟的三个 tick 一起出现
        assert_eq!(clock.advance(&ticks, 9_500.0), 0..3);
        assert_eq!(clock.advance(&ticks, 60_000.0), 3..5);
    }

    #[test]
    fn stepping_by_tick_moves_one_tick() {
        let ticks = ticks_at(&[0, 100, 200]);
        let mut clock = ReplayClock::default();
        clock.jump_to(&ticks, 0);
        assert_eq!(clock.step(&ticks), 0..1);
        assert_eq!(clock.step(&ticks), 1..2);
        assert_eq!(clock.step_back_target(&ticks), 1);
        assert_eq!(clock.step(&ticks), 2..3);
        assert_eq!(clock.step(&ticks), 3..3);
    }

    #[test]
    fn stepping_by_minute_moves_a_whole_minute() {
        let ticks = ticks_at(&[1_000, 30_000, 61_000, 62_000, 185_000]);
        let mut clock = ReplayClock {
            unit: StepUnit::Minute,
            ..ReplayClock::default()
        };
        clock.jump_to(&ticks, 0);
        assert_eq!(clock.step(&ticks), 0..2);
        assert_eq!(clock.step(&ticks), 2..4);
        // 后退一步：回到第二分钟开始之前
        assert_eq!(clock.step_back_target(&ticks), 2);
        // 中间没有报价的分钟不会单独占一步
        assert_eq!(clock.step(&ticks), 4..5);
        assert_eq!(clock.step_back_target(&ticks), 4);
    }

    #[test]
    fn jump_to_clamps_to_the_data() {
        let ticks = ticks_at(&[0, 100, 200]);
        let mut clock = ReplayClock::default();
        clock.jump_to(&ticks, 99);
        assert_eq!(clock.revealed(), 3);
        assert_eq!(clock.sim_time_ms(), 200);
    }
}
