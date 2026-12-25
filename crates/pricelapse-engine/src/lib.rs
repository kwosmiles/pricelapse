//! Pricelapse 的回放时钟和模拟撮合。
//!
//! 这个库不依赖界面：界面上的按钮和给 AI 用的本地接口，最终都调用 [`Session`] 上的同一批方法。

pub mod account;
pub mod clock;
pub mod report;
pub mod session;

pub use account::{
    Account, AccountConfig, AccountState, CloseReason, ClosedTrade, Event, OrderKind, OrderRequest,
    PendingOrder, Position, Reject, Settlement, Side, SpreadMode,
};
pub use clock::{ReplayClock, StepUnit};
pub use report::TradeReport;
pub use session::Session;
