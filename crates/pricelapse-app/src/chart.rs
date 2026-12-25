//! 一个图表窗格：K 线、指标、订单线、十字线、右键菜单。
//!
//! 窗格只负责"怎么看"（缩放、平移、鼠标位置）；"看什么"（周期、指标）存在 [`AppState`] 里，
//! 这样本地接口也能改。

use pricelapse_core::i18n::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    App, Bounds, ClickEvent, ContentMask, Context, Entity, FocusHandle, Hsla, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, Render, ScrollEvent,
    SharedString, TextAlign, TextRun, Window, canvas, div, fill, point, prelude::*, px, size,
};
use gpui_component::input::{Input, InputEvent, InputState};
use pricelapse_core::indicators::{self, Series};
use pricelapse_core::{Bar, MS_PER_DAY, Timeframe};
use pricelapse_data::Zone;
use pricelapse_data::time::from_time_ms;
use pricelapse_engine::{OrderKind, Side};
use serde_json::{Value, json};

use crate::drawing::{DrawingKind, FIB_LEVELS, format_ratio};
use crate::palette::Palette;
use crate::state::{AppState, IndicatorKind, MAX_INDICATORS, format_param};
use crate::ui::button;

const AXIS_WIDTH: f64 = 72.0;
const TIME_AXIS_HEIGHT: f64 = 22.0;
/// 跟随最新行情时，最右边留出几根 K 线的空白。
const RIGHT_MARGIN_BARS: f64 = 6.0;
/// 算指标时往可见范围左边至少多取多少根 K 线，让均线类指标在画面左缘就是准的。
/// 指标周期很长时会按周期的四倍再加大。
const LOOKBACK: usize = 300;
/// 一个指标最多有几个参数（MACD 和 Stoch 是三个）。
const MAX_PARAMS: usize = 3;
const MENU_PARAM_HEIGHT: f64 = 38.0;
/// 鼠标离线多少像素以内算"按住了这条线"或"指着这条线"。
const GRAB_DISTANCE: f64 = 6.0;
const MENU_WIDTH: f64 = 236.0;
const MENU_ITEM_HEIGHT: f64 = 26.0;

/// 主图上"价格 ↔ 纵坐标"的换算关系。每次绘制时更新，鼠标事件用它把位置换成价格。
#[derive(Clone, Copy)]
struct PriceScale {
    top: f64,
    height: f64,
    low: f64,
    high: f64,
}

impl PriceScale {
    fn y_of(&self, price: f64) -> f64 {
        self.top + (self.high - price) / (self.high - self.low) * self.height
    }

    fn price_at(&self, y: f64) -> f64 {
        self.high - (y - self.top) / self.height * (self.high - self.low)
    }
}

/// 鼠标按住的是哪条线。
#[derive(Clone, Copy, PartialEq)]
enum LineGrab {
    /// 某笔持仓已有的止损线：拖动就是改止损。
    StopLoss(u64),
    /// 某笔持仓已有的止盈线：拖动就是改止盈。
    TakeProfit(u64),
    /// 某笔持仓的开仓线：往盈利方向拉出止盈，往亏损方向拉出止损。
    Entry(u64),
    /// 某张挂单的价格线：拖动就是改挂单价。
    PendingPrice(u64),
    /// 一条水平线（画线）：拖动就是挪它的价格。
    Drawing(u64),
}

/// 正在用鼠标拖着画的一条线：按下的地方是第一个点，鼠标现在的位置是第二个点。
#[derive(Clone, Copy)]
struct Sketch {
    kind: DrawingKind,
    time1_ms: i64,
    price1: f64,
    time2_ms: i64,
    price2: f64,
    /// 按下鼠标的位置，用来判断是真的拖了还是只点了一下。
    origin: Point<Pixels>,
}

/// 画线占的一块地方，用来判断鼠标是不是指着它。
#[derive(Clone, Copy)]
enum HitPart {
    /// 一条线段：两个端点。
    Segment(f64, f64, f64, f64),
    /// 一块矩形区域：左、上、右、下。
    Area(f64, f64, f64, f64),
}

/// 一条画线，横坐标已经换算成"第几根 K 线"（可以是小数）。
struct Shape {
    /// 画线的编号；0 表示正在拖着画、还没存下来的那条。
    id: u64,
    kind: DrawingKind,
    x1: f64,
    price1: f64,
    x2: f64,
    price2: f64,
    ratio: f64,
}

impl Shape {
    fn target_price(&self) -> f64 {
        self.price1 + (self.price1 - self.price2) * self.ratio
    }
}

/// 图上的一笔交易：开仓的位置，以及（已平仓的话）平仓的位置。
struct TradeMark {
    buy: bool,
    /// 开仓那根 K 线的横坐标（K 线序号加 0.5，即柱子正中）和开仓价。
    open_x: f64,
    open_price: f64,
    /// 平仓的横坐标、价格，以及这笔是不是赚了。
    close: Option<(f64, f64, bool)>,
}

/// 右键菜单里点一下会做的事。
#[derive(Clone)]
enum MenuAction {
    /// 发一条命令。
    Command(Value),
    /// 在右键的那个价格上画一条水平线。
    Hline,
    /// 选中一种画线工具，接下来在图上拖动来画。
    Tool(DrawingKind),
}

#[derive(Clone, Copy)]
struct LineDrag {
    grab: LineGrab,
    /// 鼠标当前所在的价格。
    price: f64,
}

/// 上一次绘制时各个指标画在了哪里，用来判断鼠标指着哪个指标。
#[derive(Default)]
struct HitMap {
    /// 整块画布在窗口里的位置。
    canvas: Option<Bounds<Pixels>>,
    /// 指标占的矩形区域：副图整块，以及主图左上角的指标名字。数字是它在窗格里排第几个（从 0 数）。
    regions: Vec<(usize, Bounds<Pixels>)>,
    /// 主图指标的线经过的点。
    curves: Vec<(usize, Vec<(f32, f32)>)>,
    /// 每条画线占的地方，数字是画线的编号。
    drawings: Vec<(u64, Vec<HitPart>)>,
}

/// 右键菜单。
#[derive(Clone, Copy)]
struct Menu {
    position: Point<Pixels>,
    /// 右键时鼠标指着窗格里的第几个指标（从 0 数）；没指着任何指标时是 `None`。
    target: Option<usize>,
    /// 右键时鼠标指着哪条画线（编号）。
    drawing: Option<u64>,
}

pub struct ChartPane {
    state: Entity<AppState>,
    index: usize,
    bar_width: f64,
    /// 是否跟随最新行情。手动拖动后变成假，双击图表恢复。
    follow: bool,
    /// 不跟随时，画面右边缘对应的 K 线序号。
    right: f64,
    mouse: Option<Point<Pixels>>,
    drag: Option<(Point<Pixels>, f64)>,
    line_drag: Option<LineDrag>,
    /// 正在拖"回放位置"那条竖线时，鼠标的横坐标。松手才真正跳转。
    progress_drag: Option<f64>,
    /// 选了画线工具、还没画：下一次在图上按住拖动就是画这种线。
    tool: Option<DrawingKind>,
    /// 正在拖着画的那条线。
    sketch: Option<Sketch>,
    menu: Option<Menu>,
    /// 右键菜单里改指标参数用的输入框。菜单每次打开时填入那个指标当前的参数。
    param_inputs: Vec<Entity<InputState>>,
    /// 主界面的键盘焦点。菜单关掉后把焦点还回去，快捷键才继续可用。
    root_focus: FocusHandle,
    plot: Rc<Cell<Option<Bounds<Pixels>>>>,
    scale: Rc<Cell<Option<PriceScale>>>,
    hits: Rc<RefCell<HitMap>>,
}

