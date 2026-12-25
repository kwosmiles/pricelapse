<img src="assets/logo.png" width="96" alt="Pricelapse logo">

# Pricelapse

[简体中文](README.md) | **English**

A desktop app for candlestick replay and paper trading, written in Rust and [GPUI](https://github.com/zed-industries/gpui).

It plays historical prices back tick by tick, so you watch the bars grow as they would live, and lets you practice trading on simulated accounts.
Bars of every timeframe are built locally from ticks, so any timeframe can be replayed.
Everything you can do in the UI can also be done with one command through a local API, which makes it easy for AI agents and scripts to drive.

> This is an early version (0.1). It works, but it is not complete; see "Not done yet" below. The UI is available in Chinese and English.

## Features

- **Replay**: play, pause, step forward, step back; speed from 1× to 14400×; step by tick or by minute; closed-market hours are skipped automatically.
- **Jump to any time**: type a date and time in the toolbar, or drag the progress bar or the replay line on the chart back to an earlier time and press play to replay from there.
- **What happens when you jump back**: closed trades and the balance stay as they are; open positions and pending orders are cancelled. Dragging only previews the jump: the bars after that moment turn dashed, and nothing changes until you press OK.
- **Charts**: seven timeframes from M1 to D1; wheel zoom, drag to pan, crosshair; up to four panes side by side on the same replay clock.
- **Indicators**: MA, EMA and Bollinger Bands on the price chart; RSI, MACD, Stoch, ADX and ATR below it. Right-click the chart to add one, up to 5 per pane. Parameters are editable, and the same kind can be added more than once (MA20 and MA60, for example). Indicators only use data up to the replay position, so they never look ahead.
- **Drawings**: horizontal line, trend line, rectangle, Fibonacci retracement, risk/reward. Right-click the chart to pick a tool, then drag on the chart to draw; right-click a drawing to delete it; horizontal lines can be dragged. Drawings are anchored to time and price, so they stay in place across timeframes and panes.
- **Paper trading**: market, limit and stop orders; stop loss and take profit close positions automatically; after placing an order you can drag its stop loss and take profit on the chart, and drag the price line of a pending order; close positions one by one or in bulk; margin and stop-out.
- **Trade markers**: entries and exits are marked and connected on the chart, with different colors for winners and losers. They can be turned off.
- **Multiple simulated accounts**: create, switch and delete accounts. All accounts watch the same prices, but each has its own funds, positions and settings; accounts that are not current still track profit and trigger stop loss and take profit. When resetting an account you can enter the amount (10000 by default); positions, pending orders and history are cleared.
- **Account settings**: spread from the data or fixed in points; T+0 / T+1; whether short selling is allowed; leverage (can be unlimited); commission; stop-out level. Order size is checked against free margin and leverage, and the largest size you can open is shown.
- **Instrument specifications**: sensible defaults by symbol (gold, silver, forex, crypto, China A-shares), editable in the UI: decimals, contract size, lot range and step, day offset from UTC. The "day" in T+1 follows that offset.
- **Review**: a trading report (win rate, net profit and return, profit factor, payoff ratio, max drawdown, winning and losing streaks, win rate for longs and shorts, how trades were closed); an equity curve; notes on each trade; CSV export of trades and the report.
- **Blind mode**: hides dates and shows only a day number and the time of day. "Random" starts from a random point in the data.
- **Autosave**: accounts (with positions, pending orders, trades and notes), replay position, drawings, indicators, panes and UI settings are saved automatically and restored next time. Each dataset keeps its own session, which comes back when you switch to it again.
- **Large files**: imported tick files are not loaded into memory as a whole; only the parts in use are read. Jumps use a one-minute index instead of replaying from the start, and CSV import is streamed.
- **Display time zone**: UTC, London, New York (daylight saving time handled automatically), Beijing, Tokyo, or any whole-hour offset.
- **Interface**: Chinese or English; dark or light theme; optional grid; green-up or red-up candles.
- **Local API**: everything the UI can do is available as a command.

## Not done yet

- Remote data server (downloading data, uploading data, reviewing uploads).
- Importing TradingView indicator code (Pine).
- Real testing on macOS and Linux (it has only been run on Windows so far).

## Build and run

You need Rust. `rust-toolchain.toml` pins version 1.100.0, and `rustup` installs it automatically.

```sh
cargo run --release -p pricelapse-app
```

```sh
cargo test --release
```

The first run opens built-in **demo data**: randomly generated prices that resemble gold. They are not real prices and are only there to learn the app with.

## Language

The UI starts in Chinese. Press the **English** button at the right end of the toolbar to switch, or use the command:

```sh
pricelapse ctl language value=en
```

The choice is remembered. Messages returned by the local API and the command line follow it too.

## Display time zone

UTC by default. Pick one with the time zone button in the bottom-right corner, or use the command (which also accepts offsets such as `+5:30`):

```sh
pricelapse ctl timezone value=UTC+8
pricelapse ctl timezone value=new_york
```

- The chart's time axis, the trading report and exported CSV files use the selected zone, and so does the jump time you type in the toolbar.
- Text times sent to and returned by the local API use it too; add `Z` at the end for UTC. Millisecond timestamps ending in `_ms` are not affected.
- Only the way times are written changes, not the bars: H4 and daily bars are still split by UTC, and daily bars are labelled with the UTC date.
- Times in imported CSV files are still read as UTC. The "day" in T+1 follows "Day offset" in the instrument specification, not this setting.

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| Space | Play / pause |
| Right arrow | One step forward |
| Left arrow | One step back |
| Up arrow | Faster |
| Down arrow | Slower |
| Enter | After dragging the progress line, confirm the jump; in a dialog's input box, same as OK |
| Esc | Put down the drawing tool, cancel the drag, or close the dialog |

Shortcuts are off while an input box has focus. Click the chart to get them back.

## Mouse

| Action | Effect |
| --- | --- |
| Wheel | Zoom |
| Drag with the left button | Pan |
| Double-click the chart | Go to the latest bar |
| Drag the progress bar below the toolbar | Backward: previews that time, takes effect after OK. Forward: jumps straight away |
| Drag the blue replay line on the chart to the left | Previews going back to that bar; the bars to its right turn dashed, and OK replays from there |
| Right-click an empty part of the chart | Add an indicator, pick a drawing tool, show or hide trade markers |
| Right-click an indicator | Edit its parameters or delete it (its line, its name in the top-left corner, or its whole sub-chart) |
| "Horizontal line" in the right-click menu | Draws a horizontal line at the price you right-clicked |
| Trend line, Rectangle, Fib retracement or Risk/reward in the right-click menu | Picks the tool; drag on the chart to draw and release to finish; right-click or Esc cancels |
| Right-click a drawing | Delete it, or clear all drawings |
| Drag a horizontal line up or down | Move it |
| Drag a position's entry line up or down | Pull out a take profit or stop loss (towards profit is take profit, towards loss is stop loss) |
| Drag a stop loss or take profit line | Adjust it |
| Drag a pending order's price line | Change the order price |

While you drag, the chart shows the price you would get on release; for stop loss and take profit it also shows the estimated profit or loss.

For the risk/reward tool, press at the entry price and release at the stop price. The target is drawn at 2 times the stop distance; change the multiple with a command (`draw_set id=… ratio=3`).

To change indicator parameters, type numbers in the menu's input boxes; the chart updates immediately.

| Indicator | Parameters (defaults in parentheses) |
| --- | --- |
| MA, EMA | Period (20, 50) |
| BOLL | Period (20), width (2) |
| RSI, ADX, ATR | Period (14) |
| MACD | Fast (12), slow (26), signal (9) |
| Stoch | %K period (5), slowing (3), %D period (3) |

## Importing your own data

Press "Import tick CSV…" in the bottom-left corner, or use the command:

```sh
pricelapse ctl import path=XAUUSD.csv symbol=XAUUSD
```

These formats are recognized by their header (times are always read as UTC):

| Source | Header |
| --- | --- |
| Ticks exported from MT5 | `<DATE> <TIME> <BID> <ASK> ...` (tab-separated) |
| Exness tick archive | `"Exness","Symbol","Timestamp","Bid","Ask"` |
| Dukascopy export | `Gmt time,Ask,Bid,AskVolume,BidVolume` |
| Generic | a `time` (or `time_ms`) column, a `bid` column and an `ask` column |

Import is streamed, so the CSV is never loaded into memory as a whole. Rows should be in time order; files up to 1 GB that are not are sorted first, and larger ones have to be sorted beforehand.

After import the app picks a default specification from the symbol (`EURUSD`, for example, gets 5 decimals and 100,000 units per lot), with price decimals taken from the data. If it is wrong, change it with "Instrument…" in the bottom-left corner.

**About data licensing**: this repository contains no real market data. Data sources place different limits on redistribution;
read their terms before putting someone else's data on a public server.

## Data directory

`data/` under the working directory by default; set the `PRICELAPSE_DATA_DIR` environment variable to move it.

| File | Contents |
| --- | --- |
| `SYMBOL.plt` | Imported ticks |
| `SYMBOL.plt.idx` | One-minute index of those ticks, rebuilt automatically if missing |
| `state.json` | Autosave: accounts, replay position, drawings, instrument specifications, UI settings |
| `reports/` | Exported reports |

Changes are saved every few seconds and again on exit. If `state.json` cannot be read it is not overwritten; it is renamed to `state.json.bad` and kept.

## Local API

While running, the app listens on `127.0.0.1:7421` and only accepts connections from the same machine. The protocol is one JSON object per line: send a line, get a line back.

The simplest way to use it is the command line:

```sh
pricelapse ctl state
pricelapse ctl buy lots=0.1 sl=2300 tp=2400
pricelapse ctl close id=1
pricelapse ctl close_all filter=profit
pricelapse ctl modify id=1 sl=2295 tp=2320
pricelapse ctl buy_limit price=2290 lots=0.1
pricelapse ctl modify_order id=2 price=2288
pricelapse ctl indicator_add pane=1 name=ma period=60
pricelapse ctl indicator_set pane=1 index=1 period=120
pricelapse ctl indicator_remove pane=1 index=2
pricelapse ctl draw kind=hline price=2300
pricelapse ctl draw kind=rr time1="2024-01-10 09:30" price1=2300 time2="2024-01-10 12:00" price2=2295 ratio=2
pricelapse ctl drawings
pricelapse ctl draw_remove id=1
pricelapse ctl speed value=600
pricelapse ctl seek time="2024-01-10 09:30"
pricelapse ctl random_start
pricelapse ctl blind value=true
pricelapse ctl language value=en
pricelapse ctl timezone value=UTC+8
pricelapse ctl account_add name=small balance=500
pricelapse ctl account_switch index=1
pricelapse ctl leverage value=unlimited
pricelapse ctl instrument contract_size=100 utc_offset=8
pricelapse ctl reset balance=20000
pricelapse ctl report
pricelapse ctl note id=1 text="chased the move"
pricelapse ctl equity
pricelapse ctl export_report path=report.csv
pricelapse ctl layout panes=4
pricelapse ctl timeframe pane=2 value=H1
pricelapse ctl save
pricelapse ctl quit
```

You can also send JSON directly:

```sh
pricelapse ctl '{"cmd":"bars","timeframe":"M5","count":50}'
```

`pricelapse ctl help` lists every command. When `ok` is `false` in the response, `error` holds the reason and the command exits with a non-zero code.

Blind mode only changes how times are shown on screen; times returned by the API are unchanged.

Use `--port` or the `PRICELAPSE_PORT` environment variable to change the port, and `--no-api` to turn the API off.

## Execution rules

- Buys fill at the ask and sells at the bid; closing is the other way round.
- Stop loss and take profit follow the bid for longs and the ask for shorts.
- A stop loss fills at the market price when it triggers, so a gap can make it worse than the stop price; a take profit fills at its own price.
- A pending order fills at the market price at the moment its price is reached.
- T+1: a position opened today can only be closed on the next trading day, and its stop loss and take profit do not trigger today either. "Today" follows the day offset in the instrument specification.
- Opening a position uses margin: lots × contract size × price ÷ leverage. If free margin is not enough the order is rejected, and the message says how many lots you can open.
- With unlimited leverage positions use no margin and size is limited only by the instrument's maximum lot; stop-out happens when equity runs out.
- When the replay jumps back, open positions and pending orders are cancelled without profit or loss; closed trades stay.
- When equity divided by used margin falls below the stop-out level (50% by default), positions are closed starting with the largest loss.

## Project layout

| Directory | Contents |
| --- | --- |
| `crates/pricelapse-core` | Ticks, bars, timeframes, instrument specifications, one-minute index, indicators, UI language |
| `crates/pricelapse-data` | Tick file format (memory-mapped), CSV import, demo data, time zones |
| `crates/pricelapse-engine` | Replay clock, simulated accounts, sessions |
| `crates/pricelapse-app` | Desktop app, autosave and local API |

The first three crates do not depend on the UI and all have unit tests.

## License

Apache-2.0, see [LICENSE](LICENSE).
