//! 日期时间和毫秒时间戳之间的换算。全部按 UTC 处理，不依赖外部库。

use pricelapse_core::{MS_PER_DAY, TimeMs};

/// 公历日期到"自 1970-01-01 起的天数"。
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// "自 1970-01-01 起的天数"到公历日期。
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

pub fn to_time_ms(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    millis: i64,
) -> TimeMs {
    days_from_civil(year, month, day) * MS_PER_DAY
        + hour * 3_600_000
        + minute * 60_000
        + second * 1000
        + millis
}

/// 把时间戳拆成（年, 月, 日, 时, 分, 秒, 毫秒）。
pub fn from_time_ms(time_ms: TimeMs) -> (i64, i64, i64, i64, i64, i64, i64) {
    let days = time_ms.div_euclid(MS_PER_DAY);
    let rest = time_ms.rem_euclid(MS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    (
        year,
        month,
        day,
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000,
    )
}

/// 星期几：0 是周日，6 是周六。
pub fn weekday(time_ms: TimeMs) -> i64 {
    (time_ms.div_euclid(MS_PER_DAY) + 4).rem_euclid(7)
}

/// 格式化成 `2024-01-02 03:04:05`。
pub fn format_datetime(time_ms: TimeMs) -> String {
    let (year, month, day, hour, minute, second, _) = from_time_ms(time_ms);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// 解析常见的日期时间写法，按 UTC 理解。支持：
///
/// - `2024.01.02 03:04:05.678`（MT5 导出）
/// - `2024-01-02 03:04:05.678`、`2024-01-02T03:04:05.678Z`
/// - `02.01.2024 03:04:05.678`（Dukascopy 导出，日在前）
/// - 纯数字：13 位按毫秒时间戳，10 位按秒时间戳
pub fn parse_datetime(text: &str) -> Option<TimeMs> {
    let text = text.trim().trim_matches('"').trim_end_matches('Z').trim();
    if text.is_empty() {
        return None;
    }
    if text.bytes().all(|byte| byte.is_ascii_digit()) {
        let value: i64 = text.parse().ok()?;
        return Some(if text.len() >= 12 { value } else { value * 1000 });
    }

    let (date, time) = match text.split_once(['T', ' ']) {
        Some((date, time)) => (date, time.trim()),
        None => (text, ""),
    };
    let date_parts: Vec<&str> = date.split(['.', '-', '/']).collect();
    if date_parts.len() != 3 {
        return None;
    }
    let numbers: Vec<i64> = date_parts
        .iter()
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    let (year, month, day) = if date_parts[0].len() == 4 {
        (numbers[0], numbers[1], numbers[2])
    } else if date_parts[2].len() == 4 {
        (numbers[2], numbers[1], numbers[0])
    } else {
        return None;
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let (mut hour, mut minute, mut second, mut millis) = (0, 0, 0, 0);
    if !time.is_empty() {
        let (clock, fraction) = match time.split_once('.') {
            Some((clock, fraction)) => (clock, fraction),
            None => (time, ""),
        };
        let clock_parts: Vec<&str> = clock.split(':').collect();
        if clock_parts.len() < 2 || clock_parts.len() > 3 {
            return None;
        }
        hour = clock_parts[0].parse().ok()?;
        minute = clock_parts[1].parse().ok()?;
        if clock_parts.len() == 3 {
            second = clock_parts[2].parse().ok()?;
        }
        if !fraction.is_empty() {
            let digits: String = fraction.chars().take(3).collect();
            if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            millis = format!("{digits:0<3}").parse().ok()?;
        }
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
    }
    Some(to_time_ms(year, month, day, hour, minute, second, millis))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_timestamps_convert_both_ways() {
        // 2024-01-02 03:04:05.678 UTC
        let time = to_time_ms(2024, 1, 2, 3, 4, 5, 678);
        assert_eq!(time, 1_704_164_645_678);
        assert_eq!(from_time_ms(time), (2024, 1, 2, 3, 4, 5, 678));
        assert_eq!(to_time_ms(1970, 1, 1, 0, 0, 0, 0), 0);
        assert_eq!(from_time_ms(-1), (1969, 12, 31, 23, 59, 59, 999));
        // 闰年的 2 月 29 日
        assert_eq!(from_time_ms(to_time_ms(2024, 2, 29, 0, 0, 0, 0)).2, 29);
    }

    #[test]
    fn weekday_is_correct() {
        // 1970-01-01 是周四，2024-01-06 是周六，2024-01-07 是周日
        assert_eq!(weekday(0), 4);
        assert_eq!(weekday(to_time_ms(2024, 1, 6, 12, 0, 0, 0)), 6);
        assert_eq!(weekday(to_time_ms(2024, 1, 7, 12, 0, 0, 0)), 0);
    }

    #[test]
    fn parses_the_supported_formats() {
        let expected = 1_704_164_645_678;
        assert_eq!(parse_datetime("2024.01.02 03:04:05.678"), Some(expected));
        assert_eq!(parse_datetime("2024-01-02 03:04:05.678"), Some(expected));
        assert_eq!(parse_datetime("2024-01-02T03:04:05.678Z"), Some(expected));
        assert_eq!(parse_datetime("02.01.2024 03:04:05.678"), Some(expected));
        assert_eq!(parse_datetime("\"2024-01-02 03:04:05.678Z\""), Some(expected));
        assert_eq!(parse_datetime("1704164645678"), Some(expected));
        assert_eq!(parse_datetime("1704164645"), Some(1_704_164_645_000));
        assert_eq!(
            parse_datetime("2024.01.02 03:04"),
            Some(to_time_ms(2024, 1, 2, 3, 4, 0, 0))
        );
        // 小数秒不足三位时按高位补齐：.5 是 500 毫秒
        assert_eq!(
            parse_datetime("2024.01.02 03:04:05.5"),
            Some(to_time_ms(2024, 1, 2, 3, 4, 5, 500))
        );
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(parse_datetime(""), None);
        assert_eq!(parse_datetime("hello"), None);
        assert_eq!(parse_datetime("2024-13-01 00:00:00"), None);
        assert_eq!(parse_datetime("2024-01-02 25:00:00"), None);
        assert_eq!(parse_datetime("24-01-02 00:00:00"), None);
    }

    #[test]
    fn formats_for_display() {
        assert_eq!(format_datetime(1_704_164_645_678), "2024-01-02 03:04:05");
    }
}
