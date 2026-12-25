//! 1 分钟索引：整份数据的 1 分钟线，加上每根线从第几个 tick 开始。
//!
//! 有了它，跳到任意位置时不用从头把 tick 一个个重放：先用现成的 1 分钟线合成各周期的 K 线，
//! 只有"当前这一分钟"里的那几个 tick 需要真的读一遍。数据有好几年时，这是秒开和卡半天的区别。

use crate::{Bar, BarBuilder, MS_PER_MINUTE, Tick, Timeframe};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MinuteIndex {
    /// 整份数据的 1 分钟线。
    pub bars: Vec<Bar>,
    /// `first_tick[i]` 是第 `i` 根 1 分钟线的第一个 tick 的下标。
    pub first_tick: Vec<u64>,
    /// 建索引时数据一共有多少个 tick。用来判断索引和数据是不是配套的。
    pub tick_count: u64,
}

impl MinuteIndex {
    /// 扫一遍全部 tick 建索引。
    pub fn build(ticks: &[Tick]) -> Self {
        let mut index = MinuteIndex {
            tick_count: ticks.len() as u64,
            ..MinuteIndex::default()
        };
        let mut builder = BarBuilder::new(Timeframe::M1);
        let mut current_minute = i64::MIN;
        for (position, tick) in ticks.iter().enumerate() {
            let minute = tick.time_ms.div_euclid(MS_PER_MINUTE);
            if minute != current_minute {
                current_minute = minute;
                index.first_tick.push(position as u64);
            }
            builder.push_price(tick.time_ms, tick.bid);
        }
        index.bars = builder.bars().to_vec();
        debug_assert_eq!(index.bars.len(), index.first_tick.len());
        index
    }

    /// 只显示前 `revealed` 个 tick 时，有多少根 1 分钟线已经完整走完。
    ///
    /// 返回（完整的根数，这些线之后第一个 tick 的下标）。从那个下标到 `revealed` 之间的 tick
    /// 属于正在形成的那一分钟，要单独读。
    pub fn complete_before(&self, revealed: usize) -> (usize, usize) {
        let revealed = (revealed as u64).min(self.tick_count);
        // 第 i 根线在下一根线的起点处结束（最后一根看总数）。结束位置不超过 revealed 的才算完整。
        // 结束位置是递增的，所以用二分找第一根不完整的。
        let end_of = |position: usize| -> u64 {
            self.first_tick
                .get(position + 1)
                .copied()
                .unwrap_or(self.tick_count)
        };
        let (mut low, mut high) = (0usize, self.first_tick.len());
        while low < high {
            let middle = (low + high) / 2;
            if end_of(middle) <= revealed {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let resume = self
            .first_tick
            .get(low)
            .copied()
            .unwrap_or(self.tick_count)
            .min(revealed) as usize;
        (low, resume)
    }

    /// 把 `builder` 重建成"只显示前 `revealed` 个 tick"时的样子。
    pub fn rebuild(&self, builder: &mut BarBuilder, ticks: &[Tick], revealed: usize) {
        builder.clear();
        let revealed = revealed.min(ticks.len());
        let (complete, resume) = self.complete_before(revealed);
        for bar in &self.bars[..complete] {
            builder.push_bar(bar);
        }
        for tick in &ticks[resume..revealed] {
            builder.push_price(tick.time_ms, tick.bid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 时间间隔不规则、中间有空档的一串 tick。
    fn sample_ticks(count: usize) -> Vec<Tick> {
        let mut state: u64 = 0x1234_5678_9ABC_DEF1;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut time = 1_700_000_000_000_i64;
        let mut price = 2000.0;
        (0..count)
            .map(|_| {
                // 大多数间隔几秒，偶尔隔十几分钟
                time += if random() < 0.02 {
                    900_000
                } else {
                    500 + (random() * 9_000.0) as i64
                };
                price += (random() - 0.5) * 0.8;
                Tick::new(time, price, price + 0.2)
            })
            .collect()
    }

    fn brute_force(ticks: &[Tick], revealed: usize, timeframe: Timeframe) -> Vec<Bar> {
        let mut builder = BarBuilder::new(timeframe);
        for tick in &ticks[..revealed] {
            builder.push_price(tick.time_ms, tick.bid);
        }
        builder.bars().to_vec()
    }

    #[test]
    fn the_index_holds_every_minute_bar_and_where_it_starts() {
        let ticks = sample_ticks(2_000);
        let index = MinuteIndex::build(&ticks);
        assert_eq!(index.bars, brute_force(&ticks, ticks.len(), Timeframe::M1));
        assert_eq!(index.tick_count, 2_000);
        assert_eq!(index.first_tick[0], 0);
        for (bar, &first) in index.bars.iter().zip(&index.first_tick) {
            let tick = ticks[first as usize];
            assert_eq!(Timeframe::M1.bucket_start(tick.time_ms), bar.open_time_ms);
            assert_eq!(tick.bid, bar.open);
        }
        let total: u32 = index.bars.iter().map(|bar| bar.ticks).sum();
        assert_eq!(total as usize, ticks.len());
    }

    #[test]
    fn rebuilding_from_the_index_matches_replaying_every_tick() {
        let ticks = sample_ticks(3_000);
        let index = MinuteIndex::build(&ticks);
        // 挑各种位置：开头、结尾、正好在分钟边界上、分钟中间
        let mut positions = vec![0, 1, 2, 17, 500, 1_499, 2_999, 3_000, 9_999];
        positions.extend(index.first_tick.iter().take(40).map(|&first| first as usize));
        positions.extend(index.first_tick.iter().skip(5).take(40).map(|&first| first as usize + 1));
        for revealed in positions {
            let shown = revealed.min(ticks.len());
            for timeframe in Timeframe::ALL {
                let mut builder = BarBuilder::new(timeframe);
                index.rebuild(&mut builder, &ticks, revealed);
                assert_eq!(
                    builder.bars(),
                    brute_force(&ticks, shown, timeframe).as_slice(),
                    "revealed {revealed}, timeframe {}",
                    timeframe.label()
                );
            }
        }
    }

    #[test]
    fn complete_before_counts_only_finished_minutes() {
        // 三分钟，各有 2、1、3 个 tick
        let ticks: Vec<Tick> = [1_000, 30_000, 61_000, 121_000, 125_000, 170_000]
            .into_iter()
            .map(|time| Tick::new(time, 1.0, 1.2))
            .collect();
        let index = MinuteIndex::build(&ticks);
        assert_eq!(index.first_tick, vec![0, 2, 3]);
        assert_eq!(index.complete_before(0), (0, 0));
        assert_eq!(index.complete_before(1), (0, 0));
        assert_eq!(index.complete_before(2), (1, 2));
        assert_eq!(index.complete_before(3), (2, 3));
        assert_eq!(index.complete_before(5), (2, 3));
        assert_eq!(index.complete_before(6), (3, 6));
        assert_eq!(index.complete_before(60), (3, 6));
    }

    #[test]
    fn an_empty_dataset_has_an_empty_index() {
        let index = MinuteIndex::build(&[]);
        assert!(index.bars.is_empty());
        assert_eq!(index.complete_before(5), (0, 0));
        let mut builder = BarBuilder::new(Timeframe::M5);
        index.rebuild(&mut builder, &[], 5);
        assert!(builder.bars().is_empty());
    }
}
