//! 画在图表上的线和标注：水平线、趋势线、矩形、斐波那契回撤、盈亏比。
//!
//! 每条画线用"时间 + 价格"定位，不记是在哪个周期上画的，所以在 1 分钟图上画的线，
//! 切到 1 小时图上还在同一个位置。画线跟着数据走：每份数据有自己的一套。

use pricelapse_core::i18n::*;
use pricelapse_data::Zone;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// 一份数据上最多保留多少条画线。
pub const MAX_DRAWINGS: usize = 200;

/// 斐波那契回撤画哪几档。
pub const FIB_LEVELS: [f64; 7] = [0.0, 0.236, 0.382, 0.5, 0.618, 0.786, 1.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawingKind {
    /// 水平线：只用到 `price1`。
    Hline,
    /// 趋势线：从第一个点连到第二个点。
    Trend,
    /// 矩形：两个点是对角。
    Rect,
    /// 斐波那契回撤：第一个点是 1，第二个点是 0。
    Fib,
    /// 盈亏比：第一个点是入场价，第二个点是止损价，目标价按倍数算出来。
    Rr,
}

impl DrawingKind {
    pub const ALL: [DrawingKind; 5] = [
        DrawingKind::Hline,
        DrawingKind::Trend,
        DrawingKind::Rect,
        DrawingKind::Fib,
        DrawingKind::Rr,
    ];

    /// 命令里用的名字。
    pub fn key(self) -> &'static str {
        match self {
            DrawingKind::Hline => "hline",
            DrawingKind::Trend => "trend",
            DrawingKind::Rect => "rect",
            DrawingKind::Fib => "fib",
            DrawingKind::Rr => "rr",
        }
    }

    /// 给人看的名字。
    pub fn label(self) -> &'static str {
        match self {
            DrawingKind::Hline => pick("水平线", "Horizontal line"),
            DrawingKind::Trend => pick("趋势线", "Trend line"),
            DrawingKind::Rect => pick("矩形", "Rectangle"),
            DrawingKind::Fib => pick("斐波那契回撤", "Fib retracement"),
            DrawingKind::Rr => pick("盈亏比", "Risk/reward"),
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.key().eq_ignore_ascii_case(text))
    }

    /// 是否要两个点才能确定（水平线一个价格就够）。
    pub fn needs_two_points(self) -> bool {
        self != DrawingKind::Hline
    }
}

