//! 从 CSV 文本导入 tick。
//!
//! 不同来源的导出格式不一样，这里按表头自动识别列：
//!
//! - MT5 导出：`<DATE> <TIME> <BID> <ASK> ...`，制表符分隔，日期和时间分两列；
//!   某一侧价格没变时那一格是空的，要沿用上一行的值。
//! - Exness 存档：`"Exness","Symbol","Timestamp","Bid","Ask"`。
//! - Dukascopy 导出：`Gmt time,Ask,Bid,AskVolume,BidVolume`。
//! - 通用：只要有一列时间、一列 bid、一列 ask 即可。
//!
//! 所有时间按 UTC 理解。

use pricelapse_core::i18n::*;
use std::fmt;

use pricelapse_core::Tick;

use crate::time::parse_datetime;

#[derive(Debug, PartialEq)]
pub enum CsvError {
    Empty,
    /// 表头里找不到必需的列。
    MissingColumn(&'static str),
    /// 第几行（从 1 数）的哪个内容解析不了。
    BadRow { line: usize, reason: String },
}

impl fmt::Display for CsvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CsvError::Empty => write!(f, "{}", tr!("文件是空的", "The file is empty")),
            CsvError::MissingColumn(name) => write!(f, "{}", tr!("表头里找不到 {name} 列", "No {name} column in the header")),
            CsvError::BadRow { line, reason } => write!(f, "{}", tr!("第 {line} 行：{reason}", "Line {line}: {reason}")),
        }
    }
}

impl std::error::Error for CsvError {}

fn detect_delimiter(header: &str) -> char {
    [('\t', header.matches('\t').count()),
        (';', header.matches(';').count()),
        (',', header.matches(',').count())]
    .into_iter()
    .max_by_key(|(_, count)| *count)
    .map(|(delimiter, _)| delimiter)
    .unwrap_or(',')
}

fn clean(field: &str) -> &str {
    field.trim().trim_matches('"').trim()
}

fn normalize_header(field: &str) -> String {
    clean(field)
        .trim_matches(|c| c == '<' || c == '>')
        .to_ascii_lowercase()
}

/// 一个数字写了几位小数，例如 "2063.10" 是 2 位。
fn decimals(text: &str) -> u8 {
    text.split_once('.')
        .map_or(0, |(_, fraction)| fraction.len().min(8) as u8)
}

/// 逐行解析器。先用表头建出来，再一行行喂；可以边读边用，不必把整个文件装进内存。
pub struct RowParser {
    delimiter: char,
    date: Option<usize>,
    time: usize,
    /// 时间列的表头是 `time_ms`：里面一定是毫秒时间戳，不用猜。
    time_is_millis: bool,
    bid: usize,
    ask: usize,
    last_bid: Option<f64>,
    last_ask: Option<f64>,
    /// 目前见过的价格里，小数位最多的是几位。导入后用它当这个品种的小数位数。
    digits: u8,
}

impl RowParser {
    /// 用表头那一行建解析器。
    pub fn from_header(header_line: &str) -> Result<Self, CsvError> {
        let header_line = header_line.trim_start_matches('\u{feff}');
        if header_line.trim().is_empty() {
            return Err(CsvError::Empty);
        }
        let delimiter = detect_delimiter(header_line);
        let header: Vec<String> = header_line.split(delimiter).map(normalize_header).collect();
        let position =
            |names: &[&str]| header.iter().position(|field| names.contains(&field.as_str()));
        let bid = position(&["bid"]).ok_or(CsvError::MissingColumn("bid"))?;
        let ask = position(&["ask"]).ok_or(CsvError::MissingColumn("ask"))?;
        let date = position(&["date"]);
        let time = position(&["time", "timestamp", "gmt time", "datetime", "time_ms"])
            .or(date)
            .ok_or(CsvError::MissingColumn("time"))?;
        Ok(Self {
            delimiter,
            date: date.filter(|&index| index != time),
            time,
            time_is_millis: header[time] == "time_ms",
            bid,
            ask,
            last_bid: None,
            last_ask: None,
            digits: 0,
        })
    }