impl ChartPane {
    pub fn new(
        state: Entity<AppState>,
        index: usize,
        root_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let param_inputs: Vec<Entity<InputState>> = (0..MAX_PARAMS)
            .map(|_| cx.new(|cx| InputState::new(window, cx)))
            .collect();
        for input in &param_inputs {
            // 在参数框里每改一下就立刻生效，图上马上能看到变化。
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.apply_params(cx);
                }
            })
            .detach();
        }
        Self {
            state,
            index,
            bar_width: 7.0,
            follow: true,
            right: 0.0,
            mouse: None,
            drag: None,
            line_drag: None,
            progress_drag: None,
            tool: None,
            sketch: None,
            menu: None,
            param_inputs,
            root_focus,
            plot: Rc::new(Cell::new(None)),
            scale: Rc::new(Cell::new(None)),
            hits: Rc::new(RefCell::new(HitMap::default())),
        }
    }

    /// 打开某个指标的菜单前，把它当前的参数填进输入框。
    fn load_params(&mut self, position: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(indicator) = self.state.read(cx).panes[self.index]
            .indicators
            .get(position)
            .cloned()
        else {
            return;
        };
        for (value, input) in indicator.params.iter().zip(&self.param_inputs) {
            let text = format_param(*value);
            input.update(cx, |state, cx| state.set_value(text, window, cx));
        }
    }

    /// 把输入框里的参数应用到菜单指着的那个指标上。
    /// 某个框还空着或不是数字时先不动，等用户输完。
    fn apply_params(&mut self, cx: &mut Context<Self>) {
        let Some(Menu {
            target: Some(position),
            ..
        }) = self.menu
        else {
            return;
        };
        let Some(kind) = self.state.read(cx).panes[self.index]
            .indicators
            .get(position)
            .map(|indicator| indicator.kind)
        else {
            return;
        };
        let mut request =
            json!({"cmd": "indicator_set", "pane": self.index + 1, "index": position + 1});
        for (spec, input) in kind.params().iter().zip(&self.param_inputs) {
            let text = input.read(cx).value();
            let Ok(value) = text.trim().parse::<f64>() else {
                return;
            };
            request[spec.key] = json!(value);
        }
        self.command(request, cx);
    }

    /// "回放位置"那条竖线现在画在哪个横坐标：最后一根 K 线的右边。
    fn progress_line_x(&self, cx: &App) -> Option<f64> {
        let plot = self.plot.get()?;
        let total = self.bar_count(cx);
        let first = self.effective_right(total) - self.plot_width() / self.bar_width;
        Some(f64::from(plot.origin.x) + (total as f64 - first) * self.bar_width)
    }

    /// 拖过进度线、还没点"确定"时，"打算回到这里"的那条线画在哪个横坐标：
    /// 它左边的 K 线是实线，右边的是虚线。
    fn pending_line_x(&self, cx: &App) -> Option<f64> {
        let state = self.state.read(cx);
        let pending = state.pending_jump?;
        let plot = self.plot.get()?;
        let bars = state.session.bars(self.timeframe(cx));
        let index = bars.partition_point(|bar| bar.open_time_ms <= pending);
        let first = self.effective_right(bars.len()) - self.plot_width() / self.bar_width;
        Some(f64::from(plot.origin.x) + (index as f64 - first) * self.bar_width)
    }

    /// 鼠标是不是按在"回放位置"那条竖线上（或者按在已经拖出来、还没确认的那条线上）。
    fn hit_progress_line(&self, position: Point<Pixels>, cx: &App) -> bool {
        let Some(plot) = self.plot.get() else {
            return false;
        };
        let x = f64::from(position.x);
        let left = f64::from(plot.origin.x);
        let right = left + f64::from(plot.size.width);
        if x < left || x > right || f64::from(position.y) < f64::from(plot.origin.y) {
            return false;
        }
        [self.progress_line_x(cx), self.pending_line_x(cx)]
            .into_iter()
            .flatten()
            .any(|line_x| (x - line_x).abs() <= GRAB_DISTANCE)
    }

    /// 横坐标 `x` 处是第几根 K 线（在完整序列里的序号）。在已有 K 线范围之外时返回 `None`。
    fn bar_index_at(&self, x: f64, cx: &App) -> Option<usize> {
        let plot = self.plot.get()?;
        let total = self.bar_count(cx);
        let first = self.effective_right(total) - self.plot_width() / self.bar_width;
        let index = (first + (x - f64::from(plot.origin.x)) / self.bar_width).floor();
        (index >= 0.0 && (index as usize) < total).then_some(index as usize)
    }

    /// 把回放位置的线拖到了横坐标 `x` 处松手：记下"打算回到那根 K 线收盘的时刻"。
    /// 这时还不跳转——图上那之后的 K 线变成虚线，等用户点"确定"。
    /// 拖到现在的位置右边（还没放到的地方）等于取消。
    fn finish_progress_drag(&mut self, x: f64, cx: &mut Context<Self>) {
        let timeframe = self.timeframe(cx);
        let bar = self
            .bar_index_at(x, cx)
            .and_then(|index| self.state.read(cx).session.bars(timeframe).get(index).copied());
        match bar {
            Some(bar) => self.command(
                json!({
                    "cmd": "jump_preview",
                    "time_ms": bar.open_time_ms + timeframe.millis() - 1,
                }),
                cx,
            ),
            None => self.command(json!({"cmd": "jump_cancel"}), cx),
        }
    }

    /// 放下画线工具（主界面按了 Esc 时调用）。返回刚才是不是真的拿着工具。
    pub fn cancel_tool(&mut self, cx: &mut Context<Self>) -> bool {
        let active = self.tool.is_some() || self.sketch.is_some();
        self.tool = None;
        self.sketch = None;
        if active {
            cx.notify();
        }
        active
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        window.focus(&self.root_focus, cx);
        cx.notify();
    }

    fn timeframe(&self, cx: &App) -> Timeframe {
        self.state.read(cx).panes[self.index].timeframe
    }

    fn bar_count(&self, cx: &App) -> usize {
        self.state.read(cx).session.bars(self.timeframe(cx)).len()
    }

    fn plot_width(&self) -> f64 {
        self.plot
            .get()
            .map(|bounds| f64::from(bounds.size.width))
            .unwrap_or(900.0)
    }

    fn effective_right(&self, bar_count: usize) -> f64 {
        if self.follow {
            bar_count as f64 + RIGHT_MARGIN_BARS
        } else {
            self.right
        }
    }

    fn clamp_view(&mut self, bar_count: usize) {
        let count = bar_count.max(1) as f64;
        let min_width = (self.plot_width() / (count * 1.2)).min(1.0).max(0.002);
        self.bar_width = self.bar_width.clamp(min_width, 80.0);
        let visible = self.plot_width() / self.bar_width;
        self.right = self.right.clamp(3.0_f64.min(count), count + visible * 0.8);
    }

    fn command(&self, request: Value, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.execute(&request);
            cx.notify();
        });
    }

    /// 鼠标指着第几个指标：先看矩形区域（副图、指标名字），再看是否贴着某条指标线。
    fn indicator_at(&self, position: Point<Pixels>) -> Option<usize> {
        let hits = self.hits.borrow();
        if let Some((index, _)) = hits
            .regions
            .iter()
            .find(|(_, bounds)| bounds.contains(&position))
        {
            return Some(*index);
        }
        let x = f32::from(position.x);
        let y = f32::from(position.y);
        let reach = self.bar_width.max(GRAB_DISTANCE) as f32;
        hits.curves
            .iter()
            .filter_map(|(index, points)| {
                let (near_x, near_y) = points
                    .iter()
                    .copied()
                    .min_by(|a, b| (a.0 - x).abs().total_cmp(&(b.0 - x).abs()))?;
                let distance = (near_y - y).abs();
                ((near_x - x).abs() <= reach && distance <= GRAB_DISTANCE as f32)
                    .then_some((*index, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    /// 鼠标按下的位置是否落在某条可以拖的线上。几条线挨得很近时取最近的一条。
    fn hit_line(&self, position: Point<Pixels>, cx: &App) -> Option<LineGrab> {
        let scale = self.scale.get()?;
        let plot = self.plot.get()?;
        let x = f64::from(position.x);
        let y = f64::from(position.y);
        let left = f64::from(plot.origin.x);
        let right = left + f64::from(plot.size.width) + AXIS_WIDTH;
        if x < left || x > right || y < scale.top || y > scale.top + scale.height {
            return None;
        }
        let mut best: Option<(f64, LineGrab)> = None;
        let mut consider = |price: f64, grab: LineGrab, bias: f64| {
            let distance = (scale.y_of(price) - y).abs();
            if distance <= GRAB_DISTANCE
                && best.is_none_or(|(nearest, _)| distance + bias < nearest)
            {
                best = Some((distance + bias, grab));
            }
        };
        for held in self.state.read(cx).session.account().positions() {
            if let Some(stop) = held.stop_loss {
                consider(stop, LineGrab::StopLoss(held.id), 0.0);
            }
            if let Some(target) = held.take_profit {
                consider(target, LineGrab::TakeProfit(held.id), 0.0);
            }
            // 开仓线和止损止盈线重叠时，优先抓止损止盈线。
            consider(held.open_price, LineGrab::Entry(held.id), 1.0);
        }
        let state = self.state.read(cx);
        for order in state.session.account().pending() {
            consider(order.price(), LineGrab::PendingPrice(order.id), 0.5);
        }
        // 画的水平线排在最后：和订单线重叠时先抓订单线。
        for drawing in &state.drawings {
            if drawing.kind == DrawingKind::Hline {
                consider(drawing.price1, LineGrab::Drawing(drawing.id), 2.0);
            }
        }
        best.map(|(_, grab)| grab)
    }

    /// 拖挂单线或水平线时，松手会把价格改成多少。拖得太少（只是点了一下）返回 `None`。
    fn moved_price(&self, drag: LineDrag, cx: &App) -> Option<f64> {
        let state = self.state.read(cx);
        let original = match drag.grab {
            LineGrab::PendingPrice(id) => state
                .session
                .account()
                .pending()
                .iter()
                .find(|order| order.id == id)?
                .price(),
            LineGrab::Drawing(id) => state.drawings.iter().find(|drawing| drawing.id == id)?.price1,
            _ => return None,
        };
        let decimal = 10f64.powi(state.session.instrument().digits as i32);
        let price = (drag.price * decimal).round() / decimal;
        let scale = self.scale.get()?;
        ((scale.y_of(price) - scale.y_of(original)).abs() >= 3.0).then_some(price)
    }

    /// 鼠标指着哪条画线（编号）。贴着线的优先；只是落在矩形或盈亏比的区域里的排在后面。
    fn drawing_at(&self, position: Point<Pixels>) -> Option<u64> {
        let hits = self.hits.borrow();
        let x = f64::from(position.x);
        let y = f64::from(position.y);
        let mut best: Option<(f64, u64)> = None;
        for (id, parts) in &hits.drawings {
            for part in parts {
                let distance = match *part {
                    HitPart::Segment(x1, y1, x2, y2) => distance_to_segment(x, y, x1, y1, x2, y2),
                    HitPart::Area(left, top, right, bottom) => {
                        if x >= left && x <= right && y >= top && y <= bottom {
                            GRAB_DISTANCE
                        } else {
                            f64::MAX
                        }
                    }
                };
                if distance <= GRAB_DISTANCE && best.is_none_or(|(nearest, _)| distance < nearest) {
                    best = Some((distance, *id));
                }
            }
        }
        best.map(|(_, id)| id)
    }

    /// 横坐标 `x` 对应的时间。可以落在两根 K 线之间，也可以在最后一根的右边（还没放到的地方）。
    fn time_at_x(&self, x: f64, cx: &App) -> Option<i64> {
        let plot = self.plot.get()?;
        let state = self.state.read(cx);
        let timeframe = state.panes[self.index].timeframe;
        let bars = state.session.bars(timeframe);
        if bars.is_empty() {
            return None;
        }
        let first = self.effective_right(bars.len()) - self.plot_width() / self.bar_width;
        let position = first + (x - f64::from(plot.origin.x)) / self.bar_width;
        Some(time_of_position(bars, position, timeframe))
    }

    /// 鼠标的位置是不是在主图里（不在副图、坐标轴上）。
    fn in_main_plot(&self, position: Point<Pixels>) -> bool {
        self.plot
            .get()
            .is_some_and(|plot| plot.contains(&position))
    }

    /// 按品种的小数位取整。先乘后除，得到的就是那个小数最接近的写法，不带 0.0000001 这样的尾巴。
    fn round_price(&self, price: f64, cx: &App) -> f64 {
        let decimal = 10f64.powi(self.state.read(cx).session.instrument().digits as i32);
        (price * decimal).round() / decimal
    }

    /// 在主图里按下鼠标、选着画线工具：开始画。
    fn start_sketch(&mut self, kind: DrawingKind, position: Point<Pixels>, cx: &App) {
        if !self.in_main_plot(position) {
            return;
        }
        let (Some(time), Some(scale)) = (self.time_at_x(f64::from(position.x), cx), self.scale.get())
        else {
            return;
        };
        let price = scale.price_at(f64::from(position.y));
        self.sketch = Some(Sketch {
            kind,
            time1_ms: time,
            price1: price,
            time2_ms: time,
            price2: price,
            origin: position,
        });
    }

    /// 画到一半松手：拖出了距离就把线存下来；只是点了一下就当没画，工具还留着。
    fn finish_sketch(&mut self, sketch: Sketch, position: Point<Pixels>, cx: &mut Context<Self>) {
        let moved = (f64::from(position.x) - f64::from(sketch.origin.x)).abs()
            + (f64::from(position.y) - f64::from(sketch.origin.y)).abs();
        if moved < 4.0 {
            return;
        }
        self.tool = None;
        let request = json!({
            "cmd": "draw",
            "kind": sketch.kind.key(),
            "time1_ms": sketch.time1_ms,
            "price1": self.round_price(sketch.price1, cx),
            "time2_ms": sketch.time2_ms,
            "price2": self.round_price(sketch.price2, cx),
        });
        self.command(request, cx);
    }

    /// 右键菜单里点了一项。
    fn run_menu_action(&mut self, action: &MenuAction, menu: Menu, cx: &mut Context<Self>) {
        match action {
            MenuAction::Command(request) => self.command(request.clone(), cx),
            MenuAction::Tool(kind) => self.tool = Some(*kind),
            MenuAction::Hline => {
                // 右键点在主图里就用那里的价格；点在副图上就用现价。
                let at_mouse = self
                    .scale
                    .get()
                    .filter(|_| self.in_main_plot(menu.position))
                    .map(|scale| scale.price_at(f64::from(menu.position.y)));
                let current = self.state.read(cx).session.last_tick().map(|tick| tick.bid);
                if let Some(price) = at_mouse.or(current) {
                    let price = self.round_price(price, cx);
                    self.command(json!({"cmd": "draw", "kind": "hline", "price": price}), cx);
                }
            }
        }
    }

    /// 这次拖动如果现在松手，会把哪一项改成多少。返回（持仓编号，新止损，新止盈，改的是不是止盈）。
    /// 拖动距离太小（等于只是点了一下开仓线）时返回 `None`。
    fn drag_outcome(
        &self,
        drag: LineDrag,
        cx: &App,
    ) -> Option<(u64, Option<f64>, Option<f64>, bool)> {
        let state = self.state.read(cx);
        let account = state.session.account();
        let point_size = state.session.instrument().point;
        let price = (drag.price / point_size).round() * point_size;
        let id = match drag.grab {
            LineGrab::StopLoss(id) | LineGrab::TakeProfit(id) | LineGrab::Entry(id) => id,
            // 挂单线和水平线不是改止损止盈，见 `moved_price`。
            LineGrab::PendingPrice(_) | LineGrab::Drawing(_) => return None,
        };
        let held = account.positions().iter().find(|held| held.id == id)?;
        match drag.grab {
            LineGrab::StopLoss(_) => Some((id, Some(price), held.take_profit, false)),
            LineGrab::TakeProfit(_) => Some((id, held.stop_loss, Some(price), true)),
            LineGrab::PendingPrice(_) | LineGrab::Drawing(_) => None,
            LineGrab::Entry(_) => {
                let scale = self.scale.get()?;
                if (scale.y_of(price) - scale.y_of(held.open_price)).abs() < 4.0 {
                    return None;
                }
                let above = price > held.open_price;
                let is_target = (held.side == Side::Buy) == above;
                if is_target {
                    Some((id, held.stop_loss, Some(price), true))
                } else {
                    Some((id, Some(price), held.take_profit, false))
                }
            }
        }
    }

    fn finish_line_drag(&mut self, drag: LineDrag, cx: &mut Context<Self>) {
        match drag.grab {
            LineGrab::PendingPrice(id) => {
                if let Some(price) = self.moved_price(drag, cx) {
                    self.command(json!({"cmd": "modify_order", "id": id, "price": price}), cx);
                }
                return;
            }
            LineGrab::Drawing(id) => {
                if let Some(price) = self.moved_price(drag, cx) {
                    self.command(json!({"cmd": "draw_set", "id": id, "price": price}), cx);
                }
                return;
            }
            _ => {}
        }
        if let Some((id, stop_loss, take_profit, _)) = self.drag_outcome(drag, cx) {
            self.command(
                json!({"cmd": "modify", "id": id, "sl": stop_loss, "tp": take_profit}),
                cx,
            );
        }
    }
}

struct OrderLine {
    price: f64,
    color: Hsla,
    label: String,
}

/// 一个副图。
struct SubPlot {
    /// 它是窗格里的第几个指标（从 0 数）。
    index: usize,
    /// 带参数的名字，例如 `RSI(14)`。
    label: String,
    lines: Vec<(Series, Hsla)>,
    histogram: Option<Series>,
    /// 固定的上下界（例如 RSI 的 0 到 100）；`None` 时按数据自动定。
    range: Option<(f64, f64)>,
    guides: Vec<f64>,
}

struct Snapshot {
    palette: Palette,
    grid: bool,
    digits: usize,
    title: String,
    timeframe: Timeframe,
    /// `bars[0]` 在完整序列里的序号是 `base`。
    bars: Vec<Bar>,
    base: usize,
    /// 画面左边缘对应的序号（小数）。
    first: f64,
    bar_width: f64,
    /// 主图指标的每一条线，数字是它属于第几个指标。布林带有三条线，所以同一个数字可能出现多次。
    overlays: Vec<(usize, Series, Hsla)>,
    /// 主图指标的名字和颜色，画在左上角。
    legend: Vec<(usize, String, Hsla)>,
    subs: Vec<SubPlot>,
    order_lines: Vec<OrderLine>,
    /// 正在拖动止损止盈线时，松手后会生效的那条线。
    drag_preview: Option<OrderLine>,
    /// 正在拖回放位置的线时：鼠标的横坐标，和松手会回到的时间。
    progress_preview: Option<(f64, String)>,
    /// 这个周期截至回放位置一共有多少根 K 线（不只是画面里看得见的）。
    total_bars: usize,
    /// 拖过进度线、还没确认时，打算回到的时刻。开盘时间晚于它的 K 线画成虚线。
    pending_after: Option<i64>,
    /// 画线，包括正在拖着画的那条。
    shapes: Vec<Shape>,
    /// 开仓、平仓的标记。
    markers: Vec<TradeMark>,
    /// 时间刻度按哪个时区写。
    zone: Zone,
    /// 盲测时"第 0 天"是哪一刻；没开盲测是 `None`。
    blind_anchor: Option<i64>,
    bid: Option<f64>,
    mouse: Option<Point<Pixels>>,
    plot: Rc<Cell<Option<Bounds<Pixels>>>>,
    scale: Rc<Cell<Option<PriceScale>>>,
    hits: Rc<RefCell<HitMap>>,
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(x as f32), px(y as f32)),
        size: size(px(width as f32), px(height as f32)),
    }
}

/// 画一行字，返回这行字的宽度。
fn draw_text(text: String, x: f64, y: f64, color: Hsla, window: &mut Window, cx: &mut App) -> f64 {
    if text.is_empty() {
        return 0.0;
    }
    let text: SharedString = text.into();
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text, px(11.0), &[run], None);
    let width = f64::from(line.width);
    let _ = line.paint(
        point(px(x as f32), px(y as f32)),
        px(15.0),
        TextAlign::Left,
        None,
        window,
        cx,
    );
    width
}

/// 画一条折线，中间遇到 `None` 就断开。返回画过的点，用于判断鼠标是否贴着这条线。
fn draw_polyline(
    points: impl Iterator<Item = Option<(f64, f64)>>,
    color: Hsla,
    width: f32,
    window: &mut Window,
) -> Vec<(f32, f32)> {
    let mut builder = PathBuilder::stroke(px(width));
    let mut pen_down = false;
    let mut segments = 0;
    let mut drawn = Vec::new();
    for item in points {
        match item {
            Some((x, y)) => {
                let target = point(px(x as f32), px(y as f32));
                drawn.push((x as f32, y as f32));
                if pen_down {
                    builder.line_to(target);
                    segments += 1;
                } else {
                    builder.move_to(target);
                    pen_down = true;
                }
            }
            None => pen_down = false,
        }
    }
    if segments > 0
        && let Ok(path) = builder.build()
    {
        window.paint_path(path, color);
    }
    drawn
}

/// 竖着的虚线：画 2 像素、空 2 像素。
fn draw_dashed_vertical(x: f64, y: f64, height: f64, color: Hsla, window: &mut Window) {
    let mut offset = 0.0;
    while offset < height {
        window.paint_quad(fill(rect(x, y + offset, 1.0, 2.0_f64.min(height - offset)), color));
        offset += 4.0;
    }
}

/// 任意方向的虚线，从一个点到另一个点。
fn draw_dashed_segment(x1: f64, y1: f64, x2: f64, y2: f64, color: Hsla, window: &mut Window) {
    if (x1 - x2).abs() < 0.5 && (y1 - y2).abs() < 0.5 {
        return;
    }
    let mut builder = PathBuilder::stroke(px(1.0)).dash_array(&[px(5.0), px(3.0)]);
    builder.move_to(point(px(x1 as f32), px(y1 as f32)));
    builder.line_to(point(px(x2 as f32), px(y2 as f32)));
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// 一个实心的多边形。
fn fill_polygon(corners: &[(f64, f64)], color: Hsla, window: &mut Window) {
    let points: Vec<Point<Pixels>> = corners
        .iter()
        .map(|&(x, y)| point(px(x as f32), px(y as f32)))
        .collect();
    let mut builder = PathBuilder::fill();
    builder.add_polygon(&points, true);
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// 点到线段的距离。
fn distance_to_segment(x: f64, y: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    let (dx, dy) = (x2 - x1, y2 - y1);
    let length_squared = dx * dx + dy * dy;
    let along = if length_squared < 1e-9 {
        0.0
    } else {
        (((x - x1) * dx + (y - y1) * dy) / length_squared).clamp(0.0, 1.0)
    };
    ((x - (x1 + along * dx)).powi(2) + (y - (y1 + along * dy)).powi(2)).sqrt()
}

/// 第 `position` 根 K 线（可以是小数，也可以超出已有的范围）对应的时间。`bars` 不能为空。
/// 超出范围的部分按"每根 K 线一个周期"往外推。
fn time_of_position(bars: &[Bar], position: f64, timeframe: Timeframe) -> i64 {
    let step = timeframe.millis() as f64;
    let index = (position.floor().max(0.0) as usize).min(bars.len() - 1);
    let offset = if position < 0.0 {
        position
    } else {
        position - index as f64
    };
    bars[index].open_time_ms + (offset * step) as i64
}

/// [`time_of_position`] 反过来：某个时间落在第几根 K 线上（小数）。
/// 落在休市的空档里时，算在空档前那根 K 线的末尾。
fn position_of_time(bars: &[Bar], time_ms: i64, timeframe: Timeframe) -> f64 {
    let step = timeframe.millis() as f64;
    let Some(last) = bars.len().checked_sub(1) else {
        return 0.0;
    };
    let first_time = bars[0].open_time_ms;
    if time_ms < first_time {
        return (time_ms - first_time) as f64 / step;
    }
    let index = bars.partition_point(|bar| bar.open_time_ms <= time_ms) - 1;
    let inside = (time_ms - bars[index].open_time_ms) as f64 / step;
    if index == last {
        last as f64 + inside
    } else {
        index as f64 + inside.min(1.0)
    }
}

fn draw_dashed_line(x: f64, y: f64, width: f64, color: Hsla, window: &mut Window) {
    let mut offset = 0.0;
    while offset < width {
        window.paint_quad(fill(rect(x + offset, y, 6.0_f64.min(width - offset), 1.0), color));
        offset += 10.0;
    }
}

fn format_bar_time(
    time_ms: i64,
    timeframe: Timeframe,
    zone: Zone,
    blind_anchor: Option<i64>,
) -> String {
    // 日线按 UTC 切，标的是它自己的日期。按西边的时区换算会变成前一天，所以日线不换算。
    let zone = if timeframe == Timeframe::D1 { Zone::UTC } else { zone };
    let local = zone.to_local(time_ms);
    let (_, month, day, hour, minute, _, _) = from_time_ms(local);
    if let Some(anchor) = blind_anchor {
        let relative = local.div_euclid(MS_PER_DAY) - zone.to_local(anchor).div_euclid(MS_PER_DAY);
        return if timeframe == Timeframe::D1 {
            format!("D{relative:+}")
        } else {
            format!("D{relative:+} {hour:02}:{minute:02}")
        };
    }
    if timeframe == Timeframe::D1 {
        format!("{month:02}-{day:02}")
    } else {
        format!("{month:02}-{day:02} {hour:02}:{minute:02}")
    }
}

fn paint_chart(bounds: Bounds<Pixels>, snapshot: Snapshot, window: &mut Window, cx: &mut App) {
    let palette = snapshot.palette;
    let x0 = f64::from(bounds.origin.x);
    let y0 = f64::from(bounds.origin.y);
    let width = f64::from(bounds.size.width);
    let height = f64::from(bounds.size.height);
    let plot_width = width - AXIS_WIDTH;
    let plot_height = height - TIME_AXIS_HEIGHT;
    let mut hits = HitMap {
        canvas: Some(bounds),
        ..HitMap::default()
    };
    if plot_width < 40.0 || plot_height < 60.0 {
        *snapshot.hits.borrow_mut() = hits;
        return;
    }
    // 每个副图占一份高度；副图多了就各自矮一点，总共不超过图表的六成。
    let sub_count = snapshot.subs.len();
    let sub_height = if sub_count > 0 {
        (plot_height * 0.22_f64.min(0.6 / sub_count as f64)).round()
    } else {
        0.0
    };
    let main_height = plot_height - sub_height * sub_count as f64;
    snapshot
        .plot
        .set(Some(rect(x0, y0, plot_width, main_height)));
    window.paint_quad(fill(bounds, palette.background));

    let bars = &snapshot.bars;
    let total = snapshot.base + bars.len();
    let first = snapshot.first;
    let last_index = first + plot_width / snapshot.bar_width;
    let start = (first.floor().max(0.0) as usize).max(snapshot.base).min(total);
    let end = (last_index.ceil().max(0.0) as usize).min(total).max(start);
    let local = |index: usize| index - snapshot.base;
    let x_of = |index: f64| x0 + (index - first) * snapshot.bar_width;

    // ---- 主图的价格范围 ----
    let mut low = f64::MAX;
    let mut high = f64::MIN;
    for bar in &bars[local(start)..local(end)] {
        low = low.min(bar.low);
        high = high.max(bar.high);
    }
    if low > high {
        let center = snapshot.bid.unwrap_or(1.0);
        low = center - 1.0;
        high = center + 1.0;
    }
    let padding = (high - low).max(snapshot.bid.unwrap_or(1.0).abs() * 1e-5) * 0.08;
    low -= padding;
    high += padding;
    let y_of = |price: f64| y0 + (high - price) / (high - low) * main_height;
    snapshot.scale.set(Some(PriceScale {
        top: y0,
        height: main_height,
        low,
        high,
    }));

    // ---- 时间刻度 ----
    let bars_per_label = (130.0 / snapshot.bar_width).ceil().max(1.0) as usize;
    let time_marks: Vec<usize> = (start..end)
        .filter(|index| index % bars_per_label == 0)
        .collect();

    // ---- 网格 ----
    if snapshot.grid {
        for step in 1..8 {
            let y = y0 + main_height * step as f64 / 8.0;
            window.paint_quad(fill(rect(x0, y.round(), plot_width, 1.0), palette.grid));
        }
        for &index in &time_marks {
            let x = x_of(index as f64 + 0.5).round();
            window.paint_quad(fill(rect(x, y0, 1.0, plot_height), palette.grid));
        }
    }

    let main_area = rect(x0, y0, plot_width, main_height);
    // 画线用的颜色：和 K 线、均线都不撞的紫色。
    let shape_color = palette.line_colors[2];
    // 盈亏比的两块区域至少这么宽，不然只拖了一点点时看不清。
    let reward_span = |left: f64, right: f64| (left, right.max(left + 90.0));
    window.with_content_mask(Some(ContentMask { bounds: main_area }), |window| {
        // ---- 画线里带底色的部分：垫在 K 线下面 ----
        for shape in &snapshot.shapes {
            let left = x_of(shape.x1.min(shape.x2));
            let right = x_of(shape.x1.max(shape.x2));
            match shape.kind {
                DrawingKind::Rect => {
                    let top = y_of(shape.price1.max(shape.price2));
                    let bottom = y_of(shape.price1.min(shape.price2));
                    window.paint_quad(fill(
                        rect(left, top, (right - left).max(1.0), (bottom - top).max(1.0)),
                        shape_color.opacity(0.12),
                    ));
                }
                DrawingKind::Rr => {
                    let (left, right) = reward_span(left, right);
                    let entry = y_of(shape.price1);
                    for (edge, color) in [
                        (y_of(shape.price2), palette.sell),
                        (y_of(shape.target_price()), palette.buy),
                    ] {
                        window.paint_quad(fill(
                            rect(left, entry.min(edge), right - left, (entry - edge).abs().max(1.0)),
                            color.opacity(0.18),
                        ));
                    }
                }
                _ => {}
            }
        }

        // ---- K 线 ----
        if snapshot.bar_width < 1.0 {
            // 一个像素里有多根 K 线：每个像素列只画一条从最低到最高的竖线。
            let columns = plot_width.floor() as usize;
            for column in 0..columns {
                let from = (first + column as f64 / snapshot.bar_width).floor().max(0.0) as usize;
                let to = (first + (column + 1) as f64 / snapshot.bar_width).ceil().max(0.0) as usize;
                let from = from.max(start);
                let to = to.min(end);
                if from >= to {
                    continue;
                }
                let segment = &bars[local(from)..local(to)];
                let mut segment_low = f64::MAX;
                let mut segment_high = f64::MIN;
                for bar in segment {
                    segment_low = segment_low.min(bar.low);
                    segment_high = segment_high.max(bar.high);
                }
                let rising = segment[segment.len() - 1].close >= segment[0].open;
                let top = y_of(segment_high);
                let bottom = y_of(segment_low);
                let color = if rising { palette.rising } else { palette.falling };
                // 打算回到的时刻之后的部分：缩得这么小时画不出虚线，改成画淡一些。
                let ghost = snapshot
                    .pending_after
                    .is_some_and(|time| segment[0].open_time_ms > time);
                window.paint_quad(fill(
                    rect(x0 + column as f64, top, 1.0, (bottom - top).max(1.0)),
                    if ghost { color.opacity(0.3) } else { color },
                ));
            }
        } else {
            let body_width = (snapshot.bar_width * 0.72).max(1.0);
            for index in start..end {
                let bar = bars[local(index)];
                let center = x_of(index as f64 + 0.5);
                let color = if bar.is_rising() {
                    palette.rising
                } else {
                    palette.falling
                };
                let wick_top = y_of(bar.high);
                let wick_bottom = y_of(bar.low);
                let wick_height = (wick_bottom - wick_top).max(1.0);
                let body_top = y_of(bar.open.max(bar.close));
                let body_bottom = y_of(bar.open.min(bar.close));
                let body_height = (body_bottom - body_top).max(1.0);
                let body_left = center - body_width / 2.0;

                // 拖过进度线、还没确认时：打算回到的时刻之后的 K 线画成虚线、空心。
                let ghost = snapshot
                    .pending_after
                    .is_some_and(|time| bar.open_time_ms > time);
                if !ghost {
                    window.paint_quad(fill(rect(center - 0.5, wick_top, 1.0, wick_height), color));
                    window.paint_quad(fill(
                        rect(body_left, body_top, body_width, body_height),
                        color,
                    ));
                    continue;
                }
                let faded = color.opacity(0.75);
                draw_dashed_vertical(center - 0.5, wick_top, wick_height, faded, window);
                if body_width >= 4.0 {
                    // 先用底色把实体的位置挖空（盖掉穿过去的影线），再画虚线边框。
                    window.paint_quad(fill(
                        rect(body_left, body_top, body_width, body_height),
                        palette.background,
                    ));
                    window.paint_quad(fill(rect(body_left, body_top, body_width, 1.0), faded));
                    window.paint_quad(fill(
                        rect(body_left, body_top + body_height - 1.0, body_width, 1.0),
                        faded,
                    ));
                    draw_dashed_vertical(body_left, body_top, body_height, faded, window);
                    draw_dashed_vertical(
                        body_left + body_width - 1.0,
                        body_top,
                        body_height,
                        faded,
                        window,
                    );
                } else {
                    draw_dashed_vertical(body_left, body_top, body_height, faded, window);
                }
            }
        }

        // ---- 主图指标 ----
        for (owner, series, color) in &snapshot.overlays {
            let drawn = draw_polyline(
                (start..end).map(|index| {
                    series[local(index)].map(|value| (x_of(index as f64 + 0.5), y_of(value)))
                }),
                *color,
                1.2,
                window,
            );
            hits.curves.push((*owner, drawn));
        }

        // ---- 画线 ----
        for shape in &snapshot.shapes {
            let (xa, ya) = (x_of(shape.x1), y_of(shape.price1));
            let (xb, yb) = (x_of(shape.x2), y_of(shape.price2));
            let (left, right) = (xa.min(xb), xa.max(xb));
            let mut parts = Vec::new();
            match shape.kind {
                DrawingKind::Hline => {
                    window.paint_quad(fill(rect(x0, ya.round(), plot_width, 1.0), shape_color));
                    parts.push(HitPart::Segment(x0, ya, x0 + plot_width, ya));
                }
                DrawingKind::Trend => {
                    draw_polyline(
                        [Some((xa, ya)), Some((xb, yb))].into_iter(),
                        shape_color,
                        1.5,
                        window,
                    );
                    for (x, y) in [(xa, ya), (xb, yb)] {
                        window.paint_quad(fill(rect(x - 2.0, y - 2.0, 5.0, 5.0), shape_color));
                    }
                    parts.push(HitPart::Segment(xa, ya, xb, yb));
                }
                DrawingKind::Rect => {
                    let (top, bottom) = (ya.min(yb), ya.max(yb));
                    let (wide, tall) = ((right - left).max(1.0), (bottom - top).max(1.0));
                    window.paint_quad(fill(rect(left, top, wide, 1.0), shape_color));
                    window.paint_quad(fill(rect(left, bottom, wide, 1.0), shape_color));
                    window.paint_quad(fill(rect(left, top, 1.0, tall), shape_color));
                    window.paint_quad(fill(rect(right, top, 1.0, tall), shape_color));
                    parts.push(HitPart::Segment(left, top, right, top));
                    parts.push(HitPart::Segment(left, bottom, right, bottom));
                    parts.push(HitPart::Segment(left, top, left, bottom));
                    parts.push(HitPart::Segment(right, top, right, bottom));
                    parts.push(HitPart::Area(left, top, right, bottom));
                }
                DrawingKind::Fib => {
                    draw_dashed_segment(xa, ya, xb, yb, shape_color.opacity(0.6), window);
                    let right = right.max(left + 110.0);
                    for &level in &FIB_LEVELS {
                        let price = shape.price2 + (shape.price1 - shape.price2) * level;
                        let y = y_of(price).round();
                        let strong = level == 0.0 || level == 1.0;
                        window.paint_quad(fill(
                            rect(left, y, right - left, 1.0),
                            shape_color.opacity(if strong { 1.0 } else { 0.65 }),
                        ));
                        draw_text(
                            format!("{level} · {:.*}", snapshot.digits, price),
                            left + 4.0,
                            y - 15.0,
                            shape_color,
                            window,
                            cx,
                        );
                        parts.push(HitPart::Segment(left, y, right, y));
                    }
                }
                DrawingKind::Rr => {
                    let (left, right) = reward_span(left, right);
                    let target = shape.target_price();
                    let target_y = y_of(target);
                    let wide = right - left;
                    window.paint_quad(fill(rect(left, ya.round(), wide, 1.0), palette.text));
                    window.paint_quad(fill(rect(left, yb.round(), wide, 1.0), palette.sell));
                    window.paint_quad(fill(rect(left, target_y.round(), wide, 1.0), palette.buy));
                    // 字写在各自那块区域的里面：区域在入场线上方就写在线下面，反之写在线上面。
                    let inside = |edge: f64| if edge < ya { edge + 3.0 } else { edge - 17.0 };
                    draw_text(
                        tr!(
                            "目标 {:.*}（{:+.*}） 1:{}", "Target {:.*} ({:+.*}) 1:{}",
                            snapshot.digits,
                            target,
                            snapshot.digits,
                            target - shape.price1,
                            format_ratio(shape.ratio)
                        ),
                        left + 4.0,
                        inside(target_y),
                        palette.buy,
                        window,
                        cx,
                    );
                    draw_text(
                        tr!(
                            "止损 {:.*}（{:+.*}）", "Stop {:.*} ({:+.*})",
                            snapshot.digits,
                            shape.price2,
                            snapshot.digits,
                            shape.price2 - shape.price1
                        ),
                        left + 4.0,
                        inside(yb),
                        palette.sell,
                        window,
                        cx,
                    );
                    parts.push(HitPart::Segment(left, ya, right, ya));
                    parts.push(HitPart::Area(left, yb.min(target_y), right, yb.max(target_y)));
                }
            }
            if shape.id != 0 {
                hits.drawings.push((shape.id, parts));
            }
        }

        // ---- 开仓、平仓的标记 ----
        for mark in &snapshot.markers {
            let (x, y) = (x_of(mark.open_x), y_of(mark.open_price));
            if let Some((close_x, close_price, won)) = mark.close {
                let (end_x, end_y) = (x_of(close_x), y_of(close_price));
                let color = if won { palette.buy } else { palette.sell };
                draw_dashed_segment(x, y, end_x, end_y, color, window);
                // 平仓：一个小方块，外面垫一圈底色，叠在 K 线上也看得清。
                window.paint_quad(fill(
                    rect(end_x - 4.5, end_y - 4.5, 9.0, 9.0),
                    palette.background,
                ));
                window.paint_quad(fill(rect(end_x - 3.0, end_y - 3.0, 6.0, 6.0), color));
            }
            // 开仓：买是朝上的三角，卖是朝下的三角，尖头指着开仓价。
            let color = if mark.buy { palette.buy } else { palette.sell };
            let triangle = |size: f64| {
                let tail = if mark.buy { y + size * 1.6 } else { y - size * 1.6 };
                [(x, y), (x - size, tail), (x + size, tail)]
            };
            let (halo, body) = (triangle(7.0), triangle(5.0));
            let lift = if mark.buy { -1.5 } else { 1.5 };
            fill_polygon(
                &halo.map(|(corner_x, corner_y)| (corner_x, corner_y + lift)),
                palette.background,
                window,
            );
            fill_polygon(&body, color, window);
        }

        // ---- 订单线和现价线 ----
        for line in &snapshot.order_lines {
            draw_dashed_line(x0, y_of(line.price).round(), plot_width, line.color, window);
        }
        if let Some(preview) = &snapshot.drag_preview {
            window.paint_quad(fill(
                rect(x0, y_of(preview.price).round() - 1.0, plot_width, 2.0),
                preview.color,
            ));
        }
        if let Some(bid) = snapshot.bid {
            window.paint_quad(fill(
                rect(x0, y_of(bid).round(), plot_width, 1.0),
                palette.muted.opacity(0.6),
            ));
        }
    });

    // ---- 副图 ----
    for (position, sub) in snapshot.subs.iter().enumerate() {
        let sub_top = y0 + main_height + sub_height * position as f64;
        hits.regions
            .push((sub.index, rect(x0, sub_top, width, sub_height)));
        window.paint_quad(fill(rect(x0, sub_top, width, 1.0), palette.border));
        let visible = |series: &Series| -> Vec<f64> {
            (start..end)
                .filter_map(|index| series[local(index)])
                .collect()
        };
        let (mut sub_low, mut sub_high) = match sub.range {
            Some(range) => range,
            None => {
                let mut values: Vec<f64> = sub.lines.iter().flat_map(|(s, _)| visible(s)).collect();
                if let Some(histogram) = &sub.histogram {
                    values.extend(visible(histogram));
                    values.push(0.0);
                }
                let low = values.iter().copied().fold(f64::MAX, f64::min);
                let high = values.iter().copied().fold(f64::MIN, f64::max);
                if low > high { (0.0, 1.0) } else { (low, high) }
            }
        };
        if sub_high - sub_low < 1e-9 {
            sub_high += 1.0;
            sub_low -= 1.0;
        }
        let sub_padding = (sub_high - sub_low) * 0.1;
        sub_low -= sub_padding;
        sub_high += sub_padding;
        let inner_height = sub_height - 2.0;
        let sub_y =
            |value: f64| sub_top + 1.0 + (sub_high - value) / (sub_high - sub_low) * inner_height;

        let sub_area = rect(x0, sub_top + 1.0, plot_width, inner_height);
        window.with_content_mask(Some(ContentMask { bounds: sub_area }), |window| {
            for &guide in &sub.guides {
                draw_dashed_line(x0, sub_y(guide).round(), plot_width, palette.grid, window);
            }
            if let Some(histogram) = &sub.histogram {
                let zero = sub_y(0.0);
                let bar_width = (snapshot.bar_width * 0.6).max(1.0);
                for index in start..end {
                    let Some(value) = histogram[local(index)] else {
                        continue;
                    };
                    let y = sub_y(value);
                    let (top, bottom) = if y < zero { (y, zero) } else { (zero, y) };
                    window.paint_quad(fill(
                        rect(
                            x_of(index as f64 + 0.5) - bar_width / 2.0,
                            top,
                            bar_width,
                            (bottom - top).max(1.0),
                        ),
                        if value >= 0.0 {
                            palette.rising.opacity(0.6)
                        } else {
                            palette.falling.opacity(0.6)
                        },
                    ));
                }
            }
            for (series, color) in &sub.lines {
                draw_polyline(
                    (start..end).map(|index| {
                        series[local(index)].map(|value| (x_of(index as f64 + 0.5), sub_y(value)))
                    }),
                    *color,
                    1.2,
                    window,
                );
            }
        });
        draw_text(
            sub.label.clone(),
            x0 + 8.0,
            sub_top + 4.0,
            palette.muted,
            window,
            cx,
        );
        if sub_height >= 46.0 {
            for value in [sub_high - sub_padding, sub_low + sub_padding] {
                draw_text(
                    format!("{value:.2}"),
                    x0 + plot_width + 8.0,
                    sub_y(value) - 7.0,
                    palette.muted,
                    window,
                    cx,
                );
            }
        }
    }

    // ---- 回放位置：最后一根 K 线右边的竖线，可以按住往左拖回到之前的时间 ----
    let progress_x = x_of(snapshot.total_bars as f64).round();
    if progress_x >= x0 && progress_x <= x0 + plot_width {
        window.paint_quad(fill(
            rect(progress_x, y0, 1.0, plot_height),
            palette.accent.opacity(0.7),
        ));
        // 顶上一个小把手，提示这条线可以拖。
        window.paint_quad(fill(rect(progress_x - 4.0, y0, 9.0, 12.0), palette.accent));
    }
    // 拖过、还没确认：在"打算回到这里"的位置画一条粗线，左边实线 K 线、右边虚线 K 线。
    if let Some(pending) = snapshot.pending_after {
        let boundary =
            snapshot.base + bars.partition_point(|bar| bar.open_time_ms <= pending);
        let pending_x = x_of(boundary as f64).round();
        if pending_x >= x0 && pending_x <= x0 + plot_width {
            window.paint_quad(fill(
                rect(pending_x - 1.0, y0, 2.0, plot_height),
                palette.accent,
            ));
            window.paint_quad(fill(rect(pending_x - 5.0, y0, 10.0, 12.0), palette.accent));
        }
    }
    if let Some((preview_x, label)) = &snapshot.progress_preview {
        let preview_x = preview_x.clamp(x0, x0 + plot_width);
        window.paint_quad(fill(rect(preview_x - 1.0, y0, 2.0, plot_height), palette.accent));
        let label_x = (preview_x + 8.0).min(x0 + plot_width - 190.0).max(x0);
        window.paint_quad(fill(rect(label_x - 4.0, y0 + 42.0, 190.0, 18.0), palette.accent));
        draw_text(label.clone(), label_x, y0 + 43.0, palette.on_color, window, cx);
    }

    // ---- 右侧价格轴 ----
    let axis_x = x0 + plot_width;
    window.paint_quad(fill(rect(axis_x, y0, 1.0, plot_height), palette.border));
    for step in 1..8 {
        let y = y0 + main_height * step as f64 / 8.0;
        let price = high - (high - low) * step as f64 / 8.0;
        draw_text(
            format!("{price:.*}", snapshot.digits),
            axis_x + 8.0,
            y - 7.0,
            palette.muted,
            window,
            cx,
        );
    }
    let axis_tag = |price: f64, text: String, color: Hsla, window: &mut Window, cx: &mut App| {
        let y = y_of(price);
        if y < y0 || y > y0 + main_height {
            return;
        }
        window.paint_quad(fill(rect(axis_x + 1.0, y - 8.0, AXIS_WIDTH - 1.0, 16.0), color));
        draw_text(text, axis_x + 6.0, y - 7.0, palette.on_color, window, cx);
    };
    for shape in &snapshot.shapes {
        if shape.kind == DrawingKind::Hline {
            axis_tag(
                shape.price1,
                format!("{:.*}", snapshot.digits, shape.price1),
                shape_color,
                window,
                cx,
            );
        }
    }
    for line in &snapshot.order_lines {
        axis_tag(line.price, line.label.clone(), line.color, window, cx);
    }
    if let Some(preview) = &snapshot.drag_preview {
        axis_tag(
            preview.price,
            format!("{:.*}", snapshot.digits, preview.price),
            preview.color,
            window,
            cx,
        );
        let y = y_of(preview.price);
        if y >= y0 + 40.0 && y <= y0 + main_height {
            draw_text(preview.label.clone(), x0 + 8.0, y - 17.0, preview.color, window, cx);
        }
    }
    if let Some(bid) = snapshot.bid {
        let rising = bars.last().is_none_or(|bar| bar.is_rising());
        axis_tag(
            bid,
            format!("{bid:.*}", snapshot.digits),
            if rising { palette.rising } else { palette.falling },
            window,
            cx,
        );
    }

    // ---- 底部时间轴 ----
    let time_y = y0 + plot_height;
    window.paint_quad(fill(rect(x0, time_y, width, 1.0), palette.border));
    for &index in &time_marks {
        let x = x_of(index as f64 + 0.5);
        if x + 70.0 < axis_x {
            draw_text(
                format_bar_time(
                    bars[local(index)].open_time_ms,
                    snapshot.timeframe,
                    snapshot.zone,
                    snapshot.blind_anchor,
                ),
                x + 4.0,
                time_y + 4.0,
                palette.muted,
                window,
                cx,
            );
        }
    }

    // ---- 十字线，以及鼠标所在那根 K 线的开高低收 ----
    let mut described = bars.last().copied();
    if let Some(mouse) = snapshot.mouse {
        let mouse_x = f64::from(mouse.x);
        let mouse_y = f64::from(mouse.y);
        let inside = mouse_x >= x0
            && mouse_x < axis_x
            && mouse_y >= y0
            && mouse_y < y0 + plot_height;
        if inside {
            window.paint_quad(fill(rect(mouse_x, y0, 1.0, plot_height), palette.crosshair));
            window.paint_quad(fill(rect(x0, mouse_y, plot_width, 1.0), palette.crosshair));
            if mouse_y < y0 + main_height {
                let price = high - (mouse_y - y0) / main_height * (high - low);
                window.paint_quad(fill(
                    rect(axis_x + 1.0, mouse_y - 8.0, AXIS_WIDTH - 1.0, 16.0),
                    palette.crosshair,
                ));
                draw_text(
                    format!("{price:.*}", snapshot.digits),
                    axis_x + 6.0,
                    mouse_y - 7.0,
                    palette.on_color,
                    window,
                    cx,
                );
            }
            let index = (first + (mouse_x - x0) / snapshot.bar_width).floor();
            if index >= start as f64 && (index as usize) < end {
                let bar = bars[local(index as usize)];
                described = Some(bar);
                let label =
                    format_bar_time(bar.open_time_ms, snapshot.timeframe, snapshot.zone, snapshot.blind_anchor);
                let label_x = (mouse_x - 44.0).clamp(x0, axis_x - 90.0);
                window.paint_quad(fill(
                    rect(label_x, time_y + 1.0, 88.0, TIME_AXIS_HEIGHT - 2.0),
                    palette.crosshair,
                ));
                draw_text(label, label_x + 6.0, time_y + 4.0, palette.on_color, window, cx);
            }
        }
    }

    // ---- 左上角：品种周期、开高低收，下一行是主图指标的名字 ----
    let summary = match described {
        Some(bar) => tr!(
            "{}   开 {:.*}  高 {:.*}  低 {:.*}  收 {:.*}", "{}   O {:.*}  H {:.*}  L {:.*}  C {:.*}",
            snapshot.title,
            snapshot.digits,
            bar.open,
            snapshot.digits,
            bar.high,
            snapshot.digits,
            bar.low,
            snapshot.digits,
            bar.close
        ),
        None => snapshot.title.clone(),
    };
    draw_text(summary, x0 + 8.0, y0 + 6.0, palette.text, window, cx);
    let mut legend_x = x0 + 8.0;
    for (owner, label, color) in &snapshot.legend {
        let text_width = draw_text(label.clone(), legend_x, y0 + 23.0, *color, window, cx);
        hits.regions
            .push((*owner, rect(legend_x - 3.0, y0 + 21.0, text_width + 6.0, 18.0)));
        legend_x += text_width + 14.0;
    }

    *snapshot.hits.borrow_mut() = hits;
}

impl ChartPane {
    fn snapshot(&self, cx: &App) -> Snapshot {
        let state = self.state.read(cx);
        let pane = &state.panes[self.index];
        let palette = Palette::new(state.dark, state.red_rises);
        let session = &state.session;
        let instrument = session.instrument();
        let all = session.bars(pane.timeframe);
        let total = all.len();

        let right = self.effective_right(total);
        let first = right - self.plot_width() / self.bar_width;
        let start = (first.floor().max(0.0) as usize).min(total);
        let end = (right.ceil().max(0.0) as usize).min(total).max(start);
        // 周期越长的指标需要越多的历史 K 线才能在画面左缘算准。
        let longest = pane
            .indicators
            .iter()
            .map(|indicator| indicator.longest_period())
            .max()
            .unwrap_or(0);
        let lookback = (longest * 4).clamp(LOOKBACK, 8000);
        let base = start.saturating_sub(lookback);
        let bars = all[base..end].to_vec();

        let mut overlays = Vec::new();
        let mut legend = Vec::new();
        let mut subs = Vec::new();
        for (position, indicator) in pane.indicators.iter().enumerate() {
            let label = indicator.label();
            // 主图上的指标按出现顺序轮流取颜色，这样两条均线不会撞色。
            let overlay_color = palette.line_colors[legend.len() % palette.line_colors.len()];
            let sub = |lines, histogram, range, guides| SubPlot {
                index: position,
                label: label.clone(),
                lines,
                histogram,
                range,
                guides,
            };
            match indicator.kind {
                IndicatorKind::Ma => {
                    let series = indicators::sma_close(&bars, indicator.period(0));
                    overlays.push((position, series, overlay_color));
                    legend.push((position, label.clone(), overlay_color));
                }
                IndicatorKind::Ema => {
                    let series = indicators::ema_close(&bars, indicator.period(0));
                    overlays.push((position, series, overlay_color));
                    legend.push((position, label.clone(), overlay_color));
                }
                IndicatorKind::Boll => {
                    let width = indicator.params.get(1).copied().unwrap_or(2.0);
                    let bands = indicators::bollinger(&bars, indicator.period(0), width);
                    overlays.push((position, bands.upper, overlay_color));
                    overlays.push((position, bands.middle, overlay_color.opacity(0.6)));
                    overlays.push((position, bands.lower, overlay_color));
                    legend.push((position, label.clone(), overlay_color));
                }
                IndicatorKind::Rsi => subs.push(sub(
                    vec![(indicators::rsi(&bars, indicator.period(0)), palette.line_ema)],
                    None,
                    Some((0.0, 100.0)),
                    vec![30.0, 70.0],
                )),
                IndicatorKind::Macd => {
                    let macd = indicators::macd(
                        &bars,
                        indicator.period(0),
                        indicator.period(1),
                        indicator.period(2),
                    );
                    subs.push(sub(
                        vec![(macd.macd, palette.line_ema), (macd.signal, palette.line_ma)],
                        Some(macd.histogram),
                        None,
                        vec![0.0],
                    ));
                }
                IndicatorKind::Stoch => {
                    let stochastic = indicators::stochastic(
                        &bars,
                        indicator.period(0),
                        indicator.period(1),
                        indicator.period(2),
                    );
                    subs.push(sub(
                        vec![
                            (stochastic.k, palette.line_ema),
                            (stochastic.d, palette.line_ma),
                        ],
                        None,
                        Some((0.0, 100.0)),
                        vec![20.0, 80.0],
                    ));
                }
                IndicatorKind::Adx => {
                    let adx = indicators::adx(&bars, indicator.period(0));
                    subs.push(sub(
                        vec![
                            (adx.adx, palette.line_ma),
                            (adx.plus_di, palette.rising),
                            (adx.minus_di, palette.falling),
                        ],
                        None,
                        None,
                        vec![25.0],
                    ));
                }
                IndicatorKind::Atr => subs.push(sub(
                    vec![(indicators::atr(&bars, indicator.period(0)), palette.line_ema)],
                    None,
                    None,
                    Vec::new(),
                )),
            }
        }

        let account = session.account();
        let mut order_lines = Vec::new();
        for position in account.positions() {
            let side = match position.side {
                Side::Buy => pick("多", "Long"),
                Side::Sell => pick("空", "Short"),
            };
            order_lines.push(OrderLine {
                price: position.open_price,
                color: palette.accent,
                label: format!("{side} {}", position.lots),
            });
            if let Some(stop) = position.stop_loss {
                order_lines.push(OrderLine {
                    price: stop,
                    color: palette.sell,
                    label: pick("止损", "SL").to_string(),
                });
            }
            if let Some(target) = position.take_profit {
                order_lines.push(OrderLine {
                    price: target,
                    color: palette.buy,
                    label: pick("止盈", "TP").to_string(),
                });
            }
        }
        for order in account.pending() {
            let side = match order.side {
                Side::Buy => pick("买", "Buy "),
                Side::Sell => pick("卖", "Sell "),
            };
            let kind = match order.kind {
                OrderKind::Limit { .. } => pick("限价", "limit"),
                _ => pick("突破", "stop"),
            };
            order_lines.push(OrderLine {
                price: order.price(),
                color: palette.muted,
                label: format!("{side}{kind} {}", order.lots),
            });
        }

        // ---- 画线：把时间换算成"第几根 K 线" ----
        let mut shapes: Vec<Shape> = Vec::new();
        if !all.is_empty() {
            let position_of = |time_ms: i64| position_of_time(all, time_ms, pane.timeframe);
            for drawing in &state.drawings {
                shapes.push(Shape {
                    id: drawing.id,
                    kind: drawing.kind,
                    x1: position_of(drawing.time1_ms),
                    price1: drawing.price1,
                    x2: position_of(drawing.time2_ms),
                    price2: drawing.price2,
                    ratio: drawing.ratio,
                });
            }
            if let Some(sketch) = self.sketch {
                shapes.push(Shape {
                    id: 0,
                    kind: sketch.kind,
                    x1: position_of(sketch.time1_ms),
                    price1: sketch.price1,
                    x2: position_of(sketch.time2_ms),
                    price2: sketch.price2,
                    ratio: 2.0,
                });
            }
        }

        // ---- 开仓、平仓的标记 ----
        let mut markers = Vec::new();
        if state.trade_markers && !all.is_empty() {
            let now = session.current_time_ms().unwrap_or(i64::MIN);
            let center_of = |time_ms: i64| {
                all.partition_point(|bar| bar.open_time_ms <= time_ms)
                    .saturating_sub(1) as f64
                    + 0.5
            };
            let visible = |from: f64, to: f64| to >= first - 1.0 && from <= right + 1.0;
            for trade in account.history() {
                // 往回跳之后，成交记录里会有"现在还没发生"的交易，那些不画。
                if trade.close_time_ms > now {
                    continue;
                }
                let open_x = center_of(trade.open_time_ms);
                let close_x = center_of(trade.close_time_ms);
                if visible(open_x.min(close_x), open_x.max(close_x)) {
                    markers.push(TradeMark {
                        buy: trade.side == Side::Buy,
                        open_x,
                        open_price: trade.open_price,
                        close: Some((close_x, trade.close_price, trade.profit >= 0.0)),
                    });
                }
            }
            for position in account.positions() {
                let open_x = center_of(position.open_time_ms);
                if visible(open_x, open_x) {
                    markers.push(TradeMark {
                        buy: position.side == Side::Buy,
                        open_x,
                        open_price: position.open_price,
                        close: None,
                    });
                }
            }
        }

        let moved_line = self.line_drag.and_then(|drag| {
            let price = self.moved_price(drag, cx)?;
            let what = match drag.grab {
                LineGrab::PendingPrice(_) => pick("挂单价改为", "move the order to"),
                _ => pick("水平线移到", "move the line to"),
            };
            Some(OrderLine {
                price,
                color: palette.accent,
                label: tr!("松手后{what} {:.*}", "Release to {what} {:.*}", instrument.digits as usize, price),
            })
        });
        let drag_preview = moved_line.or_else(|| self.line_drag.and_then(|drag| {
            let (id, stop_loss, take_profit, is_target) = self.drag_outcome(drag, cx)?;
            let held = account.positions().iter().find(|held| held.id == id)?;
            let price = if is_target { take_profit? } else { stop_loss? };
            let change = match held.side {
                Side::Buy => price - held.open_price,
                Side::Sell => held.open_price - price,
            };
            let expected = change * instrument.value_per_price_unit(held.lots);
            Some(OrderLine {
                price,
                color: if is_target { palette.buy } else { palette.sell },
                label: tr!(
                    "松手后设为{} {:.*}，到价预计 {:+.2}", "Release to set {} at {:.*}, est. {:+.2} if hit",
                    if is_target { pick("止盈", "TP") } else { pick("止损", "SL") },
                    instrument.digits as usize,
                    price,
                    expected
                ),
            })
        }));

        let progress_preview = self.progress_drag.map(|x| {
            let label = match self.bar_index_at(x, cx).and_then(|index| all.get(index)) {
                Some(bar) => tr!(
                    "松手回到 {}", "Release to go back to {}",
                    format_bar_time(bar.open_time_ms, pane.timeframe, state.zone, state.blind_anchor())
                ),
                None => pick("松手不跳转（这里还没放到）", "Release: no jump (not replayed yet)").to_string(),
            };
            (x, label)
        });

        Snapshot {
            palette,
            grid: state.grid,
            digits: instrument.digits as usize,
            title: format!("{} · {}", instrument.symbol, pane.timeframe.label()),
            timeframe: pane.timeframe,
            bars,
            base,
            first,
            bar_width: self.bar_width,
            overlays,
            legend,
            subs,
            order_lines,
            drag_preview,
            progress_preview,
            total_bars: total,
            pending_after: state.pending_jump,
            shapes,
            markers,
            zone: state.zone,
            blind_anchor: state.blind_anchor(),
            bid: session.last_tick().map(|tick| tick.bid),
            mouse: self.mouse,
            plot: self.plot.clone(),
            scale: self.scale.clone(),
            hits: self.hits.clone(),
        }
    }

    /// 拖过进度线之后，浮在那条线旁边的"确定 / 取消"。
    /// 线不在这个窗格的可见范围里时不显示（进度条那里还有一组同样的按钮）。
    fn pending_confirm_element(
        &self,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let pending = self.state.read(cx).pending_jump?;
        let canvas = self.hits.borrow().canvas?;
        let line_x = self.pending_line_x(cx)?;
        let canvas_left = f64::from(canvas.origin.x);
        let plot_right = canvas_left + f64::from(canvas.size.width) - AXIS_WIDTH;
        if line_x < canvas_left || line_x > plot_right {
            return None;
        }
        let box_width = 260.0;
        // 优先放在线的左边，这样不会挡住右边那些变成虚线的 K 线；左边放不下再放右边。
        let on_left = line_x - canvas_left - box_width - 10.0;
        let left = if on_left >= 4.0 {
            on_left
        } else {
            (line_x - canvas_left + 10.0)
                .clamp(4.0, (plot_right - canvas_left - box_width - 4.0).max(4.0))
        };
        let index = self.index;
        Some(
            div()
                .absolute()
                .left(px(left as f32))
                .top(px(48.0))
                .w(px(box_width as f32))
                .p_2()
                .flex()
                .flex_col()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(palette.accent)
                .bg(palette.panel)
                .shadow_lg()
                .text_xs()
                .text_color(palette.text)
                // 在这个框里按鼠标不算"点了图表"。
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(tr!(
                    "回到 {} 重新回放？", "Go back to {} and replay?",
                    self.state.read(cx).display_time(pending)
                ))
                .child(
                    div()
                        .text_color(palette.muted)
                        .child(pick("虚线的 K 线会收起来。未平仓的订单会被取消，已平仓的记录不变。", "The dashed bars will be folded away. Open orders will be cancelled; closed trades stay.")),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            button(("jump-cancel", index), pick("取消", "Cancel"), false, palette).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.command(json!({"cmd": "jump_cancel"}), cx)
                                }),
                            ),
                        )
                        .child(
                            button(("jump-confirm", index), pick("确定", "OK"), true, palette).on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.follow = true;
                                    this.command(json!({"cmd": "jump_confirm"}), cx)
                                }),
                            ),
                        ),
                ),
        )
    }

    /// 右键菜单的内容：指着某个指标时是它的参数和"删除"，否则是可以添加的指标列表。
    fn menu_element(
        &self,
        menu: Menu,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let canvas = self.hits.borrow().canvas?;
        let pane_number = self.index + 1;
        let present = self.state.read(cx).panes[self.index].indicators.clone();

        let mut title = None;
        // 一行一项的菜单项，和一组一组排成小按钮的菜单项。
        let mut items: Vec<(String, MenuAction)> = Vec::new();
        let mut sections: Vec<(String, Vec<(String, MenuAction)>)> = Vec::new();
        // 指着某个指标时，菜单里先列出它的参数，可以直接改。
        let mut params: Vec<(&'static str, Entity<InputState>)> = Vec::new();
        let target = menu
            .target
            .and_then(|position| Some((position, present.get(position)?)));
        // 菜单最下面的一句说明。
        let note = match target {
            Some((position, indicator)) => {
                title = Some(indicator.label());
                for (spec, input) in indicator.kind.params().iter().zip(&self.param_inputs) {
                    params.push((spec.label.get(), input.clone()));
                }
                items.push((
                    pick("删除指标", "Remove indicator").to_string(),
                    MenuAction::Command(
                        json!({"cmd": "indicator_remove", "pane": pane_number, "index": position + 1}),
                    ),
                ));
                pick("改参数后立刻生效。", "Changes apply immediately.")
            }
            None => {
                // 同一种指标可以加多个，加完再右键它改参数（例如再加一条 MA 改成 60）。
                let full = present.len() >= MAX_INDICATORS;
                let indicators = if full {
                    Vec::new()
                } else {
                    IndicatorKind::ALL
                        .into_iter()
                        .map(|kind| {
                            (
                                kind.name().to_string(),
                                MenuAction::Command(json!({
                                    "cmd": "indicator_add",
                                    "pane": pane_number,
                                    "name": kind.key(),
                                })),
                            )
                        })
                        .collect()
                };
                sections.push((
                    tr!(
                        "{}（已有 {}/{}）", "{} ({}/{})",
                        if full { pick("指标已满", "Indicators full") } else { pick("添加指标", "Add indicator") },
                        present.len(),
                        MAX_INDICATORS
                    ),
                    indicators,
                ));
                let mut tools = vec![(pick("水平线", "Horizontal line").to_string(), MenuAction::Hline)];
                for kind in DrawingKind::ALL {
                    if kind.needs_two_points() {
                        tools.push((kind.label().to_string(), MenuAction::Tool(kind)));
                    }
                }
                sections.push((pick("画线", "Draw").to_string(), tools));

                let state = self.state.read(cx);
                let pointed = menu
                    .drawing
                    .and_then(|id| state.drawings.iter().find(|drawing| drawing.id == id));
                if let Some(drawing) = pointed {
                    items.push((
                        tr!("删除这条{}", "Delete: {}", drawing.kind.label()),
                        MenuAction::Command(json!({"cmd": "draw_remove", "id": drawing.id})),
                    ));
                }
                if !state.drawings.is_empty() {
                    items.push((
                        tr!("清除全部画线（{} 条）", "Clear all drawings ({})", state.drawings.len()),
                        MenuAction::Command(json!({"cmd": "draw_clear"})),
                    ));
                }
                items.push((
                    if state.trade_markers {
                        pick("隐藏开仓平仓标记", "Hide trade markers")
                    } else {
                        pick("显示开仓平仓标记", "Show trade markers")
                    }
                    .to_string(),
                    MenuAction::Command(json!({"cmd": "trade_markers"})),
                ));
                pick("在指标或画线上点右键可以改、删。水平线和挂单的价格线可以直接按住拖。", "Right-click an indicator or a drawing to edit or delete it. Horizontal lines and pending-order lines can be dragged.")
            }
        };

        // 菜单放在鼠标旁边，但不能伸到画布外面去。
        let note_height = 56.0;
        // 一组小按钮：标题一行，每行大约排得下三个。
        let sections_height: f64 = sections
            .iter()
            .map(|(_, chips)| 24.0 + (chips.len() as f64 / 3.0).ceil() * 28.0 + 6.0)
            .sum();
        let menu_height = if title.is_some() { 30.0 } else { 0.0 }
            + params.len() as f64 * MENU_PARAM_HEIGHT
            + sections_height
            + items.len() as f64 * MENU_ITEM_HEIGHT
            + note_height
            + 8.0;
        let canvas_width = f64::from(canvas.size.width);
        let canvas_height = f64::from(canvas.size.height);
        let left = (f64::from(menu.position.x) - f64::from(canvas.origin.x))
            .clamp(0.0, (canvas_width - MENU_WIDTH - 4.0).max(0.0));
        let top = (f64::from(menu.position.y) - f64::from(canvas.origin.y))
            .clamp(0.0, (canvas_height - menu_height - 4.0).max(0.0));

        let mut panel = div()
            .absolute()
            .left(px(left as f32))
            .top(px(top as f32))
            .w(px(MENU_WIDTH as f32))
            .flex()
            .flex_col()
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(palette.border)
            .bg(palette.panel)
            .shadow_lg()
            .text_xs()
            .text_color(palette.text)
            // 在菜单里按下鼠标不算"点了图表"，否则菜单会先被关掉、点不到菜单项。
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .children(title.map(|title| {
                div()
                    .px_2()
                    .py_1()
                    .text_color(palette.muted)
                    .child(title)
            }));
        for (section, (heading, chips)) in sections.into_iter().enumerate() {
            panel = panel.child(
                div()
                    .px_2()
                    .pt_1()
                    .text_color(palette.muted)
                    .child(heading),
            );
            let mut row = div().flex().flex_wrap().gap_1().px_2().py_1();
            for (position, (label, action)) in chips.into_iter().enumerate() {
                row = row.child(
                    button(("menu-chip", section * 32 + position), label, false, palette).on_click(
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.run_menu_action(&action, menu, cx);
                            this.close_menu(window, cx);
                        }),
                    ),
                );
            }
            panel = panel.child(row);
        }
        for (label, input) in params {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(MENU_PARAM_HEIGHT as f32))
                    .child(
                        div()
                            .w(px(52.0))
                            .flex_shrink_0()
                            .text_color(palette.muted)
                            .child(label),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(&input))),
            );
        }
        let hover_color = palette.control;
        for (position, (label, action)) in items.into_iter().enumerate() {
            panel = panel.child(
                div()
                    .id(("menu-item", position))
                    .px_2()
                    .h(px(MENU_ITEM_HEIGHT as f32))
                    .flex()
                    .items_center()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover_color))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.run_menu_action(&action, menu, cx);
                        this.close_menu(window, cx);
                    })),
            );
        }
        Some(
            panel.child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(palette.muted)
                    .child(note),
            ),
        )
    }
}

