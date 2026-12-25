//! 模拟账户：下单、挂单触发、止损止盈、保证金和强平。
//!
//! 成交规则（和 MT5 对冲账户一致）：
//!
//! - 买入按卖价（ask）成交，卖出按买价（bid）成交；平仓方向相反。
//! - 多单的止损止盈看 bid，空单的看 ask。
//! - 止损按触发那一刻的市场价成交（可能比止损价更差）；止盈按止盈价成交。
//! - 限价挂单和止损挂单在价格到达时按当时的市场价成交。

use pricelapse_core::i18n::*;
use std::fmt;

use pricelapse_core::{Instrument, Tick, TimeMs};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Buy,
    Sell,
}

impl Side {
    pub fn label(self) -> &'static str {
        match self {
            Side::Buy => pick("买入", "Buy"),
            Side::Sell => pick("卖出", "Sell"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum OrderKind {
    /// 市价单：立刻按当前价成交。
    Market,
    /// 限价挂单：等价格回到更有利的位置再成交（买在更低、卖在更高）。
    Limit { price: f64 },
    /// 止损挂单：等价格突破后顺势成交（买在更高、卖在更低）。
    Stop { price: f64 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrderRequest {
    pub side: Side,
    pub lots: f64,
    pub kind: OrderKind,
    pub stop_loss: Option<f64>,
    pub take_profit: Option<f64>,
}

impl OrderRequest {
    pub fn market(side: Side, lots: f64) -> Self {
        Self {
            side,
            lots,
            kind: OrderKind::Market,
            stop_loss: None,
            take_profit: None,
        }
    }
}

/// 交收规则。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Settlement {
    /// 当天开的仓当天就能平。
    T0,
    /// 当天开的仓要到下一个交易日才能平，止损止盈当天也不会触发。
    T1,
}

/// 点差从哪来。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum SpreadMode {
    /// 用数据里自带的 bid 和 ask。
    FromData,
    /// 忽略数据里的 ask，固定为"bid + 若干点"。
    Fixed { points: f64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountConfig {
    pub initial_balance: f64,
    /// 杠杆倍数。1 表示不加杠杆；`f64::INFINITY` 表示杠杆无限（开仓不占保证金）。
    /// 存盘时"无限"写成 null（JSON 里没有无穷大这个数）。
    #[serde(with = "unlimited_as_null")]
    pub leverage: f64,
    /// 每手单边手续费，开仓和平仓各收一次。
    pub commission_per_lot: f64,
    pub settlement: Settlement,
    /// 是否允许做空。
    pub allow_short: bool,
    pub spread: SpreadMode,
    /// 强平线：净值 / 已用保证金低于这个百分比时强制平仓。0 表示不强平。
    pub stop_out_level: f64,
}

impl Default for AccountConfig {
    fn default() -> Self {
        Self {
            initial_balance: 10_000.0,
            leverage: 100.0,
            commission_per_lot: 0.0,
            settlement: Settlement::T0,
            allow_short: true,
            spread: SpreadMode::FromData,
            stop_out_level: 50.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub id: u64,
    pub side: Side,
    pub lots: f64,
    pub open_price: f64,
    pub open_time_ms: TimeMs,
    pub stop_loss: Option<f64>,
    pub take_profit: Option<f64>,
    /// 开仓时已经收取的手续费。
    pub commission: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PendingOrder {
    pub id: u64,
    pub side: Side,
    pub lots: f64,
    pub kind: OrderKind,
    pub stop_loss: Option<f64>,
    pub take_profit: Option<f64>,
    pub created_time_ms: TimeMs,
}

impl PendingOrder {
    pub fn price(&self) -> f64 {
        match self.kind {
            OrderKind::Limit { price } | OrderKind::Stop { price } => price,
            OrderKind::Market => 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloseReason {
    Manual,
    StopLoss,
    TakeProfit,
    StopOut,
}

impl CloseReason {
    pub fn label(self) -> &'static str {
        match self {
            CloseReason::Manual => pick("手动平仓", "Manual close"),
            CloseReason::StopLoss => pick("止损", "Stop loss"),
            CloseReason::TakeProfit => pick("止盈", "Take profit"),
            CloseReason::StopOut => pick("强平", "Stop-out"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClosedTrade {
    pub id: u64,
    pub side: Side,
    pub lots: f64,
    pub open_time_ms: TimeMs,
    pub open_price: f64,
    pub close_time_ms: TimeMs,
    pub close_price: f64,
    /// 扣掉开平两次手续费之后的净盈亏。
    pub profit: f64,
    pub commission: f64,
    pub reason: CloseReason,
    /// 用户复盘时给这笔交易写的备注。
    #[serde(default)]
    pub note: String,
}

/// 存盘时把"无穷大"写成 null，读盘时再变回来。
mod unlimited_as_null {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
        if value.is_finite() {
            serializer.serialize_some(value)
        } else {
            serializer.serialize_none()
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
        Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or(f64::INFINITY))
    }
}

/// 一个账户里会随交易变化的全部内容。存盘和读盘用。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountState {
    pub balance: f64,
    pub positions: Vec<Position>,
    pub pending: Vec<PendingOrder>,
    pub history: Vec<ClosedTrade>,
    /// 下一笔订单用的编号。
    pub next_id: u64,
}

/// 操作被拒绝的原因。
#[derive(Clone, Debug, PartialEq)]
pub enum Reject {
    NoQuote,
    InvalidLots,
    InvalidPrice(&'static str),
    ShortNotAllowed,
    NotEnoughMargin { required: f64, free: f64 },
    LockedByT1,
    NotFound(u64),
}

impl fmt::Display for Reject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reject::NoQuote => write!(f, "{}", tr!("还没有报价，无法下单", "No quote yet, cannot place an order")),
            Reject::InvalidLots => write!(f, "{}", tr!("手数不合法", "Invalid lot size")),
            Reject::InvalidPrice(reason) => write!(f, "{}", tr!("价格不合法：{reason}", "Invalid price: {reason}")),
            Reject::ShortNotAllowed => write!(f, "{}", tr!("当前账户设置不允许做空", "Short selling is turned off for this account")),
            Reject::NotEnoughMargin { required, free } => write!(
                f,
                "{}", tr!("保证金不足：需要 {required:.2}，可用 {free:.2}", "Not enough margin: {required:.2} needed, {free:.2} free"
            )),
            Reject::LockedByT1 => write!(f, "{}", tr!("T+1 规则：当天开的仓要到下一个交易日才能平", "T+1 rule: a position opened today can only be closed on the next trading day")),
            Reject::NotFound(id) => write!(f, "{}", tr!("找不到编号为 {id} 的持仓或挂单", "No position or pending order with ID {id}")),
        }
    }
}

impl std::error::Error for Reject {}

/// 处理一个 tick 之后发生了什么，界面用它来提示用户。
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    PendingFilled { order_id: u64 },
    PendingRejected { order_id: u64, reason: Reject },
    Closed(ClosedTrade),
}

#[derive(Clone, Debug)]
pub struct Account {
    pub config: AccountConfig,
    instrument: Instrument,
    balance: f64,
    positions: Vec<Position>,
    pending: Vec<PendingOrder>,
    history: Vec<ClosedTrade>,
    next_id: u64,
    quote: Option<Tick>,
}

impl Account {
    pub fn new(instrument: Instrument, config: AccountConfig) -> Self {
        Self {
            balance: config.initial_balance,
            config,
            instrument,
            positions: Vec::new(),
            pending: Vec::new(),
            history: Vec::new(),
            next_id: 1,
            quote: None,
        }
    }

    pub fn instrument(&self) -> &Instrument {
        &self.instrument
    }

    pub fn balance(&self) -> f64 {
        self.balance
    }

    pub fn positions(&self) -> &[Position] {
        &self.positions
    }

    pub fn pending(&self) -> &[PendingOrder] {
        &self.pending
    }

    pub fn history(&self) -> &[ClosedTrade] {
        &self.history
    }

    /// 当前用于成交的报价（已经按点差设置处理过）。
    pub fn quote(&self) -> Option<Tick> {
        self.quote
    }

    pub fn is_idle(&self) -> bool {
        self.positions.is_empty() && self.pending.is_empty()
    }

    fn effective(&self, raw: Tick) -> Tick {
        match self.config.spread {
            SpreadMode::FromData => raw,
            SpreadMode::Fixed { points } => {
                raw.with_spread(points.max(0.0) * self.instrument.point)
            }
        }
    }

    fn gross_profit(&self, side: Side, lots: f64, open_price: f64, close_price: f64) -> f64 {
        let change = match side {
            Side::Buy => close_price - open_price,
            Side::Sell => open_price - close_price,
        };
        change * self.instrument.value_per_price_unit(lots)
    }

    /// 平掉这笔持仓此刻能拿到的价格。
    fn exit_price(side: Side, quote: &Tick) -> f64 {
        match side {
            Side::Buy => quote.bid,
            Side::Sell => quote.ask,
        }
    }

    fn entry_price(side: Side, quote: &Tick) -> f64 {
        match side {
            Side::Buy => quote.ask,
            Side::Sell => quote.bid,
        }
    }

    /// 所有持仓的浮动盈亏（不含手续费）。
    pub fn floating_profit(&self) -> f64 {
        let Some(quote) = self.quote else { return 0.0 };
        self.positions
            .iter()
            .map(|position| {
                self.gross_profit(
                    position.side,
                    position.lots,
                    position.open_price,
                    Self::exit_price(position.side, &quote),
                )
            })
            .sum()
    }

    pub fn position_profit(&self, position: &Position) -> f64 {
        let Some(quote) = self.quote else { return 0.0 };
        self.gross_profit(
            position.side,
            position.lots,
            position.open_price,
            Self::exit_price(position.side, &quote),
        )
    }

    /// 净值 = 余额 + 浮动盈亏。
    pub fn equity(&self) -> f64 {
        self.balance + self.floating_profit()
    }

    fn margin_for(&self, lots: f64, price: f64) -> f64 {
        lots * self.instrument.contract_size * price / self.config.leverage.max(1.0)
    }

    /// 已用保证金。
    pub fn margin(&self) -> f64 {
        self.positions
            .iter()
            .map(|position| self.margin_for(position.lots, position.open_price))
            .sum()
    }

    pub fn free_margin(&self) -> f64 {
        self.equity() - self.margin()
    }

    /// 保证金比例（百分比）。没有持仓时返回 `None`。
    pub fn margin_level(&self) -> Option<f64> {
        let margin = self.margin();
        (margin > 0.0).then(|| self.equity() / margin * 100.0)
    }

    /// T+1 下，开仓当天不能平。"当天"按品种所在时区的自然日算。
    fn is_locked(&self, position: &Position, now: TimeMs) -> bool {
        self.config.settlement == Settlement::T1
            && self.instrument.trading_day(position.open_time_ms)
                == self.instrument.trading_day(now)
    }

    /// 某笔持仓现在是否因为 T+1 规则不能平。
    pub fn is_position_locked(&self, position: &Position) -> bool {
        self.quote
            .is_some_and(|quote| self.is_locked(position, quote.time_ms))
    }

    fn validate_lots(&self, lots: f64) -> Result<f64, Reject> {
        if !lots.is_finite() || lots <= 0.0 {
            return Err(Reject::InvalidLots);
        }
        let normalized = self.instrument.normalize_lots(lots);
        if (normalized - lots).abs() > 1e-9 {
            return Err(Reject::InvalidLots);
        }
        Ok(normalized)
    }

    fn validate_stops(
        side: Side,
        reference: f64,
        stop_loss: Option<f64>,
        take_profit: Option<f64>,
    ) -> Result<(), Reject> {
        for price in [stop_loss, take_profit].into_iter().flatten() {
            if !price.is_finite() || price <= 0.0 {
                return Err(Reject::InvalidPrice(pick("止损止盈必须是正数", "Stop loss and take profit must be positive")));
            }
        }
        match side {
            Side::Buy => {
                if stop_loss.is_some_and(|price| price >= reference) {
                    return Err(Reject::InvalidPrice(pick("多单的止损要低于当前价", "A long position's stop loss must be below the current price")));
                }
                if take_profit.is_some_and(|price| price <= reference) {
                    return Err(Reject::InvalidPrice(pick("多单的止盈要高于当前价", "A long position's take profit must be above the current price")));
                }
            }
            Side::Sell => {
                if stop_loss.is_some_and(|price| price <= reference) {
                    return Err(Reject::InvalidPrice(pick("空单的止损要高于当前价", "A short position's stop loss must be above the current price")));
                }
                if take_profit.is_some_and(|price| price >= reference) {
                    return Err(Reject::InvalidPrice(pick("空单的止盈要低于当前价", "A short position's take profit must be below the current price")));
                }
            }
        }
        Ok(())
    }

    fn open_position(
        &mut self,
        id: u64,
        side: Side,
        lots: f64,
        price: f64,
        time_ms: TimeMs,
        stop_loss: Option<f64>,
        take_profit: Option<f64>,
    ) -> Result<(), Reject> {
        let required = self.margin_for(lots, price);
        let free = self.free_margin();
        if required > free {
            return Err(Reject::NotEnoughMargin { required, free });
        }
        let commission = self.config.commission_per_lot * lots;
        self.balance -= commission;
        self.positions.push(Position {
            id,
            side,
            lots,
            open_price: price,
            open_time_ms: time_ms,
            stop_loss,
            take_profit,
            commission,
        });
        Ok(())
    }

    /// 下单。市价单立刻成交并返回持仓编号；挂单返回挂单编号，成交后持仓沿用同一个编号。
    pub fn place(&mut self, request: OrderRequest) -> Result<u64, Reject> {
        let quote = self.quote.ok_or(Reject::NoQuote)?;
        let lots = self.validate_lots(request.lots)?;
        if request.side == Side::Sell && !self.config.allow_short {
            return Err(Reject::ShortNotAllowed);
        }

        match request.kind {
            OrderKind::Market => {
                // 止损止盈按平仓时看的那一侧价格来校验。
                Self::validate_stops(
                    request.side,
                    Self::exit_price(request.side, &quote),
                    request.stop_loss,
                    request.take_profit,
                )?;
                let id = self.next_id;
                self.open_position(
                    id,
                    request.side,
                    lots,
                    Self::entry_price(request.side, &quote),
                    quote.time_ms,
                    request.stop_loss,
                    request.take_profit,
                )?;
                self.next_id += 1;
                Ok(id)
            }
            OrderKind::Limit { price } | OrderKind::Stop { price } => {
                if !price.is_finite() || price <= 0.0 {
                    return Err(Reject::InvalidPrice(pick("挂单价必须是正数", "The order price must be positive")));
                }
                let market = Self::entry_price(request.side, &quote);
                let is_limit = matches!(request.kind, OrderKind::Limit { .. });
                let valid = match (request.side, is_limit) {
                    (Side::Buy, true) => price < market,
                    (Side::Buy, false) => price > market,
                    (Side::Sell, true) => price > market,
                    (Side::Sell, false) => price < market,
                };
                if !valid {
                    return Err(Reject::InvalidPrice(match (request.side, is_limit) {
                        (Side::Buy, true) => pick("买入限价要低于当前卖价", "A buy limit must be below the current ask"),
                        (Side::Buy, false) => pick("买入止损挂单要高于当前卖价", "A buy stop must be above the current ask"),
                        (Side::Sell, true) => pick("卖出限价要高于当前买价", "A sell limit must be above the current bid"),
                        (Side::Sell, false) => pick("卖出止损挂单要低于当前买价", "A sell stop must be below the current bid"),
                    }));
                }
                Self::validate_stops(request.side, price, request.stop_loss, request.take_profit)?;
                let id = self.next_id;
                self.next_id += 1;
                self.pending.push(PendingOrder {
                    id,
                    side: request.side,
                    lots,
                    kind: request.kind,
                    stop_loss: request.stop_loss,
                    take_profit: request.take_profit,
                    created_time_ms: quote.time_ms,
                });
                Ok(id)
            }
        }
    }

    fn settle(
        &mut self,
        index: usize,
        lots: f64,
        close_price: f64,
        time_ms: TimeMs,
        reason: CloseReason,
    ) -> ClosedTrade {
        let position = &self.positions[index];
        let fraction = lots / position.lots;
        let open_commission = position.commission * fraction;
        let close_commission = self.config.commission_per_lot * lots;
        let gross = self.gross_profit(position.side, lots, position.open_price, close_price);
        let trade = ClosedTrade {
            id: position.id,
            side: position.side,
            lots,
            open_time_ms: position.open_time_ms,
            open_price: position.open_price,
            close_time_ms: time_ms,
            close_price,
            profit: gross - open_commission - close_commission,
            commission: open_commission + close_commission,
            reason,
            note: String::new(),
        };
        self.balance += gross - close_commission;
        if (position.lots - lots).abs() < 1e-9 {
            self.positions.remove(index);
        } else {
            let position = &mut self.positions[index];
            position.lots -= lots;
            position.commission -= open_commission;
        }
        self.history.push(trade.clone());
        trade
    }

    /// 平仓。`lots` 为 `None` 时全部平掉，否则只平掉其中一部分。
    pub fn close(&mut self, id: u64, lots: Option<f64>) -> Result<ClosedTrade, Reject> {
        let quote = self.quote.ok_or(Reject::NoQuote)?;
        let index = self
            .positions
            .iter()
            .position(|position| position.id == id)
            .ok_or(Reject::NotFound(id))?;
        if self.is_locked(&self.positions[index], quote.time_ms) {
            return Err(Reject::LockedByT1);
        }
        let held = self.positions[index].lots;
        let lots = match lots {
            None => held,
            Some(lots) => {
                let lots = self.validate_lots(lots)?;
                if lots > held + 1e-9 {
                    return Err(Reject::InvalidLots);
                }
                lots.min(held)
            }
        };
        let price = Self::exit_price(self.positions[index].side, &quote);
        Ok(self.settle(index, lots, price, quote.time_ms, CloseReason::Manual))
    }

    /// 平掉所有能平的持仓，返回成交记录；被 T+1 锁住的会留下。
    pub fn close_all(&mut self) -> Vec<ClosedTrade> {
        let ids: Vec<u64> = self.positions.iter().map(|position| position.id).collect();
        ids.into_iter()
            .filter_map(|id| self.close(id, None).ok())
            .collect()
    }

    /// 修改持仓或挂单的止损止盈。传 `None` 表示取消那一项。
    pub fn modify(
        &mut self,
        id: u64,
        stop_loss: Option<f64>,
        take_profit: Option<f64>,
    ) -> Result<(), Reject> {
        let quote = self.quote.ok_or(Reject::NoQuote)?;
        if let Some(position) = self.positions.iter_mut().find(|position| position.id == id) {
            Self::validate_stops(
                position.side,
                Self::exit_price(position.side, &quote),
                stop_loss,
                take_profit,
            )?;
            position.stop_loss = stop_loss;
            position.take_profit = take_profit;
            return Ok(());
        }
        if let Some(order) = self.pending.iter_mut().find(|order| order.id == id) {
            Self::validate_stops(order.side, order.price(), stop_loss, take_profit)?;
            order.stop_loss = stop_loss;
            order.take_profit = take_profit;
            return Ok(());
        }
        Err(Reject::NotFound(id))
    }

    /// 换品种规格（小数位、合约大小、手数范围、时区）。之后的盈亏和保证金按新规格算。
    pub fn set_instrument(&mut self, instrument: Instrument) {
        self.instrument = instrument;
    }

    /// 取出账户当前的全部内容，存盘用。
    pub fn state(&self) -> AccountState {
        AccountState {
            balance: self.balance,
            positions: self.positions.clone(),
            pending: self.pending.clone(),
            history: self.history.clone(),
            next_id: self.next_id,
        }
    }

    /// 把账户恢复成存盘时的样子。报价不在这里恢复，要另外用 [`Account::set_quote`] 设。
    pub fn restore(&mut self, state: AccountState) {
        // 编号至少要比已有的都大，否则新订单会和旧订单重号。
        let largest = state
            .positions
            .iter()
            .map(|position| position.id)
            .chain(state.pending.iter().map(|order| order.id))
            .chain(state.history.iter().map(|trade| trade.id))
            .max()
            .unwrap_or(0);
        self.balance = state.balance;
        self.positions = state.positions;
        self.pending = state.pending;
        self.history = state.history;
        self.next_id = state.next_id.max(largest + 1);
    }

    /// 给一笔已平仓的交易写备注。`id` 是那笔交易的编号。
    pub fn set_trade_note(&mut self, id: u64, note: impl Into<String>) -> Result<(), Reject> {
        let trade = self
            .history
            .iter_mut()
            .rev()
            .find(|trade| trade.id == id)
            .ok_or(Reject::NotFound(id))?;
        trade.note = note.into();
        Ok(())
    }

    /// 改挂单的价格（在图上拖挂单线就是这个）。新价格要仍然符合这张单的类型：
    /// 限价买单低于现价、突破买单高于现价，卖单相反；已设的止损止盈也要还在正确的一侧。
    pub fn modify_pending_price(&mut self, id: u64, price: f64) -> Result<(), Reject> {
        let quote = self.quote.ok_or(Reject::NoQuote)?;
        if !price.is_finite() || price <= 0.0 {
            return Err(Reject::InvalidPrice(pick("挂单价必须是正数", "The order price must be positive")));
        }
        let order = self
            .pending
            .iter_mut()
            .find(|order| order.id == id)
            .ok_or(Reject::NotFound(id))?;
        let market = Self::entry_price(order.side, &quote);
        let is_limit = matches!(order.kind, OrderKind::Limit { .. });
        let valid = match (order.side, is_limit) {
            (Side::Buy, true) => price < market,
            (Side::Buy, false) => price > market,
            (Side::Sell, true) => price > market,
            (Side::Sell, false) => price < market,
        };
        if !valid {
            return Err(Reject::InvalidPrice(match (order.side, is_limit) {
                (Side::Buy, true) => pick("买入限价要低于当前卖价", "A buy limit must be below the current ask"),
                (Side::Buy, false) => pick("买入突破挂单要高于当前卖价", "A buy stop must be above the current ask"),
                (Side::Sell, true) => pick("卖出限价要高于当前买价", "A sell limit must be above the current bid"),
                (Side::Sell, false) => pick("卖出突破挂单要低于当前买价", "A sell stop must be below the current bid"),
            }));
        }
        Self::validate_stops(order.side, price, order.stop_loss, order.take_profit)?;
        order.kind = if is_limit {
            OrderKind::Limit { price }
        } else {
            OrderKind::Stop { price }
        };
        Ok(())
    }

    /// 取消所有未平仓的订单：持仓和挂单直接作废，不算盈亏，开仓时收的手续费退回。
    /// 已平仓的历史记录、以及由它们决定的余额，都不动。返回取消了多少笔。
    ///
    /// 回放往回跳时用：那些仓是在"未来"开的，回到过去后它们不应该存在。
    pub fn void_open(&mut self) -> usize {
        let count = self.positions.len() + self.pending.len();
        for position in self.positions.drain(..) {
            self.balance += position.commission;
        }
        self.pending.clear();
        count
    }

    /// 直接把当前报价设成某个 tick（按点差设置处理），不触发任何撮合。回放跳转后用。
    pub fn set_quote(&mut self, raw: Option<Tick>) {
        self.quote = raw.map(|tick| self.effective(tick));
    }

    /// 撤掉一张挂单。
    pub fn cancel(&mut self, id: u64) -> Result<(), Reject> {
        let index = self
            .pending
            .iter()
            .position(|order| order.id == id)
            .ok_or(Reject::NotFound(id))?;
        self.pending.remove(index);
        Ok(())
    }

    /// 喂入一个新报价：更新行情，触发挂单、止损止盈和强平。
    pub fn on_tick(&mut self, raw: Tick) -> Vec<Event> {
        let quote = self.effective(raw);
        self.quote = Some(quote);
        if self.is_idle() {
            return Vec::new();
        }
        let mut events = Vec::new();

        // 1. 挂单
        let mut index = 0;
        while index < self.pending.len() {
            let order = &self.pending[index];
            let market = Self::entry_price(order.side, &quote);
            let triggered = match (order.side, order.kind) {
                (Side::Buy, OrderKind::Limit { price }) => market <= price,
                (Side::Buy, OrderKind::Stop { price }) => market >= price,
                (Side::Sell, OrderKind::Limit { price }) => market >= price,
                (Side::Sell, OrderKind::Stop { price }) => market <= price,
                (_, OrderKind::Market) => true,
            };
            if !triggered {
                index += 1;
                continue;
            }
            let order = self.pending.remove(index);
            match self.open_position(
                order.id,
                order.side,
                order.lots,
                market,
                quote.time_ms,
                order.stop_loss,
                order.take_profit,
            ) {
                Ok(()) => events.push(Event::PendingFilled { order_id: order.id }),
                Err(reason) => events.push(Event::PendingRejected {
                    order_id: order.id,
                    reason,
                }),
            }
        }

        // 2. 止损止盈
        let mut index = 0;
        while index < self.positions.len() {
            let position = &self.positions[index];
            if self.is_locked(position, quote.time_ms) {
                index += 1;
                continue;
            }
            let market = Self::exit_price(position.side, &quote);
            let hit_stop = position.stop_loss.is_some_and(|stop| match position.side {
                Side::Buy => market <= stop,
                Side::Sell => market >= stop,
            });
            let hit_target = position.take_profit.is_some_and(|target| match position.side {
                Side::Buy => market >= target,
                Side::Sell => market <= target,
            });
            let outcome = if hit_stop {
                Some((market, CloseReason::StopLoss))
            } else if hit_target {
                Some((position.take_profit.unwrap_or(market), CloseReason::TakeProfit))
            } else {
                None
            };
            match outcome {
                Some((price, reason)) => {
                    let lots = position.lots;
                    events.push(Event::Closed(self.settle(
                        index,
                        lots,
                        price,
                        quote.time_ms,
                        reason,
                    )));
                }
                None => index += 1,
            }
        }

        // 3. 强平：从亏得最多的那一笔开始平，直到不再触线。
        while self.must_stop_out() {
            let worst = self
                .positions
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    self.position_profit(a).total_cmp(&self.position_profit(b))
                })
                .map(|(index, _)| index);
            let Some(index) = worst else { break };
            let position = &self.positions[index];
            let lots = position.lots;
            let price = Self::exit_price(position.side, &quote);
            events.push(Event::Closed(self.settle(
                index,
                lots,
                price,
                quote.time_ms,
                CloseReason::StopOut,
            )));
        }
        events
    }

    /// 现在是否该强平。
    ///
    /// 有保证金占用时，看保证金比例是否跌破强平线。
    /// 杠杆无限时持仓不占保证金，也就没有保证金比例；这时净值亏光就强平，不会亏成负数越滚越大。
    fn must_stop_out(&self) -> bool {
        if self.positions.is_empty() {
            return false;
        }
        match self.margin_level() {
            Some(level) => {
                self.config.stop_out_level > 0.0 && level < self.config.stop_out_level
            }
            None => self.equity() <= 0.0,
        }
    }

    /// 按现在的可用保证金和杠杆，这个方向最多还能再开多少手。
    /// 杠杆无限时只受品种的最大手数限制。
    pub fn max_lots(&self, side: Side) -> f64 {
        let Some(quote) = self.quote else { return 0.0 };
        let free = self.free_margin();
        if free <= 0.0 {
            return 0.0;
        }
        let per_lot = self.margin_for(1.0, Self::entry_price(side, &quote));
        let step = self.instrument.lot_step;
        let lots = if per_lot <= 0.0 {
            self.instrument.max_lot
        } else {
            ((free / per_lot / step).floor() * step).min(self.instrument.max_lot)
        };
        if lots < self.instrument.min_lot {
            0.0
        } else {
            lots
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: TimeMs = 3_600_000;

    fn account(config: AccountConfig) -> Account {
        Account::new(Instrument::xauusd(), config)
    }

    fn default_account() -> Account {
        account(AccountConfig::default())
    }

    fn tick(time_ms: TimeMs, bid: f64) -> Tick {
        Tick::new(time_ms, bid, bid + 0.30)
    }

    fn approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn cannot_trade_before_the_first_quote() {
        let mut account = default_account();
        assert_eq!(
            account.place(OrderRequest::market(Side::Buy, 0.1)),
            Err(Reject::NoQuote)
        );
    }

    #[test]
    fn market_buy_fills_at_ask_and_closes_at_bid() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let id = account.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        assert_eq!(account.positions()[0].open_price, 2000.30);
        // 刚买入就亏一个点差：0.30 × 100 盎司
        approx(account.floating_profit(), -30.0);

        account.on_tick(tick(1000, 2005.00));
        let trade = account.close(id, None).unwrap();
        assert_eq!(trade.close_price, 2005.00);
        approx(trade.profit, 470.0);
        approx(account.balance(), 10_470.0);
        assert!(account.positions().is_empty());
        assert_eq!(account.history().len(), 1);
    }

    #[test]
    fn market_sell_fills_at_bid_and_closes_at_ask() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let id = account.place(OrderRequest::market(Side::Sell, 1.0)).unwrap();
        assert_eq!(account.positions()[0].open_price, 2000.00);
        account.on_tick(tick(1000, 1990.00));
        let trade = account.close(id, None).unwrap();
        assert_eq!(trade.close_price, 1990.30);
        approx(trade.profit, 970.0);
    }

    #[test]
    fn stop_loss_fills_at_the_market_price_even_when_it_gaps() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        account
            .place(OrderRequest {
                stop_loss: Some(1995.00),
                ..OrderRequest::market(Side::Buy, 1.0)
            })
            .unwrap();
        // 没到止损价：不触发
        assert!(account.on_tick(tick(1000, 1995.01)).is_empty());
        // 价格直接跳过止损价：按跳空后的价格成交
        let events = account.on_tick(tick(2000, 1993.00));
        let [Event::Closed(trade)] = events.as_slice() else {
            panic!("expected one close, got {events:?}");
        };
        assert_eq!(trade.reason, CloseReason::StopLoss);
        assert_eq!(trade.close_price, 1993.00);
        approx(trade.profit, (1993.00 - 2000.30) * 100.0);
    }

    #[test]
    fn take_profit_fills_at_the_target_price() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        account
            .place(OrderRequest {
                take_profit: Some(2010.00),
                ..OrderRequest::market(Side::Buy, 1.0)
            })
            .unwrap();
        let events = account.on_tick(tick(1000, 2012.00));
        let [Event::Closed(trade)] = events.as_slice() else {
            panic!("expected one close, got {events:?}");
        };
        assert_eq!(trade.reason, CloseReason::TakeProfit);
        assert_eq!(trade.close_price, 2010.00);
    }

    #[test]
    fn short_stops_are_checked_against_ask() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        account
            .place(OrderRequest {
                stop_loss: Some(2005.00),
                take_profit: Some(1990.00),
                ..OrderRequest::market(Side::Sell, 1.0)
            })
            .unwrap();
        // bid 2004.80 时 ask 是 2005.10，已经碰到止损
        let events = account.on_tick(tick(1000, 2004.80));
        let [Event::Closed(trade)] = events.as_slice() else {
            panic!("expected one close, got {events:?}");
        };
        assert_eq!(trade.reason, CloseReason::StopLoss);
        approx(trade.close_price, 2005.10);
    }

    #[test]
    fn stops_on_the_wrong_side_are_rejected() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let rejected = |request| matches!(account.clone().place(request), Err(Reject::InvalidPrice(_)));
        assert!(rejected(OrderRequest {
            stop_loss: Some(2001.00),
            ..OrderRequest::market(Side::Buy, 1.0)
        }));
        assert!(rejected(OrderRequest {
            take_profit: Some(1999.00),
            ..OrderRequest::market(Side::Buy, 1.0)
        }));
        assert!(rejected(OrderRequest {
            stop_loss: Some(1999.00),
            ..OrderRequest::market(Side::Sell, 1.0)
        }));
        assert!(rejected(OrderRequest {
            take_profit: Some(2001.00),
            ..OrderRequest::market(Side::Sell, 1.0)
        }));
    }

    #[test]
    fn invalid_lots_are_rejected() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        for lots in [0.0, -1.0, 0.005, f64::NAN, 1000.0] {
            assert_eq!(
                account.place(OrderRequest::market(Side::Buy, lots)),
                Err(Reject::InvalidLots),
                "lots = {lots}"
            );
        }
    }

    #[test]
    fn buy_limit_waits_for_a_lower_price() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let id = account
            .place(OrderRequest {
                kind: OrderKind::Limit { price: 1990.00 },
                stop_loss: Some(1985.00),
                take_profit: Some(2000.00),
                ..OrderRequest::market(Side::Buy, 0.5)
            })
            .unwrap();
        assert_eq!(account.pending().len(), 1);
        assert!(account.on_tick(tick(1000, 1995.00)).is_empty());
        // ask 降到 1990.00（bid 1989.70）时成交
        let events = account.on_tick(tick(2000, 1989.70));
        assert_eq!(events, vec![Event::PendingFilled { order_id: id }]);
        assert!(account.pending().is_empty());
        let position = &account.positions()[0];
        assert_eq!(position.id, id);
        approx(position.open_price, 1990.00);
        assert_eq!(position.stop_loss, Some(1985.00));
    }

    #[test]
    fn sell_stop_triggers_on_a_break_lower() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let id = account
            .place(OrderRequest {
                kind: OrderKind::Stop { price: 1995.00 },
                ..OrderRequest::market(Side::Sell, 0.5)
            })
            .unwrap();
        assert!(account.on_tick(tick(1000, 1996.00)).is_empty());
        let events = account.on_tick(tick(2000, 1994.50));
        assert_eq!(events, vec![Event::PendingFilled { order_id: id }]);
        approx(account.positions()[0].open_price, 1994.50);
    }