fn default_ratio() -> f64 {
    2.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Drawing {
    pub id: u64,
    pub kind: DrawingKind,
    pub time1_ms: i64,
    pub price1: f64,
    pub time2_ms: i64,
    pub price2: f64,
    /// 只有盈亏比用：目标离入场的距离是止损距离的几倍。
    #[serde(default = "default_ratio")]
    pub ratio: f64,
}

impl Drawing {
    /// 盈亏比的目标价：在入场价的另一侧，距离是止损距离的 `ratio` 倍。
    pub fn target_price(&self) -> f64 {
        self.price1 + (self.price1 - self.price2) * self.ratio
    }

    /// 斐波那契某一档的价格。
    pub fn fib_price(&self, level: f64) -> f64 {
        self.price2 + (self.price1 - self.price2) * level
    }

    /// 一句话说明，显示在右键菜单和操作结果里。
    pub fn describe(&self, digits: usize) -> String {
        match self.kind {
            DrawingKind::Hline => tr!("水平线 {:.*}", "Horizontal line {:.*}", digits, self.price1),
            DrawingKind::Rr => tr!(
                "盈亏比 1:{}（入场 {:.*}，止损 {:.*}，目标 {:.*}）", "Risk/reward 1:{} (entry {:.*}, stop {:.*}, target {:.*})",
                format_ratio(self.ratio),
                digits,
                self.price1,
                digits,
                self.price2,
                digits,
                self.target_price()
            ),
            kind => format!(
                "{} {:.*} → {:.*}",
                kind.label(),
                digits,
                self.price1,
                digits,
                self.price2
            ),
        }
    }

    pub fn to_json(&self, zone: Zone) -> Value {
        let mut value = json!({
            "id": self.id,
            "kind": self.kind.key(),
            "price1": self.price1,
        });
        let object = value.as_object_mut().expect("just built as an object");
        if self.kind.needs_two_points() {
            object.insert("time1".into(), json!(zone.format(self.time1_ms)));
            object.insert("time1_ms".into(), json!(self.time1_ms));
            object.insert("time2".into(), json!(zone.format(self.time2_ms)));
            object.insert("time2_ms".into(), json!(self.time2_ms));
            object.insert("price2".into(), json!(self.price2));
        }
        match self.kind {
            DrawingKind::Rr => {
                object.insert("ratio".into(), json!(self.ratio));
                object.insert("entry".into(), json!(self.price1));
                object.insert("stop".into(), json!(self.price2));
                object.insert("target".into(), json!(self.target_price()));
            }
            DrawingKind::Fib => {
                let levels: Vec<Value> = FIB_LEVELS
                    .iter()
                    .map(|&level| json!({"level": level, "price": self.fib_price(level)}))
                    .collect();
                object.insert("levels".into(), json!(levels));
            }
            _ => {}
        }
        value
    }
}

/// 倍数的写法：整数不带小数点，其余最多两位。
pub fn format_ratio(ratio: f64) -> String {
    if ratio.fract() == 0.0 {
        format!("{ratio:.0}")
    } else {
        let text = format!("{ratio:.2}");
        text.trim_end_matches('0').to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawing(kind: DrawingKind, price1: f64, price2: f64) -> Drawing {
        Drawing {
            id: 1,
            kind,
            time1_ms: 0,
            price1,
            time2_ms: 60_000,
            price2,
            ratio: 2.0,
        }
    }

    #[test]
    fn the_target_sits_on_the_other_side_of_the_entry() {
        // 做多：止损在下，目标在上，距离是止损的两倍
        let long = drawing(DrawingKind::Rr, 2000.0, 1995.0);
        assert_eq!(long.target_price(), 2010.0);
        // 做空：止损在上，目标在下
        let short = drawing(DrawingKind::Rr, 2000.0, 2004.0);
        assert_eq!(short.target_price(), 1992.0);
    }

    #[test]
    fn fib_levels_run_from_the_second_point_back_to_the_first() {
        let fib = drawing(DrawingKind::Fib, 1900.0, 2000.0);
        assert_eq!(fib.fib_price(0.0), 2000.0);
        assert_eq!(fib.fib_price(1.0), 1900.0);
        assert_eq!(fib.fib_price(0.5), 1950.0);
    }

    #[test]
    fn kinds_round_trip_through_their_command_names() {
        for kind in DrawingKind::ALL {
            assert_eq!(DrawingKind::parse(kind.key()), Some(kind));
        }
        assert_eq!(DrawingKind::parse("HLINE"), Some(DrawingKind::Hline));
        assert_eq!(DrawingKind::parse("circle"), None);
    }

    #[test]
    fn json_carries_what_each_kind_needs() {
        let line = drawing(DrawingKind::Hline, 2050.5, 0.0).to_json(Zone::UTC);
        assert_eq!(line["kind"], "hline");
        assert!(line.get("time1").is_none());
        let reward = drawing(DrawingKind::Rr, 2000.0, 1995.0).to_json(Zone::UTC);
        assert_eq!(reward["target"], json!(2010.0));
        assert_eq!(reward["ratio"], json!(2.0));
        let fib = drawing(DrawingKind::Fib, 1900.0, 2000.0).to_json(Zone::UTC);
        assert_eq!(fib["levels"].as_array().unwrap().len(), FIB_LEVELS.len());
    }

    #[test]
    fn ratios_are_written_without_trailing_zeros() {
        assert_eq!(format_ratio(2.0), "2");
        assert_eq!(format_ratio(1.5), "1.5");
        assert_eq!(format_ratio(2.25), "2.25");
    }
}
