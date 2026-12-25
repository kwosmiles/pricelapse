//! Pricelapse 自己的 tick 文件格式（扩展名 `.plt`）。
//!
//! 结构很简单，方便以后按块读取和内存映射：
//!
//! ```text
//! 8 字节  魔数 "PLTICK01"
//! 8 字节  tick 条数（小端 u64）
//! 每条 24 字节：时间毫秒（小端 i64）、bid（小端 f64）、ask（小端 f64）
//! ```

use pricelapse_core::i18n::*;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use pricelapse_core::Tick;

pub(crate) const MAGIC: &[u8; 8] = b"PLTICK01";
pub(crate) const HEADER_SIZE: usize = 16;
pub(crate) const RECORD_SIZE: usize = 24;

pub fn write_ticks(path: &Path, ticks: &[Tick]) -> io::Result<()> {
    let mut writer = BufWriter::new(File::create(path)?);
    writer.write_all(MAGIC)?;
    writer.write_all(&(ticks.len() as u64).to_le_bytes())?;
    for tick in ticks {
        writer.write_all(&tick.time_ms.to_le_bytes())?;
        writer.write_all(&tick.bid.to_le_bytes())?;
        writer.write_all(&tick.ask.to_le_bytes())?;
    }
    writer.flush()
}

pub fn read_ticks(path: &Path) -> io::Result<Vec<Tick>> {
    let invalid = |message: &str| io::Error::new(io::ErrorKind::InvalidData, message.to_string());
    let mut reader = BufReader::new(File::open(path)?);
    let mut header = [0u8; 16];
    reader
        .read_exact(&mut header)
        .map_err(|_| invalid(pick("文件太短，不是 Pricelapse 的 tick 文件", "The file is too short to be a Pricelapse tick file")))?;
    if &header[..8] != MAGIC {
        return Err(invalid(pick("文件头不对，不是 Pricelapse 的 tick 文件", "Wrong file header: not a Pricelapse tick file")));
    }
    let count = u64::from_le_bytes(header[8..16].try_into().unwrap()) as usize;

    let mut body = Vec::new();
    reader.read_to_end(&mut body)?;
    if body.len() != count * RECORD_SIZE {
        return Err(invalid(pick("文件长度和记录条数对不上，可能已损坏", "The file length does not match its record count; it may be damaged")));
    }
    let ticks = body
        .chunks_exact(RECORD_SIZE)
        .map(|record| Tick {
            time_ms: i64::from_le_bytes(record[0..8].try_into().unwrap()),
            bid: f64::from_le_bytes(record[8..16].try_into().unwrap()),
            ask: f64::from_le_bytes(record[16..24].try_into().unwrap()),
        })
        .collect();
    Ok(ticks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("pricelapse-test-{}-{name}", std::process::id()));
        path
    }

    #[test]
    fn ticks_survive_a_round_trip() {
        let ticks = vec![
            Tick::new(1_704_164_645_678, 2063.10, 2063.40),
            Tick::new(1_704_164_645_900, 2063.15, 2063.41),
        ];
        let path = temp_path("roundtrip.plt");
        write_ticks(&path, &ticks).unwrap();
        let loaded = read_ticks(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded, ticks);
    }

    #[test]
    fn an_empty_list_round_trips() {
        let path = temp_path("empty.plt");
        write_ticks(&path, &[]).unwrap();
        let loaded = read_ticks(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(loaded.is_empty());
    }

    #[test]
    fn rejects_files_that_are_not_ours_or_are_truncated() {
        let path = temp_path("garbage.plt");
        std::fs::write(&path, b"this is not a tick file at all").unwrap();
        let error = read_ticks(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        write_ticks(&path, &[Tick::new(1, 1.0, 2.0), Tick::new(2, 1.0, 2.0)]).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 5]).unwrap();
        let error = read_ticks(&path).unwrap_err();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
