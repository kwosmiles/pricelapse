//! 程序的全部状态，以及唯一的命令入口 [`AppState::execute`]。
//!
//! 界面上的每个按钮、本地接口收到的每条请求，最后都变成一条 JSON 命令交给 `execute`。
//! 这样"界面能做的事，接口都能做"是结构上保证的，不靠两边各写一遍。

use pricelapse_core::i18n::*;
use pricelapse_core::i18n::text as bilingual;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pricelapse_core::{Bar, Instrument, MS_PER_DAY, MinuteIndex, TickSource, Timeframe};
use pricelapse_data::Zone;
use pricelapse_engine::{
    AccountConfig, OrderKind, OrderRequest, Reject, Session, Settlement, Side, SpreadMode,
    StepUnit, TradeReport,
};
use serde_json::{Value, json};

use crate::drawing::{Drawing, DrawingKind, MAX_DRAWINGS};
use crate::persist::{
    self, SavedAccount, SavedIndicator, SavedPane, SavedSession, SavedState, SavedUi,
};

/// 可选的回放速度（相对真实时间的倍数）。
pub const SPEEDS: [f64; 12] = [
    1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0, 14400.0,
];

/// 一个窗格里最多同时显示多少个指标。
pub const MAX_INDICATORS: usize = 5;

/// 指标的一个参数：名字、默认值、允许的范围。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamSpec {
    /// 命令里用的名字，例如 `period`。
    pub key: &'static str,
    /// 给人看的名字，例如"周期"。
    pub label: Text,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    /// 是否必须是整数。周期类参数是，布林带的倍数不是。
    pub integer: bool,
}

const fn period(key: &'static str, label: Text, default: f64) -> ParamSpec {
    ParamSpec {
        key,
        label,
        default,
        min: 1.0,
        max: 2000.0,
        integer: true,
    }
}

/// 可以加到图表上的指标种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndicatorKind {
    Ma,
    Ema,
    Boll,
    Rsi,
    Macd,
    Stoch,
    Adx,
    Atr,
}

impl IndicatorKind {
    pub const ALL: [IndicatorKind; 8] = [
        IndicatorKind::Ma,
        IndicatorKind::Ema,
        IndicatorKind::Boll,
        IndicatorKind::Rsi,
        IndicatorKind::Macd,
        IndicatorKind::Stoch,
        IndicatorKind::Adx,
        IndicatorKind::Atr,
    ];

    /// 不带参数的名字，例如 `MA`。
    pub fn name(self) -> &'static str {
        match self {
            IndicatorKind::Ma => "MA",
            IndicatorKind::Ema => "EMA",
            IndicatorKind::Boll => "BOLL",
            IndicatorKind::Rsi => "RSI",
            IndicatorKind::Macd => "MACD",
            IndicatorKind::Stoch => "Stoch",
            IndicatorKind::Adx => "ADX",
            IndicatorKind::Atr => "ATR",
        }
    }

    /// 这种指标有哪些参数，以及各自的默认值和范围。
    pub fn params(self) -> &'static [ParamSpec] {
        const MA: [ParamSpec; 1] = [period("period", bilingual("周期", "Period"), 20.0)];
        const EMA: [ParamSpec; 1] = [period("period", bilingual("周期", "Period"), 50.0)];
        const BOLL: [ParamSpec; 2] = [
            period("period", bilingual("周期", "Period"), 20.0),
            ParamSpec {
                key: "width",
                label: bilingual("倍数", "Width"),
                default: 2.0,
                min: 0.1,
                max: 10.0,
                integer: false,
            },
        ];
        const RSI: [ParamSpec; 1] = [period("period", bilingual("周期", "Period"), 14.0)];
        const MACD: [ParamSpec; 3] = [
            period("fast", bilingual("快线", "Fast"), 12.0),
            period("slow", bilingual("慢线", "Slow"), 26.0),
            period("signal", bilingual("信号线", "Signal"), 9.0),
        ];
        const STOCH: [ParamSpec; 3] = [
            period("k", bilingual("K 周期", "%K period"), 5.0),
            period("slowing", bilingual("平滑", "Slowing"), 3.0),
            period("d", bilingual("D 周期", "%D period"), 3.0),
        ];
        const ADX: [ParamSpec; 1] = [period("period", bilingual("周期", "Period"), 14.0)];
        const ATR: [ParamSpec; 1] = [period("period", bilingual("周期", "Period"), 14.0)];
        match self {
            IndicatorKind::Ma => &MA,
            IndicatorKind::Ema => &EMA,
            IndicatorKind::Boll => &BOLL,
            IndicatorKind::Rsi => &RSI,
            IndicatorKind::Macd => &MACD,
            IndicatorKind::Stoch => &STOCH,
            IndicatorKind::Adx => &ADX,
            IndicatorKind::Atr => &ATR,
        }
    }

    /// 命令里用的名字。
    pub fn key(self) -> &'static str {
        match self {
            IndicatorKind::Ma => "ma",
            IndicatorKind::Ema => "ema",
            IndicatorKind::Boll => "boll",
            IndicatorKind::Rsi => "rsi",
            IndicatorKind::Macd => "macd",
            IndicatorKind::Stoch => "stoch",
            IndicatorKind::Adx => "adx",
            IndicatorKind::Atr => "atr",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|indicator| indicator.key().eq_ignore_ascii_case(text))
    }
}

/// 图表上的一个指标：种类加上它自己的参数。同一种指标可以加多个（例如 MA20 和 MA60）。
#[derive(Clone, Debug, PartialEq)]
pub struct Indicator {
    pub kind: IndicatorKind,
    /// 和 [`IndicatorKind::params`] 一一对应。
    pub params: Vec<f64>,
}

/// 参数的显示写法：整数不带小数点，例如 20、2.5。
pub fn format_param(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

impl Indicator {
    /// 用默认参数新建。
    pub fn new(kind: IndicatorKind) -> Self {
        Self {
            kind,
            params: kind.params().iter().map(|spec| spec.default).collect(),
        }
    }

    /// 显示在图上和菜单里的名字，例如 `MA(20)`、`BOLL(20,2)`。
    pub fn label(&self) -> String {
        let params: Vec<String> = self.params.iter().map(|&value| format_param(value)).collect();
        format!("{}({})", self.kind.name(), params.join(","))
    }

    /// 第几个参数，当作周期用（至少为 1）。
    pub fn period(&self, position: usize) -> usize {
        self.params.get(position).copied().unwrap_or(1.0).max(1.0) as usize
    }

    /// 这个指标用到的最长周期，用来决定算指标时要多取多少根历史 K 线。
    pub fn longest_period(&self) -> usize {
        self.kind
            .params()
            .iter()
            .zip(&self.params)
            .filter(|(spec, _)| spec.integer)
            .map(|(_, &value)| value as usize)
            .max()
            .unwrap_or(1)
    }

    /// 检查并设置一个参数。
    pub fn set_param(&mut self, position: usize, value: f64) -> Result<(), String> {
        let spec = self
            .kind
            .params()
            .get(position)
            .ok_or(pick("这个指标没有这个参数", "This indicator has no such parameter"))?;
        if !value.is_finite() {
            return Err(tr!("{}要填一个数字", "{} must be a number", spec.label));
        }
        if spec.integer && value.fract() != 0.0 {
            return Err(tr!("{}要填整数", "{} must be a whole number", spec.label));
        }
        if value < spec.min || value > spec.max {
            return Err(tr!(
                "{}要在 {} 到 {} 之间", "{} must be between {} and {}",
                spec.label,
                format_param(spec.min),
                format_param(spec.max)
            ));
        }
        self.params[position] = value;
        Ok(())
    }

    /// 从命令里读参数：命令里写了哪个就改哪个，没写的保持原样。
    /// 有一个不合法就整体不改，返回原因。
    fn apply_request(&mut self, request: &Value) -> Result<(), String> {
        let mut updated = self.clone();
        for (position, spec) in self.kind.params().iter().enumerate() {
            match request.get(spec.key) {
                None | Some(Value::Null) => {}
                Some(value) => {
                    let value = value
                        .as_f64()
                        .ok_or_else(|| tr!("{}要填一个数字", "{} must be a number", spec.label))?;
                    updated.set_param(position, value)?;
                }
            }
        }
        *self = updated;
        Ok(())
    }

    fn to_json(&self, index: usize) -> Value {
        let params: serde_json::Map<String, Value> = self
            .kind
            .params()
            .iter()
            .zip(&self.params)
            .map(|(spec, &value)| (spec.key.to_string(), json!(value)))
            .collect();
        json!({
            "index": index + 1,
            "name": self.kind.key(),
            "label": self.label(),
            "params": params,
        })
    }
}

/// 一个图表窗格的设置。
#[derive(Clone, Debug, PartialEq)]
pub struct PaneConfig {
    pub timeframe: Timeframe,
    /// 这个窗格上的指标，按添加顺序排列，最多 [`MAX_INDICATORS`] 个。
    pub indicators: Vec<Indicator>,
}

/// 标的列表里的一项。
#[derive(Clone, Debug)]
pub struct Dataset {
    pub symbol: String,
    pub source: DatasetSource,
}

#[derive(Clone, Debug)]
pub enum DatasetSource {
    /// 程序自带的合成数据，不是真实行情。
    Demo,
    /// 导入后保存在数据目录里的 tick 文件。
    File(PathBuf),
}

impl Dataset {
    /// 给人看的说明，例如"演示数据（合成）"。
    pub fn label(&self) -> &'static str {
        match self.source {
            DatasetSource::Demo => pick("演示数据（合成，非真实行情）", "Demo data (synthetic, not real prices)"),
            DatasetSource::File(_) => pick("已导入的数据", "Imported data"),
        }
    }
}

pub struct AppState {
    pub session: Session,
    pub datasets: Vec<Dataset>,
    pub current_dataset: usize,
    /// 界面和接口里的文字时间按哪个时区写。只影响显示和读入，K 线仍按 UTC 切。
    pub zone: Zone,
    pub dark: bool,
    pub grid: bool,
    pub red_rises: bool,
    /// 同时显示几个图表窗格：1、2 或 4。
    pub layout: usize,
    pub panes: [PaneConfig; 4],
    /// 最近一次操作的结果，显示在界面底部。
    pub status: String,
    /// 用户把进度线拖到了这个时刻（毫秒），但还没点"确定"。
    /// 这期间图上这个时刻之后的 K 线画成虚线；点"确定"才真正跳过去。
    pub pending_jump: Option<i64>,
    pub quit_requested: bool,
    /// 本地接口监听的端口；没开起来时是 `None`。
    pub api_port: Option<u16>,
    /// 当前这份数据上的画线。
    pub drawings: Vec<Drawing>,
    next_drawing_id: u64,
    /// 是否在图上标出开仓、平仓的位置。
    pub trade_markers: bool,
    /// 盲测：界面上不显示日期，只显示"第几天 + 几点几分"，免得凭记忆知道后面的行情。
    pub blind: bool,
    /// 盲测时"第 0 天"是哪一刻。
    blind_anchor_ms: i64,
    /// 用户改过规格的品种，按品种代码存。
    instrument_overrides: BTreeMap<String, Instrument>,
    /// 没在用的那些数据各自的回放位置、账户和画线，切回去时恢复。
    stashed: BTreeMap<String, SavedSession>,
    /// 存盘文件的位置。`None` 表示这次运行不存盘（测试里用）。
    pub state_file: Option<PathBuf>,
    /// 数据目录：导入的 tick 文件、存盘文件和导出的报告都在这里。
    pub data_dir: PathBuf,
    /// 上次存盘之后有没有东西变过。
    pub dirty: bool,
}

/// 一份数据在存盘文件里叫什么。演示数据和导入的同名数据要分开记。
pub fn dataset_key(dataset: &Dataset) -> String {
    match &dataset.source {
        DatasetSource::Demo => format!("demo:{}", dataset.symbol),
        DatasetSource::File(_) => format!("file:{}", dataset.symbol),
    }
}

/// 不会改变任何东西的命令，执行完不用存盘。
const READ_ONLY_COMMANDS: [&str; 12] = [
    "help", "state", "history", "report", "equity", "bars", "accounts", "symbols", "drawings",
    "save", "quit", "export_report",
];

fn ok(mut data: Value) -> Value {
    if let Some(object) = data.as_object_mut() {
        object.insert("ok".to_string(), Value::Bool(true));
    }
    data
}

fn fail(message: impl Into<String>) -> Value {
    json!({"ok": false, "error": message.into()})
}

fn number(request: &Value, key: &str) -> Option<f64> {
    request.get(key).and_then(Value::as_f64)
}

/// 取一个可以是"数字或空"的价格字段。字段不存在、是 null、是 0 都算"不设"。
fn optional_price(request: &Value, key: &str) -> Option<f64> {
    number(request, key).filter(|price| *price > 0.0)
}

fn text<'a>(request: &'a Value, key: &str) -> Option<&'a str> {
    request.get(key).and_then(Value::as_str)
}

