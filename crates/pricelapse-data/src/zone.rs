//! 显示用的时区。数据里的时间一律是 UTC，只在给人看和读人写的时间时换算。
//!
//! 固定偏移（例如 `UTC+8`）之外，纽约和伦敦按当地规则自动处理夏令时。

use pricelapse_core::i18n::*;
use pricelapse_core::{MS_PER_MINUTE, TimeMs};

use crate::time::{format_datetime, from_time_ms, parse_datetime, to_time_ms, weekday};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// 比 UTC 快多少分钟，全年不变。
    Fixed(i32),
    London,
    NewYork,
}

impl Default for Zone {
    fn default() -> Self {
        Zone::UTC
    }
}

/// 某年某月第 `nth` 个周日（从 1 数）的零点。
fn nth_sunday(year: i64, month: i64, nth: i64) -> TimeMs {
    let first = to_time_ms(year, month, 1, 0, 0, 0, 0);
    let day = 1 + (7 - weekday(first)) % 7 + (nth - 1) * 7;
    to_time_ms(year, month, day, 0, 0, 0, 0)
}

/// 31 天的月份里最后一个周日的零点。三月和十月都是 31 天。
fn last_sunday(year: i64, month: i64) -> TimeMs {
    let last = to_time_ms(year, month, 31, 0, 0, 0, 0);
    to_time_ms(year, month, 31 - weekday(last), 0, 0, 0, 0)
}

impl Zone {
    pub const UTC: Zone = Zone::Fixed(0);

    /// 不是夏令时的时候比 UTC 快多少分钟。
    fn standard_minutes(self) -> i32 {
        match self {
            Zone::Fixed(minutes) => minutes,
            Zone::London => 0,
            Zone::NewYork => -300,
        }
    }

    /// 某个时刻是不是在夏令时里。
    fn is_summer(self, time_ms: TimeMs) -> bool {
        const HOUR: TimeMs = 3_600_000;
        let year = from_time_ms(time_ms).0;
        let (start, end) = match self {
            Zone::Fixed(_) => return false,
            // 三月最后一个周日到十月最后一个周日，都在 UTC 01:00 切换。
            Zone::London => (last_sunday(year, 3) + HOUR, last_sunday(year, 10) + HOUR),
            // 当地 2 点切换：开始时是标准时间（UTC 07:00），结束时是夏令时（UTC 06:00）。
            // 2007 年起是三月第二个周日到十一月第一个周日，之前是四月第一个周日到十月最后一个周日。
            Zone::NewYork if year >= 2007 => {
                (nth_sunday(year, 3, 2) + 7 * HOUR, nth_sunday(year, 11, 1) + 6 * HOUR)
            }
            Zone::NewYork => (nth_sunday(year, 4, 1) + 7 * HOUR, last_sunday(year, 10) + 6 * HOUR),
        };
        (start..end).contains(&time_ms)
    }

    /// 某个时刻比 UTC 快多少分钟。
    pub fn offset_minutes(self, time_ms: TimeMs) -> i32 {
        self.standard_minutes() + if self.is_summer(time_ms) { 60 } else { 0 }
    }

    /// 换成当地钟面上的时间：返回值按 UTC 拆开，得到的就是当地的年月日时分秒。
    pub fn to_local(self, time_ms: TimeMs) -> TimeMs {
        time_ms + self.offset_minutes(time_ms) as i64 * MS_PER_MINUTE
    }

    /// [`Zone::to_local`] 的反方向。夏令时结束那天重复的一小时取前一次；
    /// 开始那天被跳过的一小时按标准时间算。
    pub fn from_local(self, local_ms: TimeMs) -> TimeMs {
        let standard = self.standard_minutes() as i64 * MS_PER_MINUTE;
        let summer = local_ms - standard - 60 * MS_PER_MINUTE;
        if self.is_summer(summer) { summer } else { local_ms - standard }
    }

    /// 格式化成当地的 `2024-01-02 03:04:05`。
    pub fn format(self, time_ms: TimeMs) -> String {
        format_datetime(self.to_local(time_ms))
    }

