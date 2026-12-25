//! 常规技术指标。
//!
//! 每个函数接收一段按时间排列的 K 线，返回同样长度的结果；数据还不够算的位置是 `None`。
//! 回放时只把"光标之前"的 K 线传进来，所以指标不会用到未来的数据。

use crate::Bar;

pub type Series = Vec<Option<f64>>;

fn closes(bars: &[Bar]) -> Vec<f64> {
    bars.iter().map(|bar| bar.close).collect()
}

/// 简单移动平均。
pub fn sma(values: &[f64], period: usize) -> Series {
    let mut out = vec![None; values.len()];
    if period == 0 {
        return out;
    }
    let mut sum = 0.0;
    for (index, value) in values.iter().enumerate() {
        sum += value;
        if index >= period {
            sum -= values[index - period];
        }
        if index + 1 >= period {
            out[index] = Some(sum / period as f64);
        }
    }
    out
}

/// 指数移动平均。前 `period` 个值的简单平均作为起点。
pub fn ema(values: &[f64], period: usize) -> Series {
    let mut out = vec![None; values.len()];
    if period == 0 || values.len() < period {
        return out;
    }
    let alpha = 2.0 / (period as f64 + 1.0);
    let mut current = values[..period].iter().sum::<f64>() / period as f64;
    out[period - 1] = Some(current);
    for index in period..values.len() {
        current += alpha * (values[index] - current);
        out[index] = Some(current);
    }
    out
}

/// 对一条中间带 `None` 的序列算指数移动平均：从第一个有值的位置开始算。
fn ema_of_series(series: &Series, period: usize) -> Series {
    let mut out = vec![None; series.len()];
    let Some(first) = series.iter().position(|value| value.is_some()) else {
        return out;
    };
    let values: Vec<f64> = series[first..].iter().map(|value| value.unwrap_or(0.0)).collect();
    for (offset, value) in ema(&values, period).into_iter().enumerate() {
        out[first + offset] = value;
    }
    out
}

/// 威尔德平滑：`RSI`、`ATR`、`ADX` 都用它。等价于周期为 `2 * period - 1` 的指数平均。
fn wilder(values: &[f64], period: usize) -> Series {
    let mut out = vec![None; values.len()];
    if period == 0 || values.len() < period {
        return out;
    }
    let mut current = values[..period].iter().sum::<f64>() / period as f64;
    out[period - 1] = Some(current);
    for index in period..values.len() {
        current = (current * (period as f64 - 1.0) + values[index]) / period as f64;
        out[index] = Some(current);
    }
    out
}

pub fn sma_close(bars: &[Bar], period: usize) -> Series {
    sma(&closes(bars), period)
}

pub fn ema_close(bars: &[Bar], period: usize) -> Series {
    ema(&closes(bars), period)
}

pub struct Bollinger {
    pub middle: Series,
    pub upper: Series,
    pub lower: Series,
}

/// 布林带：中轨是简单移动平均，上下轨是中轨加减 `width` 倍标准差。
pub fn bollinger(bars: &[Bar], period: usize, width: f64) -> Bollinger {
    let values = closes(bars);
    let middle = sma(&values, period);
    let mut upper = vec![None; values.len()];
    let mut lower = vec![None; values.len()];
    for index in 0..values.len() {
        let Some(mean) = middle[index] else { continue };
        let window = &values[index + 1 - period..=index];
        let variance =
            window.iter().map(|value| (value - mean).powi(2)).sum::<f64>() / period as f64;
        let deviation = variance.sqrt() * width;
        upper[index] = Some(mean + deviation);
        lower[index] = Some(mean - deviation);
    }
    Bollinger {
        middle,
        upper,
        lower,
    }
}