impl Render for ChartPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self.snapshot(cx);
        let palette = snapshot.palette;
        let pane_number = self.index + 1;
        let following = self.follow;
        let (timeframe_now, indicator_count) = {
            let pane = &self.state.read(cx).panes[self.index];
            (pane.timeframe, pane.indicators.len())
        };

        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border);
        for (position, timeframe) in Timeframe::ALL.into_iter().enumerate() {
            header = header.child(
                button(
                    ("timeframe", self.index * 16 + position),
                    timeframe.label(),
                    timeframe_now == timeframe,
                    &palette,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.follow = true;
                    this.command(
                        json!({"cmd": "timeframe", "pane": pane_number, "value": timeframe.label()}),
                        cx,
                    );
                })),
            );
        }
        header = header
            .child(div().flex_1())
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(match self.tool {
                        // 选了画线工具时，这里提示怎么画、怎么取消。
                        Some(kind) => tr!(
                            "画{}：在图上按住鼠标拖动，松手完成；点右键取消", "{}: drag on the chart to draw, release to finish; right-click to cancel",
                            kind.label()
                        ),
                        None => tr!(
                            "右键图表：加指标（{indicator_count}/{MAX_INDICATORS}）、画线", "Right-click the chart: indicators ({indicator_count}/{MAX_INDICATORS}), drawings"
                        ),
                    }),
            )
            .child(
                button(("follow", self.index), pick("回到最新", "Latest"), following, &palette).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.follow = true;
                        cx.notify();
                    }),
                ),
            );

        let menu = self
            .menu
            .and_then(|menu| self.menu_element(menu, &palette, cx));
        let jump_confirm = self.pending_confirm_element(&palette, cx);

        let chart = div()
            .id(("chart", self.index))
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| paint_chart(bounds, snapshot, window, cx),
                )
                .size_full(),
            )
            .children(jump_confirm)
            .children(menu)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // 菜单开着时，点菜单外面只是把它关掉。
                    if this.menu.is_some() {
                        this.close_menu(window, cx);
                        return;
                    }
                    if let Some(kind) = this.tool {
                        this.start_sketch(kind, event.position, cx);
                        cx.notify();
                        return;
                    }
                    // 按在持仓的线上：开始拖止损止盈，不平移图表。
                    if let Some(grab) = this.hit_line(event.position, cx) {
                        let price = this
                            .scale
                            .get()
                            .map_or(0.0, |scale| scale.price_at(f64::from(event.position.y)));
                        this.line_drag = Some(LineDrag { grab, price });
                        cx.notify();
                        return;
                    }
                    // 按在"回放位置"的竖线上：开始往回拖。
                    if this.hit_progress_line(event.position, cx) {
                        this.progress_drag = Some(f64::from(event.position.x));
                        cx.notify();
                        return;
                    }
                    let count = this.bar_count(cx);
                    this.drag = Some((event.position, this.effective_right(count)));
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if this.tool.is_some() || this.sketch.is_some() {
                        this.tool = None;
                        this.sketch = None;
                        cx.notify();
                        return;
                    }
                    let target = this.indicator_at(event.position);
                    if let Some(position) = target {
                        this.load_params(position, window, cx);
                    }
                    let drawing = if target.is_none() {
                        this.drawing_at(event.position)
                    } else {
                        None
                    };
                    this.menu = Some(Menu {
                        position: event.position,
                        target,
                        drawing,
                    });
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.mouse = Some(event.position);
                if this.sketch.is_some() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        let time = this.time_at_x(f64::from(event.position.x), cx);
                        if let (Some(time), Some(scale), Some(sketch)) =
                            (time, this.scale.get(), this.sketch.as_mut())
                        {
                            sketch.time2_ms = time;
                            sketch.price2 = scale.price_at(f64::from(event.position.y));
                        }
                    } else {
                        this.sketch = None;
                    }
                    cx.notify();
                    return;
                }
                if this.line_drag.is_some() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        if let (Some(scale), Some(drag)) =
                            (this.scale.get(), this.line_drag.as_mut())
                        {
                            drag.price = scale.price_at(f64::from(event.position.y));
                        }
                    } else {
                        this.line_drag = None;
                    }
                    cx.notify();
                    return;
                }
                if this.progress_drag.is_some() {
                    this.progress_drag = (event.pressed_button == Some(MouseButton::Left))
                        .then_some(f64::from(event.position.x));
                    cx.notify();
                    return;
                }
                if let Some((origin, right_at_start)) = this.drag {
                    if event.pressed_button == Some(MouseButton::Left) {
                        let moved = f64::from(event.position.x) - f64::from(origin.x);
                        if moved.abs() > 2.0 || !this.follow {
                            this.follow = false;
                            this.right = right_at_start - moved / this.bar_width;
                            let count = this.bar_count(cx);
                            this.clamp_view(count);
                        }
                    } else {
                        this.drag = None;
                    }
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.drag = None;
                    if let Some(sketch) = this.sketch.take() {
                        this.finish_sketch(sketch, event.position, cx);
                        cx.notify();
                    }
                    if let Some(drag) = this.line_drag.take() {
                        this.finish_line_drag(drag, cx);
                        cx.notify();
                    }
                    if let Some(x) = this.progress_drag.take() {
                        this.finish_progress_drag(x, cx);
                        cx.notify();
                    }
                }),
            )
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.mouse = None;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    this.follow = true;
                    cx.notify();
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = f64::from(event.delta.pixel_delta(px(20.0)).y);
                if delta == 0.0 {
                    return;
                }
                let count = this.bar_count(cx);
                let Some(bounds) = this.plot.get() else {
                    return;
                };
                let factor = 1.002_f64.powf(delta);
                if this.follow {
                    // 跟随最新时以右边缘为中心缩放，最新的 K 线不动。
                    this.bar_width *= factor;
                    this.clamp_view(count);
                } else {
                    // 否则以鼠标所在的那根 K 线为中心缩放。
                    let plot_right = f64::from(bounds.origin.x) + f64::from(bounds.size.width);
                    let from_right = plot_right - f64::from(event.position.x);
                    let anchor = this.right - from_right / this.bar_width;
                    this.bar_width *= factor;
                    this.clamp_view(count);
                    this.right = anchor + from_right / this.bar_width;
                    this.clamp_view(count);
                }
                cx.notify();
            }));

        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(palette.background)
            .border_1()
            .border_color(palette.border)
            .child(header)
            .child(chart)
    }
}