    /// 解析当地时间。末尾带 `Z` 的和纯数字的时间戳本来就是 UTC，不换算。
    pub fn parse_time(self, text: &str) -> Option<TimeMs> {
        let time_ms = parse_datetime(text)?;
        let text = text.trim().trim_matches('"').trim();
        let is_utc = text.ends_with('Z') || text.bytes().all(|byte| byte.is_ascii_digit());
        Some(if is_utc { time_ms } else { self.from_local(time_ms) })
    }

    /// 命令和存盘文件里的写法，例如 `UTC+8`、`new_york`。
    pub fn key(self) -> String {
        match self {
            Zone::Fixed(minutes) => offset_text(minutes),
            Zone::London => "london".to_string(),
            Zone::NewYork => "new_york".to_string(),
        }
    }

    /// 认 `UTC`、`UTC+8`、`+5:30`、`-3`、`8`，以及几个城市名。偏移要在 -12 到 +14 小时之间。
    pub fn parse(text: &str) -> Option<Self> {
        let name = text.trim().to_lowercase().replace([' ', '-'], "_");
        match name.as_str() {
            "utc" | "gmt" | "z" => return Some(Zone::UTC),
            "london" | "europe/london" | "伦敦" => return Some(Zone::London),
            "new_york" | "newyork" | "ny" | "america/new_york" | "纽约" => return Some(Zone::NewYork),
            "beijing" | "shanghai" | "asia/shanghai" | "北京" | "上海" => return Some(Zone::Fixed(480)),
            "tokyo" | "asia/tokyo" | "东京" => return Some(Zone::Fixed(540)),
            _ => {}
        }
        let lower = text.trim().to_lowercase();
        let offset = lower.strip_prefix("utc").or_else(|| lower.strip_prefix("gmt")).unwrap_or(&lower);
        let (sign, digits) = match offset.strip_prefix('-') {
            Some(rest) => (-1, rest),
            None => (1, offset.strip_prefix('+').unwrap_or(offset)),
        };
        let (hours, minutes) = digits.split_once(':').unwrap_or((digits, "0"));
        let all_digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
        if !all_digits(hours) || !all_digits(minutes) {
            return None;
        }
        let (hours, minutes): (i32, i32) = (hours.parse().ok()?, minutes.parse().ok()?);
        if hours > 14 || minutes > 59 {
            return None;
        }
        let total = sign * (hours * 60 + minutes);
        (-720..=840).contains(&total).then_some(Zone::Fixed(total))
    }

    /// 给人看的名字。纽约和伦敦后面写上这个时刻的偏移，看得出是不是夏令时。
    pub fn label(self, time_ms: TimeMs) -> String {
        let city = match self {
            Zone::Fixed(minutes) => return offset_text(minutes),
            Zone::London => pick("伦敦", "London"),
            Zone::NewYork => pick("纽约", "New York"),
        };
        format!("{city} {}", offset_text(self.offset_minutes(time_ms)))
    }
}

