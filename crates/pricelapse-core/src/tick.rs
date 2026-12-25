use crate::TimeMs;

/// 一次报价：某一时刻的买价和卖价。
///
/// `bid` 是你卖出时成交的价格，`ask` 是你买入时成交的价格，`ask - bid` 就是点差。
///
/// 内存布局固定为 24 字节（时间、bid、ask 各 8 字节），和 tick 文件里的一条记录完全一样，
/// 所以大文件可以直接映射进内存当成 `&[Tick]` 用，不用整份读出来。
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tick {
    pub time_ms: TimeMs,
    pub bid: f64,
    pub ask: f64,
}

impl Tick {
    pub fn new(time_ms: TimeMs, bid: f64, ask: f64) -> Self {
        Self { time_ms, bid, ask }
    }

    pub fn spread(&self) -> f64 {
        self.ask - self.bid
    }

    /// 保留买价，把卖价改成"买价 + 固定点差"。用于用户自己设定点差的情况。
    pub fn with_spread(&self, spread: f64) -> Self {
        Self {
            time_ms: self.time_ms,
            bid: self.bid,
            ask: self.bid + spread,
        }
    }
}

/// 一份按时间排好序的 tick。可以是内存里的数组，也可以是映射进内存的文件。
pub trait TickSource: Send + Sync {
    fn ticks(&self) -> &[Tick];
}

impl TickSource for Vec<Tick> {
    fn ticks(&self) -> &[Tick] {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tick_is_exactly_one_file_record() {
        assert_eq!(std::mem::size_of::<Tick>(), 24);
        assert_eq!(std::mem::align_of::<Tick>(), 8);
    }
}
