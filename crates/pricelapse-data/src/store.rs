//! 打开 tick 文件：不把整份数据读进内存，而是把文件映射进来，用到哪块系统才去读哪块。
//!
//! 同时管理 1 分钟索引文件（`.idx`）：索引建一次要把数据从头扫一遍，所以建好后存在
//! tick 文件旁边，下次直接读。

use pricelapse_core::i18n::*;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use memmap2::Mmap;
use pricelapse_core::{Bar, MinuteIndex, Tick, TickSource};

use crate::file::{HEADER_SIZE, MAGIC, RECORD_SIZE};

const INDEX_MAGIC: &[u8; 8] = b"PLINDEX1";
const INDEX_RECORD_SIZE: usize = 56;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// 映射进内存的 tick 文件。
pub struct MappedTicks {
    map: Mmap,
    count: usize,
}

impl MappedTicks {
    /// 打开并校验一个 tick 文件。
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        // 安全性：映射期间文件不能被别的程序截短或改写，否则读到的内容会变甚至崩溃。
        // 程序自己只在导入时写这些文件，而且导入前会先放开对同名文件的映射。
        let map = unsafe { Mmap::map(&file)? };
        if map.len() < HEADER_SIZE {
            return Err(invalid(pick("文件太短，不是 Pricelapse 的 tick 文件", "The file is too short to be a Pricelapse tick file")));
        }
        if &map[..8] != MAGIC {
            return Err(invalid(pick("文件头不对，不是 Pricelapse 的 tick 文件", "Wrong file header: not a Pricelapse tick file")));
        }
        let count = u64::from_le_bytes(map[8..16].try_into().unwrap()) as usize;
        let expected = count
            .checked_mul(RECORD_SIZE)
            .and_then(|bytes| bytes.checked_add(HEADER_SIZE));
        if expected != Some(map.len()) {
            return Err(invalid(pick("文件长度和记录条数对不上，可能已损坏", "The file length does not match its record count; it may be damaged")));
        }
        Ok(Self { map, count })
    }
}

impl TickSource for MappedTicks {
    fn ticks(&self) -> &[Tick] {
        // 安全性：
        // - `open` 已经校验过文件长度正好是 16 字节的头加 `count` 条 24 字节的记录；
        // - 映射的起始地址按内存页对齐，加 16 之后仍然是 8 的倍数，满足 `Tick` 的对齐要求；
        // - `Tick` 是 `repr(C)` 的三个 8 字节字段，任何字节组合都是合法的值；
        // - 只在小端机器上走这条路（见 `open_ticks`），所以字节顺序和文件一致。
        unsafe {
            std::slice::from_raw_parts(
                self.map.as_ptr().add(HEADER_SIZE) as *const Tick,
                self.count,
            )
        }
    }
}

/// 打开一个 tick 文件。小端机器上直接映射；大端机器上字节顺序和文件不一样，只能老老实实读进内存。
pub fn open_ticks(path: &Path) -> io::Result<Arc<dyn TickSource>> {
    if cfg!(target_endian = "little") {
        Ok(Arc::new(MappedTicks::open(path)?))
    } else {
        Ok(Arc::new(crate::file::read_ticks(path)?))
    }
}

/// 索引文件放在 tick 文件旁边，文件名多一个 `.idx`。
pub fn index_path(ticks_path: &Path) -> PathBuf {
    let mut name = ticks_path.as_os_str().to_owned();
    name.push(".idx");
    PathBuf::from(name)
}

pub fn write_index(path: &Path, index: &MinuteIndex) -> io::Result<()> {
    let mut writer = BufWriter::new(File::create(path)?);
    writer.write_all(INDEX_MAGIC)?;
    writer.write_all(&index.tick_count.to_le_bytes())?;
    writer.write_all(&(index.bars.len() as u64).to_le_bytes())?;
    for (bar, first_tick) in index.bars.iter().zip(&index.first_tick) {
        writer.write_all(&bar.open_time_ms.to_le_bytes())?;
        for price in [bar.open, bar.high, bar.low, bar.close] {
            writer.write_all(&price.to_le_bytes())?;
        }
        writer.write_all(&(bar.ticks as u64).to_le_bytes())?;
        writer.write_all(&first_tick.to_le_bytes())?;
    }
    writer.flush()
}

