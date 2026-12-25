//! 交易报告：从已平仓的记录里算出胜率、盈亏比、回撤等统计。

use crate::account::{CloseReason, ClosedTrade, Side};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TradeReport {
    /// 已平仓的笔数。
    pub trades: usize,
    pub wins: usize,
    pub losses: usize,
    /// 不赚不亏的笔数。
    pub breakeven: usize,
    /// 胜率 = 盈利笔数 ÷ 总笔数。没有交易时是 `None`。
    pub win_rate: Option<f64>,
    /// 净盈亏（已扣手续费）。
    pub net_profit: f64,
    /// 所有盈利单加起来赚了多少。
    pub gross_profit: f64,
    /// 所有亏损单加起来亏了多少（正数）。
    pub gross_loss: f64,
    /// 盈利因子 = 总盈利 ÷ 总亏损。一笔都没亏时是 `None`。
    pub profit_factor: Option<f64>,
    pub average_win: Option<f64>,
    /// 平均每笔亏损（正数）。
    pub average_loss: Option<f64>,
    /// 盈亏比 = 平均盈利 ÷ 平均亏损。
    pub payoff_ratio: Option<f64>,
    /// 平均每笔的净盈亏。
    pub expectancy: Option<f64>,
    pub largest_win: Option<f64>,
    /// 最大的一笔亏损（正数）。
    pub largest_loss: Option<f64>,
    pub max_consecutive_wins: usize,
    pub max_consecutive_losses: usize,
    /// 最大回撤：余额从最高点回落的最大金额（只看平仓后的余额）。
    pub max_drawdown: f64,
    /// 最大回撤占当时最高余额的百分比。
    pub max_drawdown_percent: f64,
    /// 收益率 = 净盈亏 ÷ 初始资金，百分比。
    pub return_percent: f64,
    pub long_trades: usize,
    pub long_wins: usize,
    pub short_trades: usize,
    pub short_wins: usize,
    /// 手续费合计。
    pub commission: f64,
    /// 平均持仓时长，毫秒。
    pub average_holding_ms: Option<i64>,
    /// 各种平仓方式的笔数。
    pub closed_by_stop_loss: usize,
    pub closed_by_take_profit: usize,
    pub closed_manually: usize,
    pub closed_by_stop_out: usize,
}