fn boolean(request: &Value, key: &str) -> Option<bool> {
    match request.get(key)? {
        Value::Bool(value) => Some(*value),
        Value::String(value) => match value.to_ascii_lowercase().as_str() {
            "true" | "on" | "yes" | "1" => Some(true),
            "false" | "off" | "no" | "0" => Some(false),
            _ => None,
        },
        Value::Number(value) => value.as_f64().map(|value| value != 0.0),
        _ => None,
    }
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("PRICELAPSE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("data"))
}

fn side_key(side: Side) -> &'static str {
    match side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

fn bar_json(bar: &Bar, zone: Zone) -> Value {
    json!({
        "time": zone.format(bar.open_time_ms),
        "time_ms": bar.open_time_ms,
        "open": bar.open,
        "high": bar.high,
        "low": bar.low,
        "close": bar.close,
        "ticks": bar.ticks,
    })
}

impl AppState {
    pub fn new() -> Self {
        let mut datasets = vec![Dataset {
            symbol: "XAUUSD".to_string(),
            source: DatasetSource::Demo,
        }];
        datasets.extend(Self::scan_data_dir());
        let session = Self::open_dataset(
            &datasets[0],
            Instrument::preset(&datasets[0].symbol),
            None,
            vec![(pick("账户 1", "Account 1").to_string(), AccountConfig::default())],
            0,
        )
        .expect("the built-in demo dataset always loads");
        Self {
            drawings: Vec::new(),
            next_drawing_id: 1,
            trade_markers: true,
            blind: false,
            blind_anchor_ms: 0,
            instrument_overrides: BTreeMap::new(),
            stashed: BTreeMap::new(),
            state_file: None,
            data_dir: data_dir(),
            dirty: false,
            session,
            datasets,
            current_dataset: 0,
            zone: Zone::UTC,
            dark: true,
            grid: true,
            red_rises: false,
            layout: 1,
            panes: [
                Self::pane(Timeframe::M5),
                Self::pane(Timeframe::M1),
                Self::pane(Timeframe::M15),
                Self::pane(Timeframe::H1),
            ],
            status: pick("就绪", "Ready").to_string(),
            pending_jump: None,
            quit_requested: false,
            api_port: None,
        }
    }

    fn pane(timeframe: Timeframe) -> PaneConfig {
        PaneConfig {
            timeframe,
            indicators: vec![Indicator::new(IndicatorKind::Ma)],
        }
    }

    fn scan_data_dir() -> Vec<Dataset> {
        let Ok(entries) = std::fs::read_dir(data_dir()) else {
            return Vec::new();
        };
        let mut datasets: Vec<Dataset> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension()?.to_str()? != "plt" {
                    return None;
                }
                let symbol = path.file_stem()?.to_str()?.to_string();
                Some(Dataset {
                    symbol,
                    source: DatasetSource::File(path),
                })
            })
            .collect();
        datasets.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        datasets
    }

    /// 程序启动时用：读存盘文件，把上次的账户、回放位置、画线和界面设置恢复出来。
    /// 之后有变化会自动存回同一个文件。
    pub fn load() -> Self {
        let mut state = Self::new();
        let path = persist::state_path(&state.data_dir);
        match persist::read(&path) {
            Ok(Some(saved)) => match state.apply_saved(saved) {
                Ok(()) => state.status = pick("已恢复上次的账户、回放位置和界面设置", "Restored your accounts, replay position and settings from last time").to_string(),
                Err(error) => state.status = tr!("上次的存盘没能完全恢复：{error}", "The saved state could not be fully restored: {error}"),
            },
            Ok(None) => {}
            Err(error) => {
                // 读不懂的文件留一份，免得被接下来的自动存盘盖掉。
                let mut backup = path.as_os_str().to_owned();
                backup.push(".bad");
                let _ = std::fs::rename(&path, PathBuf::from(backup));
                state.status = tr!("{error}。原文件已改名为 state.json.bad，这次从头开始", "{error}. The file was renamed to state.json.bad and this run starts fresh");
            }
        }
        state.state_file = Some(path);
        state.dirty = false;
        state
    }

    /// 读出一份数据的 tick 和 1 分钟索引。导入的数据是映射进内存的，不整份读进来。
    fn load_ticks(dataset: &Dataset) -> Result<(Arc<dyn TickSource>, Arc<MinuteIndex>), String> {
        match &dataset.source {
            DatasetSource::Demo => {
                let ticks = pricelapse_data::demo_ticks(15);
                let index = Arc::new(MinuteIndex::build(&ticks));
                let ticks: Arc<dyn TickSource> = Arc::new(ticks);
                Ok((ticks, index))
            }
            DatasetSource::File(path) => pricelapse_data::open_dataset(path)
                .map_err(|error| tr!("读取 {} 失败：{error}", "Could not read {}: {error}", path.display())),
        }
    }

    /// 打开一份数据。有存盘记录（`saved`）就恢复成当时的样子；
    /// 没有就用 `accounts` 里的账户（名字和设置）从头开始，`active` 是其中的当前账户。
    fn open_dataset(
        dataset: &Dataset,
        instrument: Instrument,
        saved: Option<&SavedSession>,
        accounts: Vec<(String, AccountConfig)>,
        active: usize,
    ) -> Result<Session, String> {
        let (ticks, index) = Self::load_ticks(dataset)?;
        let total = ticks.ticks().len();
        if total == 0 {
            return Err(pick("这份数据里没有 tick", "This dataset has no ticks").to_string());
        }
        let label = dataset.symbol.clone();
        let Some(saved) = saved.filter(|saved| !saved.accounts.is_empty()) else {
            // 从 60% 的位置开始：图上先有历史，后面还有足够的行情可以回放。
            return Ok(Session::with_index(
                instrument,
                label,
                ticks,
                index,
                accounts,
                active,
                total * 6 / 10,
            ));
        };
        // 数据和存盘时是同一份：回到同一个 tick。数据被换过：按时间找位置。
        let same_data = saved.tick_count == total as u64;
        let start = if same_data {
            saved.revealed as usize
        } else {
            match saved.time_ms {
                Some(time_ms) => ticks
                    .ticks()
                    .partition_point(|tick| tick.time_ms <= time_ms),
                None => total * 6 / 10,
            }
        }
        .clamp(1, total);
        let accounts = saved
            .accounts
            .iter()
            .map(|account| (account.name.clone(), account.config.clone()))
            .collect();
        let mut session =
            Session::with_index(instrument, label, ticks, index, accounts, saved.active, start);
        for (position, account) in saved.accounts.iter().enumerate() {
            session.restore_account(position, account.state.clone());
        }
        if !same_data {
            // 行情换了，原来的持仓和挂单对不上新的价格，取消掉；已平仓的记录留着。
            session.void_open_orders();
        }
        if saved.speed.is_finite() && saved.speed > 0.0 {
            session.set_speed(saved.speed);
        }
        session.set_unit(if saved.unit == "minute" {
            StepUnit::Minute
        } else {
            StepUnit::Tick
        });
        Ok(session)
    }

    /// 当前这份数据给人看的名字，例如"XAUUSD · 已导入的数据"。
    pub fn dataset_label(&self) -> String {
        let dataset = &self.datasets[self.current_dataset];
        format!("{} · {}", dataset.symbol, dataset.label())
    }

    /// 程序自动起的账户名（「账户 1」这种）跟着界面语言走；用户自己起的名字不动。
    fn localize_account_names(&mut self) {
        let names: Vec<String> = self
            .session
            .accounts()
            .map(|(name, _)| name.to_string())
            .collect();
        for (index, name) in names.iter().enumerate() {
            let number = name
                .strip_prefix("账户 ")
                .or_else(|| name.strip_prefix("Account "))
                .and_then(|number| number.parse::<u32>().ok());
            let Some(number) = number else { continue };
            let localized = tr!("账户 {number}", "Account {number}");
            let taken = self.session.accounts().any(|(existing, _)| existing == localized);
            if !taken {
                self.session.rename_account(index, localized);
            }
        }
    }

    /// 某个品种现在用的规格：用户改过就用改过的，没改过用程序自带的默认规格。
    fn instrument_for(&self, symbol: &str) -> Instrument {
        self.instrument_overrides
            .get(symbol)
            .cloned()
            .unwrap_or_else(|| Instrument::preset(symbol))
    }

    /// 把当前这份数据的回放位置、账户和画线收成一份存盘记录。
    fn capture_session(&self) -> SavedSession {
        let session = &self.session;
        SavedSession {
            tick_count: session.ticks().len() as u64,
            revealed: session.revealed() as u64,
            time_ms: session.current_time_ms(),
            speed: session.clock().speed,
            unit: match session.clock().unit {
                StepUnit::Tick => "tick",
                StepUnit::Minute => "minute",
            }
            .to_string(),
            active: session.active_account(),
            accounts: session
                .accounts()
                .map(|(name, account)| SavedAccount {
                    name: name.to_string(),
                    config: account.config.clone(),
                    state: account.state(),
                })
                .collect(),
            drawings: self.drawings.clone(),
            next_drawing_id: self.next_drawing_id,
        }
    }

    /// 打开第 `index` 份数据。这份数据以前打开过就恢复成当时的样子；
    /// 第一次打开的话，账户的名字和设置沿用当前的，资金从头开始。
    fn open_index(&mut self, index: usize) -> Result<(), String> {
        let dataset = self.datasets.get(index).ok_or(pick("没有这个标的", "No such symbol"))?;
        let saved = self.stashed.get(&dataset_key(dataset));
        let session = Self::open_dataset(
            dataset,
            self.instrument_for(&dataset.symbol),
            saved,
            self.session.account_configs(),
            self.session.active_account(),
        )?;
        let (drawings, next_id) = saved.map_or((Vec::new(), 1), |saved| {
            (saved.drawings.clone(), saved.next_drawing_id)
        });
        let largest = drawings.iter().map(|drawing| drawing.id).max().unwrap_or(0);
        self.session = session;
        self.drawings = drawings;
        self.next_drawing_id = next_id.max(largest + 1);
        self.current_dataset = index;
        self.pending_jump = None;
        self.localize_account_names();
        Ok(())
    }

    /// 换标的。当前这份数据的回放位置、账户和画线先记下来，以后切回来时恢复。
    fn select_dataset(&mut self, index: usize) -> Result<(), String> {
        if index >= self.datasets.len() {
            return Err(pick("没有这个标的", "No such symbol").to_string());
        }
        let current = dataset_key(&self.datasets[self.current_dataset]);
        self.stashed.insert(current, self.capture_session());
        self.open_index(index)
    }

    /// 现在的全部内容，整理成存盘文件的样子。
    pub fn to_saved(&self) -> SavedState {
        let current = dataset_key(&self.datasets[self.current_dataset]);
        let mut sessions = self.stashed.clone();
        sessions.insert(current.clone(), self.capture_session());
        SavedState {
            version: persist::VERSION,
            dataset: current,
            ui: SavedUi {
                language: language().key().to_string(),
                timezone: self.zone.key(),
                dark: self.dark,
                grid: self.grid,
                red_rises: self.red_rises,
                layout: self.layout,
                trade_markers: self.trade_markers,
                blind: self.blind,
                blind_anchor_ms: self.blind_anchor_ms,
            },
            panes: self
                .panes
                .iter()
                .map(|pane| SavedPane {
                    timeframe: pane.timeframe.label().to_string(),
                    indicators: pane
                        .indicators
                        .iter()
                        .map(|indicator| SavedIndicator {
                            name: indicator.kind.key().to_string(),
                            params: indicator.params.clone(),
                        })
                        .collect(),
                })
                .collect(),
            instruments: self.instrument_overrides.clone(),
            sessions,
        }
    }

    /// 把存盘文件里的内容恢复进来。
    pub fn apply_saved(&mut self, saved: SavedState) -> Result<(), String> {
        let SavedState {
            dataset,
            ui,
            panes,
            instruments,
            sessions,
            ..
        } = saved;
        set_language(Language::parse(&ui.language).unwrap_or_default());
        self.zone = Zone::parse(&ui.timezone).unwrap_or_default();
        self.dark = ui.dark;
        self.grid = ui.grid;
        self.red_rises = ui.red_rises;
        if [1, 2, 4].contains(&ui.layout) {
            self.layout = ui.layout;
        }
        self.trade_markers = ui.trade_markers;
        self.blind = ui.blind;
        self.blind_anchor_ms = ui.blind_anchor_ms;
        for (pane, saved_pane) in self.panes.iter_mut().zip(panes) {
            if let Ok(timeframe) = parse_timeframe(&saved_pane.timeframe) {
                pane.timeframe = timeframe;
            }
            pane.indicators = saved_pane
                .indicators
                .iter()
                .filter_map(restore_indicator)
                .take(MAX_INDICATORS)
                .collect();
        }
        self.instrument_overrides = instruments
            .into_iter()
            .map(|(symbol, mut instrument)| {
                instrument.symbol = symbol.clone();
                // "一个点"的大小不信文件里写的，按小数位重新算。
                instrument.set_digits(instrument.digits.min(8));
                (symbol, instrument)
            })
            .collect();
        // 先把所有数据的记录都收下，这样即使下面打不开上次那份数据，记录也不会在下次存盘时丢掉。
        self.stashed = sessions;
        let index = self
            .datasets
            .iter()
            .position(|candidate| dataset_key(candidate) == dataset)
            .unwrap_or(self.current_dataset);
        self.open_index(index)
    }

    /// 存到指定的文件。
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        persist::write(path, &self.to_saved())
            .map_err(|error| tr!("保存 {} 失败：{error}", "Could not save {}: {error}", path.display()))
    }

    /// 有变化就存盘。定时器和退出前调用。返回是否真的写了文件。
    pub fn save_if_dirty(&mut self) -> bool {
        if !self.dirty {
            return false;
        }
        let Some(path) = self.state_file.clone() else {
            return false;
        };
        self.dirty = false;
        match self.save_to(&path) {
            Ok(()) => true,
            Err(error) => {
                self.status = error;
                false
            }
        }
    }

    /// 界面上显示的时间。盲测时不显示日期，只显示"相对第几天 + 时分秒"。
    pub fn display_time(&self, time_ms: i64) -> String {
        match self.blind_day(time_ms) {
            None => self.zone.format(time_ms),
            Some(day) => {
                let second = self.zone.to_local(time_ms).rem_euclid(MS_PER_DAY) / 1000;
                format!(
                    "D{day:+} {:02}:{:02}:{:02}",
                    second / 3600,
                    second / 60 % 60,
                    second % 60
                )
            }
        }
    }

    /// 盲测时，某个时刻是相对起点的第几天；没开盲测返回 `None`。
    pub fn blind_day(&self, time_ms: i64) -> Option<i64> {
        self.blind.then(|| {
            self.zone.to_local(time_ms).div_euclid(MS_PER_DAY)
                - self.zone.to_local(self.blind_anchor_ms).div_euclid(MS_PER_DAY)
        })
    }

    /// 盲测时"第 0 天"是哪一刻；没开盲测返回 `None`。图表的时间刻度用它。
    pub fn blind_anchor(&self) -> Option<i64> {
        self.blind.then_some(self.blind_anchor_ms)
    }

    /// 当前账户的资金曲线：起点是初始资金，之后每平掉一笔记一个点（平仓时间，余额）。
    pub fn equity_curve(&self) -> Vec<(i64, f64)> {
        let account = self.session.account();
        let history = account.history();
        let mut balance = account.config.initial_balance;
        let mut points = Vec::with_capacity(history.len() + 1);
        points.push((history.first().map_or(0, |trade| trade.open_time_ms), balance));
        for trade in history {
            balance += trade.profit;
            points.push((trade.close_time_ms, balance));
        }
        points
    }

    /// 品种规格的 JSON。`customized` 表示用户改过，不是程序自带的默认值。
    fn instrument_json(&self) -> Value {
        let instrument = self.session.instrument();
        json!({
            "symbol": instrument.symbol,
            "name": instrument.display_name(),
            "digits": instrument.digits,
            "point": instrument.point,
            "contract_size": instrument.contract_size,
            "min_lot": instrument.min_lot,
            "lot_step": instrument.lot_step,
            "max_lot": instrument.max_lot,
            "utc_offset": instrument.utc_offset_minutes as f64 / 60.0,
            "customized": self.instrument_overrides.contains_key(&instrument.symbol),
        })
    }

    /// 按命令里写的修改品种规格。写了哪项改哪项；`reset=true` 先恢复成默认规格。
    fn change_instrument(&mut self, request: &Value) -> Result<bool, String> {
        let symbol = self.session.instrument().symbol.clone();
        let mut instrument = self.session.instrument().clone();
        let mut changed = false;
        let reset = boolean(request, "reset") == Some(true);
        if reset {
            instrument = Instrument::preset(&symbol);
            changed = true;
        }
        if let Some(digits) = number(request, "digits") {
            if digits.fract() != 0.0 || !(0.0..=8.0).contains(&digits) {
                return Err(pick("digits（小数位）要写 0 到 8 的整数", "digits must be a whole number from 0 to 8").to_string());
            }
            instrument.set_digits(digits as u8);
            changed = true;
        }
        let positive = |key: &str, label: &str| -> Result<Option<f64>, String> {
            match request.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(value) => match value.as_f64() {
                    Some(value) if value.is_finite() && value > 0.0 => Ok(Some(value)),
                    _ => Err(tr!("{key}（{label}）要写大于 0 的数字", "{key} ({label}) must be a number greater than 0")),
                },
            }
        };
        if let Some(value) = positive("contract_size", pick("合约大小", "Contract size"))? {
            instrument.contract_size = value;
            changed = true;
        }
        if let Some(value) = positive("min_lot", pick("最小手数", "Min lot"))? {
            instrument.min_lot = value;
            changed = true;
        }
        if let Some(value) = positive("lot_step", pick("手数步长", "Lot step"))? {
            instrument.lot_step = value;
            changed = true;
        }
        if let Some(value) = positive("max_lot", pick("最大手数", "Max lot"))? {
            instrument.max_lot = value;
            changed = true;
        }
        if instrument.max_lot < instrument.min_lot {
            return Err(pick("最大手数不能小于最小手数", "Max lot cannot be smaller than min lot").to_string());
        }
        if let Some(hours) = number(request, "utc_offset") {
            if !(-12.0..=14.0).contains(&hours) {
                return Err(pick("utc_offset（比 UTC 快几小时）要在 -12 到 14 之间", "utc_offset (hours ahead of UTC) must be between -12 and 14").to_string());
            }
            instrument.utc_offset_minutes = (hours * 60.0).round() as i32;
            changed = true;
        }
        // 写的值和现在的一样：什么都不用做（界面上打开弹窗时会把现有的值原样发一遍）。
        if !changed || (!reset && instrument == *self.session.instrument()) {
            return Ok(false);
        }
        // 只恢复默认、别的都没改：这个品种就不再算"改过"。
        if reset && instrument == Instrument::preset(&symbol) {
            self.instrument_overrides.remove(&symbol);
        } else {
            self.instrument_overrides.insert(symbol, instrument.clone());
        }
        self.session.set_instrument(instrument);
        // 点的大小可能变了：让当前报价按新规格重算一次。
        self.session.configure(|_| {});
        Ok(true)
    }

    /// 命令指的是哪条画线。
    fn drawing_position(&self, request: &Value) -> Result<usize, String> {
        let id = number(request, "id").ok_or(pick("缺少 id（画线的编号，见 drawings）", "Missing id (the drawing's ID, see drawings)"))? as u64;
        self.drawings
            .iter()
            .position(|drawing| drawing.id == id)
            .ok_or_else(|| tr!("没有编号 {id} 的画线", "No drawing with ID {id}"))
    }

    /// 把当前账户的成交记录和报告写成 CSV 文件，返回写到了哪里。
    fn export_report(&self, path: Option<&str>) -> Result<PathBuf, String> {
        let account = self.session.account();
        let digits = self.session.instrument().digits as usize;
        let target = match path {
            Some(path) => PathBuf::from(path),
            None => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_millis() as i64);
                let stamp: String = self.zone.format(now)
                    .chars()
                    .filter(char::is_ascii_digit)
                    .collect();
                let name: String = self
                    .session
                    .account_name()
                    .chars()
                    .map(|c| if r#"\/:*?"<>|"#.contains(c) { '_' } else { c })
                    .collect();
                self.data_dir.join("reports").join(format!("{name}-{stamp}.csv"))
            }
        };
        if let Some(parent) = target.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|error| tr!("创建目录 {} 失败：{error}", "Could not create the folder {}: {error}", parent.display()))?;
        }
        // 开头的 BOM 是给 Excel 看的，没有它中文会显示成乱码。
        let mut text = String::from("\u{feff}");
        text.push_str(pick("编号,方向,手数,开仓时间,开仓价,平仓时间,平仓价,盈亏,手续费,平仓原因,余额,备注\n", "ID,Side,Lots,Open time,Open price,Close time,Close price,Profit,Commission,Exit,Balance,Note\n"));
        let mut balance = account.config.initial_balance;
        for trade in account.history() {
            balance += trade.profit;
            text.push_str(&format!(
                "{},{},{},{},{:.*},{},{:.*},{:.2},{:.2},{},{:.2},{}\n",
                trade.id,
                trade.side.label(),
                trade.lots,
                self.zone.format(trade.open_time_ms),
                digits,
                trade.open_price,
                self.zone.format(trade.close_time_ms),
                digits,
                trade.close_price,
                trade.profit,
                trade.commission,
                trade.reason.label(),
                balance,
                csv_field(&trade.note),
            ));
        }
        let report = self.report();
        text.push_str(pick("\n统计项,数值\n", "\nStatistic,Value\n"));
        text.push_str(&tr!("账户,{}\n", "Account,{}\n", csv_field(self.session.account_name())));
        text.push_str(&tr!("品种,{}\n", "Symbol,{}\n", csv_field(&self.session.instrument().symbol)));
        text.push_str(&tr!("初始资金,{:.2}\n", "Initial balance,{:.2}\n", account.config.initial_balance));
        text.push_str(&tr!("当前余额,{:.2}\n", "Balance,{:.2}\n", account.balance()));
        if let Some(fields) = report_json(&report).as_object() {
            for (key, label) in REPORT_LABELS {
                let value = match fields.get(*key) {
                    Some(Value::Null) | None => String::new(),
                    Some(Value::Number(number)) => match number.as_f64() {
                        Some(value) if value.fract() != 0.0 => format!("{value:.4}"),
                        _ => number.to_string(),
                    },
                    Some(other) => other.to_string(),
                };
                text.push_str(&format!("{label},{value}\n"));
            }
        }
        std::fs::write(&target, text)
            .map_err(|error| tr!("写入 {} 失败：{error}", "Could not write {}: {error}", target.display()))?;
        Ok(target)
    }

    /// 成交事件的说明。有多个账户时带上账户名，免得分不清是哪个账户的。
    fn note_events(&mut self) {
        let several = self.session.account_count() > 1;
        for (name, event) in self.session.take_events() {
            let text = describe_event(&event);
            self.status = if several {
                tr!("{name}：{text}", "{name}: {text}")
            } else {
                text
            };
        }
    }

    fn accounts_json(&self) -> Vec<Value> {
        let active = self.session.active_account();
        self.session
            .accounts()
            .enumerate()
            .map(|(index, (name, account))| {
                json!({
                    "index": index + 1,
                    "name": name,
                    "active": index == active,
                    "balance": account.balance(),
                    "equity": account.equity(),
                    "positions": account.positions().len(),
                    "pending": account.pending().len(),
                })
            })
            .collect()
    }

    /// 命令指的是第几个账户。可以写 index（从 1 数起）或 name。
    fn account_position(&self, request: &Value) -> Result<usize, String> {
        let count = self.session.account_count();
        if let Some(index) = number(request, "index") {
            if index.fract() != 0.0 || index < 1.0 || index as usize > count {
                return Err(tr!("index 要在 1 到 {count} 之间", "index must be between 1 and {count}"));
            }
            return Ok(index as usize - 1);
        }
        let name = text(request, "name").ok_or(pick("要写 index（第几个账户，从 1 数起）或 name", "Give index (which account, counting from 1) or name"))?;
        self.session
            .accounts()
            .position(|(existing, _)| existing == name)
            .ok_or_else(|| tr!("没有叫 {name} 的账户", "No account named {name}"))
    }

    /// 没给名字时自动起一个：「账户 N」里第一个没被占用的。
    pub fn next_account_name(&self) -> String {
        (1..)
            .map(|number| tr!("账户 {number}", "Account {number}"))
            .find(|candidate| self.session.accounts().all(|(name, _)| name != candidate))
            .unwrap_or_else(|| pick("新账户", "New account").to_string())
    }

    /// 检查账户名：不能为空、不能太长、不能和已有的重名。
    fn valid_account_name(&self, name: &str, except: Option<usize>) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err(pick("账户名不能为空", "The account name cannot be empty").to_string());
        }
        if name.chars().count() > 20 {
            return Err(pick("账户名最多 20 个字", "The account name can be at most 20 characters").to_string());
        }
        let taken = self
            .session
            .accounts()
            .enumerate()
            .any(|(index, (existing, _))| existing == name && Some(index) != except);
        if taken {
            return Err(tr!("已经有一个叫 {name} 的账户", "There is already an account named {name}"));
        }
        Ok(name.to_string())
    }

    fn import_csv(&mut self, path: &str, symbol: Option<&str>) -> Result<String, String> {
        let source = PathBuf::from(path);
        let symbol = symbol
            .map(str::to_string)
            .or_else(|| Some(source.file_stem()?.to_str()?.to_string()))
            .ok_or(pick("无法从文件名得到品种代码，请用 symbol 指定", "Could not get a symbol from the file name; pass symbol="))?;
        if symbol.is_empty()
            || !symbol
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        {
            return Err(pick("品种代码只能包含字母、数字、下划线、横线和点", "A symbol may only contain letters, digits, underscores, hyphens and dots").to_string());
        }
        let directory = self.data_dir.clone();
        std::fs::create_dir_all(&directory)
            .map_err(|error| tr!("创建数据目录失败：{error}", "Could not create the data folder: {error}"))?;
        let target = directory.join(format!("{symbol}.plt"));
        // 先导到旁边的临时文件：边读边写，不把整个 CSV 装进内存；导坏了也不影响原来的数据。
        let temporary = directory.join(format!("{symbol}.plt.importing"));
        let summary = pricelapse_data::import_csv_file(&source, &temporary)
            .map_err(|error| tr!("导入 {path} 失败：{error}", "Could not import {path}: {error}"))?;

        // 正在用的就是要被替换的这份：先切到演示数据，放开对旧文件的占用，否则换不掉。
        let replacing_current = matches!(
            &self.datasets[self.current_dataset].source,
            DatasetSource::File(existing) if *existing == target
        );
        if replacing_current {
            self.select_dataset(0)?;
        }
        let index_of = pricelapse_data::store::index_path;
        let _ = std::fs::remove_file(index_of(&target));
        let moved = std::fs::rename(&temporary, &target);
        if let Err(error) = moved {
            let _ = std::fs::remove_file(&temporary);
            let _ = std::fs::remove_file(index_of(&temporary));
            return Err(tr!("保存 {} 失败：{error}", "Could not save {}: {error}", target.display()));
        }
        // 索引挪不过去也没关系，打开时发现没有会重建。
        if std::fs::rename(index_of(&temporary), index_of(&target)).is_err() {
            let _ = std::fs::remove_file(index_of(&temporary));
        }

        // 小数位数按数据里实际出现的来；用户已经手动改过这个品种的规格就不动。
        let mut instrument = self.instrument_for(&symbol);
        let detected_digits = !self.instrument_overrides.contains_key(&symbol)
            && summary.digits != instrument.digits;
        if detected_digits {
            instrument.set_digits(summary.digits);
            self.instrument_overrides.insert(symbol.clone(), instrument);
        }

        let position = self.datasets.iter().position(|dataset| {
            matches!(&dataset.source, DatasetSource::File(existing) if *existing == target)
        });
        let index = match position {
            Some(index) => index,
            None => {
                self.datasets.push(Dataset {
                    symbol: symbol.clone(),
                    source: DatasetSource::File(target),
                });
                self.datasets.len() - 1
            }
        };
        self.select_dataset(index)?;
        Ok(tr!(
            "已导入 {} 条 tick，品种 {symbol}，价格 {} 位小数（{} 到 {}）", "Imported {} ticks as {symbol}, prices with {} decimals ({} to {})",
            summary.ticks,
            self.session.instrument().digits,
            self.zone.format(summary.first_time_ms),
            self.zone.format(summary.last_time_ms),
        ))
    }

    /// 定时器调用：真实时间过去了 `real_ms` 毫秒。返回画面是否需要刷新。
    pub fn tick(&mut self, real_ms: f64) -> bool {
        if !self.session.is_playing() {
            return false;
        }
        let revealed = self.session.advance(real_ms);
        if revealed > 0 {
            self.dirty = true;
        }
        self.note_events();
        // 放到头时时钟会自己停下，这时也要刷新一次让按钮变回"播放"。
        revealed > 0 || !self.session.is_playing()
    }

    fn snapshot(&self) -> Value {
        let session = &self.session;
        let account = session.account();
        let instrument = session.instrument();
        let quote = account.quote();
        let config = &account.config;
        let positions: Vec<Value> = account
            .positions()
            .iter()
            .map(|position| {
                json!({
                    "id": position.id,
                    "side": side_key(position.side),
                    "lots": position.lots,
                    "open_price": position.open_price,
                    "open_time": self.zone.format(position.open_time_ms),
                    "sl": position.stop_loss,
                    "tp": position.take_profit,
                    "profit": account.position_profit(position),
                    "locked_by_t1": account.is_position_locked(position),
                })
            })
            .collect();
        let pending: Vec<Value> = account
            .pending()
            .iter()
            .map(|order| {
                json!({
                    "id": order.id,
                    "side": side_key(order.side),
                    "type": match order.kind {
                        OrderKind::Limit { .. } => "limit",
                        OrderKind::Stop { .. } => "stop",
                        OrderKind::Market => "market",
                    },
                    "price": order.price(),
                    "lots": order.lots,
                    "sl": order.stop_loss,
                    "tp": order.take_profit,
                    "created_time": self.zone.format(order.created_time_ms),
                })
            })
            .collect();
        let drawings: Vec<Value> = self.drawings.iter().map(|drawing| drawing.to_json(self.zone)).collect();
        let panes: Vec<Value> = self
            .panes
            .iter()
            .take(self.layout)
            .map(|pane| {
                json!({
                    "timeframe": pane.timeframe.label(),
                    "indicators": Self::indicators_json(pane),
                })
            })
            .collect();
        json!({
            "symbol": instrument.symbol,
            "dataset": self.dataset_label(),
            "time": session.current_time_ms().map(|time_ms| self.zone.format(time_ms)),
            "time_ms": session.current_time_ms(),
            "bid": quote.map(|quote| quote.bid),
            "ask": quote.map(|quote| quote.ask),
            "spread_points": quote.map(|quote| (quote.spread() / instrument.point).round()),
            "playing": session.is_playing(),
            "speed": session.clock().speed,
            "unit": match session.clock().unit {
                StepUnit::Tick => "tick",
                StepUnit::Minute => "minute",
            },
            "progress": session.progress(),
            "revealed": session.revealed(),
            "total": session.ticks().len(),
            "accounts": self.accounts_json(),
            "account": {
                "name": session.account_name(),
                "balance": account.balance(),
                "equity": account.equity(),
                "floating": account.floating_profit(),
                "margin": account.margin(),
                "free_margin": account.free_margin(),
                "margin_level": account.margin_level(),
                // 杠杆无限时写成 "unlimited"（JSON 里没有"无穷大"这个数）。
                "leverage": if config.leverage.is_finite() {
                    json!(config.leverage)
                } else {
                    json!("unlimited")
                },
                // 按现在的可用保证金和杠杆，各方向最多还能再开多少手。
                "max_lots": {
                    "buy": account.max_lots(Side::Buy),
                    "sell": account.max_lots(Side::Sell),
                },
                "commission_per_lot": config.commission_per_lot,
                "stop_out_level": config.stop_out_level,
                "settlement": match config.settlement {
                    Settlement::T0 => "T0",
                    Settlement::T1 => "T1",
                },
                "allow_short": config.allow_short,
                "spread_mode": match config.spread {
                    SpreadMode::FromData => json!("data"),
                    SpreadMode::Fixed { points } => json!({"fixed_points": points}),
                },
            },
            "positions": positions,
            "pending": pending,
            "instrument": self.instrument_json(),
            "drawings": drawings,
            // 拖了进度线但还没确认时，这里是打算回到的时间。
            "pending_jump": self.pending_jump.map(|time_ms| self.zone.format(time_ms)),
            "ui": {
                "language": language().key(),
                // 应答里的文字时间都按这个时区；`_ms` 结尾的一律是 UTC 毫秒。
                "timezone": self.zone.key(),
                "theme": if self.dark { "dark" } else { "light" },
                "grid": self.grid,
                "candle_colors": if self.red_rises { "red_up" } else { "green_up" },
                "layout": self.layout,
                "panes": panes,
                "trade_markers": self.trade_markers,
                // 盲测只影响界面上怎么显示时间，接口返回的时间照旧。
                "blind": self.blind,
            },
            // 自动存盘写到哪个文件；这次运行没开存盘时是 null。
            "state_file": self.state_file.as_ref().map(|path| path.display().to_string()),
        })
    }

    fn history(&self) -> Value {
        let trades = self.session.account().history();
        let report = self.report();
        let list: Vec<Value> = trades
            .iter()
            .map(|trade| {
                json!({
                    "id": trade.id,
                    "side": side_key(trade.side),
                    "lots": trade.lots,
                    "open_time": self.zone.format(trade.open_time_ms),
                    "open_price": trade.open_price,
                    "close_time": self.zone.format(trade.close_time_ms),
                    "close_price": trade.close_price,
                    "profit": trade.profit,
                    "commission": trade.commission,
                    "reason": trade.reason.label(),
                    "note": trade.note,
                })
            })
            .collect();
        json!({
            "trades": list,
            "count": report.trades,
            "wins": report.wins,
            "win_rate": report.win_rate,
            "net_profit": report.net_profit,
            "profit_factor": report.profit_factor,
            "report": report_json(&report),
        })
    }

    /// 当前账户的交易报告。
    pub fn report(&self) -> TradeReport {
        let account = self.session.account();
        TradeReport::from_history(account.history(), account.config.initial_balance)
    }

    /// 跳转之后的应答：到了哪个时间，取消了多少笔未平仓的订单。
    fn jump_result(&self, verb: &str, cancelled: usize) -> Value {
        let now = self.session.current_time_ms();
        let time = now.map(|time_ms| self.zone.format(time_ms));
        // 给人看的那句话在盲测时不带日期。
        let place = now.map_or_else(|| pick("数据开头", "the start of the data").to_string(), |now| self.display_time(now));
        json!({
            "time": time,
            "cancelled_open_orders": cancelled,
            "message": if cancelled > 0 {
                tr!("{verb} {place}，取消了 {cancelled} 笔未平仓的订单（已平仓的记录不变）", "{verb} {place}; {cancelled} open order(s) cancelled (closed trades are unchanged)")
            } else {
                format!("{verb} {place}")
            },
        })
    }

    fn indicators_json(pane: &PaneConfig) -> Vec<Value> {
        pane.indicators
            .iter()
            .enumerate()
            .map(|(index, indicator)| indicator.to_json(index))
            .collect()
    }

    /// 命令指的是窗格里的第几个指标。`index` 从 1 数起，和 `state` 里列出的顺序一致。
    fn indicator_position(pane: &PaneConfig, request: &Value) -> Result<usize, String> {
        let index = number(request, "index").ok_or(pick("缺少 index（第几个指标，从 1 数起）", "Missing index (which indicator, counting from 1)"))?;
        if index.fract() != 0.0 || index < 1.0 || index as usize > pane.indicators.len() {
            return Err(tr!(
                "index 要在 1 到 {} 之间（这个窗格现在有 {} 个指标）", "index must be between 1 and {} (this pane has {} indicator(s))",
                pane.indicators.len().max(1),
                pane.indicators.len()
            ));
        }
        Ok(index as usize - 1)
    }

    fn pane_index(&self, request: &Value) -> Result<usize, String> {
        let pane = number(request, "pane").unwrap_or(1.0);
        if pane.fract() != 0.0 || !(1.0..=4.0).contains(&pane) {
            return Err(pick("pane 要写 1 到 4", "pane must be 1 to 4").to_string());
        }
        Ok(pane as usize - 1)
    }

    fn order_request(&self, request: &Value, side: Side, kind: &str) -> Result<OrderRequest, String> {
        let lots = number(request, "lots").ok_or(pick("缺少 lots（手数）", "Missing lots"))?;
        let kind = match kind {
            "market" => OrderKind::Market,
            "limit" => OrderKind::Limit {
                price: number(request, "price").ok_or(pick("限价单缺少 price", "A limit order needs price"))?,
            },
            _ => OrderKind::Stop {
                price: number(request, "price").ok_or(pick("止损挂单缺少 price", "A stop order needs price"))?,
            },
        };
        Ok(OrderRequest {
            side,
            lots,
            kind,
            stop_loss: optional_price(request, "sl"),
            take_profit: optional_price(request, "tp"),
        })
    }

    /// 执行一条命令并返回应答。应答里的 `ok` 表示成功与否，失败时 `error` 是原因。
    pub fn execute(&mut self, request: &Value) -> Value {
        let Some(command) = text(request, "cmd") else {
            return fail(pick("缺少 cmd 字段。发 {\"cmd\":\"help\"} 可以看全部命令", "Missing cmd. Send {\"cmd\":\"help\"} to list all commands"));
        };
        let response = self.run(command, request);
        // 回放位置真的动了（或者换了数据），之前拖出来还没确认的"打算回到哪"就作废。
        if response.is_ok()
            && matches!(
                command,
                "play" | "toggle" | "step" | "back" | "seek" | "symbol" | "import" | "random_start"
            )
        {
            self.pending_jump = None;
        }
        if response.is_ok() && !READ_ONLY_COMMANDS.contains(&command) {
            self.dirty = true;
        }
        match &response {
            Ok(data) => {
                if let Some(message) = text(data, "message") {
                    self.status = message.to_string();
                }
            }
            Err(error) => self.status = tr!("失败：{error}", "Failed: {error}"),
        }
        match response {
            Ok(data) => ok(data),
            Err(error) => fail(error),
        }
    }

    fn run(&mut self, command: &str, request: &Value) -> Result<Value, String> {
        match command {
            "help" => Ok(json!({"commands": match language() {
                Language::Zh => COMMANDS,
                Language::En => COMMANDS_EN,
            }})),
            "state" => Ok(self.snapshot()),
            "history" => Ok(self.history()),
            "report" => Ok(json!({
                "account": self.session.account_name(),
                "report": report_json(&self.report()),
            })),
            "bars" => {
                let timeframe = match text(request, "timeframe") {
                    Some(label) => parse_timeframe(label)?,
                    None => self.panes[0].timeframe,
                };
                let count = number(request, "count").unwrap_or(100.0).clamp(1.0, 5000.0) as usize;
                let bars = self.session.bars(timeframe);
                let from = bars.len().saturating_sub(count);
                Ok(json!({
                    "timeframe": timeframe.label(),
                    "note": pick("最后一根是正在形成的 K 线", "The last bar is still forming"),
                    "bars": bars[from..].iter().map(|bar| bar_json(bar, self.zone)).collect::<Vec<_>>(),
                }))
            }

            // ---- 回放 ----
            "play" => {
                self.session.play();
                Ok(json!({"message": pick("开始播放", "Playing")}))
            }
            "pause" => {
                self.session.pause();
                Ok(json!({"message": pick("已暂停", "Paused")}))
            }
            "toggle" => {
                if self.session.is_playing() {
                    self.session.pause();
                } else {
                    self.session.play();
                }
                Ok(json!({"playing": self.session.is_playing()}))
            }
            "step" => {
                self.session.pause();
                let count = number(request, "count").unwrap_or(1.0).clamp(1.0, 100_000.0) as usize;
                let mut revealed = 0;
                for _ in 0..count {
                    revealed += self.session.step();
                }
                self.note_events();
                Ok(json!({"revealed_ticks": revealed, "time": self.session.current_time_ms().map(|time_ms| self.zone.format(time_ms))}))
            }
            "back" => {
                let count = number(request, "count").unwrap_or(1.0).clamp(1.0, 100_000.0) as usize;
                let mut cancelled = 0;
                for _ in 0..count {
                    cancelled += self.session.step_back();
                }
                Ok(self.jump_result(pick("已后退到", "Stepped back to"), cancelled))
            }
            // 拖进度线分两步：先预览（这个时刻之后的 K 线变虚线），确认后才真正跳。
            "jump_preview" => {
                let now = self.session.current_time_ms().ok_or(pick("回放还没开始", "Replay has not started"))?;
                let target = if let Some(time_ms) = number(request, "time_ms") {
                    time_ms as i64
                } else if let Some(time) = text(request, "time") {
                    self.zone.parse_time(time)
                        .ok_or(pick("time 的格式要像 2024-01-15 10:30:00（只写日期也可以）", "time must look like 2024-01-15 10:30:00 (a date alone also works)"))?
                } else if let Some(progress) = number(request, "progress") {
                    self.session
                        .time_at_progress(progress)
                        .ok_or(pick("没有行情数据", "No price data"))?
                } else {
                    return Err(pick("jump_preview 需要 time、time_ms 或 progress", "jump_preview needs time, time_ms or progress").to_string());
                };
                let (first, _) = self.session.time_range().ok_or(pick("没有行情数据", "No price data"))?;
                if target >= now {
                    return Err(pick("只能预览往回跳；往后跳直接用 seek", "Only backward jumps can be previewed; use seek to jump forward").to_string());
                }
                let target = target.max(first);
                self.session.pause();
                self.pending_jump = Some(target);
                Ok(json!({
                    "pending_jump": self.zone.format(target),
                    "message": tr!(
                        "打算回到 {}：点「确定」后从这里重新回放，未平仓的订单会被取消", "About to go back to {}: press OK to replay from there; open orders will be cancelled",
                        self.display_time(target)
                    ),
                }))
            }
            "jump_confirm" => {
                let target = self
                    .pending_jump
                    .take()
                    .ok_or(pick("没有待确认的跳转。先拖进度线，或用 jump_preview", "No jump is waiting for confirmation. Drag the progress line first, or use jump_preview"))?;
                let cancelled = self.session.seek_time(target);
                Ok(self.jump_result(pick("已回到", "Went back to"), cancelled))
            }
            "jump_cancel" => {
                self.pending_jump = None;
                Ok(json!({"message": pick("已取消，回放位置没有变", "Cancelled; the replay position did not change")}))
            }
            "seek" => {
                let before = self.session.revealed();
                let cancelled = if let Some(time_ms) = number(request, "time_ms") {
                    // 毫秒时间戳：图上拖进度线时用，比文字时间精确。
                    self.session.seek_time(time_ms as i64)
                } else if let Some(time) = text(request, "time") {
                    let time_ms = self.zone.parse_time(time)
                        .ok_or(pick("time 的格式要像 2024-01-15 10:30:00（只写日期也可以）", "time must look like 2024-01-15 10:30:00 (a date alone also works)"))?;
                    let (first, last) = self.session.time_range().ok_or(pick("没有行情数据", "No price data"))?;
                    if time_ms < first || time_ms > last {
                        return Err(tr!(
                            "这份数据的范围是 {} 到 {}", "This dataset runs from {} to {}",
                            self.zone.format(first),
                            self.zone.format(last)
                        ));
                    }
                    self.session.seek_time(time_ms)
                } else if let Some(progress) = number(request, "progress") {
                    let total = self.session.ticks().len() as f64;
                    self.session.seek((progress.clamp(0.0, 1.0) * total) as usize)
                } else {
                    return Err(pick("seek 需要 time（时间）或 progress（0 到 1）", "seek needs time or progress (0 to 1)").to_string());
                };
                let verb = if self.session.revealed() < before {
                    pick("已回到", "Went back to")
                } else {
                    pick("已跳到", "Jumped to")
                };
                Ok(self.jump_result(verb, cancelled))
            }
            "speed" => {
                let value = number(request, "value").ok_or(pick("缺少 value（倍速）", "Missing value (the speed)"))?;
                if value <= 0.0 {
                    return Err(pick("倍速要大于 0", "The speed must be greater than 0").to_string());
                }
                self.session.set_speed(value);
                Ok(json!({"message": tr!("回放速度 {value}×", "Replay speed {value}×")}))
            }
            "unit" => {
                let unit = match text(request, "value") {
                    Some("tick") => StepUnit::Tick,
                    Some("minute") => StepUnit::Minute,
                    _ => return Err(pick("value 要写 tick 或 minute", "value must be tick or minute").to_string()),
                };
                self.session.set_unit(unit);
                Ok(json!({"message": match unit {
                    StepUnit::Tick => pick("回放粒度：逐 tick", "Replay step: tick by tick"),
                    StepUnit::Minute => pick("回放粒度：逐分钟", "Replay step: minute by minute"),
                }}))
            }

            // ---- 交易 ----
            "buy" | "sell" | "buy_limit" | "sell_limit" | "buy_stop" | "sell_stop" => {
                let side = if command.starts_with("buy") { Side::Buy } else { Side::Sell };
                let kind = command.split_once('_').map_or("market", |(_, kind)| kind);
                let order = self.order_request(request, side, kind)?;
                let id = self.session.place(order).map_err(|reject| match reject {
                    // 资金不够时，顺便告诉用户按现在的资金和杠杆最多能开多少。
                    Reject::NotEnoughMargin { .. } => tr!(
                        "{reject}；按当前资金和杠杆，这个方向最多可开 {:.2} 手", "{reject}; with the current funds and leverage this side can open at most {:.2} lots",
                        self.session.account().max_lots(side)
                    ),
                    other => other.to_string(),
                })?;
                Ok(json!({
                    "id": id,
                    "message": tr!(
                        "{}{} {} 手，编号 {id}", "{}{} {} lots, #{id}",
                        if kind == "market" { "" } else { pick("挂单 ", "Pending ") },
                        side.label(),
                        order.lots
                    ),
                }))
            }
            "close" => {
                let id = number(request, "id").ok_or(pick("缺少 id（持仓编号）", "Missing id (the position's ID)"))? as u64;
                let trade = self
                    .session
                    .close(id, number(request, "lots"))
                    .map_err(|reject| reject.to_string())?;
                Ok(json!({
                    "profit": trade.profit,
                    "close_price": trade.close_price,
                    "message": tr!("已平仓 {id}，盈亏 {:+.2}", "Closed #{id}, profit {:+.2}", trade.profit),
                }))
            }
            "close_all" => {
                // 批量平仓。filter 决定平哪些：全部、只平盈利的、只平亏损的、只平多单、只平空单。
                let filter = text(request, "filter").unwrap_or("all");
                if !["all", "profit", "loss", "buy", "sell"].contains(&filter) {
                    return Err(pick("filter 要写 all、profit、loss、buy 或 sell", "filter must be all, profit, loss, buy or sell").to_string());
                }
                let account = self.session.account();
                let ids: Vec<u64> = account
                    .positions()
                    .iter()
                    .filter(|position| match filter {
                        "profit" => account.position_profit(position) > 0.0,
                        "loss" => account.position_profit(position) < 0.0,
                        "buy" => position.side == Side::Buy,
                        "sell" => position.side == Side::Sell,
                        _ => true,
                    })
                    .map(|position| position.id)
                    .collect();
                let matched = ids.len();
                let mut closed = 0;
                let mut profit = 0.0;
                for id in ids {
                    if let Ok(trade) = self.session.close(id, None) {
                        closed += 1;
                        profit += trade.profit;
                    }
                }
                let locked = matched - closed;
                Ok(json!({
                    "closed": closed,
                    "profit": profit,
                    "locked_by_t1": locked,
                    "message": if locked > 0 {
                        tr!("平掉 {closed} 笔，盈亏 {profit:+.2}；还有 {locked} 笔被 T+1 锁住", "Closed {closed} position(s), profit {profit:+.2}; {locked} more are locked by T+1")
                    } else {
                        tr!("平掉 {closed} 笔，盈亏 {profit:+.2}", "Closed {closed} position(s), profit {profit:+.2}")
                    },
                }))
            }
            "modify" => {
                let id = number(request, "id").ok_or(pick("缺少 id", "Missing id"))? as u64;
                self.session
                    .modify(id, optional_price(request, "sl"), optional_price(request, "tp"))
                    .map_err(|reject| reject.to_string())?;
                Ok(json!({"message": tr!("已修改 {id} 的止损止盈", "Updated the stop loss / take profit of #{id}")}))
            }
            "cancel" => {
                let id = number(request, "id").ok_or(pick("缺少 id（挂单编号）", "Missing id (the pending order's ID)"))? as u64;
                self.session.cancel(id).map_err(|reject| reject.to_string())?;
                Ok(json!({"message": tr!("已撤销挂单 {id}", "Cancelled pending order #{id}")}))
            }
            "modify_order" => {
                let id = number(request, "id").ok_or(pick("缺少 id（挂单编号）", "Missing id (the pending order's ID)"))? as u64;
                let price = number(request, "price").ok_or(pick("缺少 price（新的挂单价）", "Missing price (the new order price)"))?;
                self.session
                    .modify_order_price(id, price)
                    .map_err(|reject| reject.to_string())?;
                Ok(json!({"message": tr!(
                    "挂单 {id} 的价格改为 {}", "Pending order #{id} moved to {}",
                    self.session.instrument().format_price(price)
                )}))
            }
            "note" => {
                let id = number(request, "id").ok_or(pick("缺少 id（已平仓交易的编号，见 history）", "Missing id (the closed trade's ID, see history)"))? as u64;
                let note = name_text(request, "text").unwrap_or_default();
                let note = note.trim();
                if note.chars().count() > 500 {
                    return Err(pick("备注最多 500 个字", "A note can be at most 500 characters").to_string());
                }
                self.session
                    .set_trade_note(id, note)
                    .map_err(|_| tr!("成交记录里没有编号 {id} 的交易", "No closed trade with ID {id}"))?;
                Ok(json!({"message": if note.is_empty() {
                    tr!("已清除交易 {id} 的备注", "Cleared the note on trade #{id}")
                } else {
                    tr!("已给交易 {id} 写备注", "Saved a note on trade #{id}")
                }}))
            }
            "equity" => {
                let points: Vec<Value> = self
                    .equity_curve()
                    .into_iter()
                    .map(|(time_ms, balance)| json!({
                        "time": self.zone.format(time_ms),
                        "time_ms": time_ms,
                        "balance": balance,
                    }))
                    .collect();
                Ok(json!({
                    "account": self.session.account_name(),
                    "note": pick("第一个点是初始资金，之后每平掉一笔记一个点", "The first point is the initial balance; each closed trade adds one point"),
                    "points": points,
                }))
            }
            "export_report" => {
                let target = self.export_report(text(request, "path"))?;
                Ok(json!({
                    "path": target.display().to_string(),
                    "trades": self.session.account().history().len(),
                    "message": tr!("报告已导出到 {}", "Report exported to {}", target.display()),
                }))
            }

            // ---- 账户设置 ----
            "spread" => {
                let mode = if let Some(points) = number(request, "points") {
                    if points < 0.0 {
                        return Err(pick("点差不能是负数", "The spread cannot be negative").to_string());
                    }
                    SpreadMode::Fixed { points }
                } else if text(request, "mode") == Some("data") {
                    SpreadMode::FromData
                } else {
                    return Err(pick("写 points=20 设固定点差，或 mode=data 用数据自带的点差", "Use points=20 for a fixed spread, or mode=data for the spread in the data").to_string());
                };
                self.session.configure(|config| config.spread = mode);
                Ok(json!({"message": match mode {
                    SpreadMode::FromData => pick("点差：用数据自带的", "Spread: from the data").to_string(),
                    SpreadMode::Fixed { points } => tr!("点差：固定 {points} 点", "Spread: fixed at {points} points"),
                }}))
            }
            "settlement" => {
                let settlement = match text(request, "value").map(str::to_ascii_uppercase).as_deref() {
                    Some("T0") | Some("T+0") => Settlement::T0,
                    Some("T1") | Some("T+1") => Settlement::T1,
                    _ => return Err(pick("value 要写 T0 或 T1", "value must be T0 or T1").to_string()),
                };
                self.session.configure(|config| config.settlement = settlement);
                Ok(json!({"message": match settlement {
                    Settlement::T0 => pick("交收规则：T+0", "Settlement: T+0"),
                    Settlement::T1 => pick("交收规则：T+1（当天开的仓当天不能平）", "Settlement: T+1 (positions opened today cannot be closed today)"),
                }}))
            }
            "allow_short" => {
                let allow = boolean(request, "value").ok_or(pick("value 要写 true 或 false", "value must be true or false"))?;
                self.session.configure(|config| config.allow_short = allow);
                Ok(json!({"message": if allow { pick("允许做空", "Short selling allowed") } else { pick("禁止做空", "Short selling not allowed") }}))
            }
            "leverage" => {
                // 可以写倍数，也可以写 unlimited（或"无限"）表示杠杆无限：开仓不占保证金。
                let unlimited = matches!(
                    text(request, "value").map(str::to_ascii_lowercase).as_deref(),
                    Some("unlimited" | "infinite" | "inf" | "无限")
                );
                let value = if unlimited {
                    f64::INFINITY
                } else {
                    let value = number(request, "value")
                        .ok_or(pick("value 要写杠杆倍数（例如 100），或 unlimited 表示无限", "value must be the leverage (for example 100), or unlimited"))?;
                    if !value.is_finite() || value < 1.0 {
                        return Err(pick("杠杆不能小于 1", "Leverage cannot be less than 1").to_string());
                    }
                    value
                };
                self.session.configure(|config| config.leverage = value);
                Ok(json!({"message": if unlimited {
                    pick("杠杆：无限（开仓不占保证金，净值亏光时强平）", "Leverage: unlimited (positions use no margin; stop-out when equity reaches zero)").to_string()
                } else {
                    tr!("杠杆 1:{value}", "Leverage 1:{value}")
                }}))
            }
            "commission" => {
                let value = number(request, "value").ok_or(pick("缺少 value", "Missing value"))?;
                if value < 0.0 {
                    return Err(pick("手续费不能是负数", "Commission cannot be negative").to_string());
                }
                self.session.configure(|config| config.commission_per_lot = value);
                Ok(json!({"message": tr!("手续费：每手单边 {value}", "Commission: {value} per lot per side")}))
            }
            "stop_out" => {
                let value = number(request, "value").ok_or(pick("缺少 value", "Missing value"))?;
                if value < 0.0 {
                    return Err(pick("强平线不能是负数", "The stop-out level cannot be negative").to_string());
                }
                self.session.configure(|config| config.stop_out_level = value);
                Ok(json!({"message": tr!("强平线 {value}%", "Stop-out level {value}%")}))
            }
            "reset" => {
                let balance = balance_from(request)?;
                self.session.reset_account(balance);
                Ok(json!({"message": tr!(
                    "账户「{}」已重置，持仓、挂单和战绩已清空，初始资金 {balance:.2}", "Account \"{}\" was reset: positions, pending orders and history cleared; initial balance {balance:.2}",
                    self.session.account_name()
                )}))
            }

            // ---- 多个模拟账户 ----
            "accounts" => Ok(json!({"accounts": self.accounts_json()})),
            "account_add" => {
                let balance = balance_from(request)?;
                let name = match name_text(request, "name") {
                    Some(name) => self.valid_account_name(&name, None)?,
                    None => self.next_account_name(),
                };
                // 新账户沿用当前账户的设置（点差、杠杆、交收规则等），资金和持仓是新的。
                let mut config = self.session.account().config.clone();
                config.initial_balance = balance;
                let index = self.session.add_account(name.clone(), config);
                Ok(json!({
                    "index": index + 1,
                    "accounts": self.accounts_json(),
                    "message": tr!("已新建并切换到账户「{name}」，初始资金 {balance:.2}", "Created and switched to account \"{name}\", initial balance {balance:.2}"),
                }))
            }
            "account_switch" => {
                let position = self.account_position(request)?;
                self.session.switch_account(position);
                Ok(json!({
                    "accounts": self.accounts_json(),
                    "message": tr!("已切换到账户「{}」", "Switched to account \"{}\"", self.session.account_name()),
                }))
            }
            "account_remove" => {
                let position = self.account_position(request)?;
                let name = self
                    .session
                    .accounts()
                    .nth(position)
                    .map(|(name, _)| name.to_string())
                    .unwrap_or_default();
                if !self.session.remove_account(position) {
                    return Err(pick("至少要保留一个账户", "At least one account must remain").to_string());
                }
                Ok(json!({
                    "accounts": self.accounts_json(),
                    "message": tr!(
                        "已删除账户「{name}」，当前账户是「{}」", "Deleted account \"{name}\"; the current account is \"{}\"",
                        self.session.account_name()
                    ),
                }))
            }
            "account_rename" => {
                let position = self.account_position(request)?;
                let wanted = name_text(request, "to").ok_or(pick("缺少 to（新名字）", "Missing to (the new name)"))?;
                let name = self.valid_account_name(&wanted, Some(position))?;
                self.session.rename_account(position, name.clone());
                Ok(json!({
                    "accounts": self.accounts_json(),
                    "message": tr!("第 {} 个账户改名为「{name}」", "Account {} renamed to \"{name}\"", position + 1),
                }))
            }

            // ---- 界面 ----
            "layout" => {
                let panes = number(request, "panes").ok_or(pick("缺少 panes", "Missing panes"))?;
                if ![1.0, 2.0, 4.0].contains(&panes) {
                    return Err(pick("panes 只能是 1、2 或 4", "panes must be 1, 2 or 4").to_string());
                }
                self.layout = panes as usize;
                Ok(json!({"message": tr!("{} 个图表窗格", "{} chart pane(s)", self.layout)}))
            }
            "timeframe" => {
                let index = self.pane_index(request)?;
                let timeframe = parse_timeframe(text(request, "value").ok_or(pick("缺少 value", "Missing value"))?)?;
                self.panes[index].timeframe = timeframe;
                Ok(json!({"message": tr!("窗格 {} 周期 {}", "Pane {} timeframe {}", index + 1, timeframe.label())}))
            }
            "indicator_add" => {
                let pane_index = self.pane_index(request)?;
                let kind = IndicatorKind::parse(text(request, "name").ok_or(pick("缺少 name", "Missing name"))?)
                    .ok_or(pick("name 要写 ma、ema、boll、rsi、macd、stoch、adx 或 atr", "name must be ma, ema, boll, rsi, macd, stoch, adx or atr"))?;
                let mut indicator = Indicator::new(kind);
                indicator.apply_request(request)?;
                let pane = &mut self.panes[pane_index];
                if pane.indicators.len() >= MAX_INDICATORS {
                    return Err(tr!(
                        "一个窗格最多 {MAX_INDICATORS} 个指标，请先删除一个", "A pane can hold at most {MAX_INDICATORS} indicators; remove one first"
                    ));
                }
                let label = indicator.label();
                pane.indicators.push(indicator);
                Ok(json!({
                    "index": pane.indicators.len(),
                    "indicators": Self::indicators_json(pane),
                    "message": tr!("窗格 {} 添加指标 {label}", "Pane {}: added {label}", pane_index + 1),
                }))
            }
            "indicator_set" => {
                let pane_index = self.pane_index(request)?;
                let position = Self::indicator_position(&self.panes[pane_index], request)?;
                let pane = &mut self.panes[pane_index];
                pane.indicators[position].apply_request(request)?;
                let label = pane.indicators[position].label();
                Ok(json!({
                    "indicators": Self::indicators_json(pane),
                    "message": tr!("窗格 {} 第 {} 个指标改为 {label}", "Pane {}: indicator {} is now {label}", pane_index + 1, position + 1),
                }))
            }
            "indicator_remove" => {
                let pane_index = self.pane_index(request)?;
                let position = Self::indicator_position(&self.panes[pane_index], request)?;
                let pane = &mut self.panes[pane_index];
                let removed = pane.indicators.remove(position);
                Ok(json!({
                    "indicators": Self::indicators_json(pane),
                    "message": tr!("窗格 {} 删除指标 {}", "Pane {}: removed {}", pane_index + 1, removed.label()),
                }))
            }
            "theme" => {
                self.dark = match text(request, "value") {
                    Some("dark") => true,
                    Some("light") => false,
                    None => !self.dark,
                    _ => return Err(pick("value 要写 dark 或 light", "value must be dark or light").to_string()),
                };
                Ok(json!({"theme": if self.dark { "dark" } else { "light" }}))
            }
            "language" => {
                let chosen = match request.get("value") {
                    None | Some(Value::Null) => match language() {
                        Language::Zh => Language::En,
                        Language::En => Language::Zh,
                    },
                    Some(value) => value
                        .as_str()
                        .and_then(Language::parse)
                        .ok_or(pick("value 要写 zh 或 en", "value must be zh or en"))?,
                };
                set_language(chosen);
                self.localize_account_names();
                Ok(json!({
                    "language": chosen.key(),
                    "message": pick("界面语言：中文", "Language: English"),
                }))
            }
            "timezone" => {
                // 不写 value 是查询现在的时区。命令行里写 value=8 会变成数字，也要认。
                match request.get("value") {
                    None | Some(Value::Null) => {}
                    Some(value) => {
                        let written = value.as_str().map_or_else(|| value.to_string(), str::to_string);
                        // 数字转成文字可能带小数点："8.0"、"5.5"。
                        let parsed = match value.as_f64() {
                            Some(hours) if (-12.0..=14.0).contains(&hours) => {
                                Some(Zone::Fixed((hours * 60.0).round() as i32))
                            }
                            Some(_) => None,
                            None => Zone::parse(&written),
                        };
                        self.zone = parsed.ok_or(pick(
                            "value 要写 UTC、UTC+8 这样的偏移（-12 到 +14），或 london、new_york",
                            "value must be an offset such as UTC or UTC+8 (-12 to +14), or london, new_york",
                        ))?;
                    }
                }
                let label = self.zone.label(self.session.current_time_ms().unwrap_or(0));
                Ok(json!({
                    "timezone": self.zone.key(),
                    "message": tr!("显示时区：{label}", "Time zone: {label}"),
                }))
            }
            "grid" => {
                self.grid = boolean(request, "value").unwrap_or(!self.grid);
                Ok(json!({"grid": self.grid}))
            }
            "candle_colors" => {
                self.red_rises = match text(request, "value") {
                    Some("red_up") => true,
                    Some("green_up") => false,
                    None => !self.red_rises,
                    _ => return Err(pick("value 要写 red_up 或 green_up", "value must be red_up or green_up").to_string()),
                };
                Ok(json!({"candle_colors": if self.red_rises { "red_up" } else { "green_up" }}))
            }

            // ---- 标的和数据 ----
            "symbols" => Ok(json!({
                "current": self.current_dataset,
                "symbols": self.datasets.iter().enumerate().map(|(index, dataset)| json!({
                    "index": index,
                    "symbol": dataset.symbol,
                    "label": dataset.label(),
                })).collect::<Vec<_>>(),
            })),
            "symbol" => {
                let index = if let Some(index) = number(request, "index") {
                    index as usize
                } else {
                    let wanted = text(request, "value").ok_or(pick("缺少 value（品种代码）或 index", "Missing value (the symbol) or index"))?;
                    self.datasets
                        .iter()
                        .position(|dataset| dataset.symbol.eq_ignore_ascii_case(wanted))
                        .ok_or_else(|| tr!("标的列表里没有 {wanted}", "{wanted} is not in the symbol list"))?
                };
                self.select_dataset(index)?;
                Ok(json!({"message": tr!("已切换到 {}", "Switched to {}", self.dataset_label())}))
            }
            "import" => {
                let path = text(request, "path").ok_or(pick("缺少 path（CSV 文件路径）", "Missing path (the CSV file)"))?;
                let message = self.import_csv(path, text(request, "symbol"))?;
                Ok(json!({"message": message}))
            }

            // ---- 品种规格 ----
            "instrument" => {
                let changed = self.change_instrument(request)?;
                let instrument = self.session.instrument();
                let message = tr!(
                    "{}{}：{} 位小数，一手 {} 个单位，手数 {} 到 {}（步长 {}），按 UTC{:+} 切交易日", "{}{}: {} decimals, {} units per lot, lots {} to {} (step {}), trading day by UTC{:+}",
                    if changed { pick("品种规格已更新，", "Instrument updated. ") } else { "" },
                    instrument.symbol,
                    instrument.digits,
                    format_param(instrument.contract_size),
                    format_param(instrument.min_lot),
                    format_param(instrument.max_lot),
                    format_param(instrument.lot_step),
                    instrument.utc_offset_minutes as f64 / 60.0,
                );
                Ok(json!({"instrument": self.instrument_json(), "message": message}))
            }

            // ---- 画线 ----
            "drawings" => Ok(json!({
                "drawings": self.drawings.iter().map(|drawing| drawing.to_json(self.zone)).collect::<Vec<_>>(),
            })),
            "draw" => {
                let kind = DrawingKind::parse(
                    text(request, "kind").ok_or(pick("缺少 kind（hline、trend、rect、fib 或 rr）", "Missing kind (hline, trend, rect, fib or rr)"))?,
                )
                .ok_or(pick("kind 要写 hline、trend、rect、fib 或 rr", "kind must be hline, trend, rect, fib or rr"))?;
                if self.drawings.len() >= MAX_DRAWINGS {
                    return Err(tr!("最多 {MAX_DRAWINGS} 条画线，请先删掉一些", "At most {MAX_DRAWINGS} drawings; remove some first"));
                }
                let now = self.session.current_time_ms().unwrap_or(0);
                let id = self.next_drawing_id;
                let drawing = if kind.needs_two_points() {
                    let price1 = price_field(request, "price1")?.ok_or(pick("缺少 price1", "Missing price1"))?;
                    let price2 = price_field(request, "price2")?.ok_or(pick("缺少 price2", "Missing price2"))?;
                    let mut drawing = Drawing {
                        id,
                        kind,
                        time1_ms: time_field(request, "time1", self.zone)?.ok_or(pick("缺少 time1（或 time1_ms）", "Missing time1 (or time1_ms)"))?,
                        price1,
                        time2_ms: time_field(request, "time2", self.zone)?.ok_or(pick("缺少 time2（或 time2_ms）", "Missing time2 (or time2_ms)"))?,
                        price2,
                        ratio: 2.0,
                    };
                    if kind == DrawingKind::Rr {
                        if price1 == price2 {
                            return Err(pick("入场价（price1）和止损价（price2）不能相同", "The entry price (price1) and the stop price (price2) cannot be the same").to_string());
                        }
                        if let Some(ratio) = ratio_field(request, &drawing)? {
                            drawing.ratio = ratio;
                        }
                    }
                    drawing
                } else {
                    let price = price_field(request, "price")?.ok_or(pick("缺少 price", "Missing price"))?;
                    Drawing {
                        id,
                        kind,
                        time1_ms: now,
                        price1: price,
                        time2_ms: now,
                        price2: price,
                        ratio: 2.0,
                    }
                };
                let digits = self.session.instrument().digits as usize;
                let message = tr!("已画{}，编号 {id}", "Drew: {}, #{id}", drawing.describe(digits));
                let value = drawing.to_json(self.zone);
                self.drawings.push(drawing);
                self.next_drawing_id += 1;
                Ok(json!({"id": id, "drawing": value, "message": message}))
            }
            "draw_set" => {
                let position = self.drawing_position(request)?;
                let mut drawing = self.drawings[position].clone();
                // 水平线只有一个价格，写 price 就行。
                if let Some(price) = price_field(request, "price")? {
                    drawing.price1 = price;
                    if !drawing.kind.needs_two_points() {
                        drawing.price2 = price;
                    }
                }
                if let Some(price) = price_field(request, "price1")? {
                    drawing.price1 = price;
                }
                if let Some(price) = price_field(request, "price2")? {
                    drawing.price2 = price;
                }
                if let Some(time) = time_field(request, "time1", self.zone)? {
                    drawing.time1_ms = time;
                }
                if let Some(time) = time_field(request, "time2", self.zone)? {
                    drawing.time2_ms = time;
                }
                if drawing.kind == DrawingKind::Rr {
                    if drawing.price1 == drawing.price2 {
                        return Err(pick("入场价（price1）和止损价（price2）不能相同", "The entry price (price1) and the stop price (price2) cannot be the same").to_string());
                    }
                    if let Some(ratio) = ratio_field(request, &drawing)? {
                        drawing.ratio = ratio;
                    }
                }
                let digits = self.session.instrument().digits as usize;
                let message = tr!("画线 {} 改为{}", "Drawing #{} is now: {}", drawing.id, drawing.describe(digits));
                let value = drawing.to_json(self.zone);
                self.drawings[position] = drawing;
                Ok(json!({"drawing": value, "message": message}))
            }
            "draw_remove" => {
                let position = self.drawing_position(request)?;
                let removed = self.drawings.remove(position);
                let digits = self.session.instrument().digits as usize;
                Ok(json!({"message": tr!("已删除{}", "Removed: {}", removed.describe(digits))}))
            }
            "draw_clear" => {
                let count = self.drawings.len();
                self.drawings.clear();
                Ok(json!({"removed": count, "message": tr!("已清除 {count} 条画线", "Removed {count} drawing(s)")}))
            }

            // ---- 复盘 ----
            "trade_markers" => {
                self.trade_markers = boolean(request, "value").unwrap_or(!self.trade_markers);
                Ok(json!({
                    "trade_markers": self.trade_markers,
                    "message": if self.trade_markers {
                        pick("在图上标出开仓和平仓的位置", "Entry and exit markers are shown on the chart")
                    } else {
                        pick("不在图上标开仓和平仓的位置", "Entry and exit markers are hidden")
                    },
                }))
            }
            "blind" => {
                let blind = boolean(request, "value").unwrap_or(!self.blind);
                if blind && !self.blind {
                    // 从打开的这一刻算"第 0 天"。
                    self.blind_anchor_ms = self.session.current_time_ms().unwrap_or(0);
                }
                self.blind = blind;
                Ok(json!({
                    "blind": blind,
                    "message": if blind {
                        pick("盲测已打开：界面上不再显示日期，只显示第几天和几点几分", "Blind mode on: the screen shows a day number and the time of day instead of dates")
                    } else {
                        pick("盲测已关闭", "Blind mode off")
                    },
                }))
            }
            "random_start" => {
                let total = self.session.ticks().len();
                // 落在 10% 到 90% 之间：前面有历史可看，后面有行情可放。
                let (low, high) = (total / 10, total * 9 / 10);
                let seed = match number(request, "seed") {
                    Some(seed) => seed as u64,
                    None => std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |elapsed| elapsed.as_nanos() as u64),
                };
                let target = low + (scramble(seed) % (high - low).max(1) as u64) as usize;
                // 换一段行情重新开始：未平仓的订单不带过去，已平仓的记录留着。
                let cancelled = self.session.void_open_orders();
                self.session.pause();
                self.session.seek(target.max(1));
                if self.blind {
                    self.blind_anchor_ms = self.session.current_time_ms().unwrap_or(0);
                }
                Ok(self.jump_result(pick("已随机跳到", "Jumped at random to"), cancelled))
            }
            "save" => {
                let path = self
                    .state_file
                    .clone()
                    .ok_or(pick("这次运行没有开存盘", "Saving is not enabled in this run"))?;
                self.save_to(&path)?;
                self.dirty = false;
                Ok(json!({
                    "path": path.display().to_string(),
                    "message": tr!("已保存到 {}", "Saved to {}", path.display()),
                }))
            }

            "quit" => {
                self.quit_requested = true;
                Ok(json!({"message": pick("正在关闭", "Closing")}))
            }
            other => Err(tr!("不认识的命令 {other}。发 {{\"cmd\":\"help\"}} 可以看全部命令", "Unknown command {other}. Send {{\"cmd\":\"help\"}} to list all commands")),
        }
    }
}

