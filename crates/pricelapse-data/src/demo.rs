//! 演示用的合成 tick。
//!
//! 还没有导入真实数据时，程序用它来展示回放和下单。价格是随机游走生成的，
//! **不是真实行情**，界面上必须标明"演示数据"。

use pricelapse_core::{MS_PER_DAY, Tick, TimeMs};

use crate::time::{to_time_ms, weekday};

struct Random(u64);

impl Random {
    /// 返回 [0, 1) 的小数。
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    /// 近似正态分布（均值 0，标准差 1）。
    fn normal(&mut self) -> f64 {
        (0..12).map(|_| self.next()).sum::<f64>() - 6.0
    }
}

/// 生成 `trading_days` 个交易日的类黄金 tick：周一到周五，每天 01:00 到 23:00（UTC）。
/// 同样的参数每次生成的结果完全相同。
pub fn demo_ticks(trading_days: usize) -> Vec<Tick> {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut ticks = Vec::with_capacity(trading_days * 70_000);
    let mut price = 2350.0_f64;
    let mut volatility = 0.035_f64;
    // 2024-01-01 是周一。
    let mut day_start: TimeMs = to_time_ms(2024, 1, 1, 0, 0, 0, 0);
    let mut generated_days = 0;

    while generated_days < trading_days {
        let day_of_week = weekday(day_start);
        if day_of_week != 0 && day_of_week != 6 {
            let open = day_start + 3_600_000;
            let close = day_start + 23 * 3_600_000;
            // 每天给一个缓慢的方向偏移，让图上有趋势段和震荡段。
            let drift = random.normal() * 0.0012;
            let mut time = open;
            while time < close {
                volatility = (volatility * 0.995 + 0.035 * 0.005 + random.normal().abs() * 0.0008)
                    .clamp(0.012, 0.11);
                price = (price + drift + random.normal() * volatility).max(100.0);
                let spread = 0.16 + random.next() * 0.14;
                let bid = (price * 100.0).round() / 100.0;
                let ask = ((price + spread) * 100.0).round() / 100.0;
                ticks.push(Tick::new(time, bid, ask));
                time += 250 + (random.next() * 1500.0) as TimeMs;
            }
            generated_days += 1;
        }
        day_start += MS_PER_DAY;
    }
    ticks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_are_ordered_and_have_positive_spread() {
        let ticks = demo_ticks(2);
        assert!(ticks.len() > 50_000, "got {}", ticks.len());
        assert!(ticks.windows(2).all(|pair| pair[0].time_ms < pair[1].time_ms));
        assert!(ticks.iter().all(|tick| tick.ask > tick.bid && tick.bid > 0.0));
    }

    #[test]
    fn generation_is_deterministic() {
        assert_eq!(demo_ticks(1), demo_ticks(1));
    }

    #[test]
    fn weekends_are_skipped() {
        // 6 个交易日必然跨过一个周末。
        let ticks = demo_ticks(6);
        assert!(ticks.iter().all(|tick| {
            let day = weekday(tick.time_ms);
            day != 0 && day != 6
        }));
        let longest_gap = ticks
            .windows(2)
            .map(|pair| pair[1].time_ms - pair[0].time_ms)
            .max()
            .unwrap();
        assert!(longest_gap > 2 * MS_PER_DAY, "weekend gap missing");
    }
}
