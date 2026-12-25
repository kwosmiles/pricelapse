//! 一次回放会话：行情数据 + 回放时钟 + 若干个模拟账户。
//!
//! 所有账户共用同一条行情和同一个回放时钟。下单等操作作用在"当前账户"上，
//! 但不是当前的账户也一直在跟着行情走：它们的持仓照常算盈亏，止损止盈照常触发。
//!
//! 回放可以往回跳（改时间、拖进度线、后退一步）。往回跳时：
//!
//! - 已经平仓的历史记录、以及由它们决定的余额，都不动；
//! - 还没平仓的订单（持仓和挂单）直接取消，不算盈亏。
//!
//! 界面和本地接口都只通过这里的方法操作，所以两边能做的事情完全一样。

use pricelapse_core::i18n::*;
use std::sync::Arc;

use pricelapse_core::{
    Bar, BarBuilder, Instrument, MinuteIndex, Tick, TickSource, TimeMs, Timeframe,
};

use crate::account::{
    Account, AccountConfig, AccountState, ClosedTrade, Event, OrderRequest, Reject,
};
use crate::clock::{ReplayClock, StepUnit};

/// 往后跳超过这么多个 tick、而且所有账户都没有未平仓订单时，不再逐个 tick 撮合，
/// 直接用 1 分钟索引把 K 线搭出来。
const FAST_FORWARD_THRESHOLD: usize = 20_000;

/// 一个模拟账户和它的名字。
struct AccountSlot {
    name: String,
    account: Account,
}

impl AccountSlot {
    fn new(name: String, instrument: &Instrument, config: AccountConfig) -> Self {
        Self {
            name,
            account: Account::new(instrument.clone(), config),
        }
    }
}

pub struct Session {
    instrument: Instrument,
    /// 数据集的名字，给人看的，例如"XAUUSD 演示数据（合成）"。
    label: String,
    ticks: Arc<dyn TickSource>,
    /// 整份数据的 1 分钟线和它们的起点，跳转时用来快速搭出 K 线。
    index: Arc<MinuteIndex>,
    clock: ReplayClock,
    slots: Vec<AccountSlot>,
    /// 当前账户在 `slots` 里的位置。下单、平仓等操作都作用在它上面。
    active: usize,
    builders: Vec<BarBuilder>,
    /// 还没被取走的成交事件，带着是哪个账户的。
    events: Vec<(usize, Event)>,
}

impl Session {
    /// 新建只有一个账户的会话，并直接回放到"已显示 `start` 个 tick"的位置，
    /// 这样一打开图上就有历史 K 线。
    pub fn new(
        instrument: Instrument,
        label: impl Into<String>,
        ticks: Arc<dyn TickSource>,
        config: AccountConfig,
        start: usize,
    ) -> Self {
        Self::with_accounts(
            instrument,
            label,
            ticks,
            vec![(pick("账户 1", "Account 1").to_string(), config)],
            0,
            start,
        )
    }

    /// 新建带若干个账户的会话，1 分钟索引现场扫一遍数据建出来。
    /// `accounts` 不能为空；`active` 是当前账户的位置。
    pub fn with_accounts(
        instrument: Instrument,
        label: impl Into<String>,
        ticks: Arc<dyn TickSource>,
        accounts: Vec<(String, AccountConfig)>,
        active: usize,
        start: usize,
    ) -> Self {
        let index = Arc::new(MinuteIndex::build(ticks.ticks()));
        Self::with_index(instrument, label, ticks, index, accounts, active, start)
    }

    /// 同上，但用事先建好的 1 分钟索引（数据很大时索引是存在文件里的，不用每次重建）。
    pub fn with_index(
        instrument: Instrument,
        label: impl Into<String>,
        ticks: Arc<dyn TickSource>,
        index: Arc<MinuteIndex>,
        accounts: Vec<(String, AccountConfig)>,
        active: usize,
        start: usize,
    ) -> Self {
        assert!(!accounts.is_empty(), "a session needs at least one account");
        let slots: Vec<AccountSlot> = accounts
            .into_iter()
            .map(|(name, config)| AccountSlot::new(name, &instrument, config))
            .collect();
        let mut session = Self {
            active: active.min(slots.len() - 1),
            slots,
            instrument,
            label: label.into(),
            ticks,
            index,
            clock: ReplayClock::default(),
            builders: Timeframe::ALL.iter().map(|&tf| BarBuilder::new(tf)).collect(),
            events: Vec::new(),
        };
        let source = session.ticks.clone();
        session.clock.jump_to(source.ticks(), 0);
        session.seek(start);
        session
    }

    pub fn instrument(&self) -> &Instrument {
        &self.instrument
    }

