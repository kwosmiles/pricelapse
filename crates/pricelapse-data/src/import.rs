//! 把 CSV 导入成 tick 文件。
//!
//! 边读边写：一行行读 CSV，解析出一个 tick 就写一个，不把整个文件装进内存，
//! 所以几个 G 的导出文件也能导。导完顺手把 1 分钟索引建好存下来。

use pricelapse_core::i18n::*;
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use pricelapse_core::{MinuteIndex, TimeMs};

use crate::csv::{CsvError, RowParser, parse_ticks_csv_with_digits};
use crate::file::{MAGIC, write_ticks};
use crate::store::{index_path, open_ticks, write_index};

/// 时间不是递增的文件要整份读进内存排序；超过这个大小就不这么做了。
const SORT_IN_MEMORY_LIMIT: u64 = 1 << 30;

#[derive(Debug)]
pub enum ImportError {
    Io(io::Error),
    Csv(CsvError),
    /// 文件里一个 tick 都没解析出来。
    NoTicks,
    /// 时间不是递增的，而且文件太大，没法在内存里排序。
    Unsorted { line: usize },
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::Io(error) => write!(f, "{}", tr!("读写文件失败：{error}", "File read/write failed: {error}")),
            ImportError::Csv(error) => write!(f, "{error}"),
            ImportError::NoTicks => write!(f, "{}", tr!("文件里没有解析出任何 tick", "No ticks could be read from the file")),
            ImportError::Unsorted { line } => write!(
                f,
                "{}", tr!("第 {line} 行的时间比上一行早。时间不是递增的文件要先排序才能导入，这个文件太大，没法在内存里排", "Line {line} is earlier than the line before it. A file that is not in time order has to be sorted before import, and this one is too large to sort in memory"
            )),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<io::Error> for ImportError {
    fn from(error: io::Error) -> Self {
        ImportError::Io(error)
    }
}

impl From<CsvError> for ImportError {
    fn from(error: CsvError) -> Self {
        ImportError::Csv(error)
    }
}

/// 导入的结果。
#[derive(Clone, Debug, PartialEq)]
pub struct ImportSummary {
    pub ticks: u64,
    /// 价格的小数位数，从数据里看出来的。
    pub digits: u8,
    pub first_time_ms: TimeMs,
    pub last_time_ms: TimeMs,
}

enum Streamed {
    Done(ImportSummary),
    /// 第几行的时间比上一行早。
    OutOfOrder(usize),
}

fn stream(csv_path: &Path, ticks_path: &Path) -> Result<Streamed, ImportError> {
    let mut reader = BufReader::with_capacity(1 << 20, File::open(csv_path)?);
    let mut line = String::new();
    let mut line_number = 0usize;

    // 找到第一行非空的当表头。
    let mut parser = loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err(CsvError::Empty.into());
        }
        line_number += 1;
        if !line.trim().is_empty() {
            break RowParser::from_header(line.trim_end_matches(['\r', '\n']))?;
        }
    };

    let mut writer = BufWriter::with_capacity(1 << 20, File::create(ticks_path)?);
    writer.write_all(MAGIC)?;
    // 条数要读完才知道，先占个位置，最后回来填。
    writer.write_all(&0u64.to_le_bytes())?;

    let mut count = 0u64;
    let mut first_time_ms = 0;
    let mut last_time_ms = TimeMs::MIN;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        line_number += 1;
        let Some(tick) = parser.parse_row(line.trim_end_matches(['\r', '\n']), line_number)?
        else {
            continue;
        };
        if tick.time_ms < last_time_ms {
            return Ok(Streamed::OutOfOrder(line_number));
        }
        if count == 0 {
            first_time_ms = tick.time_ms;
        }
        last_time_ms = tick.time_ms;
        writer.write_all(&tick.time_ms.to_le_bytes())?;
        writer.write_all(&tick.bid.to_le_bytes())?;
        writer.write_all(&tick.ask.to_le_bytes())?;
        count += 1;
    }
    if count == 0 {
        return Err(ImportError::NoTicks);
    }
    let mut file = writer.into_inner().map_err(|error| error.into_error())?;
    file.seek(SeekFrom::Start(8))?;
    file.write_all(&count.to_le_bytes())?;
    file.flush()?;
    Ok(Streamed::Done(ImportSummary {
        ticks: count,
        digits: parser.digits(),
        first_time_ms,
        last_time_ms,
    }))
}

/// 把 `csv_path` 导入成 `ticks_path`，并在旁边写好 1 分钟索引。
///
/// 导入失败时不会留下半截的 tick 文件。
pub fn import_csv_file(csv_path: &Path, ticks_path: &Path) -> Result<ImportSummary, ImportError> {
    let result = import_ticks(csv_path, ticks_path);
    if result.is_err() {
        let _ = std::fs::remove_file(ticks_path);
        let _ = std::fs::remove_file(index_path(ticks_path));
    }
    result
}