fn parse_timeframe(label: &str) -> Result<Timeframe, String> {
    Timeframe::ALL
        .into_iter()
        .find(|timeframe| timeframe.label().eq_ignore_ascii_case(label))
        .ok_or_else(|| pick("周期要写 M1、M5、M15、M30、H1、H4 或 D1", "The timeframe must be M1, M5, M15, M30, H1, H4 or D1").to_string())
}

/// 从存盘记录里恢复一个指标。种类认不出来就丢掉；参数不合法的保留默认值。
fn restore_indicator(saved: &SavedIndicator) -> Option<Indicator> {
    let mut indicator = Indicator::new(IndicatorKind::parse(&saved.name)?);
    for (position, &value) in saved.params.iter().enumerate() {
        let _ = indicator.set_param(position, value);
    }
    Some(indicator)
}

/// 读命令里的一个价格。没写返回 `None`；写了但不是正数要报错。
fn price_field(request: &Value, key: &str) -> Result<Option<f64>, String> {
    match request.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_f64() {
            Some(price) if price.is_finite() && price > 0.0 => Ok(Some(price)),
            _ => Err(tr!("{key} 要写大于 0 的价格", "{key} must be a price greater than 0")),
        },
    }
}

/// 读命令里的一个时间。可以写文字（`time1="2024-01-15 10:30:00"`），也可以写毫秒（`time1_ms=…`）。
fn time_field(request: &Value, key: &str, zone: Zone) -> Result<Option<i64>, String> {
    if let Some(time_ms) = number(request, &format!("{key}_ms")) {
        return Ok(Some(time_ms as i64));
    }
    match request.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => zone.parse_time(text)
            .map(Some)
            .ok_or_else(|| tr!("{key} 的格式要像 2024-01-15 10:30:00（只写日期也可以）", "{key} must look like 2024-01-15 10:30:00 (a date alone also works)")),
        Some(_) => Err(tr!("{key} 要写时间，例如 \"2024-01-15 10:30:00\"；毫秒时间戳用 {key}_ms", "{key} must be a time such as \"2024-01-15 10:30:00\"; use {key}_ms for a millisecond timestamp")),
    }
}