    /// 目前见过的价格的最大小数位数。
    pub fn digits(&self) -> u8 {
        self.digits
    }

    /// 解析一行数据。`line_number` 从 1 数，只用来报错。
    ///
    /// 空行返回 `Ok(None)`。开头几行可能只有一侧报价，这时也返回 `Ok(None)`，
    /// 等两侧都出现过才开始出 tick。
    pub fn parse_row(&mut self, line: &str, line_number: usize) -> Result<Option<Tick>, CsvError> {
        if line.trim().is_empty() {
            return Ok(None);
        }
        let fields: Vec<&str> = line.split(self.delimiter).map(clean).collect();
        let bad = |reason: String| CsvError::BadRow {
            line: line_number,
            reason,
        };
        let field = |column: usize| fields.get(column).copied().unwrap_or("");

        let time_text = match self.date {
            Some(date) => format!("{} {}", field(date), field(self.time)),
            None => field(self.time).to_string(),
        };
        let parsed_time = if self.time_is_millis {
            time_text.trim().parse::<i64>().ok()
        } else {
            parse_datetime(&time_text)
        };
        let time_ms =
            parsed_time.ok_or_else(|| bad(tr!("时间 \"{time_text}\" 无法识别", "cannot read the time \"{time_text}\"")))?;

        let mut digits = self.digits;
        let mut parse_price = |text: &str, name: &str| -> Result<Option<f64>, CsvError> {
            if text.is_empty() {
                return Ok(None);
            }
            match text.parse::<f64>() {
                Ok(value) if value.is_finite() && value > 0.0 => {
                    digits = digits.max(decimals(text));
                    Ok(Some(value))
                }
                _ => Err(bad(tr!("{name} 价格 \"{text}\" 无法识别", "cannot read the {name} price \"{text}\""))),
            }
        };
        let bid = parse_price(field(self.bid), "bid")?;
        let ask = parse_price(field(self.ask), "ask")?;
        self.digits = digits;
        if let Some(bid) = bid {
            self.last_bid = Some(bid);
        }
        if let Some(ask) = ask {
            self.last_ask = Some(ask);
        }
        Ok(match (self.last_bid, self.last_ask) {
            (Some(bid), Some(ask)) => Some(Tick::new(time_ms, bid, ask)),
            _ => None,
        })
    }
}

/// 解析整份 CSV 文本，返回按时间排好序的 tick。适合小文件和测试；大文件用
/// [`crate::import::import_csv_file`] 边读边写。
pub fn parse_ticks_csv(text: &str) -> Result<Vec<Tick>, CsvError> {
    parse_ticks_csv_with_digits(text).map(|(ticks, _)| ticks)
}