/// 相对强弱指标，取值 0 到 100。
pub fn rsi(bars: &[Bar], period: usize) -> Series {
    let values = closes(bars);
    let mut out = vec![None; values.len()];
    if period == 0 || values.len() <= period {
        return out;
    }
    let mut gains = Vec::with_capacity(values.len() - 1);
    let mut losses = Vec::with_capacity(values.len() - 1);
    for pair in values.windows(2) {
        let change = pair[1] - pair[0];
        gains.push(change.max(0.0));
        losses.push((-change).max(0.0));
    }
    let average_gain = wilder(&gains, period);
    let average_loss = wilder(&losses, period);
    for index in 0..gains.len() {
        if let (Some(gain), Some(loss)) = (average_gain[index], average_loss[index]) {
            out[index + 1] = Some(if loss == 0.0 {
                100.0
            } else {
                100.0 - 100.0 / (1.0 + gain / loss)
            });
        }
    }
    out
}

pub struct Macd {
    pub macd: Series,
    pub signal: Series,
    pub histogram: Series,
}

/// MACD：快慢两条指数平均的差，再对差值做一次指数平均得到信号线。
pub fn macd(bars: &[Bar], fast: usize, slow: usize, signal: usize) -> Macd {
    let values = closes(bars);
    let fast_line = ema(&values, fast);
    let slow_line = ema(&values, slow);
    let macd_line: Series = fast_line
        .iter()
        .zip(&slow_line)
        .map(|(fast, slow)| Some(fast.as_ref()? - slow.as_ref()?))
        .collect();
    let signal_line = ema_of_series(&macd_line, signal);
    let histogram = macd_line
        .iter()
        .zip(&signal_line)
        .map(|(macd, signal)| Some(macd.as_ref()? - signal.as_ref()?))
        .collect();
    Macd {
        macd: macd_line,
        signal: signal_line,
        histogram,
    }
}

fn true_ranges(bars: &[Bar]) -> Vec<f64> {
    bars.iter()
        .enumerate()
        .map(|(index, bar)| {
            let range = bar.high - bar.low;
            if index == 0 {
                range
            } else {
                let previous_close = bars[index - 1].close;
                range
                    .max((bar.high - previous_close).abs())
                    .max((bar.low - previous_close).abs())
            }
        })
        .collect()
}

/// 平均真实波幅。
pub fn atr(bars: &[Bar], period: usize) -> Series {
    wilder(&true_ranges(bars), period)
}

pub struct Stochastic {
    pub k: Series,
    pub d: Series,
}

/// 随机指标。`k_period` 是看多少根 K 线的高低点，`slowing` 是对 %K 的平滑，`d_period` 是 %D 的平滑。
/// MT5 默认参数是 5、3、3。
pub fn stochastic(bars: &[Bar], k_period: usize, slowing: usize, d_period: usize) -> Stochastic {
    let len = bars.len();
    let mut raw = vec![None; len];
    if k_period == 0 || slowing == 0 || d_period == 0 {
        return Stochastic {
            k: raw.clone(),
            d: raw,
        };
    }
    for index in (k_period - 1).min(len)..len {
        let window = &bars[index + 1 - k_period..=index];
        let highest = window.iter().map(|bar| bar.high).fold(f64::MIN, f64::max);
        let lowest = window.iter().map(|bar| bar.low).fold(f64::MAX, f64::min);
        raw[index] = Some(if highest > lowest {
            (bars[index].close - lowest) / (highest - lowest) * 100.0
        } else {
            50.0
        });
    }
    let k = sma_of_series(&raw, slowing);
    let d = sma_of_series(&k, d_period);
    Stochastic { k, d }
}

fn sma_of_series(series: &Series, period: usize) -> Series {
    let mut out = vec![None; series.len()];
    let Some(first) = series.iter().position(|value| value.is_some()) else {
        return out;
    };
    let values: Vec<f64> = series[first..].iter().map(|value| value.unwrap_or(0.0)).collect();
    for (offset, value) in sma(&values, period).into_iter().enumerate() {
        out[first + offset] = value;
    }
    out
}

pub struct Adx {
    pub adx: Series,
    pub plus_di: Series,
    pub minus_di: Series,
}

