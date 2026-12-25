//! 存盘：把账户、回放位置、画线和界面设置写进数据目录里的 `state.json`，下次打开时读回来。
//!
//! 每份数据（一个标的）各有一份：回放放到了哪里、有哪些账户（连同持仓、挂单和成交记录）、
//! 图上画了哪些线。界面设置和品种规格是公共的。

use pricelapse_core::i18n::*;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use pricelapse_core::Instrument;
use pricelapse_engine::{AccountConfig, AccountState};
use serde::{Deserialize, Serialize};

use crate::drawing::Drawing;

/// 存盘文件的格式版本。以后格式变了，靠它认出旧文件。
pub const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedState {
    pub version: u32,
    /// 上次打开的是哪份数据，见 [`crate::state::dataset_key`]。
    pub dataset: String,
    pub ui: SavedUi,
    pub panes: Vec<SavedPane>,
    /// 用户改过规格的品种，按品种代码存。没改过的不在这里，用程序自带的默认规格。
    pub instruments: BTreeMap<String, Instrument>,
    /// 每份数据的回放位置、账户和画线。
    pub sessions: BTreeMap<String, SavedSession>,
}

impl Default for SavedState {
    fn default() -> Self {
        Self {
            version: VERSION,
            dataset: String::new(),
            ui: SavedUi::default(),
            panes: Vec::new(),
            instruments: BTreeMap::new(),
            sessions: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedUi {
    /// 界面语言：`zh` 或 `en`。
    pub language: String,
    /// 显示时区，例如 `UTC+8`、`new_york`。
    pub timezone: String,
    pub dark: bool,
    pub grid: bool,
    pub red_rises: bool,
    pub layout: usize,
    pub trade_markers: bool,
    pub blind: bool,
    pub blind_anchor_ms: i64,
}

impl Default for SavedUi {
    fn default() -> Self {
        Self {
            language: Language::default().key().to_string(),
            timezone: "UTC".to_string(),
            dark: true,
            grid: true,
            red_rises: false,
            layout: 1,
            trade_markers: true,
            blind: false,
            blind_anchor_ms: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedPane {
    /// 周期的写法，例如 `M5`。
    pub timeframe: String,
    #[serde(default)]
    pub indicators: Vec<SavedIndicator>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedIndicator {
    /// 指标在命令里的名字，例如 `ma`。
    pub name: String,
    #[serde(default)]
    pub params: Vec<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedSession {
    /// 存盘时这份数据一共有多少个 tick。读盘时数目对不上，说明数据被换过。
    pub tick_count: u64,
    /// 回放到了第几个 tick。
    pub revealed: u64,
    /// 回放到的时间。数据被换过时按它找位置。
    pub time_ms: Option<i64>,
    pub speed: f64,
    /// 回放粒度：`tick` 或 `minute`。
    pub unit: String,
    /// 当前账户是第几个（从 0 数）。
    pub active: usize,
    pub accounts: Vec<SavedAccount>,
    pub drawings: Vec<Drawing>,
    pub next_drawing_id: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedAccount {
    pub name: String,
    pub config: AccountConfig,
    pub state: AccountState,
}

/// 存盘文件的位置。
pub fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("state.json")
}

/// 写存盘文件。先写到旁边的临时文件再改名，写到一半断电也不会把原来的文件弄坏。
pub fn write(path: &Path, saved: &SavedState) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(saved)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path)
}

/// 读存盘文件。文件不存在返回 `Ok(None)`；存在但读不懂返回错误。
pub fn read(path: &Path) -> Result<Option<SavedState>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(tr!("读取 {} 失败：{error}", "Could not read {}: {error}", path.display())),
    };
    let saved: SavedState = serde_json::from_str(&text)
        .map_err(|error| tr!("{} 的内容读不懂：{error}", "Could not understand {}: {error}", path.display()))?;
    if saved.version > VERSION {
        return Err(tr!(
            "{} 是更新版本的程序存的（格式版本 {}），这个版本读不了", "{} was saved by a newer version of the app (format version {}); this version cannot read it",
            path.display(),
            saved.version
        ));
    }
    Ok(Some(saved))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("pricelapse-persist-{}-{name}", std::process::id()));
        path
    }

    #[test]
    fn a_missing_file_is_not_an_error() {
        assert_eq!(read(&temp_path("missing.json")), Ok(None));
    }

    #[test]
    fn what_is_written_reads_back_the_same() {
        let path = temp_path("round-trip.json");
        let mut saved = SavedState {
            dataset: "demo:XAUUSD".to_string(),
            ..SavedState::default()
        };
        saved.ui.layout = 4;
        saved.panes.push(SavedPane {
            timeframe: "H1".to_string(),
            indicators: vec![SavedIndicator {
                name: "boll".to_string(),
                params: vec![20.0, 2.5],
            }],
        });
        saved.instruments.insert("EURUSD".to_string(), Instrument::preset("EURUSD"));
        saved.sessions.insert(
            "demo:XAUUSD".to_string(),
            SavedSession {
                tick_count: 1000,
                revealed: 600,
                time_ms: Some(1_700_000_000_000),
                speed: 60.0,
                unit: "minute".to_string(),
                active: 0,
                accounts: vec![SavedAccount {
                    name: "账户 1".to_string(),
                    // 杠杆无限在 JSON 里写不出来，要能照样存、照样读
                    config: AccountConfig {
                        leverage: f64::INFINITY,
                        ..AccountConfig::default()
                    },
                    state: AccountState {
                        balance: 12_345.5,
                        positions: Vec::new(),
                        pending: Vec::new(),
                        history: Vec::new(),
                        next_id: 7,
                    },
                }],
                drawings: Vec::new(),
                next_drawing_id: 1,
            },
        );
        write(&path, &saved).unwrap();
        assert_eq!(read(&path).unwrap(), Some(saved));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn unreadable_or_newer_files_are_reported() {
        let path = temp_path("broken.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert!(read(&path).is_err());
        std::fs::write(&path, r#"{"version": 999}"#).unwrap();
        assert!(read(&path).unwrap_err().contains("更新版本"));
        // 字段不全的旧文件：缺的用默认值补上，不报错
        std::fs::write(&path, r#"{"version": 1, "ui": {"dark": false}}"#).unwrap();
        let saved = read(&path).unwrap().unwrap();
        assert!(!saved.ui.dark);
        assert!(saved.ui.grid);
        assert!(saved.sessions.is_empty());
        std::fs::remove_file(&path).unwrap();
    }
}
