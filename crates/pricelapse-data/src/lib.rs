//! Pricelapse 的行情数据：tick 文件格式、CSV 导入和演示数据。

pub mod csv;
pub mod demo;
pub mod file;
pub mod import;
pub mod store;
pub mod time;
pub mod zone;

pub use csv::{CsvError, parse_ticks_csv};
pub use demo::demo_ticks;
pub use file::{read_ticks, write_ticks};
pub use import::{ImportError, ImportSummary, import_csv_file};
pub use store::{MappedTicks, open_dataset, open_ticks};
pub use zone::Zone;