impl TradeReport {
    /// `history` 按平仓的先后顺序排列；`initial_balance` 是账户的初始资金。
    pub fn from_history(history: &[ClosedTrade], initial_balance: f64) -> Self {
        let mut report = TradeReport {
            trades: history.len(),
            ..TradeReport::default()
        };
        let mut balance = initial_balance;
        let mut peak = initial_balance;
        let mut winning_streak = 0;
        let mut losing_streak = 0;
        let mut holding_total: i64 = 0;

        for trade in history {
            let profit = trade.profit;
            report.net_profit += profit;
            report.commission += trade.commission;
            holding_total += (trade.close_time_ms - trade.open_time_ms).max(0);

            let won = profit > 0.0;
            if won {
                report.wins += 1;
                report.gross_profit += profit;
                report.largest_win = Some(report.largest_win.map_or(profit, |best| best.max(profit)));
                winning_streak += 1;
                losing_streak = 0;
            } else if profit < 0.0 {
                report.losses += 1;
                report.gross_loss += -profit;
                report.largest_loss =
                    Some(report.largest_loss.map_or(-profit, |worst| worst.max(-profit)));
                losing_streak += 1;
                winning_streak = 0;
            } else {
                report.breakeven += 1;
                winning_streak = 0;
                losing_streak = 0;
            }
            report.max_consecutive_wins = report.max_consecutive_wins.max(winning_streak);
            report.max_consecutive_losses = report.max_consecutive_losses.max(losing_streak);

            match trade.side {
                Side::Buy => {
                    report.long_trades += 1;
                    report.long_wins += won as usize;
                }
                Side::Sell => {
                    report.short_trades += 1;
                    report.short_wins += won as usize;
                }
            }
            match trade.reason {
                CloseReason::StopLoss => report.closed_by_stop_loss += 1,
                CloseReason::TakeProfit => report.closed_by_take_profit += 1,
                CloseReason::Manual => report.closed_manually += 1,
                CloseReason::StopOut => report.closed_by_stop_out += 1,
            }

            balance += profit;
            peak = peak.max(balance);
            let drawdown = peak - balance;
            if drawdown > report.max_drawdown {
                report.max_drawdown = drawdown;
                report.max_drawdown_percent = if peak > 0.0 {
                    drawdown / peak * 100.0
                } else {
                    0.0
                };
            }
        }

        if report.trades > 0 {
            let count = report.trades as f64;
            report.win_rate = Some(report.wins as f64 / count);
            report.expectancy = Some(report.net_profit / count);
            report.average_holding_ms = Some(holding_total / report.trades as i64);
        }
        if report.wins > 0 {
            report.average_win = Some(report.gross_profit / report.wins as f64);
        }
        if report.losses > 0 {
            report.average_loss = Some(report.gross_loss / report.losses as f64);
            report.profit_factor = Some(report.gross_profit / report.gross_loss);
        }
        if let (Some(win), Some(loss)) = (report.average_win, report.average_loss) {
            report.payoff_ratio = Some(win / loss);
        }
        if initial_balance > 0.0 {
            report.return_percent = report.net_profit / initial_balance * 100.0;
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trade(side: Side, profit: f64, reason: CloseReason, held_ms: i64) -> ClosedTrade {
        ClosedTrade {
            id: 1,
            side,
            lots: 1.0,
            open_time_ms: 1_000,
            open_price: 2000.0,
            close_time_ms: 1_000 + held_ms,
            close_price: 2000.0 + profit / 100.0,
            profit,
            commission: 2.0,
            reason,
            note: String::new(),
        }
    }

    fn approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn an_empty_history_has_no_ratios() {
        let report = TradeReport::from_history(&[], 10_000.0);
        assert_eq!(report.trades, 0);
        assert_eq!(report.win_rate, None);
        assert_eq!(report.profit_factor, None);
        assert_eq!(report.average_win, None);
        assert_eq!(report.average_holding_ms, None);
        approx(report.net_profit, 0.0);
        approx(report.max_drawdown, 0.0);
        approx(report.return_percent, 0.0);
    }

    #[test]
    fn counts_and_ratios_match_a_hand_worked_example() {
        // 盈亏依次是 +100、-50、-30、+200、0、-120
        let history = [
            trade(Side::Buy, 100.0, CloseReason::TakeProfit, 60_000),
            trade(Side::Sell, -50.0, CloseReason::StopLoss, 120_000),
            trade(Side::Buy, -30.0, CloseReason::Manual, 30_000),
            trade(Side::Sell, 200.0, CloseReason::TakeProfit, 90_000),
            trade(Side::Buy, 0.0, CloseReason::Manual, 60_000),
            trade(Side::Buy, -120.0, CloseReason::StopOut, 60_000),
        ];
        let report = TradeReport::from_history(&history, 10_000.0);
        assert_eq!(report.trades, 6);
        assert_eq!((report.wins, report.losses, report.breakeven), (2, 3, 1));
        approx(report.win_rate.unwrap(), 2.0 / 6.0);
        approx(report.net_profit, 100.0);
        approx(report.gross_profit, 300.0);
        approx(report.gross_loss, 200.0);
        approx(report.profit_factor.unwrap(), 1.5);
        approx(report.average_win.unwrap(), 150.0);
        approx(report.average_loss.unwrap(), 200.0 / 3.0);
        approx(report.payoff_ratio.unwrap(), 150.0 / (200.0 / 3.0));
        approx(report.expectancy.unwrap(), 100.0 / 6.0);
        approx(report.largest_win.unwrap(), 200.0);
        approx(report.largest_loss.unwrap(), 120.0);
        approx(report.return_percent, 1.0);
        approx(report.commission, 12.0);
        assert_eq!(report.average_holding_ms, Some(70_000));
        // 多空分开数
        assert_eq!((report.long_trades, report.long_wins), (4, 1));
        assert_eq!((report.short_trades, report.short_wins), (2, 1));
        // 平仓方式
        assert_eq!(report.closed_by_take_profit, 2);
        assert_eq!(report.closed_by_stop_loss, 1);
        assert_eq!(report.closed_manually, 2);
        assert_eq!(report.closed_by_stop_out, 1);
        // 连胜最多 1 笔；连亏最多 2 笔（-50、-30），中间那笔 0 打断了后面的 -120
        assert_eq!(report.max_consecutive_wins, 1);
        assert_eq!(report.max_consecutive_losses, 2);
    }

    #[test]
    fn drawdown_is_the_largest_fall_from_a_peak() {
        // 余额：10000 → 10500 → 10100 → 9900 → 10300 → 10200
        let history = [
            trade(Side::Buy, 500.0, CloseReason::Manual, 1),
            trade(Side::Buy, -400.0, CloseReason::Manual, 1),
            trade(Side::Buy, -200.0, CloseReason::Manual, 1),
            trade(Side::Buy, 400.0, CloseReason::Manual, 1),
            trade(Side::Buy, -100.0, CloseReason::Manual, 1),
        ];
        let report = TradeReport::from_history(&history, 10_000.0);
        // 从 10500 跌到 9900
        approx(report.max_drawdown, 600.0);
        approx(report.max_drawdown_percent, 600.0 / 10_500.0 * 100.0);
    }

    #[test]
    fn all_wins_have_no_profit_factor_or_drawdown() {
        let history = [
            trade(Side::Buy, 10.0, CloseReason::Manual, 1),
            trade(Side::Buy, 20.0, CloseReason::Manual, 1),
        ];
        let report = TradeReport::from_history(&history, 1_000.0);
        approx(report.win_rate.unwrap(), 1.0);
        assert_eq!(report.profit_factor, None);
        assert_eq!(report.average_loss, None);
        assert_eq!(report.payoff_ratio, None);
        approx(report.max_drawdown, 0.0);
        assert_eq!(report.max_consecutive_wins, 2);
    }
}
