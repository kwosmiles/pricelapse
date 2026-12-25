//! Pricelapse 的基础类型：tick、K 线、周期、品种规格和技术指标。
//!
//! 这个库不依赖界面，也不做任何输入输出，所有函数都可以直接单元测试。

pub mod bars;
pub mod i18n;
pub mod index;
pub mod indicators;
pub mod instrument;
pub mod tick;
pub mod timeframe;

pub use bars::{Bar, BarBuilder};
pub use i18n::Language;
pub use index::MinuteIndex;
pub use instrument::Instrument;
pub use tick::{Tick, TickSource};
pub use timeframe::Timeframe;

/// 自 1970-01-01 UTC 起的毫秒数。全工程统一用它表示时间。
pub type TimeMs = i64;

pub const MS_PER_MINUTE: TimeMs = 60_000;
pub const MS_PER_DAY: TimeMs = 86_400_000;