fn import_ticks(csv_path: &Path, ticks_path: &Path) -> Result<ImportSummary, ImportError> {
    let summary = match stream(csv_path, ticks_path)? {
        Streamed::Done(summary) => summary,
        Streamed::OutOfOrder(line) => {
            // 时间不是递增的：文件不大就整份读进来排序。
            if std::fs::metadata(csv_path)?.len() > SORT_IN_MEMORY_LIMIT {
                return Err(ImportError::Unsorted { line });
            }
            let text = std::fs::read_to_string(csv_path)?;
            let (ticks, digits) = parse_ticks_csv_with_digits(&text)?;
            let (Some(first), Some(last)) = (ticks.first(), ticks.last()) else {
                return Err(ImportError::NoTicks);
            };
            let summary = ImportSummary {
                ticks: ticks.len() as u64,
                digits,
                first_time_ms: first.time_ms,
                last_time_ms: last.time_ms,
            };
            write_ticks(ticks_path, &ticks)?;
            summary
        }
    };
    // 建索引：把刚写好的文件映射进来扫一遍。
    let source = open_ticks(ticks_path)?;
    let index = MinuteIndex::build(source.ticks());
    drop(source);
    write_index(&index_path(ticks_path), &index)?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::read_ticks;
    use crate::store::read_index;
    use crate::time::to_time_ms;
    use std::path::PathBuf;

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("pricelapse-import-{}-{name}", std::process::id()));
        path
    }

    fn import(name: &str, csv: &str) -> (Result<ImportSummary, ImportError>, PathBuf) {
        let csv_path = temp_path(&format!("{name}.csv"));
        let ticks_path = temp_path(&format!("{name}.plt"));
        std::fs::write(&csv_path, csv).unwrap();
        let result = import_csv_file(&csv_path, &ticks_path);
        std::fs::remove_file(&csv_path).unwrap();
        (result, ticks_path)
    }

    fn cleanup(ticks_path: &Path) {
        let _ = std::fs::remove_file(ticks_path);
        let _ = std::fs::remove_file(index_path(ticks_path));
    }

    #[test]
    fn a_sorted_file_is_streamed_into_ticks_and_an_index() {
        let csv = "<DATE>\t<TIME>\t<BID>\t<ASK>\r\n\
                   2024.01.02\t01:00:00.100\t2063.10\t2063.40\r\n\
                   \r\n\
                   2024.01.02\t01:00:30.000\t2063.155\t\r\n\
                   2024.01.02\t01:01:05.000\t\t2063.50\r\n";
        let (result, ticks_path) = import("sorted", csv);
        let summary = result.unwrap();
        assert_eq!(summary.ticks, 3);
        assert_eq!(summary.digits, 3);
        assert_eq!(summary.first_time_ms, to_time_ms(2024, 1, 2, 1, 0, 0, 100));
        assert_eq!(summary.last_time_ms, to_time_ms(2024, 1, 2, 1, 1, 5, 0));

        let ticks = read_ticks(&ticks_path).unwrap();
        assert_eq!(ticks.len(), 3);
        assert_eq!(ticks[1].ask, 2063.40, "the missing ask is carried forward");
        // 索引也写好了：两分钟，第二分钟从第 3 个 tick 开始
        let index = read_index(&index_path(&ticks_path)).unwrap();
        assert_eq!(index, MinuteIndex::build(&ticks));
        assert_eq!(index.first_tick, vec![0, 2]);
        cleanup(&ticks_path);
    }

    #[test]
    fn an_unsorted_small_file_is_sorted_in_memory() {
        let csv = "time_ms,bid,ask\n3000,3.0,3.2\n1000,1.0,1.2\n2000,2.0,2.2\n";
        let (result, ticks_path) = import("unsorted", csv);
        let summary = result.unwrap();
        assert_eq!(summary.ticks, 3);
        assert_eq!((summary.first_time_ms, summary.last_time_ms), (1000, 3000));
        let times: Vec<_> = read_ticks(&ticks_path)
            .unwrap()
            .iter()
            .map(|tick| tick.time_ms)
            .collect();
        assert_eq!(times, vec![1000, 2000, 3000]);
        cleanup(&ticks_path);
    }

    #[test]
    fn failures_explain_themselves_and_leave_no_half_written_file() {
        for (name, csv) in [
            ("empty", ""),
            ("no-rows", "time_ms,bid,ask\n"),
            ("no-bid", "time,price\n1,2\n"),
            ("bad-row", "time_ms,bid,ask\n1000,1.0,1.2\nnot-a-number,1,2\n"),
        ] {
            let (result, ticks_path) = import(name, csv);
            let error = result.unwrap_err();
            assert!(!error.to_string().is_empty(), "{name}");
            assert!(!ticks_path.exists(), "{name} left a tick file behind");
            assert!(!index_path(&ticks_path).exists(), "{name} left an index behind");
        }
    }

    #[test]
    fn a_missing_csv_is_an_io_error() {
        let error = import_csv_file(&temp_path("does-not-exist.csv"), &temp_path("never.plt"))
            .unwrap_err();
        assert!(matches!(error, ImportError::Io(_)));
    }
}