/// 同 [`parse_ticks_csv`]，另外返回价格的小数位数。
pub fn parse_ticks_csv_with_digits(text: &str) -> Result<(Vec<Tick>, u8), CsvError> {
    let mut lines = text
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty());
    let (_, header_line) = lines.next().ok_or(CsvError::Empty)?;
    let mut parser = RowParser::from_header(header_line)?;
    let mut ticks = Vec::new();
    for (index, line) in lines {
        if let Some(tick) = parser.parse_row(line, index + 1)? {
            ticks.push(tick);
        }
    }
    ticks.sort_by_key(|tick| tick.time_ms);
    Ok((ticks, parser.digits()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::to_time_ms;

    #[test]
    fn parses_mt5_export_and_carries_missing_sides_forward() {
        let text = "<DATE>\t<TIME>\t<BID>\t<ASK>\t<LAST>\t<VOLUME>\t<FLAGS>\n\
                    2024.01.02\t01:00:00.100\t2063.10\t2063.40\t\t\t6\n\
                    2024.01.02\t01:00:00.350\t2063.15\t\t\t\t2\n\
                    2024.01.02\t01:00:01.000\t\t2063.50\t\t\t4\n";
        let ticks = parse_ticks_csv(text).unwrap();
        assert_eq!(
            ticks,
            vec![
                Tick::new(to_time_ms(2024, 1, 2, 1, 0, 0, 100), 2063.10, 2063.40),
                Tick::new(to_time_ms(2024, 1, 2, 1, 0, 0, 350), 2063.15, 2063.40),
                Tick::new(to_time_ms(2024, 1, 2, 1, 0, 1, 0), 2063.15, 2063.50),
            ]
        );
    }

    #[test]
    fn parses_exness_archive_format() {
        let text = "\"Exness\",\"Symbol\",\"Timestamp\",\"Bid\",\"Ask\"\n\
                    \"exness\",\"XAUUSD\",\"2024-01-02 01:00:00.100Z\",2063.1,2063.4\n";
        let ticks = parse_ticks_csv(text).unwrap();
        assert_eq!(
            ticks,
            vec![Tick::new(to_time_ms(2024, 1, 2, 1, 0, 0, 100), 2063.1, 2063.4)]
        );
    }

    #[test]
    fn parses_dukascopy_export_with_ask_before_bid() {
        let text = "Gmt time,Ask,Bid,AskVolume,BidVolume\n\
                    02.01.2024 01:00:00.100,2063.4,2063.1,0.5,0.7\n";
        let ticks = parse_ticks_csv(text).unwrap();
        assert_eq!(ticks[0].bid, 2063.1);
        assert_eq!(ticks[0].ask, 2063.4);
        assert_eq!(ticks[0].time_ms, to_time_ms(2024, 1, 2, 1, 0, 0, 100));
    }

    #[test]
    fn parses_generic_csv_with_millisecond_timestamps_and_sorts() {
        let text = "time_ms;bid;ask\n2000;10.5;10.7\n1000;10.0;10.2\n";
        let ticks = parse_ticks_csv(text).unwrap();
        assert_eq!(ticks[0].time_ms, 1000);
        assert_eq!(ticks[1].time_ms, 2000);
    }

    #[test]
    fn skips_leading_rows_until_both_sides_are_known() {
        let text = "time_ms,bid,ask\n1000,10.0,\n2000,,10.2\n";
        let ticks = parse_ticks_csv(text).unwrap();
        assert_eq!(ticks, vec![Tick::new(2000, 10.0, 10.2)]);
    }

    #[test]
    fn reports_what_is_wrong() {
        assert_eq!(parse_ticks_csv(""), Err(CsvError::Empty));
        assert_eq!(
            parse_ticks_csv("time,price\n1,2\n"),
            Err(CsvError::MissingColumn("bid"))
        );
        let error = parse_ticks_csv("time,bid,ask\nnot-a-time,1,2\n").unwrap_err();
        assert!(matches!(error, CsvError::BadRow { line: 2, .. }), "{error}");
        let error = parse_ticks_csv("time_ms,bid,ask\n1000,abc,2\n").unwrap_err();
        assert!(matches!(error, CsvError::BadRow { line: 2, .. }), "{error}");
    }

    #[test]
    fn digits_come_from_the_most_precise_price_seen() {
        let (_, digits) =
            parse_ticks_csv_with_digits("time_ms,bid,ask\n1000,1.08512,1.0852\n2000,1.1,1.2\n")
                .unwrap();
        assert_eq!(digits, 5);
        let (_, digits) = parse_ticks_csv_with_digits("time_ms,bid,ask\n1000,2063,2064\n").unwrap();
        assert_eq!(digits, 0);
    }

    #[test]
    fn the_row_parser_can_be_fed_line_by_line() {
        let mut parser = RowParser::from_header("time_ms,bid,ask").unwrap();
        assert_eq!(parser.parse_row("", 2), Ok(None));
        assert_eq!(parser.parse_row("1000,10.0,", 3), Ok(None));
        assert_eq!(
            parser.parse_row("2000,,10.25", 4),
            Ok(Some(Tick::new(2000, 10.0, 10.25)))
        );
        assert_eq!(parser.digits(), 2);
        assert!(RowParser::from_header("   ").is_err());
    }
}