    /// 换品种规格。所有账户之后都按新规格算盈亏和保证金。
    pub fn set_instrument(&mut self, instrument: Instrument) {
        for slot in &mut self.slots {
            slot.account.set_instrument(instrument.clone());
        }
        self.instrument = instrument;
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn ticks(&self) -> &[Tick] {
        self.ticks.ticks()
    }

    pub fn clock(&self) -> &ReplayClock {
        &self.clock
    }

    /// 已经显示了多少个 tick。
    pub fn revealed(&self) -> usize {
        self.clock.revealed()
    }

    /// 最近一个已显示的原始报价（没有按点差设置处理过）。
    pub fn last_tick(&self) -> Option<Tick> {
        self.revealed()
            .checked_sub(1)
            .map(|index| self.ticks()[index])
    }

    /// 回放里的当前时间。
    pub fn current_time_ms(&self) -> Option<TimeMs> {
        self.last_tick().map(|tick| tick.time_ms)
    }

    /// 整份数据的起止时间。
    pub fn time_range(&self) -> Option<(TimeMs, TimeMs)> {
        let ticks = self.ticks();
        Some((ticks.first()?.time_ms, ticks.last()?.time_ms))
    }

    /// 回放进度，0 到 1。
    pub fn progress(&self) -> f64 {
        if self.ticks().is_empty() {
            0.0
        } else {
            self.revealed() as f64 / self.ticks().len() as f64
        }
    }

    /// 进度条上某个位置（0 到 1）对应的时间。拖进度条时用来显示"松手会跳到哪"。
    pub fn time_at_progress(&self, progress: f64) -> Option<TimeMs> {
        let ticks = self.ticks();
        let last = ticks.len().checked_sub(1)?;
        let revealed = (progress.clamp(0.0, 1.0) * ticks.len() as f64) as usize;
        Some(ticks[revealed.saturating_sub(1).min(last)].time_ms)
    }

    /// 某个时刻对应的回放进度（0 到 1）：到那个时刻为止的 tick 占全部的多少。
    pub fn progress_at_time(&self, time_ms: TimeMs) -> f64 {
        let ticks = self.ticks();
        if ticks.is_empty() {
            return 0.0;
        }
        ticks.partition_point(|tick| tick.time_ms <= time_ms) as f64 / ticks.len() as f64
    }

    /// 某个周期截至当前回放位置的 K 线。最后一根是正在形成的。
    pub fn bars(&self, timeframe: Timeframe) -> &[Bar] {
        self.builders
            .iter()
            .find(|builder| builder.timeframe() == timeframe)
            .map_or(&[], |builder| builder.bars())
    }

    /// 取走上次调用以来发生的成交事件（挂单成交、止损止盈、强平），每条带着账户的名字。
    pub fn take_events(&mut self) -> Vec<(String, Event)> {
        std::mem::take(&mut self.events)
            .into_iter()
            .map(|(slot, event)| {
                let name = self
                    .slots
                    .get(slot)
                    .map_or_else(String::new, |slot| slot.name.clone());
                (name, event)
            })
            .collect()
    }

    /// 逐个 tick 往后走：搭 K 线，并喂给每个账户撮合。
    fn process(&mut self, range: std::ops::Range<usize>) {
        let source = self.ticks.clone();
        let ticks = source.ticks();
        for tick in &ticks[range] {
            for builder in &mut self.builders {
                builder.push_price(tick.time_ms, tick.bid);
            }
            // 每个账户都要喂：不是当前账户的持仓也得跟着行情走。
            for (slot_index, slot) in self.slots.iter_mut().enumerate() {
                for event in slot.account.on_tick(*tick) {
                    self.events.push((slot_index, event));
                }
            }
        }
    }

    /// 不逐个 tick 走，直接用 1 分钟索引把各周期的 K 线搭成"已显示 `target` 个 tick"时的样子，
    /// 并把每个账户的报价设成那一刻的。只在不需要撮合的时候用。
    fn rebuild_bars(&mut self, target: usize) {
        let source = self.ticks.clone();
        let ticks = source.ticks();
        for builder in &mut self.builders {
            self.index.rebuild(builder, ticks, target);
        }
        let quote = target.checked_sub(1).map(|index| ticks[index]);
        for slot in &mut self.slots {
            slot.account.set_quote(quote);
        }
    }

    fn all_idle(&self) -> bool {
        self.slots.iter().all(|slot| slot.account.is_idle())
    }

    /// 取消所有账户里还没平仓的订单（持仓和挂单），不算盈亏，开仓时收的手续费退回。
    /// 已平仓的记录不动。返回一共取消了多少笔。
    pub fn void_open_orders(&mut self) -> usize {
        self.slots
            .iter_mut()
            .map(|slot| slot.account.void_open())
            .sum()
    }

    // ---- 账户 ----

    /// 当前账户。
    pub fn account(&self) -> &Account {
        &self.slots[self.active].account
    }

    fn account_mut(&mut self) -> &mut Account {
        &mut self.slots[self.active].account
    }

    /// 当前账户的名字。
    pub fn account_name(&self) -> &str {
        &self.slots[self.active].name
    }

    /// 当前账户排第几个（从 0 数）。
    pub fn active_account(&self) -> usize {
        self.active
    }

    pub fn account_count(&self) -> usize {
        self.slots.len()
    }

    /// 所有账户，按创建顺序。
    pub fn accounts(&self) -> impl Iterator<Item = (&str, &Account)> {
        self.slots
            .iter()
            .map(|slot| (slot.name.as_str(), &slot.account))
    }

    /// 每个账户的名字和设置，换数据集时用来把账户带过去。
    pub fn account_configs(&self) -> Vec<(String, AccountConfig)> {
        self.slots
            .iter()
            .map(|slot| (slot.name.clone(), slot.account.config.clone()))
            .collect()
    }

    /// 把第 `index` 个账户恢复成存盘时的样子（余额、持仓、挂单、成交记录）。
    /// 位置不存在时返回假。
    pub fn restore_account(&mut self, index: usize, state: AccountState) -> bool {
        let quote = self.last_tick();
        match self.slots.get_mut(index) {
            Some(slot) => {
                slot.account.restore(state);
                slot.account.set_quote(quote);
                true
            }
            None => false,
        }
    }

    /// 新建一个账户并切换过去，返回它排第几个（从 0 数）。
    pub fn add_account(&mut self, name: impl Into<String>, config: AccountConfig) -> usize {
        let mut slot = AccountSlot::new(name.into(), &self.instrument, config);
        // 新账户马上要能下单，所以先给它当前的报价。
        slot.account.set_quote(self.last_tick());
        self.slots.push(slot);
        self.active = self.slots.len() - 1;
        self.active
    }

    /// 切换当前账户。位置不存在时返回假。
    pub fn switch_account(&mut self, index: usize) -> bool {
        if index < self.slots.len() {
            self.active = index;
            true
        } else {
            false
        }
    }

    /// 删除一个账户，连同它的持仓和记录。至少要留一个账户，删不了时返回假。
    pub fn remove_account(&mut self, index: usize) -> bool {
        if self.slots.len() <= 1 || index >= self.slots.len() {
            return false;
        }
        self.slots.remove(index);
        self.events.retain(|(slot, _)| *slot != index);
        for (slot, _) in &mut self.events {
            if *slot > index {
                *slot -= 1;
            }
        }
        if self.active > index || self.active >= self.slots.len() {
            self.active = self.active.saturating_sub(1);
        }
        true
    }

    /// 给账户改名。
    pub fn rename_account(&mut self, index: usize, name: impl Into<String>) -> bool {
        match self.slots.get_mut(index) {
            Some(slot) => {
                slot.name = name.into();
                true
            }
            None => false,
        }
    }

    // ---- 回放控制 ----

    pub fn play(&mut self) {
        self.clock.playing = !self.clock.is_finished(self.ticks.ticks());
    }

    pub fn pause(&mut self) {
        self.clock.playing = false;
    }

    pub fn is_playing(&self) -> bool {
        self.clock.playing
    }

    pub fn set_speed(&mut self, speed: f64) {
        if speed.is_finite() && speed > 0.0 {
            self.clock.speed = speed;
        }
    }

    pub fn set_unit(&mut self, unit: StepUnit) {
        self.clock.unit = unit;
    }

    /// 真实时间过去了 `real_elapsed_ms` 毫秒。返回新显示了多少个 tick。
    pub fn advance(&mut self, real_elapsed_ms: f64) -> usize {
        let source = self.ticks.clone();
        let range = self.clock.advance(source.ticks(), real_elapsed_ms);
        let count = range.len();
        self.process(range);
        count
    }

    /// 手动前进一步（一个 tick 或一分钟，取决于回放粒度）。
    pub fn step(&mut self) -> usize {
        let source = self.ticks.clone();
        let range = self.clock.step(source.ticks());
        let count = range.len();
        self.process(range);
        count
    }

    /// 手动后退一步。返回因此取消了多少笔未平仓的订单。
    pub fn step_back(&mut self) -> usize {
        let target = self.clock.step_back_target(self.ticks.ticks());
        self.seek(target)
    }

    /// 跳到某个时间：显示这个时间及之前的所有 tick。返回因此取消了多少笔未平仓的订单。
    pub fn seek_time(&mut self, time_ms: TimeMs) -> usize {
        let target = self
            .ticks()
            .partition_point(|tick| tick.time_ms <= time_ms);
        self.seek(target)
    }

    /// 跳到"已显示 `target` 个 tick"的位置。
    ///
    /// 往后跳：有未平仓订单时，中间的 tick 照常撮合，止损止盈该触发就触发；
    /// 所有账户都是空仓而且跳得很远时，直接用索引搭 K 线，不逐个 tick 走。
    ///
    /// 往回跳：每个账户里还没平仓的订单（持仓和挂单）都取消，不算盈亏；
    /// 已平仓的历史记录和余额不动。返回一共取消了多少笔，回放停在暂停状态。
    pub fn seek(&mut self, target: usize) -> usize {
        let target = target.min(self.ticks().len());
        let current = self.revealed();
        let mut cancelled = 0;
        if target >= current {
            if target - current > FAST_FORWARD_THRESHOLD && self.all_idle() {
                self.rebuild_bars(target);
            } else {
                self.process(current..target);
            }
        } else {
            cancelled = self.void_open_orders();
            self.rebuild_bars(target);
            self.events.clear();
            self.clock.playing = false;
        }
        let source = self.ticks.clone();
        self.clock.jump_to(source.ticks(), target);
        cancelled
    }

    // ---- 交易操作（作用在当前账户上）----

    /// 下单，返回持仓或挂单的编号。
    pub fn place(&mut self, request: OrderRequest) -> Result<u64, Reject> {
        self.account_mut().place(request)
    }

    /// 平仓。`lots` 为 `None` 表示全部平掉。
    pub fn close(&mut self, id: u64, lots: Option<f64>) -> Result<ClosedTrade, Reject> {
        self.account_mut().close(id, lots)
    }

    /// 平掉所有能平的持仓。
    pub fn close_all(&mut self) -> Vec<ClosedTrade> {
        self.account_mut().close_all()
    }

    /// 修改持仓或挂单的止损止盈。
    pub fn modify(
        &mut self,
        id: u64,
        stop_loss: Option<f64>,
        take_profit: Option<f64>,
    ) -> Result<(), Reject> {
        self.account_mut().modify(id, stop_loss, take_profit)
    }

    /// 改挂单的价格。
    pub fn modify_order_price(&mut self, id: u64, price: f64) -> Result<(), Reject> {
        self.account_mut().modify_pending_price(id, price)
    }

    /// 撤掉挂单。
    pub fn cancel(&mut self, id: u64) -> Result<(), Reject> {
        self.account_mut().cancel(id)
    }

    /// 给当前账户里一笔已平仓的交易写备注。
    pub fn set_trade_note(&mut self, id: u64, note: impl Into<String>) -> Result<(), Reject> {
        self.account_mut().set_trade_note(id, note)
    }

    /// 修改当前账户的设置（点差、T+0/T+1、是否允许做空、杠杆、手续费、强平线）。
    /// 初始资金在这里改不了，要用 [`Session::reset_account`]。
    pub fn configure(&mut self, change: impl FnOnce(&mut AccountConfig)) {
        let last_tick = self.last_tick();
        let active = self.active;
        let account = &mut self.slots[active].account;
        let initial_balance = account.config.initial_balance;
        change(&mut account.config);
        account.config.initial_balance = initial_balance;
        // 点差或杠杆变了：用最近的报价重新算一次，让当前报价立刻跟着变，该强平的也立刻强平。
        if let Some(tick) = last_tick {
            for event in account.on_tick(tick) {
                self.events.push((active, event));
            }
        }
    }

    /// 重置当前账户：清空持仓、挂单和成交记录，按新的初始资金重新开始。
    /// 回放位置和账户的其他设置不变。
    pub fn reset_account(&mut self, initial_balance: f64) {
        let last_tick = self.last_tick();
        let active = self.active;
        let mut config = self.slots[active].account.config.clone();
        if initial_balance.is_finite() && initial_balance > 0.0 {
            config.initial_balance = initial_balance;
        }
        let mut account = Account::new(self.instrument.clone(), config);
        account.set_quote(last_tick);
        self.slots[active].account = account;
        self.events.retain(|(slot, _)| *slot != active);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{CloseReason, OrderKind, Settlement, Side, SpreadMode};

    /// 每秒一个 tick，价格每个 tick 涨 0.10，点差 0.20。
    fn rising_ticks(count: usize) -> Arc<Vec<Tick>> {
        Arc::new(
            (0..count)
                .map(|index| {
                    let bid = 2000.0 + index as f64 * 0.10;
                    Tick::new(index as TimeMs * 1000, bid, bid + 0.20)
                })
                .collect(),
        )
    }

    fn session(count: usize, start: usize) -> Session {
        Session::new(
            Instrument::xauusd(),
            "测试数据",
            rising_ticks(count),
            AccountConfig::default(),
            start,
        )
    }

    fn approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn a_new_session_starts_with_history_already_on_the_chart() {
        let session = session(600, 300);
        assert_eq!(session.revealed(), 300);
        // 300 秒正好是 5 根完整的 1 分钟线
        assert_eq!(session.bars(Timeframe::M1).len(), 5);
        assert_eq!(session.bars(Timeframe::M5).len(), 1);
        assert_eq!(session.current_time_ms(), Some(299_000));
        approx(session.account().quote().unwrap().bid, 2000.0 + 299.0 * 0.10);
        approx(session.progress(), 0.5);
        assert_eq!(session.account_count(), 1);
        assert_eq!(session.account_name(), "账户 1");
        assert_eq!(session.time_range(), Some((0, 599_000)));
    }

    #[test]
    fn stepping_reveals_the_forming_bar_without_seeing_the_future() {
        let mut session = session(600, 300);
        assert_eq!(session.step(), 1);
        let bars = session.bars(Timeframe::M1);
        assert_eq!(bars.len(), 6);
        let forming = bars.last().unwrap();
        // 新的一分钟刚开始：只有一个价格，开高低收都是它
        assert_eq!(forming.ticks, 1);
        assert_eq!(forming.open, forming.close);
        assert_eq!(forming.high, forming.low);
    }

    #[test]
    fn playing_advances_with_real_time_and_speed() {
        let mut session = session(600, 300);
        session.set_speed(10.0);
        assert_eq!(session.advance(1000.0), 0, "paused sessions must not move");
        session.play();
        // 10 倍速过 1 秒 = 回放里过 10 秒 = 10 个 tick
        assert_eq!(session.advance(1000.0), 10);
        assert_eq!(session.revealed(), 310);
    }

    #[test]
    fn minute_unit_steps_a_whole_minute() {
        let mut session = session(600, 300);
        session.set_unit(StepUnit::Minute);
        assert_eq!(session.step(), 60);
        assert_eq!(session.bars(Timeframe::M1).len(), 6);
        assert_eq!(session.bars(Timeframe::M1).last().unwrap().ticks, 60);
        session.step_back();
        assert_eq!(session.revealed(), 300);
    }

    #[test]
    fn stops_trigger_while_the_replay_runs() {
        let mut session = session(600, 300);
        let entry = session.account().quote().unwrap();
        session
            .place(OrderRequest {
                take_profit: Some(entry.bid + 1.0),
                ..OrderRequest::market(Side::Buy, 1.0)
            })
            .unwrap();
        // 往后跳：中间的行情照常撮合
        assert_eq!(session.seek(320), 0);
        assert!(session.account().positions().is_empty());
        let events = session.take_events();
        assert!(matches!(
            events.as_slice(),
            [(name, Event::Closed(trade))]
                if trade.reason == CloseReason::TakeProfit && name == "账户 1"
        ));
        assert!(session.take_events().is_empty());
        // 止盈在入场 bid 上方 1.0，入场价是 ask（bid + 0.20）：赚 0.80 × 100
        approx(session.account().balance(), 10_080.0);
    }

    #[test]
    fn seeking_back_keeps_closed_trades_and_cancels_open_orders() {
        let mut session = session(900, 300);
        // 做完一笔：留下历史记录
        let first = session.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        session.seek(400);
        session.close(first, None).unwrap();
        let balance_after_first = session.account().balance();
        assert!(balance_after_first > 10_000.0);
        let bars_at_400 = session.bars(Timeframe::M1).to_vec();

        // 再开一笔仓、挂一张单，然后继续往后放
        session.place(OrderRequest::market(Side::Sell, 0.5)).unwrap();
        session
            .place(OrderRequest {
                kind: OrderKind::Limit { price: 1000.0 },
                ..OrderRequest::market(Side::Buy, 0.1)
            })
            .unwrap();
        session.play();
        session.seek(600);
        assert!(session.account().floating_profit() < 0.0);

        // 往回跳到 400：两笔未平仓的被取消，历史记录和余额不动
        assert_eq!(session.seek(400), 2);
        assert_eq!(session.revealed(), 400);
        assert!(session.account().positions().is_empty());
        assert!(session.account().pending().is_empty());
        assert_eq!(session.account().history().len(), 1);
        approx(session.account().balance(), balance_after_first);
        approx(session.account().equity(), balance_after_first);
        // K 线和当时一样，回放停在暂停状态，报价是那个时刻的
        assert_eq!(session.bars(Timeframe::M1), bars_at_400.as_slice());
        assert!(!session.is_playing());
        approx(session.account().quote().unwrap().bid, 2000.0 + 399.0 * 0.10);

        // 从这里可以重新下单、重新往后放
        session.place(OrderRequest::market(Side::Buy, 0.2)).unwrap();
        session.seek(500);
        assert_eq!(session.account().positions().len(), 1);
        assert!(session.account().floating_profit() > 0.0);
    }

    #[test]
    fn seeking_back_before_a_closed_trade_still_keeps_it() {
        let mut session = session(900, 300);
        session.seek(500);
        let id = session.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        session.seek(600);
        session.close(id, None).unwrap();
        let balance = session.account().balance();
        // 退到这笔交易开仓之前：记录照样保留，不重算
        assert_eq!(session.seek(350), 0);
        assert_eq!(session.account().history().len(), 1);
        approx(session.account().balance(), balance);
    }

    #[test]
    fn stepping_back_one_tick_also_cancels_open_orders() {
        let mut session = session(600, 300);
        session.place(OrderRequest::market(Side::Buy, 0.5)).unwrap();
        session.step();
        assert_eq!(session.step_back(), 1);
        assert_eq!(session.revealed(), 300);
        assert!(session.account().positions().is_empty());
        approx(session.account().balance(), 10_000.0);
        // 没有未平仓的订单时，后退什么都不取消
        assert_eq!(session.step_back(), 0);
        assert_eq!(session.revealed(), 299);
    }

    #[test]
    fn settings_are_not_rolled_back_by_seeking() {
        let mut session = session(900, 300);
        session.configure(|config| config.spread = SpreadMode::Fixed { points: 100.0 });
        approx(session.account().quote().unwrap().spread(), 1.0);
        session.seek(400);
        session.seek(200);
        assert_eq!(
            session.account().config.spread,
            SpreadMode::Fixed { points: 100.0 }
        );
        // 跳转后的报价也按固定点差算
        approx(session.account().quote().unwrap().spread(), 1.0);
    }

    #[test]
    fn configure_cannot_change_the_starting_balance() {
        let mut session = session(600, 300);
        session.configure(|config| {
            config.initial_balance = 1.0;
            config.settlement = Settlement::T1;
        });
        assert_eq!(session.account().config.initial_balance, 10_000.0);
        assert_eq!(session.account().config.settlement, Settlement::T1);
    }

    #[test]
    fn lowering_leverage_can_trigger_a_stop_out_right_away() {
        let mut session = session(600, 300);
        session.place(OrderRequest::market(Side::Buy, 4.0)).unwrap();
        // 4 手在 100 倍杠杆下占约 8100 保证金；改成 10 倍后要 81000，立刻跌破强平线
        session.configure(|config| config.leverage = 10.0);
        assert!(session.account().positions().is_empty());
        let events = session.take_events();
        assert!(matches!(
            events.as_slice(),
            [(_, Event::Closed(trade))] if trade.reason == CloseReason::StopOut
        ));
    }

    #[test]
    fn reset_account_starts_over_at_the_current_position() {
        let mut session = session(600, 300);
        session.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        session
            .place(OrderRequest {
                kind: OrderKind::Limit { price: 1990.0 },
                ..OrderRequest::market(Side::Buy, 0.1)
            })
            .unwrap();
        session.seek(350);
        session.configure(|config| config.leverage = 200.0);
        session.reset_account(50_000.0);
        // 持仓、挂单、成交记录全部清空
        assert!(session.account().positions().is_empty());
        assert!(session.account().pending().is_empty());
        assert!(session.account().history().is_empty());
        approx(session.account().balance(), 50_000.0);
        assert_eq!(session.revealed(), 350);
        assert!(session.account().quote().is_some());
        // 账户的其他设置保留
        assert_eq!(session.account().config.leverage, 200.0);
        // 重置后马上可以下单
        assert!(session.place(OrderRequest::market(Side::Buy, 0.1)).is_ok());
    }

    #[test]
    fn seek_time_reveals_everything_up_to_that_moment() {
        let mut session = session(600, 0);
        session.seek_time(59_500);
        assert_eq!(session.revealed(), 60);
        session.seek_time(-5);
        assert_eq!(session.revealed(), 0);
        assert_eq!(session.current_time_ms(), None);
        session.seek_time(i64::MAX);
        assert_eq!(session.revealed(), 600);
    }

    #[test]
    fn progress_positions_map_to_times() {
        let session = session(600, 300);
        assert_eq!(session.time_at_progress(0.0), Some(0));
        assert_eq!(session.time_at_progress(0.5), Some(299_000));
        assert_eq!(session.time_at_progress(1.0), Some(599_000));
        assert_eq!(session.time_at_progress(7.0), Some(599_000));
        // 反过来：时间换成进度
        approx(session.progress_at_time(299_000), 0.5);
        approx(session.progress_at_time(-1), 0.0);
        approx(session.progress_at_time(i64::MAX), 1.0);
    }

    #[test]
    fn rejected_operations_change_nothing() {
        let mut session = session(600, 300);
        assert_eq!(session.close(42, None), Err(Reject::NotFound(42)));
        assert!(session.place(OrderRequest::market(Side::Buy, 0.0)).is_err());
        assert!(session.account().positions().is_empty());
        approx(session.account().balance(), 10_000.0);
    }

    // ---- 多个账户 ----

    #[test]
    fn accounts_are_independent_and_orders_go_to_the_active_one() {
        let mut session = session(900, 300);
        session.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();

        let second = session.add_account(
            "激进",
            AccountConfig {
                initial_balance: 500.0,
                ..AccountConfig::default()
            },
        );
        assert_eq!(second, 1);
        assert_eq!(session.active_account(), 1);
        assert_eq!(session.account_name(), "激进");
        // 新账户是空的，有自己的资金，而且马上能下单
        assert!(session.account().positions().is_empty());
        approx(session.account().balance(), 500.0);
        session.place(OrderRequest::market(Side::Sell, 0.01)).unwrap();
        assert_eq!(session.account().positions()[0].side, Side::Sell);

        // 切回第一个账户：它的多单还在
        assert!(session.switch_account(0));
        assert_eq!(session.account().positions().len(), 1);
        assert_eq!(session.account().positions()[0].side, Side::Buy);
        assert!(!session.switch_account(7));
        assert_eq!(session.active_account(), 0);

        let names: Vec<&str> = session.accounts().map(|(name, _)| name).collect();
        assert_eq!(names, vec!["账户 1", "激进"]);
    }

    #[test]
    fn accounts_that_are_not_active_still_follow_the_market() {
        let mut session = session(900, 300);
        let entry = session.account().quote().unwrap();
        session
            .place(OrderRequest {
                take_profit: Some(entry.bid + 1.0),
                ..OrderRequest::market(Side::Buy, 1.0)
            })
            .unwrap();
        session.add_account("第二个", AccountConfig::default());
        // 现在当前账户是"第二个"。往后放：第一个账户的止盈照样触发。
        session.seek(320);
        let events = session.take_events();
        assert!(matches!(
            events.as_slice(),
            [(name, Event::Closed(trade))]
                if name == "账户 1" && trade.reason == CloseReason::TakeProfit
        ));
        approx(session.account().balance(), 10_000.0);
        session.switch_account(0);
        approx(session.account().balance(), 10_080.0);
        assert!(session.account().positions().is_empty());
    }

    #[test]
    fn seeking_back_cancels_open_orders_in_every_account() {
        let mut session = session(900, 300);
        session.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        session.add_account("第二个", AccountConfig::default());
        session.seek(350);
        let id = session.place(OrderRequest::market(Side::Sell, 0.5)).unwrap();
        session.seek(450);
        session.close(id, None).unwrap();
        session.place(OrderRequest::market(Side::Sell, 0.3)).unwrap();
        let second_balance = session.account().balance();
        session.seek(500);

        // 两个账户各有一笔未平仓的
        assert_eq!(session.seek(320), 2);
        assert!(session.account().positions().is_empty());
        assert_eq!(session.account().history().len(), 1);
        approx(session.account().balance(), second_balance);
        session.switch_account(0);
        assert!(session.account().positions().is_empty());
        assert!(session.account().history().is_empty());
        approx(session.account().balance(), 10_000.0);
    }

    #[test]
    fn resetting_one_account_leaves_the_others_alone() {
        let mut session = session(900, 300);
        session.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        session.add_account("第二个", AccountConfig::default());
        session.place(OrderRequest::market(Side::Sell, 0.2)).unwrap();
        session.reset_account(3_000.0);
        assert!(session.account().positions().is_empty());
        approx(session.account().balance(), 3_000.0);
        session.switch_account(0);
        assert_eq!(session.account().positions().len(), 1);
        approx(session.account().config.initial_balance, 10_000.0);
    }

    #[test]
    fn removing_accounts_keeps_at_least_one_and_a_valid_active_account() {
        let mut session = session(600, 300);
        assert!(!session.remove_account(0), "the only account cannot be removed");
        session.add_account("B", AccountConfig::default());
        session.add_account("C", AccountConfig::default());
        assert_eq!(session.active_account(), 2);

        // 删掉当前账户前面的一个：当前账户还是 C
        assert!(session.remove_account(0));
        assert_eq!(session.account_name(), "C");
        // 删掉当前账户自己：落到剩下的那个上
        assert!(session.remove_account(session.active_account()));
        assert_eq!(session.account_count(), 1);
        assert_eq!(session.account_name(), "B");
        assert!(!session.remove_account(5));

        assert!(session.rename_account(0, "主账户"));
        assert_eq!(session.account_name(), "主账户");
        assert!(!session.rename_account(3, "x"));
    }

    #[test]
    fn long_jumps_with_no_open_orders_give_the_same_bars_as_walking_every_tick() {
        // 足够长，超过"直接用索引搭 K 线"的门槛
        let count = FAST_FORWARD_THRESHOLD * 3;
        let mut fast = session(count, 100);
        let mut slow = session(count, 100);
        let target = count - 777;
        // fast：空仓，一步跳过去（走索引）
        fast.seek(target);
        // slow：挂着一张永远不会成交的单，逼它逐个 tick 走
        slow.place(OrderRequest {
            kind: OrderKind::Limit { price: 1.0 },
            ..OrderRequest::market(Side::Buy, 0.01)
        })
        .unwrap();
        slow.seek(target);
        for timeframe in Timeframe::ALL {
            assert_eq!(
                fast.bars(timeframe),
                slow.bars(timeframe),
                "{}",
                timeframe.label()
            );
        }
        assert_eq!(fast.revealed(), target);
        assert_eq!(fast.account().quote(), slow.account().quote());
        // 跳完之后照常可以下单、继续往后放
        fast.place(OrderRequest::market(Side::Buy, 0.1)).unwrap();
        fast.step();
        assert_eq!(fast.account().positions().len(), 1);
    }

    #[test]
    fn saved_account_state_can_be_put_back() {
        let mut original = session(900, 300);
        let first = original.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        original.seek(350);
        original.close(first, None).unwrap();
        original.set_trade_note(first, "按计划止盈").unwrap();
        original.place(OrderRequest::market(Side::Sell, 0.5)).unwrap();
        let saved = original.account().state();

        // 新开一个会话，回放到同一个位置，再把账户放回去
        let mut reopened = session(900, 350);
        assert!(reopened.restore_account(0, saved.clone()));
        assert!(!reopened.restore_account(9, saved.clone()));
        assert_eq!(reopened.account().state(), saved);
        assert_eq!(reopened.account().history()[0].note, "按计划止盈");
        approx(reopened.account().equity(), original.account().equity());
        // 恢复出来的持仓继续跟着行情走
        reopened.seek(400);
        original.seek(400);
        approx(reopened.account().equity(), original.account().equity());
        assert_eq!(reopened.set_trade_note(42, "x"), Err(Reject::NotFound(42)));
    }

    #[test]
    fn instrument_changes_reach_every_account() {
        let mut session = session(600, 300);
        session.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        session.add_account("第二个", AccountConfig::default());
        session.place(OrderRequest::market(Side::Buy, 1.0)).unwrap();
        session.seek(310);
        let before = session.account().floating_profit();
        let mut instrument = session.instrument().clone();
        instrument.contract_size = 10.0;
        session.set_instrument(instrument);
        assert_eq!(session.instrument().contract_size, 10.0);
        approx(session.account().floating_profit(), before / 10.0);
        session.switch_account(0);
        approx(session.account().floating_profit(), before / 10.0);
    }

    #[test]
    fn pending_orders_can_be_repriced_through_the_session() {
        let mut session = session(600, 300);
        let bid = session.account().quote().unwrap().bid;
        let id = session
            .place(OrderRequest {
                kind: OrderKind::Limit { price: bid - 5.0 },
                ..OrderRequest::market(Side::Buy, 0.1)
            })
            .unwrap();
        session.modify_order_price(id, bid - 2.0).unwrap();
        approx(session.account().pending()[0].price(), bid - 2.0);
        assert!(session.modify_order_price(id, bid + 50.0).is_err());
    }

    #[test]
    fn a_session_can_start_with_several_accounts() {
        let session = Session::with_accounts(
            Instrument::xauusd(),
            "测试数据",
            rising_ticks(600),
            vec![
                ("甲".to_string(), AccountConfig::default()),
                (
                    "乙".to_string(),
                    AccountConfig {
                        initial_balance: 777.0,
                        ..AccountConfig::default()
                    },
                ),
            ],
            1,
            300,
        );
        assert_eq!(session.account_name(), "乙");
        approx(session.account().balance(), 777.0);
        assert!(session.account().quote().is_some());
        let configs = session.account_configs();
        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].0, "甲");
    }
}
