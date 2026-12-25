<img src="assets/logo.png" width="96" alt="Pricelapse 的标志">

# Pricelapse

**简体中文** | [English](README.en.md)

K 线回放和模拟下单的桌面程序，用 Rust 和 [GPUI](https://github.com/zed-industries/gpui) 编写。

把历史行情按 tick 重新"放"一遍，像实盘一样看着 K 线一根根长出来，同时用模拟账户下单练习。
所有周期的 K 线都由 tick 在本地合成，所以任何周期都能回放。
界面上能做的每一个操作，都能通过本地接口用一条命令完成，方便 AI 和脚本直接操作。

> 现在是早期版本（0.1）。能用，但功能还不全，见下面的"还没做的"。界面有中文和英文两种。

## 已经有的功能

- **回放**：播放、暂停、单步前进、单步后退；速度从 1 倍到 14400 倍可调；粒度可选逐 tick 或逐分钟；休市时段自动跳过。
- **跳到任意时间**：在工具栏输入年月日和时刻跳过去；或者拖进度条、拖图上的回放位置线回到之前的时间，再点播放就从那里重新放。
- **往回跳的规则**：已平仓的记录和余额不变，未平仓的持仓和挂单被取消。拖动之后先是预览——那个时刻之后的 K 线变成虚线，点"确定"才真正回去。
- **图表**：M1 到 D1 七个周期；滚轮缩放、拖动平移、十字线；最多四个窗格并排，共用同一个回放时钟。
- **指标**：主图 MA、EMA、布林带；副图 RSI、MACD、Stoch、ADX、ATR。在图表上点右键添加，每个窗格最多 5 个；参数可调，同一种可以加多条（比如 MA20 和 MA60）。指标只用回放位置之前的数据，不会偷看未来。
- **画线**：水平线、趋势线、矩形、斐波那契回撤、盈亏比。右键图表选工具，在图上按住拖动来画；在线上点右键删除；水平线可以直接拖。画线按"时间 + 价格"定位，换周期、换窗格都在同一个位置。
- **模拟下单**：市价单、限价挂单、突破挂单；止损和止盈到价自动平仓；下单后可以在图上拖线改止损止盈，挂单的价格线也可以直接拖；逐笔平仓或批量平仓；保证金和强平。
- **交易标记**：图上标出每笔交易开仓和平仓的位置并连线，赚的和亏的颜色不同，可以关掉。
- **多个模拟账户**：可以新建、切换、删除。各账户看同一条行情，资金、持仓和设置各算各的；不是当前的账户也照常算盈亏、触发止损止盈。重置账户时可以填金额（默认 10000），持仓、挂单和战绩一起清空。
- **账户设置**：点差可用数据自带的或固定为若干点；T+0 / T+1；是否允许做空；杠杆（可设为无限）；手续费；强平线。下单时按可用保证金和杠杆校验手数，界面上直接显示最多能开多少手。
- **品种规格**：按品种代码给默认规格（黄金、白银、外汇、加密货币、A 股），可以在界面上改：小数位、合约大小、手数范围和步长、交易日时区。T+1 的"当天"按品种所在时区算。
- **复盘**：交易报告（胜率、净盈亏和收益率、盈利因子、盈亏比、最大回撤、连赚连亏、多空分别的胜率、各种平仓方式的笔数）；资金曲线；给每笔交易写备注；把成交记录和报告导出成 CSV。
- **盲测**：打开后界面上不显示日期，只显示"第几天 + 几点几分"；"随机起点"随机挑一段行情重新开始。
- **自动存盘**：账户（连同持仓、挂单、成交记录和备注）、回放位置、画线、指标、窗格和界面设置都会自动保存，下次打开接着用。每份数据各记各的，切走再切回来会恢复。
- **大文件**：导入的 tick 文件不整份读进内存，用到哪里读哪里；跳转靠一份 1 分钟索引，不用从头重放；导入 CSV 时边读边写。
- **显示时区**：UTC、伦敦、纽约（自动处理夏令时）、北京、东京，或任意整点偏移。
- **界面**：中文 / 英文；深色 / 浅色主题；网格开关；红涨绿跌或绿涨红跌。
- **本地接口**：界面上能做的操作都能用命令完成。

## 还没做的

- 远端数据服务器（下载数据、上传数据、上传审核）。
- 导入 TradingView 的指标代码（Pine）。
- macOS 和 Linux 上的实际测试（目前只在 Windows 上跑过）。

## 编译和运行

需要 Rust。仓库里的 `rust-toolchain.toml` 固定了 1.100.0，`rustup` 会自动安装。

```sh
cargo run --release -p pricelapse-app
```

```sh
cargo test --release
```

第一次打开用的是程序自带的**演示数据**：随机生成的类黄金行情，不是真实行情，只用来熟悉操作。

## 界面语言

默认是中文。点工具栏最右边的 **English** 按钮切成英文，再点一次切回来；也可以用命令：

```sh
pricelapse ctl language value=en
```

选过的语言会记住。本地接口返回的提示和命令行里的提示也跟着变。

## 显示时区

默认是 UTC。点右下角的时区按钮选，或者用命令（命令还支持 `+5:30` 这种半点的偏移）：

```sh
pricelapse ctl timezone value=UTC+8
pricelapse ctl timezone value=new_york
```

- 图表时间轴、交易报告、导出的 CSV 都按选中的时区写；工具栏里填的跳转时间也按它理解。
- 本地接口的文字时间同样按这个时区收发，末尾加 `Z` 表示 UTC；`_ms` 结尾的毫秒时间戳不受影响。
- 只改时间的写法，不改 K 线：H4 和日线仍按 UTC 切分，日线标的是 UTC 日期。
- 导入 CSV 时文件里的时间仍按 UTC 理解。T+1 的"当天"看品种规格里的"交易日时区"，和这里无关。

## 快捷键

| 按键 | 作用 |
| --- | --- |
| 空格 | 播放 / 暂停 |
| 右方向键 | 前进一步 |
| 左方向键 | 后退一步 |
| 上方向键 | 加快回放 |
| 下方向键 | 放慢回放 |
| 回车 | 拖过进度线后，确定回到那个时间；在弹窗的输入框里等于点"确定" |
| Esc | 放下画线工具，取消刚才的拖动，或者关掉弹窗 |

焦点在输入框里时快捷键不生效，点一下图表就恢复。

## 鼠标操作

| 操作 | 作用 |
| --- | --- |
| 滚轮 | 缩放 |
| 按住左键拖动 | 平移 |
| 双击图表 | 回到最新的 K 线 |
| 按住工具栏下面的进度条拖动 | 往回拖：预览回到那个时间，点"确定"后生效；往后拖：直接跳过去 |
| 按住图上蓝色的回放位置线往左拖 | 预览回到那根 K 线；线右边的 K 线变成虚线，点"确定"后从那里重新回放 |
| 在图表空白处点右键 | 添加指标、选画线工具、显示或隐藏交易标记 |
| 把鼠标移到指标上点右键 | 改这个指标的参数，或者删除它（指标线、左上角的指标名字、整块副图都算） |
| 右键菜单里点"水平线" | 在右键的那个价格上画一条水平线 |
| 右键菜单里点趋势线、矩形、斐波那契回撤、盈亏比 | 选中这个工具，然后在图上按住拖动来画，松手完成；点右键或按 Esc 取消 |
| 把鼠标移到画线上点右键 | 删除这条画线，或者清除全部画线 |
| 按住水平线上下拖 | 挪动这条水平线 |
| 按住持仓的开仓线往上或往下拖 | 拉出止盈或止损（往盈利方向是止盈，往亏损方向是止损） |
| 按住止损线或止盈线拖动 | 调整止损或止盈 |
| 按住挂单的价格线拖动 | 改挂单价 |

拖线时图上会显示松手后的价格；拖止损止盈时还会显示到价时的预计盈亏。

盈亏比工具：按下的地方是入场价，松手的地方是止损价，目标价按 2 倍止损距离画出来；倍数可以用命令改（`draw_set id=… ratio=3`）。

改指标参数时，在菜单的输入框里直接打数字，图上立刻跟着变。各指标的参数：

| 指标 | 参数（括号里是默认值） |
| --- | --- |
| MA、EMA | 周期（20、50） |
| BOLL | 周期（20）、倍数（2） |
| RSI、ADX、ATR | 周期（14） |
| MACD | 快线（12）、慢线（26）、信号线（9） |
| Stoch | K 周期（5）、平滑（3）、D 周期（3） |

## 导入自己的数据

点左下角的"导入 tick CSV…"，或者用命令：

```sh
pricelapse ctl import path=XAUUSD.csv symbol=XAUUSD
```

按表头自动识别这几种格式（时间一律按 UTC 理解）：

| 来源 | 表头 |
| --- | --- |
| MT5 导出的 tick | `<DATE> <TIME> <BID> <ASK> ...`（制表符分隔） |
| Exness 的 tick 存档 | `"Exness","Symbol","Timestamp","Bid","Ask"` |
| Dukascopy 导出 | `Gmt time,Ask,Bid,AskVolume,BidVolume` |
| 通用 | 一列 `time`（或 `time_ms`）、一列 `bid`、一列 `ask` |

导入是边读边写的，不会把整个 CSV 装进内存。时间要是从早到晚排好的；没排好的文件在 1 GB 以内会先排序再导入，更大的要自己先排好。

导入后程序按品种代码给一份默认规格（比如 `EURUSD` 是 5 位小数、一手 10 万），价格的小数位以数据里实际出现的为准。不对的话点左下角的"品种规格…"改。

**关于行情数据的版权**：本仓库不附带任何真实行情。各家数据源对转发有不同的限制，
把别人的数据放到公网供他人下载之前，请先看清对方的使用条款。

## 数据目录

默认是运行目录下的 `data/`，可以用环境变量 `PRICELAPSE_DATA_DIR` 改位置。

| 文件 | 内容 |
| --- | --- |
| `品种代码.plt` | 导入的 tick |
| `品种代码.plt.idx` | 这份 tick 的 1 分钟索引，丢了会自动重建 |
| `state.json` | 自动存盘：账户、回放位置、画线、品种规格、界面设置 |
| `reports/` | 导出的报告 |

有变化时每隔几秒自动存一次盘，退出时也会存。`state.json` 读不懂时不会被覆盖，会改名成 `state.json.bad` 留着。

## 本地接口

程序启动后在 `127.0.0.1:7421` 上监听，只接受本机连接。协议是一行一个 JSON：发一行请求，收一行应答。

最简单的用法是命令行：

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
pricelapse ctl language value=zh
pricelapse ctl timezone value=UTC+8
pricelapse ctl account_add name=小资金 balance=500
pricelapse ctl account_switch index=1
pricelapse ctl leverage value=unlimited
pricelapse ctl instrument contract_size=100 utc_offset=8
pricelapse ctl reset balance=20000
pricelapse ctl report
pricelapse ctl note id=1 text=追高了
pricelapse ctl equity
pricelapse ctl export_report path=report.csv
pricelapse ctl layout panes=4
pricelapse ctl timeframe pane=2 value=H1
pricelapse ctl save
pricelapse ctl quit
```

也可以直接写 JSON：

```sh
pricelapse ctl '{"cmd":"bars","timeframe":"M5","count":50}'
```

`pricelapse ctl help` 列出全部命令。应答里 `ok` 为 `false` 时，`error` 是失败原因，命令的退出码也不为 0。

盲测只影响界面上怎么显示时间，接口返回的时间不变。

端口可以用 `--port` 或环境变量 `PRICELAPSE_PORT` 改，`--no-api` 关掉接口。

## 成交规则

- 买入按卖价（ask）成交，卖出按买价（bid）成交，平仓方向相反。
- 多单的止损止盈看 bid，空单的看 ask。
- 止损按触发那一刻的市场价成交，跳空时会比止损价更差；止盈按止盈价成交。
- 挂单在价格到达时按当时的市场价成交。
- T+1：当天开的仓要到下一个交易日才能平，止损止盈当天也不触发。"当天"按品种规格里的交易日时区算。
- 开仓要占保证金：手数 × 合约大小 × 价格 ÷ 杠杆。可用保证金不够时下单被拒绝，并提示最多能开多少手。
- 杠杆设为无限时开仓不占保证金，只受品种最大手数限制；这时净值亏光就强平。
- 回放往回跳时，未平仓的持仓和挂单直接取消，不算盈亏；已平仓的记录不变。
- 净值除以已用保证金低于强平线（默认 50%）时，从亏得最多的一笔开始强平。

## 工程结构

| 目录 | 内容 |
| --- | --- |
| `crates/pricelapse-core` | tick、K 线、周期、品种规格、1 分钟索引、指标、界面语言 |
| `crates/pricelapse-data` | tick 文件格式（内存映射）、CSV 导入、演示数据、时区换算 |
| `crates/pricelapse-engine` | 回放时钟、模拟账户、会话 |
| `crates/pricelapse-app` | 桌面程序、存盘和本地接口 |

前三个库不依赖界面，都有单元测试。

## 许可证

Apache-2.0，见 [LICENSE](LICENSE)。
