use crate::i18n::*;
use crate::{MS_PER_DAY, MS_PER_MINUTE, TimeMs};

/// 品种规格：决定价格怎么显示、一手是多少、盈亏和保证金怎么算。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Instrument {
    /// 品种代码，例如 `XAUUSD`。
    pub symbol: String,
    /// 给人看的名字，例如"黄金 / 美元"。
    pub name: String,
    /// 价格保留几位小数。
    pub digits: u8,
    /// 一个"点"是多少价格，等于 10 的 `-digits` 次方。点差按点计。
    pub point: f64,
    /// 一手对应多少单位的标的。黄金一手是 100 盎司。
    pub contract_size: f64,
    /// 最小下单手数。
    pub min_lot: f64,
    /// 手数的最小变动。
    pub lot_step: f64,
    /// 最大下单手数。
    pub max_lot: f64,
    /// 这个品种所在市场比 UTC 快多少分钟（北京时间是 480）。
    /// 只用来决定"一个交易日"从哪里切，T+1 规则要用到它。
    pub utc_offset_minutes: i32,
}

const CURRENCIES: [&str; 12] = [
    "USD", "EUR", "GBP", "JPY", "AUD", "NZD", "CAD", "CHF", "CNH", "CNY", "HKD", "SGD",
];

impl Instrument {
    // 只在下面的预设表里用，一行写一个品种，参数多一点比拆成结构体更好读。
    #[allow(clippy::too_many_arguments)]
    fn with(
        symbol: &str,
        name: &str,
        digits: u8,
        contract_size: f64,
        min_lot: f64,
        lot_step: f64,
        max_lot: f64,
        utc_offset_minutes: i32,
    ) -> Self {
        Self {
            symbol: symbol.to_string(),
            name: name.to_string(),
            digits,
            point: 10f64.powi(-(digits as i32)),
            contract_size,
            min_lot,
            lot_step,
            max_lot,
            utc_offset_minutes,
        }
    }

    /// 现货黄金，按 MT5 上常见的合约规格。
    pub fn xauusd() -> Self {
        Self::preset("XAUUSD")
    }

    /// 按品种代码猜一份常见的规格。猜不出来时给一份最朴素的（一手就是 1 个单位），用户可以再改。
    pub fn preset(symbol: &str) -> Self {
        let upper = symbol.to_ascii_uppercase();
        let is_fx = upper.len() >= 6
            && upper.is_char_boundary(3)
            && upper.is_char_boundary(6)
            && CURRENCIES.contains(&&upper[..3])
            && CURRENCIES.contains(&&upper[3..6]);
        if upper.starts_with("XAU") {
            Self::with(symbol, pick("黄金", "Gold"), 2, 100.0, 0.01, 0.01, 100.0, 0)
        } else if upper.starts_with("XAG") {
            Self::with(symbol, pick("白银", "Silver"), 3, 5000.0, 0.01, 0.01, 100.0, 0)
        } else if upper.starts_with("BTC") || upper.starts_with("ETH") {
            Self::with(symbol, pick("加密货币", "Crypto"), 2, 1.0, 0.01, 0.01, 1000.0, 0)
        } else if upper.len() == 6 && upper.bytes().all(|byte| byte.is_ascii_digit()) {
            // 六位数字代码：按 A 股算，一手 100 股，整手下单，按北京时间切交易日。
            Self::with(symbol, pick("A 股", "China A-share"), 2, 100.0, 1.0, 1.0, 100_000.0, 480)
        } else if is_fx {
            let digits = if upper.contains("JPY") { 3 } else { 5 };
            Self::with(symbol, pick("外汇", "Forex"), digits, 100_000.0, 0.01, 0.01, 100.0, 0)
        } else {
            Self::with(symbol, pick("自定义品种", "Custom instrument"), 2, 1.0, 0.01, 0.01, 100_000.0, 0)
        }
    }