fn offset_text(minutes: i32) -> String {
    if minutes == 0 {
        return "UTC".to_string();
    }
    let sign = if minutes < 0 { '-' } else { '+' };
    let minutes = minutes.abs();
    match minutes % 60 {
        0 => format!("UTC{sign}{}", minutes / 60),
        rest => format!("UTC{sign}{}:{rest:02}", minutes / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> TimeMs {
        parse_datetime(text).unwrap()
    }

    #[test]
    fn fixed_offsets_shift_the_clock() {
        let time = utc("2024-01-12 20:30:00");
        assert_eq!(Zone::UTC.format(time), "2024-01-12 20:30:00");
        assert_eq!(Zone::Fixed(480).format(time), "2024-01-13 04:30:00");
        assert_eq!(Zone::Fixed(-210).format(time), "2024-01-12 17:00:00");
        assert_eq!(Zone::Fixed(480).parse_time("2024-01-13 04:30"), Some(time));
        // 写明是 UTC 的不换算
        assert_eq!(Zone::Fixed(480).parse_time("2024-01-12T20:30:00Z"), Some(time));
        assert_eq!(Zone::Fixed(480).parse_time(&time.to_string()), Some(time));
        assert_eq!(Zone::Fixed(480).parse_time("hello"), None);
    }

    #[test]
    fn new_york_switches_at_two_in_the_morning() {
        let zone = Zone::NewYork;
        // 2024-03-10 开始，2024-11-03 结束
        assert_eq!(zone.format(utc("2024-03-10 06:59:59")), "2024-03-10 01:59:59");
        assert_eq!(zone.format(utc("2024-03-10 07:00:00")), "2024-03-10 03:00:00");
        assert_eq!(zone.format(utc("2024-11-03 05:59:59")), "2024-11-03 01:59:59");
        assert_eq!(zone.format(utc("2024-11-03 06:00:00")), "2024-11-03 01:00:00");
        // 2007 年以前的旧规则：2006-04-02 到 2006-10-29
        assert_eq!(zone.offset_minutes(utc("2006-03-20 12:00:00")), -300);
        assert_eq!(zone.offset_minutes(utc("2006-04-02 07:00:00")), -240);
        assert_eq!(zone.offset_minutes(utc("2006-10-29 06:00:00")), -300);
        assert_eq!(zone.offset_minutes(utc("2007-03-20 12:00:00")), -240);
    }

    #[test]
    fn london_switches_at_one_utc() {
        let zone = Zone::London;
        // 2024-03-31 开始，2024-10-27 结束
        assert_eq!(zone.format(utc("2024-03-31 00:59:59")), "2024-03-31 00:59:59");
        assert_eq!(zone.format(utc("2024-03-31 01:00:00")), "2024-03-31 02:00:00");
        assert_eq!(zone.format(utc("2024-10-27 00:59:59")), "2024-10-27 01:59:59");
        assert_eq!(zone.format(utc("2024-10-27 01:00:00")), "2024-10-27 01:00:00");
    }

    #[test]
    fn local_times_convert_back() {
        for zone in [Zone::UTC, Zone::Fixed(480), Zone::Fixed(-210), Zone::London, Zone::NewYork] {
            // 一年里每隔 7 小时取一个时刻
            for step in 0..1252 {
                let time = utc("2024-01-01 00:30:00") + step * 7 * 3_600_000;
                let back = zone.from_local(zone.to_local(time));
                // 夏令时结束时重复的那一小时分不清是哪一次，允许差一小时
                assert!(back == time || back == time - 3_600_000, "{zone:?} {time}");
                assert_eq!(zone.to_local(back), zone.to_local(time));
            }
        }
        // 重复的一小时取前一次，被跳过的一小时按标准时间算
        let zone = Zone::NewYork;
        assert_eq!(zone.parse_time("2024-11-03 01:30"), Some(utc("2024-11-03 05:30:00")));
        assert_eq!(zone.parse_time("2024-03-10 02:30"), Some(utc("2024-03-10 07:30:00")));
    }

    #[test]
    fn names_are_recognised_and_round_trip() {
        for (text, zone) in [
            ("UTC", Zone::UTC),
            ("utc+8", Zone::Fixed(480)),
            ("8", Zone::Fixed(480)),
            ("+5:30", Zone::Fixed(330)),
            ("GMT-3", Zone::Fixed(-180)),
            ("New York", Zone::NewYork),
            ("America/New_York", Zone::NewYork),
            ("London", Zone::London),
            ("北京", Zone::Fixed(480)),
        ] {
            assert_eq!(Zone::parse(text), Some(zone), "{text}");
            assert_eq!(Zone::parse(&zone.key()), Some(zone));
        }
        for text in ["", "mars", "UTC+15", "-13", "+5:75", "+-3", "99999999999"] {
            assert_eq!(Zone::parse(text), None, "{text}");
        }
        assert_eq!(Zone::Fixed(330).key(), "UTC+5:30");
        assert_eq!(Zone::NewYork.label(utc("2024-07-01 00:00:00")), "纽约 UTC-4");
        assert_eq!(Zone::NewYork.label(utc("2024-01-01 00:00:00")), "纽约 UTC-5");
    }
}
