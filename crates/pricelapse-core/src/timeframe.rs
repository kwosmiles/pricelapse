use crate::{MS_PER_MINUTE, TimeMs};

/// K 线周期。所有周期的 K 线都由 tick 在本地合成。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Timeframe {
    M1,
    M5,
    M15,
    M30,
    H1,
    H4,
    D1,
}

impl Timeframe {
    pub const ALL: [Timeframe; 7] = [
        Timeframe::M1,
        Timeframe::M5,
        Timeframe::M15,
        Timeframe::M30,
        Timeframe::H1,
        Timeframe::H4,
        Timeframe::D1,
    ];

    pub fn minutes(self) -> i64 {
        match self {
            Timeframe::M1 => 1,
            Timeframe::M5 => 5,
            Timeframe::M15 => 15,
            Timeframe::M30 => 30,
            Timeframe::H1 => 60,
            Timeframe::H4 => 240,
            Timeframe::D1 => 1440,
        }
    }

    pub fn millis(self) -> TimeMs {
        self.minutes() * MS_PER_MINUTE
    }

    pub fn label(self) -> &'static str {
        match self {
            Timeframe::M1 => "M1",
            Timeframe::M5 => "M5",
            Timeframe::M15 => "M15",
            Timeframe::M30 => "M30",
            Timeframe::H1 => "H1",
            Timeframe::H4 => "H4",
            Timeframe::D1 => "D1",
        }
    }

    /// 某个时刻所在的那根 K 线的开盘时间（按 UTC 对齐）。
    pub fn bucket_start(self, time_ms: TimeMs) -> TimeMs {
        let size = self.millis();
        time_ms.div_euclid(size) * size
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_start_aligns_to_the_period() {
        // 2024-01-02 03:07:30 UTC
        let time = 1_704_164_850_000;
        assert_eq!(Timeframe::M1.bucket_start(time), 1_704_164_820_000);
        assert_eq!(Timeframe::M5.bucket_start(time), 1_704_164_700_000);
        assert_eq!(Timeframe::H1.bucket_start(time), 1_704_164_400_000);
        assert_eq!(Timeframe::D1.bucket_start(time), 1_704_153_600_000);
    }

    #[test]
    fn bucket_start_handles_times_before_1970() {
        assert_eq!(Timeframe::M1.bucket_start(-1), -60_000);
    }
}