    #[test]
    fn pending_prices_on_the_wrong_side_are_rejected() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let mut rejected = |side, kind| {
            matches!(
                account.place(OrderRequest {
                    kind,
                    ..OrderRequest::market(side, 0.1)
                }),
                Err(Reject::InvalidPrice(_))
            )
        };
        assert!(rejected(Side::Buy, OrderKind::Limit { price: 2001.00 }));
        assert!(rejected(Side::Buy, OrderKind::Stop { price: 1999.00 }));
        assert!(rejected(Side::Sell, OrderKind::Limit { price: 1999.00 }));
        assert!(rejected(Side::Sell, OrderKind::Stop { price: 2001.00 }));
    }

    #[test]
    fn pending_orders_can_be_cancelled_and_modified() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let id = account
            .place(OrderRequest {
                kind: OrderKind::Limit { price: 1990.00 },
                ..OrderRequest::market(Side::Buy, 0.1)
            })
            .unwrap();
        account.modify(id, Some(1980.00), Some(2000.00)).unwrap();
        assert_eq!(account.pending()[0].stop_loss, Some(1980.00));
        account.cancel(id).unwrap();
        assert!(account.pending().is_empty());
        assert_eq!(account.cancel(id), Err(Reject::NotFound(id)));
    }

    #[test]
    fn modify_changes_stops_on_an_open_position() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let id = account.place(OrderRequest::market(Side::Buy, 0.1)).unwrap();
        account.modify(id, Some(1990.00), Some(2010.00)).unwrap();
        assert_eq!(account.positions()[0].stop_loss, Some(1990.00));
        assert!(matches!(
            account.modify(id, Some(2005.00), None),
            Err(Reject::InvalidPrice(_))
        ));
        // 被拒绝的修改不应该改动原来的设置
        assert_eq!(account.positions()[0].stop_loss, Some(1990.00));
        assert_eq!(account.modify(999, None, None), Err(Reject::NotFound(999)));
    }

    #[test]
    fn partial_close_keeps_the_rest_open() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let id = account.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        account.on_tick(tick(1000, 2010.00));
        let trade = account.close(id, Some(0.4)).unwrap();
        approx(trade.lots, 0.4);
        approx(trade.profit, (2010.00 - 2000.30) * 40.0);
        approx(account.positions()[0].lots, 0.6);
        assert_eq!(account.close(id, Some(0.7)), Err(Reject::InvalidLots));
    }

    #[test]
    fn commission_is_charged_on_open_and_close() {
        let mut account = account(AccountConfig {
            commission_per_lot: 3.5,
            ..AccountConfig::default()
        });
        account.on_tick(tick(0, 2000.00));
        let id = account.place(OrderRequest::market(Side::Buy, 2.0)).unwrap();
        approx(account.balance(), 10_000.0 - 7.0);
        account.on_tick(tick(1000, 2000.30));
        let trade = account.close(id, None).unwrap();
        // 价格正好回到成本：只亏两次手续费
        approx(trade.profit, -14.0);
        approx(trade.commission, 14.0);
        approx(account.balance(), 10_000.0 - 14.0);
    }

    #[test]
    fn fixed_spread_replaces_the_spread_in_the_data() {
        let mut account = account(AccountConfig {
            spread: SpreadMode::Fixed { points: 50.0 },
            ..AccountConfig::default()
        });
        account.on_tick(Tick::new(0, 2000.00, 2000.10));
        // 50 点 × 0.01 = 0.50
        approx(account.quote().unwrap().ask, 2000.50);
        account.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        approx(account.positions()[0].open_price, 2000.50);
    }

    #[test]
    fn short_selling_can_be_disabled() {
        let mut account = account(AccountConfig {
            allow_short: false,
            ..AccountConfig::default()
        });
        account.on_tick(tick(0, 2000.00));
        assert_eq!(
            account.place(OrderRequest::market(Side::Sell, 0.1)),
            Err(Reject::ShortNotAllowed)
        );
        assert!(account.place(OrderRequest::market(Side::Buy, 0.1)).is_ok());
    }

    #[test]
    fn orders_beyond_free_margin_are_rejected() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        // 1 手需要 2000.30 × 100 / 100 = 2000.30 的保证金；10000 的余额开不了 6 手
        assert!(matches!(
            account.place(OrderRequest::market(Side::Buy, 6.0)),
            Err(Reject::NotEnoughMargin { .. })
        ));
        assert!(account.place(OrderRequest::market(Side::Buy, 4.0)).is_ok());
        approx(account.margin(), 2000.30 * 4.0);
    }

    #[test]
    fn t1_locks_positions_until_the_next_day() {
        let mut account = account(AccountConfig {
            settlement: Settlement::T1,
            ..AccountConfig::default()
        });
        account.on_tick(tick(10 * HOUR, 2000.00));
        let id = account
            .place(OrderRequest {
                stop_loss: Some(1990.00),
                ..OrderRequest::market(Side::Buy, 1.0)
            })
            .unwrap();
        // 当天：手动平不了，止损也不触发
        account.on_tick(tick(11 * HOUR, 1980.00));
        assert_eq!(account.positions().len(), 1);
        assert!(account.is_position_locked(&account.positions()[0]));
        assert_eq!(account.close(id, None), Err(Reject::LockedByT1));
        assert!(account.close_all().is_empty());
        // 第二天：止损立刻按市价触发
        let events = account.on_tick(tick(25 * HOUR, 1985.00));
        let [Event::Closed(trade)] = events.as_slice() else {
            panic!("expected one close, got {events:?}");
        };
        assert_eq!(trade.reason, CloseReason::StopLoss);
        assert_eq!(trade.close_price, 1985.00);
    }

    #[test]
    fn t0_allows_closing_on_the_same_day() {
        let mut account = default_account();
        account.on_tick(tick(10 * HOUR, 2000.00));
        let id = account.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        account.on_tick(tick(11 * HOUR, 2001.00));
        assert!(account.close(id, None).is_ok());
    }

    #[test]
    fn stop_out_closes_the_worst_position_first() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        account.place(OrderRequest::market(Side::Buy, 4.0)).unwrap();
        account.on_tick(tick(1000, 1999.00));
        account.place(OrderRequest::market(Side::Sell, 0.1)).unwrap();
        // 多单每跌 1 美元亏 400。跌到 1985 时净值约 3930，保证金约 8200，比例低于 50%。
        let events = account.on_tick(tick(2000, 1985.00));
        let closed: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Closed(trade) => Some(trade),
                _ => None,
            })
            .collect();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].reason, CloseReason::StopOut);
        assert_eq!(closed[0].side, Side::Buy);
        // 亏损的多单被强平，盈利的空单留下
        assert_eq!(account.positions().len(), 1);
        assert_eq!(account.positions()[0].side, Side::Sell);
    }

    #[test]
    fn t1_day_boundary_follows_the_instrument_time_zone() {
        // A 股按北京时间切日：UTC 15:00 是北京 23:00，UTC 17:00 已经是北京第二天 01:00
        let mut account = Account::new(
            Instrument::preset("600519"),
            AccountConfig {
                settlement: Settlement::T1,
                initial_balance: 1_000_000.0,
                leverage: 1.0,
                ..AccountConfig::default()
            },
        );
        account.on_tick(tick(15 * HOUR, 100.00));
        let id = account.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        account.on_tick(tick(15 * HOUR + 60_000, 100.50));
        assert_eq!(account.close(id, None), Err(Reject::LockedByT1));
        // 还是同一个 UTC 日，但北京时间已经过了零点：可以平了
        account.on_tick(tick(17 * HOUR, 100.50));
        assert!(account.close(id, None).is_ok());
    }

    #[test]
    fn pending_price_can_be_moved_but_must_stay_on_the_right_side() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let id = account
            .place(OrderRequest {
                kind: OrderKind::Limit { price: 1990.00 },
                stop_loss: Some(1985.00),
                ..OrderRequest::market(Side::Buy, 0.5)
            })
            .unwrap();
        account.modify_pending_price(id, 1992.00).unwrap();
        approx(account.pending()[0].price(), 1992.00);
        assert!(matches!(account.pending()[0].kind, OrderKind::Limit { .. }));
        // 限价买单不能挪到现价上方
        assert!(matches!(
            account.modify_pending_price(id, 2005.00),
            Err(Reject::InvalidPrice(_))
        ));
        // 也不能挪到自己的止损下面
        assert!(matches!(
            account.modify_pending_price(id, 1984.00),
            Err(Reject::InvalidPrice(_))
        ));
        approx(account.pending()[0].price(), 1992.00);
        assert_eq!(
            account.modify_pending_price(77, 1990.00),
            Err(Reject::NotFound(77))
        );

        // 突破卖单：只能在现价下方
        let stop = account
            .place(OrderRequest {
                kind: OrderKind::Stop { price: 1995.00 },
                ..OrderRequest::market(Side::Sell, 0.1)
            })
            .unwrap();
        account.modify_pending_price(stop, 1998.00).unwrap();
        assert!(account.modify_pending_price(stop, 2001.00).is_err());
    }

    #[test]
    fn state_round_trips_and_notes_stick_to_trades() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        let first = account.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        account.on_tick(tick(1000, 2004.00));
        account.close(first, None).unwrap();
        account.place(OrderRequest::market(Side::Sell, 0.3)).unwrap();
        account
            .place(OrderRequest {
                kind: OrderKind::Limit { price: 1990.00 },
                ..OrderRequest::market(Side::Buy, 0.2)
            })
            .unwrap();
        account.set_trade_note(first, "追高了").unwrap();
        assert_eq!(account.history()[0].note, "追高了");
        assert_eq!(account.set_trade_note(99, "x"), Err(Reject::NotFound(99)));

        // 存下来，恢复到一个全新的账户里：内容完全一样
        let saved = account.state();
        let mut restored = default_account();
        restored.restore(saved.clone());
        restored.set_quote(Some(tick(1000, 2004.00)));
        assert_eq!(restored.state(), saved);
        approx(restored.equity(), account.equity());
        // 恢复后新订单的编号接着往下排，不会和旧的重号
        let next = restored.place(OrderRequest::market(Side::Buy, 0.1)).unwrap();
        assert_eq!(next, 4);

        // 存盘里的编号写小了也不会重号
        let mut broken = saved;
        broken.next_id = 1;
        let mut repaired = default_account();
        repaired.restore(broken);
        repaired.set_quote(Some(tick(1000, 2004.00)));
        assert_eq!(repaired.place(OrderRequest::market(Side::Buy, 0.1)).unwrap(), 4);
    }

    #[test]
    fn changing_the_instrument_changes_how_profit_is_counted() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        account.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        account.on_tick(tick(1000, 2001.30));
        approx(account.floating_profit(), 100.0);
        let mut small = Instrument::xauusd();
        small.contract_size = 10.0;
        account.set_instrument(small);
        approx(account.floating_profit(), 10.0);
    }

    #[test]
    fn void_open_cancels_positions_and_pending_but_keeps_history() {
        let mut account = account(AccountConfig {
            commission_per_lot: 5.0,
            ..AccountConfig::default()
        });
        account.on_tick(tick(0, 2000.00));
        // 先做完一笔，留下一条历史记录
        let first = account.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        account.on_tick(tick(1000, 2010.00));
        account.close(first, None).unwrap();
        let balance_after_first = account.balance();
        // 再开一笔仓、挂一张单
        account.place(OrderRequest::market(Side::Sell, 2.0)).unwrap();
        account
            .place(OrderRequest {
                kind: OrderKind::Limit { price: 1990.00 },
                ..OrderRequest::market(Side::Buy, 0.5)
            })
            .unwrap();
        account.on_tick(tick(2000, 2030.00));
        assert!(account.floating_profit() < 0.0);

        assert_eq!(account.void_open(), 2);
        assert!(account.positions().is_empty());
        assert!(account.pending().is_empty());
        // 历史记录还在；那笔空单的浮亏没有算进来，开仓手续费也退回了
        assert_eq!(account.history().len(), 1);
        approx(account.balance(), balance_after_first);
        approx(account.equity(), balance_after_first);
        assert_eq!(account.void_open(), 0);

        // set_quote 只换报价，不撮合
        account.set_quote(Some(tick(500, 2005.00)));
        approx(account.quote().unwrap().bid, 2005.00);
        account.set_quote(None);
        assert!(account.quote().is_none());
    }

    #[test]
    fn max_lots_follows_free_margin_and_leverage() {
        let mut base = default_account();
        assert_eq!(base.max_lots(Side::Buy), 0.0, "no quote yet");
        base.on_tick(tick(0, 2000.00));
        // 买一手要 2000.30 的保证金，10000 最多买 4.99 手
        approx(base.max_lots(Side::Buy), 4.99);
        // 卖出按 bid 算，一手 2000.00，理论上正好 5 手（浮点取整可能少一个最小单位）
        let sell = base.max_lots(Side::Sell);
        assert!((4.99 - 1e-9..=5.0 + 1e-9).contains(&sell), "got {sell}");
        // 报出来的最大手数一定下得进去，再多一个最小单位就下不进去
        let max = base.max_lots(Side::Buy);
        assert!(base.clone().place(OrderRequest::market(Side::Buy, max)).is_ok());
        assert!(matches!(
            base.clone().place(OrderRequest::market(Side::Buy, max + 0.01)),
            Err(Reject::NotEnoughMargin { .. })
        ));
        // 开掉一部分之后，能开的变少
        base.place(OrderRequest::market(Side::Buy, 3.0)).unwrap();
        assert!(base.max_lots(Side::Buy) < 2.0);

        // 杠杆越高能开的越多
        let mut high = account(AccountConfig {
            leverage: 500.0,
            ..AccountConfig::default()
        });
        high.on_tick(tick(0, 2000.00));
        approx(high.max_lots(Side::Buy), 24.99);
        // 不加杠杆：10000 只够买 0.04 手（一手要 20 万）
        let mut none = account(AccountConfig {
            leverage: 1.0,
            ..AccountConfig::default()
        });
        none.on_tick(tick(0, 2000.00));
        approx(none.max_lots(Side::Buy), 0.04);
    }

    #[test]
    fn unlimited_leverage_needs_no_margin_but_cannot_lose_more_than_the_account() {
        let mut account = account(AccountConfig {
            leverage: f64::INFINITY,
            ..AccountConfig::default()
        });
        account.on_tick(tick(0, 2000.00));
        // 只受品种最大手数限制
        approx(account.max_lots(Side::Buy), 100.0);
        account.place(OrderRequest::market(Side::Buy, 100.0)).unwrap();
        approx(account.margin(), 0.0);
        assert_eq!(account.margin_level(), None);
        // 100 手一开仓就亏一个点差：0.30 × 100 × 100 = 3000
        approx(account.equity(), 7_000.0);
        // 还没亏光：不强平
        assert!(account.on_tick(tick(1000, 1999.40)).is_empty());
        // 亏光了：强平，持仓清空
        let events = account.on_tick(tick(2000, 1999.20));
        let [Event::Closed(trade)] = events.as_slice() else {
            panic!("expected a stop-out, got {events:?}");
        };
        assert_eq!(trade.reason, CloseReason::StopOut);
        assert!(account.positions().is_empty());
        // 余额亏成负数之后不能再开仓
        assert!(account.balance() < 0.0);
        assert_eq!(account.max_lots(Side::Buy), 0.0);
        assert!(account.place(OrderRequest::market(Side::Buy, 0.01)).is_err());
    }

    #[test]
    fn equity_tracks_floating_profit() {
        let mut account = default_account();
        account.on_tick(tick(0, 2000.00));
        account.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        account.on_tick(tick(1000, 2003.30));
        approx(account.floating_profit(), 300.0);
        approx(account.equity(), 10_300.0);
        approx(account.free_margin(), 10_300.0 - 2000.30);
        approx(account.margin_level().unwrap(), 10_300.0 / 2000.30 * 100.0);
    }
}