pub fn read_index(path: &Path) -> io::Result<MinuteIndex> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut header = [0u8; 24];
    reader
        .read_exact(&mut header)
        .map_err(|_| invalid(pick("索引文件太短", "The index file is too short")))?;
    if &header[..8] != INDEX_MAGIC {
        return Err(invalid(pick("索引文件头不对", "Wrong index file header")));
    }
    let tick_count = u64::from_le_bytes(header[8..16].try_into().unwrap());
    let bar_count = u64::from_le_bytes(header[16..24].try_into().unwrap()) as usize;
    let mut body = Vec::new();
    reader.read_to_end(&mut body)?;
    if Some(body.len()) != bar_count.checked_mul(INDEX_RECORD_SIZE) {
        return Err(invalid(pick("索引文件长度对不上", "The index file length does not match")));
    }
    let field = |record: &[u8], position: usize| -> [u8; 8] {
        record[position * 8..position * 8 + 8].try_into().unwrap()
    };
    let mut index = MinuteIndex {
        bars: Vec::with_capacity(bar_count),
        first_tick: Vec::with_capacity(bar_count),
        tick_count,
    };
    for record in body.chunks_exact(INDEX_RECORD_SIZE) {
        index.bars.push(Bar {
            open_time_ms: i64::from_le_bytes(field(record, 0)),
            open: f64::from_le_bytes(field(record, 1)),
            high: f64::from_le_bytes(field(record, 2)),
            low: f64::from_le_bytes(field(record, 3)),
            close: f64::from_le_bytes(field(record, 4)),
            ticks: u64::from_le_bytes(field(record, 5)) as u32,
        });
        index.first_tick.push(u64::from_le_bytes(field(record, 6)));
    }
    Ok(index)
}

/// 打开一份数据：tick 文件映射进内存，索引有现成的就读，没有（或和数据对不上）就现建一份并存下来。
pub fn open_dataset(path: &Path) -> io::Result<(Arc<dyn TickSource>, Arc<MinuteIndex>)> {
    let ticks = open_ticks(path)?;
    let index_file = index_path(path);
    let stored = read_index(&index_file)
        .ok()
        .filter(|index| index.tick_count == ticks.ticks().len() as u64);
    let index = match stored {
        Some(index) => index,
        None => {
            let index = MinuteIndex::build(ticks.ticks());
            // 索引存不下来不影响使用，只是下次打开要再建一次。
            let _ = write_index(&index_file, &index);
            index
        }
    };
    Ok((ticks, Arc::new(index)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::demo_ticks;
    use crate::file::write_ticks;

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("pricelapse-store-{}-{name}", std::process::id()));
        path
    }

    #[test]
    fn a_mapped_file_reads_back_exactly_what_was_written() {
        let ticks = demo_ticks(1);
        let path = temp_path("mapped.plt");
        write_ticks(&path, &ticks).unwrap();
        let mapped = MappedTicks::open(&path).unwrap();
        assert_eq!(mapped.ticks(), ticks.as_slice());
        drop(mapped);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn an_empty_file_maps_to_no_ticks() {
        let path = temp_path("empty.plt");
        write_ticks(&path, &[]).unwrap();
        let mapped = MappedTicks::open(&path).unwrap();
        assert!(mapped.ticks().is_empty());
        drop(mapped);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn broken_files_are_rejected_instead_of_mapped() {
        let path = temp_path("broken.plt");
        std::fs::write(&path, b"short").unwrap();
        assert!(MappedTicks::open(&path).is_err());
        std::fs::write(&path, b"this is definitely not a tick file").unwrap();
        assert!(MappedTicks::open(&path).is_err());
        // 记录条数和文件长度对不上
        write_ticks(&path, &demo_ticks(1)[..10]).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 7]).unwrap();
        assert!(MappedTicks::open(&path).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn the_index_survives_a_round_trip() {
        let ticks = demo_ticks(1);
        let index = MinuteIndex::build(&ticks);
        let path = temp_path("index.idx");
        write_index(&path, &index).unwrap();
        assert_eq!(read_index(&path).unwrap(), index);
        std::fs::write(&path, b"garbage").unwrap();
        assert!(read_index(&path).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn open_dataset_builds_the_index_once_and_rebuilds_it_when_stale() {
        let ticks = demo_ticks(1);
        let path = temp_path("dataset.plt");
        let index_file = index_path(&path);
        let _ = std::fs::remove_file(&index_file);
        write_ticks(&path, &ticks).unwrap();

        let (source, index) = open_dataset(&path).unwrap();
        assert_eq!(source.ticks().len(), ticks.len());
        assert_eq!(*index, MinuteIndex::build(&ticks));
        assert!(index_file.exists(), "the index should be saved next to the data");
        drop(source);

        // 数据换了一份（条数不同），旧索引对不上：应该重建，而不是拿旧的凑合
        let shorter = &ticks[..ticks.len() / 2];
        write_ticks(&path, shorter).unwrap();
        let (source, index) = open_dataset(&path).unwrap();
        assert_eq!(index.tick_count as usize, shorter.len());
        assert_eq!(*index, MinuteIndex::build(shorter));
        drop(source);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(&index_file).unwrap();
    }
}