/// 读盈亏比的倍数。可以直接写 `ratio`，也可以写目标价 `target` 让程序换算。
fn ratio_field(request: &Value, drawing: &Drawing) -> Result<Option<f64>, String> {
    if let Some(target) = price_field(request, "target")? {
        let ratio = (target - drawing.price1) / (drawing.price1 - drawing.price2);
        if !ratio.is_finite() || ratio <= 0.0 {
            return Err(pick("目标价（target）要和止损价分在入场价的两侧", "The target must be on the opposite side of the entry from the stop").to_string());
        }
        return Ok(Some(ratio));
    }
    match request.get("ratio") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_f64() {
            Some(ratio) if ratio.is_finite() && ratio > 0.0 && ratio <= 100.0 => Ok(Some(ratio)),
            _ => Err(pick("ratio（盈亏比的倍数）要在 0 到 100 之间", "ratio must be between 0 and 100").to_string()),
        },
    }
}

/// 把一个数搅乱，当随机数用（随机起点不需要多好的随机性）。
fn scramble(seed: u64) -> u64 {
    let mut value = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

/// CSV 里的一格：有逗号、引号或换行时要用引号包起来。
fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// 导出报告时各项统计的中文名，顺序就是写进文件的顺序。
const REPORT_LABELS: &[(&str, Text)] = &[
    ("trades", bilingual("交易笔数", "Trades")),
    ("wins", bilingual("盈利笔数", "Winning trades")),
    ("losses", bilingual("亏损笔数", "Losing trades")),
    ("breakeven", bilingual("持平笔数", "Break-even trades")),
    ("win_rate", bilingual("胜率", "Win rate")),
    ("net_profit", bilingual("净盈亏", "Net profit")),
    ("return_percent", bilingual("收益率（%）", "Return (%)")),
    ("gross_profit", bilingual("总盈利", "Gross profit")),
    ("gross_loss", bilingual("总亏损", "Gross loss")),
    ("profit_factor", bilingual("盈利因子", "Profit factor")),
    ("average_win", bilingual("平均盈利", "Average win")),
    ("average_loss", bilingual("平均亏损", "Average loss")),
    ("payoff_ratio", bilingual("盈亏比", "Payoff ratio")),
    ("expectancy", bilingual("每笔期望", "Expectancy per trade")),
    ("largest_win", bilingual("最大单笔盈利", "Largest win")),
    ("largest_loss", bilingual("最大单笔亏损", "Largest loss")),
    ("max_consecutive_wins", bilingual("最多连胜", "Most wins in a row")),
    ("max_consecutive_losses", bilingual("最多连亏", "Most losses in a row")),
    ("max_drawdown", bilingual("最大回撤", "Max drawdown")),
    ("max_drawdown_percent", bilingual("最大回撤（%）", "Max drawdown (%)")),
    ("long_trades", bilingual("多单笔数", "Long trades")),
    ("long_wins", bilingual("多单盈利笔数", "Winning long trades")),
    ("short_trades", bilingual("空单笔数", "Short trades")),
    ("short_wins", bilingual("空单盈利笔数", "Winning short trades")),
    ("commission", bilingual("手续费合计", "Total commission")),
    ("average_holding_seconds", bilingual("平均持仓秒数", "Average holding time (s)")),
    ("closed_by_stop_loss", bilingual("止损平仓", "Closed by stop loss")),
    ("closed_by_take_profit", bilingual("止盈平仓", "Closed by take profit")),
    ("closed_manually", bilingual("手动平仓", "Manual close")),
    ("closed_by_stop_out", bilingual("强平", "Stop-out")),
];

/// 读命令里的初始资金。不写就是默认的 10000；写了但不是数字要报错，不能悄悄当成默认值。
fn balance_from(request: &Value) -> Result<f64, String> {
    let balance = match request.get("balance") {
        None | Some(Value::Null) => AccountConfig::default().initial_balance,
        Some(value) => value.as_f64().ok_or(pick("balance 要填一个数字", "balance must be a number"))?,
    };
    if !balance.is_finite() || balance <= 0.0 {
        return Err(pick("初始资金要大于 0", "The initial balance must be greater than 0").to_string());
    }
    Ok(balance)
}

/// 读一个名字。命令行里写 `name=2` 会被当成数字，这里把数字也当名字收下。
fn name_text(request: &Value, key: &str) -> Option<String> {
    match request.get(key)? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// 把交易报告转成 JSON。算不出来的比率（比如还没有交易时的胜率）是 null。
fn report_json(report: &TradeReport) -> Value {
    json!({
        "trades": report.trades,
        "wins": report.wins,
        "losses": report.losses,
        "breakeven": report.breakeven,
        "win_rate": report.win_rate,
        "net_profit": report.net_profit,
        "return_percent": report.return_percent,
        "gross_profit": report.gross_profit,
        "gross_loss": report.gross_loss,
        "profit_factor": report.profit_factor,
        "average_win": report.average_win,
        "average_loss": report.average_loss,
        "payoff_ratio": report.payoff_ratio,
        "expectancy": report.expectancy,
        "largest_win": report.largest_win,
        "largest_loss": report.largest_loss,
        "max_consecutive_wins": report.max_consecutive_wins,
        "max_consecutive_losses": report.max_consecutive_losses,
        "max_drawdown": report.max_drawdown,
        "max_drawdown_percent": report.max_drawdown_percent,
        "long_trades": report.long_trades,
        "long_wins": report.long_wins,
        "short_trades": report.short_trades,
        "short_wins": report.short_wins,
        "commission": report.commission,
        "average_holding_seconds": report.average_holding_ms.map(|ms| ms / 1000),
        "closed_by_stop_loss": report.closed_by_stop_loss,
        "closed_by_take_profit": report.closed_by_take_profit,
        "closed_manually": report.closed_manually,
        "closed_by_stop_out": report.closed_by_stop_out,
    })
}

fn describe_event(event: &pricelapse_engine::Event) -> String {
    use pricelapse_engine::Event;
    match event {
        Event::PendingFilled { order_id } => tr!("挂单 {order_id} 已成交", "Pending order #{order_id} filled"),
        Event::PendingRejected { order_id, reason } => tr!("挂单 {order_id} 被拒绝：{reason}", "Pending order #{order_id} rejected: {reason}"),
        Event::Closed(trade) => tr!(
            "{}：编号 {}，成交价 {:.2}，盈亏 {:+.2}", "{}: #{}, filled at {:.2}, profit {:+.2}",
            trade.reason.label(),
            trade.id,
            trade.close_price,
            trade.profit
        ),
    }
}

/// `help` 命令返回的说明。
const COMMANDS: &[&str] = &[
    "state — 当前时间、报价、账户、持仓、挂单、界面设置",
    "bars timeframe=M5 count=100 — 最近的 K 线（只到回放位置为止）",
    "history — 当前账户已平仓的交易明细和报告",
    "report — 当前账户的交易报告：胜率、净盈亏、盈利因子、盈亏比、最大回撤、连胜连亏等",
    "play / pause / toggle — 播放、暂停、切换",
    "step count=1 — 前进（逐 tick 时一个报价，逐分钟时一分钟）",
    "back count=1 — 后退",
    "seek time=\"2024-01-15 10:30:00\" 或 seek progress=0.5 — 跳到某个时间，或数据的某个位置（0 到 1）",
    "  往回跳时：已平仓的记录和余额不变，未平仓的持仓和挂单会被取消",
    "jump_preview time=…（或 time_ms、progress）/ jump_confirm / jump_cancel — 界面上拖进度线用的两步跳转：先预览（之后的 K 线变虚线），确认后才真正回到那个时间",
    "speed value=60 — 回放速度，相对真实时间的倍数",
    "unit value=tick|minute — 回放粒度",
    "buy / sell lots=0.1 [sl=价格] [tp=价格] — 市价单",
    "buy_limit / sell_limit / buy_stop / sell_stop price=价格 lots=0.1 [sl=] [tp=] — 挂单",
    "close id=1 [lots=0.05] — 平仓，可只平一部分",
    "close_all [filter=all|profit|loss|buy|sell] — 批量平仓：全部、只平盈利的、只平亏损的、只平多单、只平空单",
    "modify id=1 [sl=价格] [tp=价格] — 改止损止盈，不写的那一项会被取消",
    "cancel id=2 — 撤销挂单",
    "modify_order id=2 price=价格 — 改挂单的价格（图上拖挂单线就是这条命令）",
    "note id=1 text=\"追高了\" — 给已平仓的交易写备注（id 见 history）；text 留空是清除",
    "equity — 当前账户的资金曲线：初始资金，以及每平掉一笔之后的余额",
    "export_report [path=文件.csv] — 把成交记录、备注和报告导出成 CSV；不写 path 就存到数据目录的 reports 文件夹",
    "spread points=20 或 spread mode=data — 固定点差或用数据自带的",
    "settlement value=T0|T1 — 交收规则",
    "allow_short value=true|false — 是否允许做空",
    "leverage value=100（或 value=unlimited 表示无限）/ commission value=3.5 / stop_out value=50 — 杠杆、每手单边手续费、强平线",
    "  下单时会按可用保证金和杠杆校验手数；state 里的 account.max_lots 是各方向最多还能开的手数",
    "reset [balance=10000] — 重置当前账户：清空持仓、挂单和战绩，按这个金额重新开始；不写就是 10000。回放位置不变",
    "accounts — 列出所有模拟账户",
    "account_add [name=名字] [balance=10000] — 新建账户并切换过去，设置沿用当前账户的",
    "account_switch index=2（或 name=名字）— 切换当前账户；下单、平仓、重置都作用在当前账户上",
    "account_remove index=2（或 name=名字）— 删除账户，至少保留一个",
    "account_rename index=1 to=新名字 — 改名",
    "  各个账户共用同一条行情：不是当前的账户也照常算盈亏、触发止损止盈",
    "layout panes=1|2|4 — 图表窗格数",
    "timeframe pane=1 value=M15 — 某个窗格的周期",
    "indicator_add pane=1 name=ma|ema|boll|rsi|macd|stoch|adx|atr [参数=值 ...] — 添加指标，同一种可以加多个；每个窗格最多 5 个",
    "indicator_set pane=1 index=1 参数=值 ... — 改第几个指标的参数（index 从 1 数起，顺序见 state）",
    "indicator_remove pane=1 index=1 — 删除第几个指标",
    "  指标参数：ma/ema/rsi/adx/atr 是 period；boll 是 period、width；macd 是 fast、slow、signal；stoch 是 k、slowing、d",
    "theme [value=dark|light] / grid [value=true|false] / candle_colors [value=red_up|green_up]",
    "language [value=zh|en] — 界面语言：中文或英文，不写 value 就换成另一种；接口返回的提示也跟着变",
    "timezone [value=UTC|UTC+8|+5:30|london|new_york] — 显示时区；伦敦、纽约自动处理夏令时。不写 value 是查询",
    "  命令和应答里的文字时间都按这个时区写（末尾加 Z 表示 UTC）；_ms 结尾的毫秒时间戳不受影响。K 线仍按 UTC 切分",
    "symbols — 标的列表；symbol value=XAUUSD — 切换标的",
    "import path=文件.csv [symbol=XAUUSD] — 导入 tick 的 CSV（边读边写，大文件也能导；价格的小数位按数据来）",
    "  每份数据各自记着回放位置、账户（持仓、挂单、成交记录）和画线，切走再切回来会恢复",
    "instrument — 看当前品种的规格",
    "instrument [digits=2] [contract_size=100] [min_lot=0.01] [lot_step=0.01] [max_lot=100] [utc_offset=8] — 改规格：小数位、一手多少单位、手数范围和步长、比 UTC 快几小时（T+1 按它切交易日）",
    "instrument reset=true — 恢复成程序按品种代码给的默认规格",
    "draw kind=hline price=2050 — 画水平线",
    "draw kind=trend|rect|fib|rr time1=\"2024-01-15 10:00\" price1=… time2=… price2=… — 画趋势线、矩形、斐波那契回撤、盈亏比（时间也可以写 time1_ms、time2_ms）",
    "  盈亏比：price1 是入场价，price2 是止损价，再写 ratio=2（倍数）或 target=目标价",
    "drawings — 列出当前数据上的画线；draw_set id=1 [price=…] [price1=… time1=… price2=… time2=… ratio=…] — 改一条；draw_remove id=1 — 删一条；draw_clear — 全部清除",
    "trade_markers [value=true|false] — 是否在图上标出开仓、平仓的位置并连线",
    "blind [value=true|false] — 盲测：界面上不显示日期，只显示第几天和几点几分（接口返回的时间不变）",
    "random_start — 随机跳到数据中的某个位置重新开始；未平仓的订单会被取消，已平仓的记录不变",
    "save — 立刻存盘。平时有变化会自动存，退出时也会存；state 里的 state_file 是存到哪",
    "quit — 关闭程序",
];

/// 同样的说明，英文版。和 [`COMMANDS`] 一行对一行。
const COMMANDS_EN: &[&str] = &[
    "state — current time, quote, account, positions, pending orders and UI settings",
    "bars timeframe=M5 count=100 — recent bars (only up to the replay position)",
    "history — closed trades of the current account, with the report",
    "report — trading report of the current account: win rate, net profit, profit factor, payoff ratio, max drawdown, streaks and more",
    "play / pause / toggle — play, pause, switch between the two",
    "step count=1 — step forward (one quote in tick mode, one minute in minute mode)",
    "back count=1 — step back",
    "seek time=\"2024-01-15 10:30:00\" or seek progress=0.5 — jump to a time, or to a position in the data (0 to 1)",
    "  When jumping back: closed trades and the balance stay, open positions and pending orders are cancelled",
    "jump_preview time=… (or time_ms, progress) / jump_confirm / jump_cancel — the two-step jump used when dragging the progress line: preview first (later bars turn dashed), then confirm to really go back",
    "speed value=60 — replay speed, as a multiple of real time",
    "unit value=tick|minute — replay step",
    "buy / sell lots=0.1 [sl=price] [tp=price] — market order",
    "buy_limit / sell_limit / buy_stop / sell_stop price=price lots=0.1 [sl=] [tp=] — pending order",
    "close id=1 [lots=0.05] — close a position, optionally only part of it",
    "close_all [filter=all|profit|loss|buy|sell] — close many: all, only winners, only losers, only longs, only shorts",
    "modify id=1 [sl=price] [tp=price] — change stop loss and take profit; the one you leave out is removed",
    "cancel id=2 — cancel a pending order",
    "modify_order id=2 price=price — move a pending order (dragging its line on the chart sends this command)",
    "note id=1 text=\"chased the move\" — write a note on a closed trade (id as in history); an empty text clears it",
    "equity — equity curve of the current account: the initial balance, then the balance after each closed trade",
    "export_report [path=file.csv] — export trades, notes and the report as CSV; without path it goes to the reports folder in the data directory",
    "spread points=20 or spread mode=data — fixed spread, or the spread in the data",
    "settlement value=T0|T1 — settlement rule",
    "allow_short value=true|false — whether short selling is allowed",
    "leverage value=100 (or value=unlimited) / commission value=3.5 / stop_out value=50 — leverage, commission per lot per side, stop-out level",
    "  Orders are checked against free margin and leverage; account.max_lots in state is the most you can still open on each side",
    "reset [balance=10000] — reset the current account: clear positions, pending orders and history and start again with this amount (10000 if left out). The replay position stays",
    "accounts — list all simulated accounts",
    "account_add [name=name] [balance=10000] — create an account and switch to it; settings are copied from the current one",
    "account_switch index=2 (or name=name) — switch accounts; orders, closing and reset act on the current account",
    "account_remove index=2 (or name=name) — delete an account; at least one must remain",
    "account_rename index=1 to=new-name — rename an account",
    "  All accounts share the same prices: the ones that are not current still track profit and trigger stop loss and take profit",
    "layout panes=1|2|4 — number of chart panes",
    "timeframe pane=1 value=M15 — timeframe of one pane",
    "indicator_add pane=1 name=ma|ema|boll|rsi|macd|stoch|adx|atr [param=value ...] — add an indicator; the same kind can be added more than once; at most 5 per pane",
    "indicator_set pane=1 index=1 param=value ... — change an indicator's parameters (index counts from 1, in the order shown in state)",
    "indicator_remove pane=1 index=1 — remove an indicator",
    "  Parameters: ma/ema/rsi/adx/atr take period; boll takes period, width; macd takes fast, slow, signal; stoch takes k, slowing, d",
    "theme [value=dark|light] / grid [value=true|false] / candle_colors [value=red_up|green_up]",
    "language [value=zh|en] — UI language: Chinese or English; without value it switches to the other one. Messages returned by the API follow it",
    "timezone [value=UTC|UTC+8|+5:30|london|new_york] — display time zone; London and New York follow daylight saving time. Without value it reports the current one",
    "  Text times in commands and responses use this zone (add Z at the end for UTC); millisecond timestamps ending in _ms are not affected. Bars are still split by UTC",
    "symbols — list of symbols; symbol value=XAUUSD — switch symbol",
    "import path=file.csv [symbol=XAUUSD] — import a tick CSV (streamed, so large files work; price decimals follow the data)",
    "  Each dataset keeps its own replay position, accounts (positions, pending orders, trades) and drawings; they come back when you switch back",
    "instrument — show the current instrument's specification",
    "instrument [digits=2] [contract_size=100] [min_lot=0.01] [lot_step=0.01] [max_lot=100] [utc_offset=8] — change it: decimals, units per lot, lot range and step, hours ahead of UTC (T+1 uses it to split trading days)",
    "instrument reset=true — restore the default specification for this symbol",
    "draw kind=hline price=2050 — draw a horizontal line",
    "draw kind=trend|rect|fib|rr time1=\"2024-01-15 10:00\" price1=… time2=… price2=… — draw a trend line, rectangle, Fibonacci retracement or risk/reward box (time1_ms and time2_ms also work)",
    "  Risk/reward: price1 is the entry, price2 is the stop; add ratio=2 (a multiple) or target=price",
    "drawings — list drawings on the current data; draw_set id=1 [price=…] [price1=… time1=… price2=… time2=… ratio=…] — change one; draw_remove id=1 — remove one; draw_clear — remove all",
    "trade_markers [value=true|false] — whether to mark and connect entries and exits on the chart",
    "blind [value=true|false] — blind mode: the screen shows a day number and the time of day instead of dates (times returned by the API are unchanged)",
    "random_start — jump to a random position in the data; open orders are cancelled, closed trades stay",
    "save — save now. Changes are saved automatically, and again on exit; state_file in state is where",
    "quit — close the app",
];

#[cfg(test)]
mod tests {
    use super::*;
    use pricelapse_data::time::format_datetime;

    #[test]
    fn the_time_zone_applies_to_text_times_both_ways() {
        let mut state = state();
        let now = state.session.current_time_ms().unwrap();
        let bars_before = run(&mut state, json!({"cmd": "bars", "timeframe": "H1", "count": 3}));
        let set = run(&mut state, json!({"cmd": "timezone", "value": "UTC+8"}));
        assert_ok(&set);
        assert_eq!(set["timezone"], "UTC+8");
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["time"], json!(format_datetime(now + 8 * 3_600_000)));
        assert_eq!(snapshot["ui"]["timezone"], "UTC+8");
        assert_eq!(state.display_time(now), format_datetime(now + 8 * 3_600_000));
        // K 线本身不变，只是文字时间换了
        let bars = run(&mut state, json!({"cmd": "bars", "timeframe": "H1", "count": 3}));
        assert_eq!(bars["bars"][0]["time_ms"], bars_before["bars"][0]["time_ms"]);
        assert_ne!(bars["bars"][0]["time"], bars_before["bars"][0]["time"]);

        // 按当地时间跳转；带 Z 的按 UTC
        let target = now - 4 * 3_600_000;
        let local = format_datetime(target + 8 * 3_600_000);
        assert_ok(&run(&mut state, json!({"cmd": "seek", "time": local})));
        let there = state.session.current_time_ms().unwrap();
        assert!((there - target).abs() < 60_000, "{there} {target}");
        assert_ok(&run(&mut state, json!({"cmd": "seek", "time": format!("{}Z", format_datetime(now))})));
        assert!((state.session.current_time_ms().unwrap() - now).abs() < 60_000);

        // 画线的时间也一样
        let drawn = run(&mut state, json!({"cmd": "draw", "kind": "trend",
            "time1": "2024-01-10 08:00", "price1": 2300, "time2": "2024-01-10 09:00", "price2": 2310}));
        assert_ok(&drawn);
        let line = &run(&mut state, json!({"cmd": "drawings"}))["drawings"][0];
        assert_eq!(line["time1"], "2024-01-10 08:00:00");
        assert_eq!(line["time1_ms"], json!(1_704_844_800_000_i64));

        // 数字、查询、写错
        assert_eq!(run(&mut state, json!({"cmd": "timezone", "value": -3.5}))["timezone"], "UTC-3:30");
        assert_eq!(run(&mut state, json!({"cmd": "timezone", "value": "mars"}))["ok"], json!(false));
        assert_eq!(run(&mut state, json!({"cmd": "timezone", "value": 20}))["ok"], json!(false));
        assert_eq!(run(&mut state, json!({"cmd": "timezone"}))["timezone"], "UTC-3:30");

        // 存盘再读回来
        assert_ok(&run(&mut state, json!({"cmd": "timezone", "value": "new_york"})));
        let mut restored = AppState::new();
        restored.apply_saved(state.to_saved()).unwrap();
        assert_eq!(restored.zone, Zone::NewYork);
    }

    #[test]
    fn blind_days_change_at_local_midnight() {
        let mut state = state();
        assert_ok(&run(&mut state, json!({"cmd": "timezone", "value": "UTC+8"})));
        assert_ok(&run(&mut state, json!({"cmd": "blind", "value": true})));
        let now = state.session.current_time_ms().unwrap();
        let midnight = Zone::Fixed(480).from_local(Zone::Fixed(480).to_local(now).div_euclid(MS_PER_DAY) * MS_PER_DAY);
        assert_eq!(state.display_time(midnight), "D+0 00:00:00");
        assert_eq!(state.display_time(midnight - 1000), "D-1 23:59:59");
    }

    fn has_chinese(text: &str) -> bool {
        text.chars().any(|c| ('\u{3000}'..='\u{9fff}').contains(&c) || ('\u{ff00}'..='\u{ffef}').contains(&c))
    }

    #[test]
    fn language_switches_messages_and_automatic_names() {
        let mut state = state();
        assert_ok(&run(&mut state, json!({"cmd": "account_add", "name": "我的账户"})));
        let response = run(&mut state, json!({"cmd": "language", "value": "en"}));
        assert_ok(&response);
        assert_eq!(state.status, "Language: English");
        let names: Vec<String> = state.session.accounts().map(|(name, _)| name.to_string()).collect();
        assert_eq!(names, ["Account 1", "我的账户"], "names the user chose stay");
        let error = run(&mut state, json!({"cmd": "buy"}));
        assert_eq!(error["error"], "Missing lots");
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["ui"]["language"], "en");
        assert_eq!(state.to_saved().ui.language, "en");

        assert!(run(&mut state, json!({"cmd": "language", "value": "fr"}))["ok"] == json!(false));
        // 不写 value：换成另一种
        assert_ok(&run(&mut state, json!({"cmd": "language"})));
        assert_eq!(language(), Language::Zh);
        assert_eq!(state.session.account_name(), "我的账户");
        assert!(state.session.accounts().any(|(name, _)| name == "账户 1"));
    }

    #[test]
    fn the_saved_language_is_restored() {
        let mut state = state();
        assert_ok(&run(&mut state, json!({"cmd": "language", "value": "en"})));
        let saved = state.to_saved();
        set_language(Language::Zh);
        let mut restored = AppState::new();
        restored.apply_saved(saved).unwrap();
        assert_eq!(language(), Language::En);
        assert_eq!(restored.session.account_name(), "Account 1");
    }

    #[test]
    fn both_help_lists_cover_the_same_commands() {
        assert_eq!(COMMANDS.len(), COMMANDS_EN.len());
        for (zh, en) in COMMANDS.iter().zip(COMMANDS_EN) {
            assert!(!has_chinese(en), "{en}");
            assert_eq!(zh.starts_with("  "), en.starts_with("  "), "{en}");
            if !zh.starts_with("  ") {
                assert_eq!(zh.split_whitespace().next(), en.split_whitespace().next());
            }
        }
    }

    fn state() -> AppState {
        AppState::new()
    }

    fn run(state: &mut AppState, request: Value) -> Value {
        state.execute(&request)
    }

    fn assert_ok(response: &Value) {
        assert_eq!(response["ok"], json!(true), "{response}");
    }

    #[test]
    fn state_reports_quote_account_and_ui() {
        let mut state = state();
        let response = run(&mut state, json!({"cmd": "state"}));
        assert_ok(&response);
        assert_eq!(response["symbol"], "XAUUSD");
        assert!(response["bid"].as_f64().unwrap() > 0.0);
        assert_eq!(response["account"]["balance"], json!(10_000.0));
        assert_eq!(response["ui"]["theme"], "dark");
        assert_eq!(response["playing"], json!(false));
    }

    #[test]
    fn buy_then_close_through_commands() {
        let mut state = state();
        let bought = run(&mut state, json!({"cmd": "buy", "lots": 0.1}));
        assert_ok(&bought);
        let id = bought["id"].as_u64().unwrap();
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["positions"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["positions"][0]["side"], "buy");

        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 50})));
        let closed = run(&mut state, json!({"cmd": "close", "id": id}));
        assert_ok(&closed);
        assert!(closed["profit"].is_number());
        let history = run(&mut state, json!({"cmd": "history"}));
        assert_eq!(history["count"], json!(1));
    }

    #[test]
    fn stop_loss_set_by_command_closes_the_position_automatically() {
        let mut state = state();
        let bid = run(&mut state, json!({"cmd": "state"}))["bid"].as_f64().unwrap();
        // 止盈止损都设得很近，往前走一段必然碰到其中一个
        let bought = run(
            &mut state,
            json!({"cmd": "buy", "lots": 0.1, "sl": bid - 0.5, "tp": bid + 0.5}),
        );
        assert_ok(&bought);
        assert_ok(&run(&mut state, json!({"cmd": "unit", "value": "minute"})));
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 120})));
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert!(snapshot["positions"].as_array().unwrap().is_empty(), "{snapshot}");
        let history = run(&mut state, json!({"cmd": "history"}));
        let reason = history["trades"][0]["reason"].as_str().unwrap();
        assert!(reason == "止损" || reason == "止盈", "{reason}");
    }

    #[test]
    fn failures_come_back_as_errors_not_panics() {
        let mut state = state();
        for request in [
            json!({}),
            json!({"cmd": "nonsense"}),
            json!({"cmd": "buy"}),
            json!({"cmd": "buy", "lots": -1}),
            json!({"cmd": "close", "id": 999}),
            json!({"cmd": "layout", "panes": 3}),
            json!({"cmd": "timeframe", "pane": 9, "value": "M5"}),
            json!({"cmd": "timeframe", "pane": 1, "value": "M7"}),
            json!({"cmd": "spread"}),
            json!({"cmd": "speed", "value": 0}),
            json!({"cmd": "seek"}),
            json!({"cmd": "import", "path": "this-file-does-not-exist.csv"}),
        ] {
            let response = run(&mut state, request.clone());
            assert_eq!(response["ok"], json!(false), "{request} -> {response}");
            assert!(response["error"].is_string());
        }
    }

    #[test]
    fn spread_and_settlement_commands_change_the_account() {
        let mut state = state();
        assert_ok(&run(&mut state, json!({"cmd": "spread", "points": 50})));
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["spread_points"], json!(50.0));
        assert_eq!(snapshot["account"]["spread_mode"]["fixed_points"], json!(50.0));

        assert_ok(&run(&mut state, json!({"cmd": "settlement", "value": "T1"})));
        let bought = run(&mut state, json!({"cmd": "buy", "lots": 0.1}));
        let id = bought["id"].as_u64().unwrap();
        let closed = run(&mut state, json!({"cmd": "close", "id": id}));
        assert_eq!(closed["ok"], json!(false));
        assert!(closed["error"].as_str().unwrap().contains("T+1"));

        assert_ok(&run(&mut state, json!({"cmd": "allow_short", "value": false})));
        assert_eq!(run(&mut state, json!({"cmd": "sell", "lots": 0.1}))["ok"], json!(false));
    }

    #[test]
    fn ui_commands_change_layout_theme_and_panes() {
        let mut state = state();
        assert_ok(&run(&mut state, json!({"cmd": "layout", "panes": 4})));
        assert_ok(&run(&mut state, json!({"cmd": "timeframe", "pane": 2, "value": "h4"})));
        assert_ok(&run(&mut state, json!({"cmd": "indicator_add", "pane": 2, "name": "macd"})));
        assert_ok(&run(&mut state, json!({"cmd": "indicator_add", "pane": 2, "name": "boll"})));
        // 窗格 2 原本的第 1 个指标是默认的 MA，删掉它
        assert_ok(&run(&mut state, json!({"cmd": "indicator_remove", "pane": 2, "index": 1})));
        assert_ok(&run(&mut state, json!({"cmd": "theme", "value": "light"})));
        assert_ok(&run(&mut state, json!({"cmd": "grid", "value": false})));
        let ui = run(&mut state, json!({"cmd": "state"}))["ui"].clone();
        assert_eq!(ui["layout"], json!(4));
        assert_eq!(ui["theme"], "light");
        assert_eq!(ui["grid"], json!(false));
        assert_eq!(ui["panes"][1]["timeframe"], "H4");
        assert_eq!(labels(&ui["panes"][1]), ["MACD(12,26,9)", "BOLL(20,2)"]);
        // 别的窗格不受影响
        assert_eq!(labels(&ui["panes"][0]), ["MA(20)"]);
    }

    /// 取出一个窗格里各个指标的显示名。
    fn labels(pane: &Value) -> Vec<String> {
        pane["indicators"]
            .as_array()
            .unwrap()
            .iter()
            .map(|indicator| indicator["label"].as_str().unwrap().to_string())
            .collect()
    }

    fn pane_labels(state: &mut AppState, pane: usize) -> Vec<String> {
        labels(&run(state, json!({"cmd": "state"}))["ui"]["panes"][pane - 1])
    }

    #[test]
    fn a_pane_holds_at_most_five_indicators() {
        let mut state = state();
        // 默认已经有 MA，再加四个就满了
        for name in ["ema", "boll", "rsi", "macd"] {
            assert_ok(&run(&mut state, json!({"cmd": "indicator_add", "pane": 1, "name": name})));
        }
        let sixth = run(&mut state, json!({"cmd": "indicator_add", "pane": 1, "name": "atr"}));
        assert_eq!(sixth["ok"], json!(false));
        assert!(sixth["error"].as_str().unwrap().contains("最多 5 个"));
        // 删掉第 4 个（RSI）之后又能加
        assert_ok(&run(&mut state, json!({"cmd": "indicator_remove", "pane": 1, "index": 4})));
        assert_ok(&run(&mut state, json!({"cmd": "indicator_add", "pane": 1, "name": "atr"})));
        assert_eq!(
            pane_labels(&mut state, 1),
            ["MA(20)", "EMA(50)", "BOLL(20,2)", "MACD(12,26,9)", "ATR(14)"]
        );
        assert_eq!(
            run(&mut state, json!({"cmd": "indicator_add", "pane": 1, "name": "nope"}))["ok"],
            json!(false)
        );
    }

    #[test]
    fn indicators_take_parameters_and_the_same_kind_can_repeat() {
        let mut state = state();
        let added = run(
            &mut state,
            json!({"cmd": "indicator_add", "pane": 1, "name": "ma", "period": 60}),
        );
        assert_ok(&added);
        assert_eq!(added["index"], json!(2));
        assert_ok(&run(
            &mut state,
            json!({"cmd": "indicator_add", "pane": 1, "name": "boll", "period": 30, "width": 2.5}),
        ));
        assert_eq!(pane_labels(&mut state, 1), ["MA(20)", "MA(60)", "BOLL(30,2.5)"]);

        // 改第一个 MA 的周期，另一个不动
        assert_ok(&run(
            &mut state,
            json!({"cmd": "indicator_set", "pane": 1, "index": 1, "period": 120}),
        ));
        assert_eq!(pane_labels(&mut state, 1), ["MA(120)", "MA(60)", "BOLL(30,2.5)"]);

        // 只写一部分参数：没写的保持原样
        assert_ok(&run(&mut state, json!({"cmd": "indicator_add", "pane": 1, "name": "macd"})));
        assert_ok(&run(
            &mut state,
            json!({"cmd": "indicator_set", "pane": 1, "index": 4, "slow": 30}),
        ));
        assert_eq!(pane_labels(&mut state, 1)[3], "MACD(12,30,9)");
        let params = run(&mut state, json!({"cmd": "state"}))["ui"]["panes"][0]["indicators"][3]
            ["params"]
            .clone();
        assert_eq!(params, json!({"fast": 12.0, "slow": 30.0, "signal": 9.0}));
    }

    #[test]
    fn bad_indicator_parameters_are_rejected_and_change_nothing() {
        let mut state = state();
        for request in [
            json!({"cmd": "indicator_set", "pane": 1, "index": 1, "period": 0}),
            json!({"cmd": "indicator_set", "pane": 1, "index": 1, "period": 2.5}),
            json!({"cmd": "indicator_set", "pane": 1, "index": 1, "period": "abc"}),
            json!({"cmd": "indicator_set", "pane": 1, "index": 1, "period": 99999}),
            json!({"cmd": "indicator_set", "pane": 1, "index": 2, "period": 10}),
            json!({"cmd": "indicator_set", "pane": 1, "period": 10}),
            json!({"cmd": "indicator_remove", "pane": 1, "index": 0}),
            json!({"cmd": "indicator_add", "pane": 1, "name": "boll", "width": 0}),
            json!({"cmd": "indicator_add", "pane": 1, "name": "ma", "period": -5}),
        ] {
            let response = run(&mut state, request.clone());
            assert_eq!(response["ok"], json!(false), "{request} -> {response}");
        }
        // 被拒绝的命令既没有改参数，也没有多加指标
        assert_eq!(pane_labels(&mut state, 1), ["MA(20)"]);

        // 一条命令里有一个参数不合法：整条都不生效
        assert_ok(&run(&mut state, json!({"cmd": "indicator_add", "pane": 1, "name": "macd"})));
        let mixed = run(
            &mut state,
            json!({"cmd": "indicator_set", "pane": 1, "index": 2, "fast": 5, "slow": 0}),
        );
        assert_eq!(mixed["ok"], json!(false));
        assert_eq!(pane_labels(&mut state, 1)[1], "MACD(12,26,9)");
    }

    #[test]
    fn close_all_can_filter_by_side_and_by_result() {
        let mut state = state();
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.1})));
        assert_ok(&run(&mut state, json!({"cmd": "sell", "lots": 0.1})));
        assert_ok(&run(&mut state, json!({"cmd": "sell", "lots": 0.2})));
        let closed = run(&mut state, json!({"cmd": "close_all", "filter": "sell"}));
        assert_ok(&closed);
        assert_eq!(closed["closed"], json!(2));
        let left = run(&mut state, json!({"cmd": "state"}))["positions"].clone();
        assert_eq!(left.as_array().unwrap().len(), 1);
        assert_eq!(left[0]["side"], "buy");

        // 刚开的仓都亏一个点差：按"盈利"筛选应该一笔都不平
        let none = run(&mut state, json!({"cmd": "close_all", "filter": "profit"}));
        assert_eq!(none["closed"], json!(0));
        let all = run(&mut state, json!({"cmd": "close_all"}));
        assert_eq!(all["closed"], json!(1));
        assert_eq!(
            run(&mut state, json!({"cmd": "close_all", "filter": "weird"}))["ok"],
            json!(false)
        );
    }

    #[test]
    fn back_undoes_what_happened_after() {
        let mut state = state();
        let before = run(&mut state, json!({"cmd": "state"}))["revealed"].as_u64().unwrap();
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 10})));
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.1})));
        assert_ok(&run(&mut state, json!({"cmd": "back", "count": 5})));
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["revealed"].as_u64().unwrap(), before + 5);
        assert!(snapshot["positions"].as_array().unwrap().is_empty());
    }

    #[test]
    fn bars_never_include_the_future() {
        let mut state = state();
        let now = run(&mut state, json!({"cmd": "state"}))["time_ms"].as_i64().unwrap();
        let response = run(&mut state, json!({"cmd": "bars", "timeframe": "M1", "count": 5}));
        assert_ok(&response);
        let bars = response["bars"].as_array().unwrap();
        assert_eq!(bars.len(), 5);
        assert!(bars.iter().all(|bar| bar["time_ms"].as_i64().unwrap() <= now));
    }

    #[test]
    fn reset_clears_the_account_and_sets_the_starting_balance() {
        let mut state = state();
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.5})));
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 30})));
        assert_ok(&run(&mut state, json!({"cmd": "close_all"})));
        assert_ok(&run(&mut state, json!({"cmd": "sell", "lots": 0.1})));
        let before = run(&mut state, json!({"cmd": "state"}));

        // 指定金额
        assert_ok(&run(&mut state, json!({"cmd": "reset", "balance": 50000})));
        let after = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(after["account"]["balance"], json!(50_000.0));
        assert_eq!(after["account"]["equity"], json!(50_000.0));
        assert!(after["positions"].as_array().unwrap().is_empty());
        assert_eq!(run(&mut state, json!({"cmd": "history"}))["count"], json!(0));
        // 回放位置和账户设置不受影响
        assert_eq!(after["revealed"], before["revealed"]);
        assert_eq!(after["account"]["leverage"], before["account"]["leverage"]);
        // 重置后可以马上下单
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.1})));

        // 不写金额：回到默认的 10000，而不是沿用上一次的 50000
        assert_ok(&run(&mut state, json!({"cmd": "reset"})));
        let again = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(again["account"]["balance"], json!(10_000.0));
        assert!(again["positions"].as_array().unwrap().is_empty());

        // 不合法的金额被拒绝，账户不变
        for balance in [json!(0), json!(-100), json!("abc")] {
            let response = run(&mut state, json!({"cmd": "reset", "balance": balance}));
            assert_eq!(response["ok"], json!(false), "{balance} -> {response}");
        }
        let unchanged = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(unchanged["account"]["balance"], json!(10_000.0));
    }

    #[test]
    fn jumping_back_keeps_closed_trades_and_cancels_open_orders() {
        let mut state = state();
        let start = run(&mut state, json!({"cmd": "state"}));
        let start_time = start["time"].as_str().unwrap().to_string();

        // 做完一笔
        let first = run(&mut state, json!({"cmd": "buy", "lots": 0.2}));
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 200})));
        assert_ok(&run(&mut state, json!({"cmd": "close", "id": first["id"]})));
        let balance = run(&mut state, json!({"cmd": "state"}))["account"]["balance"]
            .as_f64()
            .unwrap();
        // 再留一笔持仓和一张挂单
        assert_ok(&run(&mut state, json!({"cmd": "sell", "lots": 0.1})));
        assert_ok(&run(&mut state, json!({"cmd": "buy_limit", "lots": 0.1, "price": 100})));
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 100})));

        // 按时间跳回一开始
        let jumped = run(&mut state, json!({"cmd": "seek", "time": start_time}));
        assert_ok(&jumped);
        assert_eq!(jumped["cancelled_open_orders"], json!(2));
        assert!(jumped["message"].as_str().unwrap().contains("取消了 2 笔"));
        let after = run(&mut state, json!({"cmd": "state"}));
        // 时间只精确到秒，所以回到的是"不晚于那一秒"的最后一个报价
        assert!(after["time"].as_str().unwrap() <= start_time.as_str());
        assert!(after["revealed"].as_u64().unwrap() <= start["revealed"].as_u64().unwrap());
        assert!(after["positions"].as_array().unwrap().is_empty());
        assert!(after["pending"].as_array().unwrap().is_empty());
        assert_eq!(after["account"]["balance"].as_f64().unwrap(), balance);
        assert_eq!(after["playing"], json!(false));
        // 已平仓的那一笔还在报告里
        assert_eq!(run(&mut state, json!({"cmd": "history"}))["count"], json!(1));

        // 从这里可以重新放、重新下单
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.1})));
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 10})));
        assert_eq!(
            run(&mut state, json!({"cmd": "state"}))["positions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // 往后跳不取消任何东西
        let forward = run(&mut state, json!({"cmd": "seek", "progress": 0.7}));
        assert_eq!(forward["cancelled_open_orders"], json!(0));
    }

    #[test]
    fn dragging_back_is_a_preview_until_it_is_confirmed() {
        let mut state = state();
        let start = run(&mut state, json!({"cmd": "state"}));
        let now = start["time_ms"].as_i64().unwrap();
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.1})));
        assert_ok(&run(&mut state, json!({"cmd": "play"})));

        // 预览：回放位置和持仓都还没变，只是暂停下来并记下打算回到哪
        let target = now - 4 * 3_600_000;
        let preview = run(&mut state, json!({"cmd": "jump_preview", "time_ms": target}));
        assert_ok(&preview);
        let during = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(during["revealed"], start["revealed"]);
        assert_eq!(during["positions"].as_array().unwrap().len(), 1);
        assert_eq!(during["playing"], json!(false));
        assert!(during["pending_jump"].is_string());

        // 取消：什么都没发生
        assert_ok(&run(&mut state, json!({"cmd": "jump_cancel"})));
        let cancelled = run(&mut state, json!({"cmd": "state"}));
        assert!(cancelled["pending_jump"].is_null());
        assert_eq!(cancelled["revealed"], start["revealed"]);
        assert_eq!(
            run(&mut state, json!({"cmd": "jump_confirm"}))["ok"],
            json!(false),
            "nothing to confirm after cancelling"
        );

        // 再预览一次并确认：这才真正回去，未平仓的订单被取消
        assert_ok(&run(&mut state, json!({"cmd": "jump_preview", "time_ms": target})));
        let confirmed = run(&mut state, json!({"cmd": "jump_confirm"}));
        assert_ok(&confirmed);
        assert_eq!(confirmed["cancelled_open_orders"], json!(1));
        let after = run(&mut state, json!({"cmd": "state"}));
        assert!(after["time_ms"].as_i64().unwrap() <= target);
        assert!(after["positions"].as_array().unwrap().is_empty());
        assert!(after["pending_jump"].is_null());

        // 只能预览往回跳
        let forward = run(
            &mut state,
            json!({"cmd": "jump_preview", "time_ms": now + 3_600_000}),
        );
        assert_eq!(forward["ok"], json!(false));
        assert_eq!(run(&mut state, json!({"cmd": "jump_preview"}))["ok"], json!(false));

        // 预览之后如果直接播放，预览作废，从当前位置继续
        assert_ok(&run(&mut state, json!({"cmd": "jump_preview", "progress": 0.1})));
        assert_ok(&run(&mut state, json!({"cmd": "play"})));
        assert!(run(&mut state, json!({"cmd": "state"}))["pending_jump"].is_null());
    }

    #[test]
    fn seek_rejects_times_outside_the_data() {
        let mut state = state();
        for time in ["1999-01-01", "2099-01-01 00:00:00", "not a time"] {
            let response = run(&mut state, json!({"cmd": "seek", "time": time}));
            assert_eq!(response["ok"], json!(false), "{time} -> {response}");
        }
        // 只写日期也可以：跳到那天零点
        let response = run(&mut state, json!({"cmd": "seek", "time": "2024-01-05"}));
        assert_ok(&response);
        assert!(response["time"].as_str().unwrap().starts_with("2024-01-0"));
    }

    #[test]
    fn report_summarises_closed_trades() {
        let mut state = state();
        let empty = run(&mut state, json!({"cmd": "report"}));
        assert_ok(&empty);
        assert_eq!(empty["report"]["trades"], json!(0));
        assert!(empty["report"]["win_rate"].is_null());

        // 一笔多、一笔空，各持有一段时间后平掉：必然一赚一亏（或都因点差小亏）
        let long = run(&mut state, json!({"cmd": "buy", "lots": 0.1}));
        let short = run(&mut state, json!({"cmd": "sell", "lots": 0.1}));
        assert_ok(&run(&mut state, json!({"cmd": "unit", "value": "minute"})));
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 30})));
        assert_ok(&run(&mut state, json!({"cmd": "close", "id": long["id"]})));
        assert_ok(&run(&mut state, json!({"cmd": "close", "id": short["id"]})));

        let response = run(&mut state, json!({"cmd": "report"}));
        assert_eq!(response["account"], "账户 1");
        let report = &response["report"];
        assert_eq!(report["trades"], json!(2));
        assert_eq!(report["long_trades"], json!(1));
        assert_eq!(report["short_trades"], json!(1));
        assert_eq!(report["closed_manually"], json!(2));
        let wins = report["wins"].as_u64().unwrap();
        let losses = report["losses"].as_u64().unwrap();
        assert!(wins + losses <= 2 && losses >= 1, "{report}");
        // 两笔方向相反、手数相同：合起来正好亏掉两个点差，净盈亏是负的
        assert!(report["net_profit"].as_f64().unwrap() < 0.0);
        let balance = run(&mut state, json!({"cmd": "state"}))["account"]["balance"]
            .as_f64()
            .unwrap();
        let net = report["net_profit"].as_f64().unwrap();
        assert!((balance - (10_000.0 + net)).abs() < 1e-6);
        // history 里带着同一份报告
        let history = run(&mut state, json!({"cmd": "history"}));
        assert_eq!(history["report"]["trades"], json!(2));
    }

    #[test]
    fn order_size_is_checked_against_balance_and_leverage() {
        let mut state = state();
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        let ask = snapshot["ask"].as_f64().unwrap();
        let max = snapshot["account"]["max_lots"]["buy"].as_f64().unwrap();
        // 默认 10000 资金、100 倍杠杆：一手占 ask 这么多保证金
        let expected = (10_000.0 / ask * 100.0).floor() / 100.0;
        assert!((max - expected).abs() < 0.011, "max {max}, expected about {expected}");

        // 超过最大手数被拒绝，并说明最多能开多少
        let too_big = run(&mut state, json!({"cmd": "buy", "lots": max + 1.0}));
        assert_eq!(too_big["ok"], json!(false));
        let message = too_big["error"].as_str().unwrap();
        assert!(message.contains("保证金不足"), "{message}");
        assert!(message.contains("最多可开"), "{message}");
        // 正好最大手数可以成交
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": max})));
        assert_ok(&run(&mut state, json!({"cmd": "close_all"})));

        // 不加杠杆：同样的钱只能开很少
        assert_ok(&run(&mut state, json!({"cmd": "reset"})));
        assert_ok(&run(&mut state, json!({"cmd": "leverage", "value": 1})));
        let small = run(&mut state, json!({"cmd": "state"}))["account"]["max_lots"]["buy"]
            .as_f64()
            .unwrap();
        assert!(small < 0.1, "got {small}");
        assert_eq!(run(&mut state, json!({"cmd": "buy", "lots": 1}))["ok"], json!(false));
    }

    #[test]
    fn leverage_can_be_unlimited() {
        let mut state = state();
        for value in ["unlimited", "无限", "inf"] {
            assert_ok(&run(&mut state, json!({"cmd": "leverage", "value": value})));
            let account = run(&mut state, json!({"cmd": "state"}))["account"].clone();
            assert_eq!(account["leverage"], "unlimited", "{value}");
            // 只受品种最大手数（100 手）限制
            assert_eq!(account["max_lots"]["buy"], json!(100.0));
        }
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 50})));
        let account = run(&mut state, json!({"cmd": "state"}))["account"].clone();
        assert_eq!(account["margin"], json!(0.0));
        assert!(account["margin_level"].is_null());

        // 改回有限的杠杆
        assert_ok(&run(&mut state, json!({"cmd": "close_all"})));
        assert_ok(&run(&mut state, json!({"cmd": "leverage", "value": 200})));
        assert_eq!(
            run(&mut state, json!({"cmd": "state"}))["account"]["leverage"],
            json!(200.0)
        );
        for bad in [json!(0), json!(0.5), json!("lots"), json!(null)] {
            let response = run(&mut state, json!({"cmd": "leverage", "value": bad}));
            assert_eq!(response["ok"], json!(false), "{bad} -> {response}");
        }
    }

    #[test]
    fn accounts_can_be_added_switched_renamed_and_removed() {
        let mut state = state();
        let first = run(&mut state, json!({"cmd": "accounts"}));
        assert_eq!(first["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(first["accounts"][0]["name"], "账户 1");
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.3})));

        // 新建：自动切换过去，资金和持仓是新的
        let added = run(
            &mut state,
            json!({"cmd": "account_add", "name": "小资金", "balance": 500}),
        );
        assert_ok(&added);
        assert_eq!(added["index"], json!(2));
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["account"]["name"], "小资金");
        assert_eq!(snapshot["account"]["balance"], json!(500.0));
        assert!(snapshot["positions"].as_array().unwrap().is_empty());
        assert_ok(&run(&mut state, json!({"cmd": "sell", "lots": 0.01})));
        let list = run(&mut state, json!({"cmd": "accounts"}))["accounts"].clone();
        assert_eq!(list[0]["positions"], json!(1));
        assert_eq!(list[0]["active"], json!(false));
        assert_eq!(list[1]["positions"], json!(1));
        assert_eq!(list[1]["active"], json!(true));

        // 按名字、按序号切换
        assert_ok(&run(&mut state, json!({"cmd": "account_switch", "name": "账户 1"})));
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["account"]["name"], "账户 1");
        assert_eq!(snapshot["positions"][0]["side"], "buy");
        assert_ok(&run(&mut state, json!({"cmd": "account_switch", "index": 2})));
        assert_eq!(run(&mut state, json!({"cmd": "state"}))["positions"][0]["side"], "sell");

        // 不写名字和金额：自动起名，资金 10000
        let auto = run(&mut state, json!({"cmd": "account_add"}));
        assert_ok(&auto);
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["account"]["name"], "账户 2");
        assert_eq!(snapshot["account"]["balance"], json!(10_000.0));

        // 改名；重名被拒绝
        assert_ok(&run(&mut state, json!({"cmd": "account_rename", "index": 3, "to": "练习"})));
        for request in [
            json!({"cmd": "account_add", "name": "练习"}),
            json!({"cmd": "account_rename", "index": 1, "to": "小资金"}),
            json!({"cmd": "account_add", "name": "   "}),
            json!({"cmd": "account_add", "balance": 0}),
            json!({"cmd": "account_add", "balance": "abc"}),
            json!({"cmd": "account_switch", "index": 9}),
            json!({"cmd": "account_switch"}),
            json!({"cmd": "account_switch", "name": "不存在"}),
        ] {
            let response = run(&mut state, request.clone());
            assert_eq!(response["ok"], json!(false), "{request} -> {response}");
        }

        // 删除；最后一个删不掉
        assert_ok(&run(&mut state, json!({"cmd": "account_remove", "name": "练习"})));
        assert_ok(&run(&mut state, json!({"cmd": "account_remove", "index": 2})));
        let last = run(&mut state, json!({"cmd": "account_remove", "index": 1}));
        assert_eq!(last["ok"], json!(false));
        let list = run(&mut state, json!({"cmd": "accounts"}))["accounts"].clone();
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["name"], "账户 1");
        assert_eq!(list[0]["active"], json!(true));
    }

    #[test]
    fn reset_only_touches_the_current_account() {
        let mut state = state();
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.2})));
        assert_ok(&run(&mut state, json!({"cmd": "account_add", "name": "第二个"})));
        assert_ok(&run(&mut state, json!({"cmd": "sell", "lots": 0.1})));
        assert_ok(&run(&mut state, json!({"cmd": "buy_limit", "lots": 0.1, "price": 100})));
        assert_ok(&run(&mut state, json!({"cmd": "reset", "balance": 3000})));
        let list = run(&mut state, json!({"cmd": "accounts"}))["accounts"].clone();
        // 当前账户（第二个）的持仓和挂单都清空了，金额是新的
        assert_eq!(list[1]["positions"], json!(0));
        assert_eq!(list[1]["pending"], json!(0));
        assert_eq!(list[1]["balance"], json!(3000.0));
        // 另一个账户原样不动
        assert_eq!(list[0]["positions"], json!(1));
        assert_eq!(list[0]["balance"], json!(10_000.0));
    }

    /// 每个测试用自己的临时目录，互不干扰，也不碰真正的数据目录。
    fn temp_dir(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("pricelapse-state-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn second_demo(state: &mut AppState, symbol: &str) {
        state.datasets.push(Dataset {
            symbol: symbol.to_string(),
            source: DatasetSource::Demo,
        });
    }

    #[test]
    fn each_dataset_remembers_its_own_accounts_positions_and_drawings() {
        let mut state = state();
        second_demo(&mut state, "EURUSD");
        assert_ok(&run(&mut state, json!({"cmd": "leverage", "value": 20})));
        assert_ok(&run(&mut state, json!({"cmd": "account_add", "name": "第二个", "balance": 2000})));
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.01})));
        assert_ok(&run(&mut state, json!({"cmd": "draw", "kind": "hline", "price": 2000})));
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 30})));
        let before = run(&mut state, json!({"cmd": "state"}));

        // 第一次打开另一份数据：账户的名字和设置带过去，资金从头开始，没有持仓也没有画线
        assert_ok(&run(&mut state, json!({"cmd": "symbol", "index": 1})));
        let other = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(other["symbol"], "EURUSD");
        assert_eq!(other["instrument"]["digits"], json!(5));
        assert_eq!(other["accounts"].as_array().unwrap().len(), 2);
        assert_eq!(other["account"]["name"], "第二个");
        assert_eq!(other["account"]["balance"], json!(2000.0));
        assert_eq!(other["account"]["leverage"], json!(20.0));
        assert!(other["positions"].as_array().unwrap().is_empty());
        assert!(other["drawings"].as_array().unwrap().is_empty());

        // 切回来：回放位置、持仓和画线都和离开时一样
        assert_ok(&run(&mut state, json!({"cmd": "symbol", "value": "XAUUSD"})));
        let after = run(&mut state, json!({"cmd": "state"}));
        for key in ["time_ms", "revealed", "account", "accounts", "positions", "drawings"] {
            assert_eq!(after[key], before[key], "{key}");
        }
    }

    #[test]
    fn everything_survives_a_save_and_a_fresh_start() {
        let directory = temp_dir("round-trip");
        let path = directory.join("state.json");
        let mut state = state();
        for request in [
            json!({"cmd": "theme", "value": "light"}),
            json!({"cmd": "grid", "value": false}),
            json!({"cmd": "candle_colors", "value": "red_up"}),
            json!({"cmd": "layout", "panes": 4}),
            json!({"cmd": "timeframe", "pane": 2, "value": "H4"}),
            json!({"cmd": "indicator_add", "pane": 1, "name": "boll", "period": 30, "width": 2.5}),
            json!({"cmd": "indicator_remove", "pane": 3, "index": 1}),
            json!({"cmd": "trade_markers", "value": false}),
            json!({"cmd": "instrument", "contract_size": 10, "utc_offset": 8}),
            json!({"cmd": "leverage", "value": "unlimited"}),
            json!({"cmd": "spread", "points": 30}),
            json!({"cmd": "speed", "value": 600}),
            json!({"cmd": "unit", "value": "minute"}),
            json!({"cmd": "buy", "lots": 0.2}),
            json!({"cmd": "step", "count": 20}),
            json!({"cmd": "close", "id": 1}),
            json!({"cmd": "note", "id": 1, "text": "进早了，\"下次\"等回踩"}),
            json!({"cmd": "account_add", "name": "波段", "balance": 5000}),
            json!({"cmd": "sell", "lots": 0.1}),
            json!({"cmd": "draw", "kind": "hline", "price": 2001.5}),
            json!({"cmd": "blind", "value": true}),
        ] {
            assert_ok(&run(&mut state, request));
        }
        let bid = run(&mut state, json!({"cmd": "state"}))["bid"].as_f64().unwrap();
        assert_ok(&run(
            &mut state,
            json!({"cmd": "buy_limit", "price": bid - 5.0, "lots": 0.1, "sl": bid - 9.0}),
        ));
        assert_ok(&run(
            &mut state,
            json!({
                "cmd": "draw", "kind": "rr", "time1_ms": 1000, "price1": bid,
                "time2_ms": 2000, "price2": bid - 2.0, "ratio": 3,
            }),
        ));
        state.save_to(&path).unwrap();

        // 换一个全新的程序状态，把文件读回来
        let mut reopened = AppState::new();
        reopened
            .apply_saved(persist::read(&path).unwrap().unwrap())
            .unwrap();
        let before = run(&mut state, json!({"cmd": "state"}));
        let after = run(&mut reopened, json!({"cmd": "state"}));
        assert_eq!(after, before);
        assert_eq!(after["account"]["leverage"], "unlimited");
        assert_eq!(after["ui"]["blind"], json!(true));
        assert_eq!(after["instrument"]["contract_size"], json!(10.0));
        assert_eq!(after["drawings"].as_array().unwrap().len(), 2);
        // 另一个账户的成交记录和备注也在
        assert_ok(&run(&mut reopened, json!({"cmd": "account_switch", "index": 1})));
        let history = run(&mut reopened, json!({"cmd": "history"}));
        assert_eq!(history["trades"][0]["note"], "进早了，\"下次\"等回踩");
        // 恢复出来的持仓照常跟着行情走，新订单的编号不和旧的重
        assert_ok(&run(&mut reopened, json!({"cmd": "step", "count": 5})));
        assert_ok(&run(&mut reopened, json!({"cmd": "account_switch", "index": 2})));
        let next = run(&mut reopened, json!({"cmd": "buy", "lots": 0.01}));
        assert_eq!(next["id"], json!(3));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn only_real_changes_trigger_a_save() {
        let directory = temp_dir("autosave");
        let mut state = state();
        // 没开存盘：什么都不写
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.01})));
        assert!(state.dirty);
        assert!(!state.save_if_dirty());
        assert_eq!(run(&mut state, json!({"cmd": "save"}))["ok"], json!(false));

        let path = directory.join("state.json");
        state.state_file = Some(path.clone());
        state.dirty = false;
        for request in [
            json!({"cmd": "state"}),
            json!({"cmd": "history"}),
            json!({"cmd": "report"}),
            json!({"cmd": "equity"}),
            json!({"cmd": "bars"}),
            json!({"cmd": "drawings"}),
            json!({"cmd": "help"}),
            json!({"cmd": "close", "id": 999}),
        ] {
            run(&mut state, request.clone());
            assert!(!state.dirty, "{request} should not need a save");
        }
        assert!(!state.save_if_dirty());
        assert!(!path.exists());

        assert_ok(&run(&mut state, json!({"cmd": "step"})));
        assert!(state.dirty);
        assert!(state.save_if_dirty());
        assert!(path.exists());
        assert!(!state.dirty);
        assert!(!state.save_if_dirty(), "nothing changed since the last save");

        // 回放自己往前走也算变化
        assert_ok(&run(&mut state, json!({"cmd": "play"})));
        state.dirty = false;
        state.tick(5_000.0);
        assert!(state.dirty);

        let saved = run(&mut state, json!({"cmd": "save"}));
        assert_ok(&saved);
        assert_eq!(saved["path"], json!(path.display().to_string()));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn instrument_specs_can_be_viewed_changed_and_reset() {
        let mut state = state();
        let shown = run(&mut state, json!({"cmd": "instrument"}));
        assert_ok(&shown);
        assert_eq!(shown["instrument"]["contract_size"], json!(100.0));
        assert_eq!(shown["instrument"]["customized"], json!(false));

        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 1})));
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 40})));
        let before = run(&mut state, json!({"cmd": "state"}))["positions"][0]["profit"]
            .as_f64()
            .unwrap();
        let changed = run(
            &mut state,
            json!({"cmd": "instrument", "contract_size": 10, "digits": 3, "min_lot": 0.1, "lot_step": 0.1, "utc_offset": 5.5}),
        );
        assert_ok(&changed);
        assert_eq!(changed["instrument"]["customized"], json!(true));
        assert_eq!(changed["instrument"]["digits"], json!(3));
        assert_eq!(changed["instrument"]["point"], json!(0.001));
        assert_eq!(changed["instrument"]["utc_offset"], json!(5.5));
        let after = run(&mut state, json!({"cmd": "state"}))["positions"][0]["profit"]
            .as_f64()
            .unwrap();
        assert!((after - before / 10.0).abs() < 1e-6, "{before} -> {after}");
        // 手数范围跟着新规格走
        assert_eq!(run(&mut state, json!({"cmd": "buy", "lots": 0.01}))["ok"], json!(false));

        for request in [
            json!({"cmd": "instrument", "digits": 12}),
            json!({"cmd": "instrument", "digits": 2.5}),
            json!({"cmd": "instrument", "contract_size": 0}),
            json!({"cmd": "instrument", "lot_step": "abc"}),
            json!({"cmd": "instrument", "max_lot": 0.01}),
            json!({"cmd": "instrument", "utc_offset": 20}),
        ] {
            let response = run(&mut state, request.clone());
            assert_eq!(response["ok"], json!(false), "{request} -> {response}");
        }
        // 上面那些失败的命令一项都没改进去
        assert_eq!(
            run(&mut state, json!({"cmd": "instrument"}))["instrument"],
            changed["instrument"]
        );

        let reset = run(&mut state, json!({"cmd": "instrument", "reset": true}));
        assert_ok(&reset);
        assert_eq!(reset["instrument"], shown["instrument"]);
    }

    #[test]
    fn pending_orders_can_be_repriced_and_trades_annotated() {
        let mut state = state();
        let bid = run(&mut state, json!({"cmd": "state"}))["bid"].as_f64().unwrap();
        let placed = run(&mut state, json!({"cmd": "buy_limit", "price": bid - 5.0, "lots": 0.1}));
        let id = placed["id"].as_u64().unwrap();
        assert_ok(&run(&mut state, json!({"cmd": "modify_order", "id": id, "price": bid - 3.0})));
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["pending"][0]["price"], json!(bid - 3.0));
        // 限价买单不能挪到现价上方
        let refused = run(&mut state, json!({"cmd": "modify_order", "id": id, "price": bid + 5.0}));
        assert_eq!(refused["ok"], json!(false));
        assert_eq!(run(&mut state, json!({"cmd": "modify_order", "id": 77, "price": 1}))["ok"], json!(false));
        assert_eq!(run(&mut state, json!({"cmd": "modify_order", "id": id}))["ok"], json!(false));

        let bought = run(&mut state, json!({"cmd": "buy", "lots": 0.1}));
        let trade = bought["id"].as_u64().unwrap();
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 10})));
        assert_ok(&run(&mut state, json!({"cmd": "close", "id": trade})));
        assert_ok(&run(&mut state, json!({"cmd": "note", "id": trade, "text": "  顺势，按计划  "})));
        let history = run(&mut state, json!({"cmd": "history"}));
        assert_eq!(history["trades"][0]["note"], "顺势，按计划");
        // 命令行里写 text=123 会变成数字，也要能当备注收下
        assert_ok(&run(&mut state, json!({"cmd": "note", "id": trade, "text": 123})));
        assert_eq!(run(&mut state, json!({"cmd": "history"}))["trades"][0]["note"], "123");
        assert_ok(&run(&mut state, json!({"cmd": "note", "id": trade})));
        assert_eq!(run(&mut state, json!({"cmd": "history"}))["trades"][0]["note"], "");
        assert_eq!(run(&mut state, json!({"cmd": "note", "id": 999, "text": "x"}))["ok"], json!(false));
        let long = "长".repeat(501);
        assert_eq!(run(&mut state, json!({"cmd": "note", "id": trade, "text": long}))["ok"], json!(false));
    }

    #[test]
    fn the_equity_curve_and_the_exported_report_follow_the_trades() {
        let directory = temp_dir("report");
        let mut state = state();
        state.data_dir = directory.clone();
        let empty = run(&mut state, json!({"cmd": "equity"}));
        assert_eq!(empty["points"].as_array().unwrap().len(), 1);
        assert_eq!(empty["points"][0]["balance"], json!(10_000.0));

        for _ in 0..3 {
            let id = run(&mut state, json!({"cmd": "buy", "lots": 0.1}))["id"].as_u64().unwrap();
            assert_ok(&run(&mut state, json!({"cmd": "step", "count": 25})));
            assert_ok(&run(&mut state, json!({"cmd": "close", "id": id})));
        }
        assert_ok(&run(&mut state, json!({"cmd": "note", "id": 2, "text": "逗号,和\"引号\""})));
        let curve = run(&mut state, json!({"cmd": "equity"}));
        let points = curve["points"].as_array().unwrap();
        assert_eq!(points.len(), 4);
        let balance = run(&mut state, json!({"cmd": "state"}))["account"]["balance"].as_f64().unwrap();
        assert!((points[3]["balance"].as_f64().unwrap() - balance).abs() < 1e-6);
        assert_eq!(state.equity_curve().len(), 4);

        // 指定路径
        let target = directory.join("子目录").join("我的报告.csv");
        let exported = run(
            &mut state,
            json!({"cmd": "export_report", "path": target.display().to_string()}),
        );
        assert_ok(&exported);
        assert_eq!(exported["trades"], json!(3));
        let content = std::fs::read_to_string(&target).unwrap();
        assert!(content.starts_with('\u{feff}'), "Excel needs the BOM to show Chinese");
        assert!(content.contains("编号,方向,手数"));
        assert!(content.contains("\"逗号,和\"\"引号\"\"\""), "{content}");
        assert!(content.contains("胜率,"));
        assert!(content.contains("交易笔数,3"));
        assert_eq!(content.lines().filter(|line| line.contains("手动平仓")).count(), 4);

        // 不写路径：存到数据目录的 reports 里
        let default = run(&mut state, json!({"cmd": "export_report"}));
        assert_ok(&default);
        let path = PathBuf::from(default["path"].as_str().unwrap());
        assert!(path.starts_with(directory.join("reports")));
        assert!(path.exists());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn drawings_can_be_added_changed_and_removed_by_command() {
        let mut state = state();
        let line = run(&mut state, json!({"cmd": "draw", "kind": "hline", "price": 2050.5}));
        assert_ok(&line);
        assert_eq!(line["id"], json!(1));
        let trend = run(
            &mut state,
            json!({
                "cmd": "draw", "kind": "trend",
                "time1": "2024-01-02 10:00:00", "price1": 2040,
                "time2": "2024-01-03", "price2": 2060,
            }),
        );
        assert_ok(&trend);
        assert_eq!(trend["drawing"]["time1"], "2024-01-02 10:00:00");
        let reward = run(
            &mut state,
            json!({
                "cmd": "draw", "kind": "rr", "time1_ms": 1000, "price1": 2000,
                "time2_ms": 5000, "price2": 1995, "target": 2015,
            }),
        );
        assert_ok(&reward);
        assert_eq!(reward["drawing"]["ratio"], json!(3.0));
        assert_eq!(reward["drawing"]["target"], json!(2015.0));
        assert!(reward["message"].as_str().unwrap().contains("1:3"));

        let listed = run(&mut state, json!({"cmd": "drawings"}));
        assert_eq!(listed["drawings"].as_array().unwrap().len(), 3);
        assert_eq!(run(&mut state, json!({"cmd": "state"}))["drawings"], listed["drawings"]);

        // 改：水平线挪个价格，盈亏比改倍数
        assert_ok(&run(&mut state, json!({"cmd": "draw_set", "id": 1, "price": 2044})));
        let moved = run(&mut state, json!({"cmd": "draw_set", "id": 3, "ratio": 1.5}));
        assert_eq!(moved["drawing"]["target"], json!(2007.5));
        let listed = run(&mut state, json!({"cmd": "drawings"}));
        assert_eq!(listed["drawings"][0]["price1"], json!(2044.0));

        for request in [
            json!({"cmd": "draw"}),
            json!({"cmd": "draw", "kind": "circle"}),
            json!({"cmd": "draw", "kind": "hline"}),
            json!({"cmd": "draw", "kind": "hline", "price": -5}),
            json!({"cmd": "draw", "kind": "trend", "price1": 1, "price2": 2}),
            json!({"cmd": "draw", "kind": "trend", "time1": "昨天", "price1": 1, "time2_ms": 5, "price2": 2}),
            json!({"cmd": "draw", "kind": "rr", "time1_ms": 1, "price1": 2000, "time2_ms": 2, "price2": 2000}),
            // 目标价和止损价在入场价的同一侧
            json!({"cmd": "draw", "kind": "rr", "time1_ms": 1, "price1": 2000, "time2_ms": 2, "price2": 1995, "target": 1990}),
            json!({"cmd": "draw_set", "id": 99, "price": 1}),
            json!({"cmd": "draw_set", "id": 3, "ratio": 0}),
            json!({"cmd": "draw_remove"}),
            json!({"cmd": "draw_remove", "id": 99}),
        ] {
            let response = run(&mut state, request.clone());
            assert_eq!(response["ok"], json!(false), "{request} -> {response}");
        }
        assert_eq!(run(&mut state, json!({"cmd": "drawings"}))["drawings"], listed["drawings"]);

        assert_ok(&run(&mut state, json!({"cmd": "draw_remove", "id": 2})));
        // 删掉的编号不再复用
        let next = run(&mut state, json!({"cmd": "draw", "kind": "hline", "price": 2000}));
        assert_eq!(next["id"], json!(4));
        let cleared = run(&mut state, json!({"cmd": "draw_clear"}));
        assert_eq!(cleared["removed"], json!(3));
        assert!(run(&mut state, json!({"cmd": "drawings"}))["drawings"].as_array().unwrap().is_empty());
    }

    #[test]
    fn blind_mode_hides_dates_on_screen_but_not_in_the_api() {
        let mut state = state();
        let now = state.session.current_time_ms().unwrap();
        assert_eq!(state.display_time(now), format_datetime(now));
        assert_eq!(state.blind_day(now), None);

        assert_ok(&run(&mut state, json!({"cmd": "blind", "value": true})));
        assert!(state.blind);
        assert_eq!(state.blind_day(now), Some(0));
        let shown = state.display_time(now);
        assert!(shown.starts_with("D+0 "), "{shown}");
        assert_eq!(&shown[4..], &format_datetime(now)[11..]);
        assert!(state.display_time(now - 3 * MS_PER_DAY).starts_with("D-3 "));
        // 给人看的那句话不带日期，机器用的时间字段照旧
        let back = run(&mut state, json!({"cmd": "back", "count": 3}));
        let message = back["message"].as_str().unwrap();
        assert!(message.contains("D+0") || message.contains("D-1"), "{message}");
        let date = &format_datetime(now)[..10];
        assert!(!message.contains(date), "{message}");
        assert!(back["time"].as_str().unwrap().len() >= 19);
        assert!(run(&mut state, json!({"cmd": "state"}))["time"].is_string());

        assert_ok(&run(&mut state, json!({"cmd": "blind"})));
        assert!(!state.blind);
        assert_ok(&run(&mut state, json!({"cmd": "trade_markers"})));
        assert!(!state.trade_markers);
        assert_ok(&run(&mut state, json!({"cmd": "trade_markers", "value": "on"})));
        assert!(state.trade_markers);
    }

    #[test]
    fn a_random_start_lands_inside_the_data_and_drops_open_orders() {
        let mut state = state();
        let id = run(&mut state, json!({"cmd": "buy", "lots": 0.1}))["id"].as_u64().unwrap();
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 20})));
        assert_ok(&run(&mut state, json!({"cmd": "close", "id": id})));
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 0.1})));
        let balance = run(&mut state, json!({"cmd": "state"}))["account"]["balance"].clone();
        assert_ok(&run(&mut state, json!({"cmd": "blind", "value": true})));
        assert_ok(&run(&mut state, json!({"cmd": "play"})));

        let total = state.session.ticks().len();
        let mut seen = std::collections::BTreeSet::new();
        for seed in 0..40 {
            let jumped = run(&mut state, json!({"cmd": "random_start", "seed": seed}));
            assert_ok(&jumped);
            let revealed = state.session.revealed();
            assert!(revealed >= total / 10 && revealed <= total * 9 / 10, "{revealed}");
            seen.insert(revealed);
            // 盲测时每次都从"第 0 天"重新数
            assert_eq!(state.blind_day(state.session.current_time_ms().unwrap()), Some(0));
        }
        assert!(seen.len() > 30, "40 seeds gave only {} different places", seen.len());
        // 同一个种子落在同一个地方
        assert_ok(&run(&mut state, json!({"cmd": "random_start", "seed": 7})));
        let first = state.session.revealed();
        assert_ok(&run(&mut state, json!({"cmd": "random_start", "seed": 7})));
        assert_eq!(state.session.revealed(), first);

        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["playing"], json!(false));
        assert!(snapshot["positions"].as_array().unwrap().is_empty());
        assert_eq!(snapshot["account"]["balance"], balance, "closed trades stay as they were");
        assert_eq!(run(&mut state, json!({"cmd": "history"}))["count"], json!(1));
    }

    fn write_csv(path: &Path, rows: &[(i64, f64, f64)], decimals: usize) {
        let mut text = String::from("time_ms,bid,ask\n");
        for (time_ms, bid, ask) in rows {
            text.push_str(&format!("{time_ms},{bid:.decimals$},{ask:.decimals$}\n"));
        }
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn importing_streams_the_file_detects_digits_and_can_replace_the_open_dataset() {
        let directory = temp_dir("import");
        let mut state = state();
        state.data_dir = directory.clone();
        let csv = directory.join("source.csv");
        let rows: Vec<(i64, f64, f64)> = (0..600)
            .map(|step| {
                let price = 1.25 + (step % 37) as f64 * 0.00011;
                (1_700_000_000_000 + step * 7_000, price, price + 0.00012)
            })
            .collect();
        write_csv(&csv, &rows, 5);

        let imported = run(
            &mut state,
            json!({"cmd": "import", "path": csv.display().to_string(), "symbol": "TESTPAIR"}),
        );
        assert_ok(&imported);
        assert!(imported["message"].as_str().unwrap().contains("600"));
        assert!(directory.join("TESTPAIR.plt").exists());
        assert!(directory.join("TESTPAIR.plt.idx").exists());
        assert!(!directory.join("TESTPAIR.plt.importing").exists());
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["symbol"], "TESTPAIR");
        assert_eq!(snapshot["total"], json!(600));
        // 认不出来的品种默认 2 位小数，这里按数据改成了 5 位
        assert_eq!(snapshot["instrument"]["digits"], json!(5));
        assert_eq!(snapshot["instrument"]["customized"], json!(true));

        // 开一笔仓、平一笔仓，再导入一份更长的数据把正在用的这份换掉
        let first = run(&mut state, json!({"cmd": "buy", "lots": 1}))["id"].as_u64().unwrap();
        assert_ok(&run(&mut state, json!({"cmd": "step", "count": 10})));
        assert_ok(&run(&mut state, json!({"cmd": "close", "id": first})));
        assert_ok(&run(&mut state, json!({"cmd": "buy", "lots": 1})));
        let time_before = run(&mut state, json!({"cmd": "state"}))["time_ms"].as_i64().unwrap();
        let longer: Vec<(i64, f64, f64)> = (0..900)
            .map(|step| {
                let price = 1.26 + (step % 41) as f64 * 0.0001;
                (1_700_000_000_000 + step * 7_000, price, price + 0.0001)
            })
            .collect();
        write_csv(&csv, &longer, 5);
        let replaced = run(
            &mut state,
            json!({"cmd": "import", "path": csv.display().to_string(), "symbol": "TESTPAIR"}),
        );
        assert_ok(&replaced);
        let snapshot = run(&mut state, json!({"cmd": "state"}));
        assert_eq!(snapshot["symbol"], "TESTPAIR");
        assert_eq!(snapshot["total"], json!(900));
        // 回到原来的时间；行情换了，未平仓的那笔取消，已平仓的那笔留着
        assert_eq!(snapshot["time_ms"], json!(time_before));
        assert!(snapshot["positions"].as_array().unwrap().is_empty());
        assert_eq!(run(&mut state, json!({"cmd": "history"}))["count"], json!(1));
        // 标的列表里同一个品种只有一项
        let symbols = run(&mut state, json!({"cmd": "symbols"}));
        let matches = symbols["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["symbol"] == "TESTPAIR")
            .count();
        assert_eq!(matches, 1);

        // 导坏了的文件不留下半截数据，也不影响正在用的这份
        std::fs::write(&csv, "time_ms,bid,ask\n1000,abc,2\n").unwrap();
        let failed = run(
            &mut state,
            json!({"cmd": "import", "path": csv.display().to_string(), "symbol": "BROKEN"}),
        );
        assert_eq!(failed["ok"], json!(false));
        assert!(!directory.join("BROKEN.plt").exists());
        assert!(!directory.join("BROKEN.plt.importing").exists());
        assert_eq!(run(&mut state, json!({"cmd": "state"}))["symbol"], "TESTPAIR");

        // 放开对文件的占用再清理
        assert_ok(&run(&mut state, json!({"cmd": "symbol", "index": 0})));
        drop(state);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn quit_sets_the_flag_for_the_window_to_close() {
        let mut state = state();
        assert_ok(&run(&mut state, json!({"cmd": "quit"})));
        assert!(state.quit_requested);
    }

    #[test]
    fn help_lists_commands() {
        let mut state = state();
        let response = run(&mut state, json!({"cmd": "help"}));
        assert!(response["commands"].as_array().unwrap().len() > 20);
    }
}