/// 平均趋向指标：`adx` 表示趋势强弱，`plus_di` / `minus_di` 表示方向。
pub fn adx(bars: &[Bar], period: usize) -> Adx {
    let len = bars.len();
    let empty = || vec![None; len];
    if period == 0 || len <= period {
        return Adx {
            adx: empty(),
            plus_di: empty(),
            minus_di: empty(),
        };
    }
    let mut plus_moves = Vec::with_capacity(len - 1);
    let mut minus_moves = Vec::with_capacity(len - 1);
    for pair in bars.windows(2) {
        let up = pair[1].high - pair[0].high;
        let down = pair[0].low - pair[1].low;
        plus_moves.push(if up > down && up > 0.0 { up } else { 0.0 });
        minus_moves.push(if down > up && down > 0.0 { down } else { 0.0 });
    }
    let ranges = true_ranges(bars);
    let smoothed_range = wilder(&ranges[1..], period);
    let smoothed_plus = wilder(&plus_moves, period);
    let smoothed_minus = wilder(&minus_moves, period);

    let mut plus_di = empty();
    let mut minus_di = empty();
    let mut dx: Series = vec![None; len - 1];
    for index in 0..len - 1 {
        let (Some(range), Some(plus), Some(minus)) = (
            smoothed_range[index],
            smoothed_plus[index],
            smoothed_minus[index],
        ) else {
            continue;
        };
        if range <= 0.0 {
            continue;
        }
        let plus_value = plus / range * 100.0;
        let minus_value = minus / range * 100.0;
        plus_di[index + 1] = Some(plus_value);
        minus_di[index + 1] = Some(minus_value);
        let sum = plus_value + minus_value;
        dx[index] = Some(if sum > 0.0 {
            (plus_value - minus_value).abs() / sum * 100.0
        } else {
            0.0
        });
    }

    let mut adx_line = empty();
    if let Some(first) = dx.iter().position(|value| value.is_some()) {
        let values: Vec<f64> = dx[first..].iter().map(|value| value.unwrap_or(0.0)).collect();
        for (offset, value) in wilder(&values, period).into_iter().enumerate() {
            adx_line[first + offset + 1] = value;
        }
    }
    Adx {
        adx: adx_line,
        plus_di,
        minus_di,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bars_from_closes(values: &[f64]) -> Vec<Bar> {
        values
            .iter()
            .enumerate()
            .map(|(index, &close)| Bar {
                open_time_ms: index as i64 * 60_000,
                open: close,
                high: close + 1.0,
                low: close - 1.0,
                close,
                ticks: 1,
            })
            .collect()
    }

    fn approx(actual: Option<f64>, expected: f64) {
        let actual = actual.expect("expected a value");
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn sma_averages_the_last_n_values() {
        let out = sma(&[1.0, 2.0, 3.0, 4.0, 5.0], 3);
        assert_eq!(out[0], None);
        assert_eq!(out[1], None);
        approx(out[2], 2.0);
        approx(out[3], 3.0);
        approx(out[4], 4.0);
    }

    #[test]
    fn ema_starts_from_the_simple_average() {
        let out = ema(&[1.0, 2.0, 3.0, 4.0, 5.0], 3);
        assert_eq!(out[1], None);
        approx(out[2], 2.0);
        // alpha = 0.5：2 + 0.5 * (4 - 2) = 3，再 3 + 0.5 * (5 - 3) = 4
        approx(out[3], 3.0);
        approx(out[4], 4.0);
    }

    #[test]
    fn indicators_return_none_when_there_is_not_enough_data() {
        let bars = bars_from_closes(&[1.0, 2.0]);
        assert!(sma_close(&bars, 5).iter().all(Option::is_none));
        assert!(rsi(&bars, 14).iter().all(Option::is_none));
        assert!(atr(&bars, 14).iter().all(Option::is_none));
        assert!(adx(&bars, 14).adx.iter().all(Option::is_none));
        assert!(macd(&bars, 12, 26, 9).macd.iter().all(Option::is_none));
        assert!(stochastic(&bars, 5, 3, 3).k.iter().all(Option::is_none));
        assert!(sma(&[], 3).is_empty());
    }

    #[test]
    fn bollinger_of_a_flat_series_has_zero_width() {
        let bars = bars_from_closes(&[5.0; 30]);
        let bands = bollinger(&bars, 20, 2.0);
        approx(bands.middle[29], 5.0);
        approx(bands.upper[29], 5.0);
        approx(bands.lower[29], 5.0);
    }

    #[test]
    fn bollinger_matches_a_hand_computed_window() {
        // 1..=4 的均值 2.5，总体标准差 sqrt(1.25)
        let bars = bars_from_closes(&[1.0, 2.0, 3.0, 4.0]);
        let bands = bollinger(&bars, 4, 2.0);
        let deviation = 1.25_f64.sqrt() * 2.0;
        approx(bands.middle[3], 2.5);
        approx(bands.upper[3], 2.5 + deviation);
        approx(bands.lower[3], 2.5 - deviation);
    }

    #[test]
    fn rsi_is_100_when_price_only_rises_and_0_when_it_only_falls() {
        let rising: Vec<f64> = (0..30).map(|value| value as f64).collect();
        let falling: Vec<f64> = (0..30).map(|value| 100.0 - value as f64).collect();
        approx(rsi(&bars_from_closes(&rising), 14)[29], 100.0);
        approx(rsi(&bars_from_closes(&falling), 14)[29], 0.0);
    }

    #[test]
    fn rsi_is_50_when_gains_equal_losses() {
        let zigzag: Vec<f64> = (0..41)
            .map(|index| if index % 2 == 0 { 10.0 } else { 11.0 })
            .collect();
        let out = rsi(&bars_from_closes(&zigzag), 14);
        // 涨跌幅完全对称，经过足够多根 K 线后应接近 50。
        let last = out[40].unwrap();
        assert!((last - 50.0).abs() < 4.0, "got {last}");
    }

    #[test]
    fn macd_of_a_flat_series_is_zero() {
        let bars = bars_from_closes(&[7.0; 60]);
        let out = macd(&bars, 12, 26, 9);
        approx(out.macd[59], 0.0);
        approx(out.signal[59], 0.0);
        approx(out.histogram[59], 0.0);
        // 慢线要 26 根才有值，信号线还要再等 9 根。
        assert_eq!(out.macd[24], None);
        assert!(out.macd[25].is_some());
        assert_eq!(out.signal[32], None);
        assert!(out.signal[33].is_some());
    }

    #[test]
    fn macd_is_positive_in_an_uptrend() {
        let rising: Vec<f64> = (0..80).map(|value| value as f64).collect();
        let out = macd(&bars_from_closes(&rising), 12, 26, 9);
        assert!(out.macd[79].unwrap() > 0.0);
    }

    #[test]
    fn atr_of_constant_range_bars_equals_that_range() {
        // 每根 K 线高低差 2，收盘不变，所以真实波幅恒为 2。
        let bars = bars_from_closes(&[10.0; 40]);
        approx(atr(&bars, 14)[39], 2.0);
    }

    #[test]
    fn stochastic_is_high_at_the_top_of_the_range() {
        let rising: Vec<f64> = (0..20).map(|value| value as f64 * 10.0).collect();
        let out = stochastic(&bars_from_closes(&rising), 5, 3, 3);
        let k = out.k[19].unwrap();
        assert!(k > 90.0 && k <= 100.0, "got {k}");
        assert!(out.d[19].is_some());
        assert_eq!(out.k[5], None);
        assert!(out.k[6].is_some());
    }

    #[test]
    fn adx_is_strong_in_a_steady_trend_and_plus_di_leads() {
        let rising: Vec<f64> = (0..80).map(|value| value as f64 * 3.0).collect();
        let out = adx(&bars_from_closes(&rising), 14);
        let adx_value = out.adx[79].unwrap();
        assert!(adx_value > 90.0, "got {adx_value}");
        assert!(out.plus_di[79].unwrap() > out.minus_di[79].unwrap());
    }
}
