use crate::{TimeMs, Timeframe};

/// 一根 K 线。价格取自买价（bid），和 MT5 图表的习惯一致。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    pub open_time_ms: TimeMs,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    /// 这根 K 线里一共有多少次报价。
    pub ticks: u32,
}

impl Bar {
    fn start(open_time_ms: TimeMs, price: f64) -> Self {
        Self {
            open_time_ms,
            open: price,
            high: price,
            low: price,
            close: price,
            ticks: 1,
        }
    }

    fn update(&mut self, price: f64) {
        self.high = self.high.max(price);
        self.low = self.low.min(price);
        self.close = price;
        self.ticks += 1;
    }

    fn merge(&mut self, other: &Bar) {
        self.high = self.high.max(other.high);
        self.low = self.low.min(other.low);
        self.close = other.close;
        self.ticks += other.ticks;
    }

    pub fn is_rising(&self) -> bool {
        self.close >= self.open
    }
}

/// 把按时间顺序到来的价格逐步合成某个周期的 K 线。
///
/// 最后一根是"正在形成"的 K 线，会随着新价格不断变化；回放时图表看到的就是它。
#[derive(Clone, Debug)]
pub struct BarBuilder {
    timeframe: Timeframe,
    bars: Vec<Bar>,
}

impl BarBuilder {
    pub fn new(timeframe: Timeframe) -> Self {
        Self {
            timeframe,
            bars: Vec::new(),
        }
    }

    pub fn timeframe(&self) -> Timeframe {
        self.timeframe
    }

    pub fn bars(&self) -> &[Bar] {
        &self.bars
    }

    pub fn clear(&mut self) {
        self.bars.clear();
    }

    /// 喂入一个价格。时间必须不早于上一次喂入的时间。
    pub fn push_price(&mut self, time_ms: TimeMs, price: f64) {
        let bucket = self.timeframe.bucket_start(time_ms);
        match self.bars.last_mut() {
            Some(last) if last.open_time_ms == bucket => last.update(price),
            _ => self.bars.push(Bar::start(bucket, price)),
        }
    }

    /// 喂入一根更小周期的、已经合成好的 K 线（例如用 1 分钟线合成 1 小时线）。
    pub fn push_bar(&mut self, bar: &Bar) {
        let bucket = self.timeframe.bucket_start(bar.open_time_ms);
        match self.bars.last_mut() {
            Some(last) if last.open_time_ms == bucket => last.merge(bar),
            _ => self.bars.push(Bar {
                open_time_ms: bucket,
                ..*bar
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: TimeMs = 60_000;

    #[test]
    fn prices_in_the_same_minute_form_one_bar() {
        let mut builder = BarBuilder::new(Timeframe::M1);
        builder.push_price(0, 10.0);
        builder.push_price(20_000, 12.0);
        builder.push_price(40_000, 9.0);
        builder.push_price(59_999, 11.0);
        assert_eq!(
            builder.bars(),
            &[Bar {
                open_time_ms: 0,
                open: 10.0,
                high: 12.0,
                low: 9.0,
                close: 11.0,
                ticks: 4,
            }]
        );
    }

    #[test]
    fn a_new_minute_starts_a_new_bar() {
        let mut builder = BarBuilder::new(Timeframe::M1);
        builder.push_price(0, 10.0);
        builder.push_price(MINUTE, 11.0);
        // 中间隔了几分钟没有报价：不补空 K 线。
        builder.push_price(5 * MINUTE + 1, 12.0);
        let opens: Vec<_> = builder.bars().iter().map(|bar| bar.open_time_ms).collect();
        assert_eq!(opens, vec![0, MINUTE, 5 * MINUTE]);
    }

    #[test]
    fn merging_minute_bars_matches_building_from_prices() {
        let prices = [
            (0, 10.0),
            (30_000, 13.0),
            (MINUTE, 12.0),
            (2 * MINUTE + 5, 8.0),
            (4 * MINUTE + 59_000, 9.5),
            (5 * MINUTE, 20.0),
        ];
        let mut direct = BarBuilder::new(Timeframe::M5);
        let mut minutes = BarBuilder::new(Timeframe::M1);
        for (time, price) in prices {
            direct.push_price(time, price);
            minutes.push_price(time, price);
        }
        let mut merged = BarBuilder::new(Timeframe::M5);
        for bar in minutes.bars() {
            merged.push_bar(bar);
        }
        assert_eq!(direct.bars(), merged.bars());
        assert_eq!(direct.bars().len(), 2);
        assert_eq!(direct.bars()[0].high, 13.0);
        assert_eq!(direct.bars()[0].low, 8.0);
        assert_eq!(direct.bars()[0].close, 9.5);
    }
}