    /// 按当前界面语言显示的名字。名字不能由用户改，都是按代码给的，所以不用存盘里那份。
    pub fn display_name(&self) -> String {
        Self::preset(&self.symbol).name
    }

    /// 改小数位数，同时把"一个点"改成对应的大小。
    pub fn set_digits(&mut self, digits: u8) {
        self.digits = digits;
        self.point = 10f64.powi(-(digits as i32));
    }

    pub fn format_price(&self, price: f64) -> String {
        format!("{:.*}", self.digits as usize, price)
    }

    /// 把手数规整到允许的范围和步长内。
    pub fn normalize_lots(&self, lots: f64) -> f64 {
        if !lots.is_finite() {
            return self.min_lot;
        }
        let steps = (lots / self.lot_step).round();
        (steps * self.lot_step).clamp(self.min_lot, self.max_lot)
    }

    /// 持有 `lots` 手时，价格每变动 1.0，盈亏变动多少（以报价货币计）。
    pub fn value_per_price_unit(&self, lots: f64) -> f64 {
        lots * self.contract_size
    }

    /// 某个时刻属于第几个交易日（按品种所在时区的自然日数）。同一个数就是同一天。
    pub fn trading_day(&self, time_ms: TimeMs) -> i64 {
        (time_ms + self.utc_offset_minutes as i64 * MS_PER_MINUTE).div_euclid(MS_PER_DAY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xauusd_one_lot_moves_100_per_dollar() {
        let gold = Instrument::xauusd();
        assert_eq!(gold.value_per_price_unit(1.0), 100.0);
        assert_eq!(gold.format_price(2345.678), "2345.68");
        assert_eq!(gold.point, 0.01);
    }

    #[test]
    fn normalize_lots_snaps_to_step_and_range() {
        let gold = Instrument::xauusd();
        assert!((gold.normalize_lots(0.126) - 0.13).abs() < 1e-9);
        assert_eq!(gold.normalize_lots(0.0), 0.01);
        assert_eq!(gold.normalize_lots(1e9), 100.0);
        assert_eq!(gold.normalize_lots(f64::NAN), 0.01);
    }

    #[test]
    fn presets_follow_the_symbol() {
        let euro = Instrument::preset("EURUSD");
        assert_eq!((euro.digits, euro.contract_size), (5, 100_000.0));
        assert!((euro.point - 0.00001).abs() < 1e-12);
        assert_eq!(Instrument::preset("usdjpy").digits, 3);
        assert_eq!(Instrument::preset("XAUUSDm").contract_size, 100.0);
        assert_eq!(Instrument::preset("XAGUSD").contract_size, 5000.0);
        assert_eq!(Instrument::preset("BTCUSD").contract_size, 1.0);

        let share = Instrument::preset("600519");
        assert_eq!((share.contract_size, share.min_lot, share.lot_step), (100.0, 1.0, 1.0));
        assert_eq!(share.utc_offset_minutes, 480);

        let unknown = Instrument::preset("某个品种");
        assert_eq!((unknown.digits, unknown.contract_size), (2, 1.0));
        assert_eq!(unknown.symbol, "某个品种");
    }

    #[test]
    fn set_digits_keeps_point_in_step() {
        let mut instrument = Instrument::xauusd();
        instrument.set_digits(3);
        assert!((instrument.point - 0.001).abs() < 1e-12);
        assert_eq!(instrument.format_price(1.23456), "1.235");
    }

    #[test]
    fn trading_day_follows_the_market_time_zone() {
        // 2024-01-02 20:00 UTC 是北京时间 2024-01-03 04:00
        let time = 1_704_225_600_000;
        let utc = Instrument::xauusd();
        let beijing = Instrument::preset("600519");
        assert_eq!(beijing.trading_day(time), utc.trading_day(time) + 1);
        // 同一个 UTC 日里的两个时刻，在 UTC 品种看来是同一天
        assert_eq!(utc.trading_day(time), utc.trading_day(time - 3_600_000));
    }
}
