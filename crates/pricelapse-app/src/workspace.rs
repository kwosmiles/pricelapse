//! 主界面：顶部工具栏，左边标的列表，中间图表窗格，右边下单面板，底部状态栏。

use pricelapse_core::i18n::*;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, ClickEvent, Context, Div, Entity, FocusHandle, Image, ImageFormat,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder,
    PathPromptOptions, Pixels, Render, SharedString, Window, canvas, div, fill, img, point, prelude::*, px, size,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::theme::{Theme, ThemeMode};
use pricelapse_data::Zone;
use pricelapse_engine::{OrderKind, Settlement, Side, SpreadMode, StepUnit};
use serde_json::{Value, json};

use crate::api::ApiRequest;
use crate::chart::ChartPane;
use crate::palette::Palette;
use crate::state::{AppState, SPEEDS, format_param};
use crate::ui::{
    action_button, button, field_row, money, percent_text, ratio_text, section_title, signed_money,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum OrderChoice {
    Market,
    Limit,
    Stop,
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(x as f32), px(y as f32)),
        size: size(px(width.max(0.0) as f32), px(height.max(0.0) as f32)),
    }
}

/// 账户设置弹窗里用输入框填的几项。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Setting {
    SpreadPoints,
    Leverage,
    Commission,
    StopOut,
}

/// 有变化时，隔这么久自动存一次盘（毫秒）。
const AUTOSAVE_INTERVAL_MS: f64 = 3000.0;

/// 品种规格弹窗里的几项：命令里的名字、给人看的名字、后面跟的说明。
const INSTRUMENT_FIELDS: [(&str, Text, Text); 6] = [
    ("digits", text("小数位", "Decimals"), text("价格保留几位小数，一个点就是最后一位", "Decimal places in a price; one point is the last digit")),
    ("contract_size", text("合约大小", "Contract size"), text("一手是多少单位（黄金 100 盎司，A 股 100 股）", "Units per lot (100 oz for gold, 100 shares for A-shares)")),
    ("min_lot", text("最小手数", "Min lot"), text("", "")),
    ("lot_step", text("手数步长", "Lot step"), text("手数每次最少加减多少", "Smallest change in lot size")),
    ("max_lot", text("最大手数", "Max lot"), text("", "")),
    ("utc_offset", text("交易日时区", "Day offset"), text("比 UTC 快几小时（北京时间填 8），T+1 按它切交易日", "Hours ahead of UTC (8 for Beijing); T+1 uses it to split trading days")),
];

// 输入框空着时的提示文字。
const SEARCH_HINT: Text = text("搜索标的", "Search symbols");
const PRICE_HINT: Text = text("挂单价", "Price");
const UNSET_HINT: Text = text("不设", "None");
const TIME_HINT: Text = text("年-月-日 时:分", "YYYY-MM-DD HH:MM");
const NAME_HINT: Text = text("账户名字", "Account name");
const NOTE_HINT: Text = text("先在上面点一笔交易，再在这里写备注，回车保存", "Click a trade above, type a note here, press Enter to save");

/// 盖在界面中间的弹窗。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialog {
    /// 当前品种的规格：小数位、合约大小、手数范围、时区。
    Instrument,
    /// 重置当前账户：填金额。
    Reset,
    /// 新建账户：填名字和金额。
    NewAccount,
    /// 当前账户的设置：点差、交收规则、做空、杠杆、手续费、强平线。
    Settings,
    /// 当前账户的详细交易报告。
    Report,
    /// 确认删除第几个账户（从 0 数）。
    Remove(usize),
}

pub struct Workspace {
    state: Entity<AppState>,
    panes: Vec<Entity<ChartPane>>,
    search: Entity<InputState>,
    lots: Entity<InputState>,
    price: Entity<InputState>,
    stop_loss: Entity<InputState>,
    take_profit: Entity<InputState>,
    spread_points: Entity<InputState>,
    leverage_input: Entity<InputState>,
    commission_input: Entity<InputState>,
    stop_out_input: Entity<InputState>,
    /// 工具栏里"跳到某个时间"的输入框。
    time_input: Entity<InputState>,
    /// 正在拖进度条时，鼠标所在的位置（0 到 1）。松手才真正跳转。
    scrub: Option<f64>,
    /// 进度条上一次画在窗口里的位置，用来把鼠标坐标换成进度。
    scrub_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 账户列表是否展开。
    account_menu_open: bool,
    /// 右下角的时区列表是否展开。
    zone_menu_open: bool,
    dialog: Option<Dialog>,
    /// 弹窗里的金额框，每次打开弹窗时重新填成默认的 10000。
    dialog_amount: Entity<InputState>,
    /// 新建账户弹窗里的名字框。
    dialog_name: Entity<InputState>,
    /// 弹窗里的操作失败时的原因，显示在弹窗里。
    dialog_error: Option<String>,
    /// 弹窗里的操作成功后要告诉用户的话（例如报告导出到了哪里）。
    dialog_notice: Option<String>,
    /// 品种规格弹窗里的输入框，和 [`INSTRUMENT_FIELDS`] 一一对应。
    instrument_inputs: Vec<Entity<InputState>>,
    /// 报告弹窗里写备注的输入框。
    note_input: Entity<InputState>,
    /// 报告弹窗里选中的那笔交易（编号），备注写给它。
    selected_trade: Option<u64>,
    /// 距离上次自动存盘过了多久（毫秒）。
    since_save_ms: f64,
    order_choice: OrderChoice,
    api: Option<Receiver<ApiRequest>>,
    applied_dark: bool,
    /// 输入框里的提示文字现在是哪种语言。
    applied_language: Language,
    /// 主界面自己的键盘焦点。焦点在这里（而不是在某个输入框里）时快捷键才生效。
    focus: FocusHandle,
    logo: Arc<Image>,
}

impl Workspace {
    pub fn new(
        api: Option<Receiver<ApiRequest>>,
        api_port: Option<u16>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|_| {
            let mut state = AppState::load();
            state.api_port = api_port;
            // 接口的监听线程也用同一种语言。
            set_default_language(language());
            state
        });
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        // 焦点句柄要先建好：图表窗格关掉右键菜单时，要把键盘焦点还到这里。
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let panes = (0..4)
            .map(|index| {
                cx.new(|cx| ChartPane::new(state.clone(), index, focus.clone(), window, cx))
            })
            .collect();

        let search = cx.new(|cx| InputState::new(window, cx).placeholder(SEARCH_HINT.get()));
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let lots = cx.new(|cx| InputState::new(window, cx).default_value("0.10"));
        let price = cx.new(|cx| InputState::new(window, cx).placeholder(PRICE_HINT.get()));
        let stop_loss = cx.new(|cx| InputState::new(window, cx).placeholder(UNSET_HINT.get()));
        let take_profit = cx.new(|cx| InputState::new(window, cx).placeholder(UNSET_HINT.get()));
        let spread_points = cx.new(|cx| InputState::new(window, cx).default_value("20"));
        let leverage_input = cx.new(|cx| InputState::new(window, cx));
        let commission_input = cx.new(|cx| InputState::new(window, cx));
        let stop_out_input = cx.new(|cx| InputState::new(window, cx));
        // 账户设置里的数字框：每改一下就立刻生效。
        for (input, setting) in [
            (&spread_points, Setting::SpreadPoints),
            (&leverage_input, Setting::Leverage),
            (&commission_input, Setting::Commission),
            (&stop_out_input, Setting::StopOut),
        ] {
            cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.apply_setting(setting, cx);
                }
            })
            .detach();
        }

        let time_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(TIME_HINT.get()));
        cx.subscribe_in(
            &time_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.jump_to_time(window, cx);
                }
            },
        )
        .detach();

        let dialog_amount = cx.new(|cx| InputState::new(window, cx).default_value("10000"));
        let dialog_name = cx.new(|cx| InputState::new(window, cx).placeholder(NAME_HINT.get()));
        // 在弹窗的输入框里按回车，等于点"确定"。
        for input in [&dialog_amount, &dialog_name] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.confirm_dialog(window, cx);
                }
            })
            .detach();
        }

        // 品种规格弹窗里的输入框：每改一下就立刻生效。
        let instrument_inputs: Vec<Entity<InputState>> = INSTRUMENT_FIELDS
            .iter()
            .map(|_| cx.new(|cx| InputState::new(window, cx)))
            .collect();
        for (position, input) in instrument_inputs.iter().enumerate() {
            cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.apply_instrument_field(position, cx);
                }
            })
            .detach();
        }
        // 报告弹窗里的备注框：按回车保存。
        let note_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(NOTE_HINT.get())
        });
        cx.subscribe(&note_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_note(cx);
            }
        })
        .detach();

        // 程序退出前（包括直接关窗口）把还没存的变化存下来。
        cx.on_app_quit(|this, cx| {
            this.state.update(cx, |state, _| {
                state.save_if_dirty();
            });
            async {}
        })
        .detach();

        // 定时器：处理本地接口发来的命令，并在播放时推进回放。
        cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let now = Instant::now();
                let elapsed = (now - last).as_secs_f64() * 1000.0;
                last = now;
                if this
                    .update(cx, |this, cx| this.on_timer(elapsed, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        Self {
            state,
            panes,
            search,
            lots,
            price,
            stop_loss,
            take_profit,
            spread_points,
            leverage_input,
            commission_input,
            stop_out_input,
            time_input,
            scrub: None,
            scrub_bounds: Rc::new(Cell::new(None)),
            account_menu_open: false,
            zone_menu_open: false,
            dialog: None,
            dialog_amount,
            dialog_name,
            dialog_error: None,
            dialog_notice: None,
            instrument_inputs,
            note_input,
            selected_trade: None,
            since_save_ms: 0.0,
            order_choice: OrderChoice::Market,
            api,
            applied_dark: true,
            applied_language: language(),
            focus,
            logo: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../../assets/logo-64.png").to_vec(),
            )),
        }
    }

    /// 快捷键：空格播放 / 暂停，左右方向键后退 / 前进一步，上下方向键加快 / 放慢回放。
    /// 正在输入框里打字时不处理，按键照常进输入框。
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let key = event.keystroke.key.as_str();
        // Esc 关掉弹窗或收起账户列表，在输入框里按也管用。
        let pending_jump = self.state.read(cx).pending_jump.is_some();
        if key == "escape" {
            if self.dialog.is_some() {
                self.close_dialog(window, cx);
            } else if self.cancel_drawing_tools(cx) {
                // 正拿着画线工具：Esc 只是把工具放下。
            } else if pending_jump {
                // 拖过进度线还没确认：Esc 等于点"取消"。
                self.command(json!({"cmd": "jump_cancel"}), cx);
            } else if self.zone_menu_open {
                self.zone_menu_open = false;
                cx.notify();
            } else if self.account_menu_open {
                self.account_menu_open = false;
                cx.notify();
            }
            return;
        }
        if !matches!(key, "space" | "right" | "left" | "up" | "down" | "enter") {
            return;
        }
        // 弹窗开着时不响应回放快捷键。
        if self.dialog.is_some() {
            return;
        }
        // 焦点在任何一个输入框里（包括图表右键菜单里的参数框）都算正在打字。
        let typing = window
            .context_stack()
            .iter()
            .any(|context| context.contains("Input"));
        if typing {
            return;
        }
        match key {
            "space" => self.command(json!({"cmd": "toggle"}), cx),
            "right" => self.command(json!({"cmd": "step"}), cx),
            "left" => self.command(json!({"cmd": "back"}), cx),
            "up" => self.change_speed(1, cx),
            "down" => self.change_speed(-1, cx),
            // 拖过进度线还没确认：回车等于点"确定"。
            "enter" if pending_jump => self.command(json!({"cmd": "jump_confirm"}), cx),
            _ => {}
        }
    }

    fn on_timer(&mut self, elapsed_ms: f64, cx: &mut Context<Self>) {
        let mut requests = Vec::new();
        if let Some(api) = &self.api {
            while let Ok(request) = api.try_recv() {
                requests.push(request);
            }
        }
        let had_requests = !requests.is_empty();
        self.state.update(cx, |state, cx| {
            for request in requests {
                let response = state.execute(&request.body);
                let _ = request.reply.send(response);
            }
            // 窗口被遮住或卡顿后回来，不要一口气补上很长的时间。
            let changed = state.tick(elapsed_ms.min(250.0));
            if had_requests || changed {
                cx.notify();
            }
        });
        self.sync_theme(cx);
        self.since_save_ms += elapsed_ms;
        let quitting = self.state.read(cx).quit_requested;
        if quitting || self.since_save_ms >= AUTOSAVE_INTERVAL_MS {
            self.since_save_ms = 0.0;
            self.state.update(cx, |state, _| {
                state.save_if_dirty();
            });
        }
        if quitting {
            cx.quit();
        }
    }

    /// 让输入框等组件的明暗主题和程序的设置保持一致。
    fn sync_theme(&mut self, cx: &mut Context<Self>) {
        let dark = self.state.read(cx).dark;
        if dark != self.applied_dark {
            self.applied_dark = dark;
            let mode = if dark { ThemeMode::Dark } else { ThemeMode::Light };
            Theme::change(mode, None, cx);
        }
    }

    /// 切换语言后，把输入框里的提示文字换过来。其余文字每次重画时都按当前语言取，不用管。
    fn sync_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if language() == self.applied_language {
            return;
        }
        self.applied_language = language();
        // 接口的监听线程也跟着换。
        set_default_language(language());
        for (input, hint) in [
            (&self.search, SEARCH_HINT),
            (&self.price, PRICE_HINT),
            (&self.stop_loss, UNSET_HINT),
            (&self.take_profit, UNSET_HINT),
            (&self.time_input, TIME_HINT),
            (&self.dialog_name, NAME_HINT),
            (&self.note_input, NOTE_HINT),
        ] {
            input.update(cx, |input, cx| input.set_placeholder(hint.get(), window, cx));
        }
    }

    /// 打开弹窗，并把里面的输入框填成默认值。
    fn open_dialog(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog_error = None;
        self.dialog_notice = None;
        self.account_menu_open = false;
        match dialog {
            Dialog::Reset => {
                self.dialog_amount.update(cx, |input, cx| {
                    input.set_value("10000", window, cx);
                    input.focus(window, cx);
                });
            }
            Dialog::NewAccount => {
                let suggested = self.state.read(cx).next_account_name();
                self.dialog_amount
                    .update(cx, |input, cx| input.set_value("10000", window, cx));
                self.dialog_name.update(cx, |input, cx| {
                    input.set_value(suggested, window, cx);
                    input.focus(window, cx);
                });
            }
            Dialog::Settings => self.load_settings(window, cx),
            Dialog::Instrument => self.load_instrument(window, cx),
            Dialog::Report => {
                self.selected_trade = None;
                self.note_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
            Dialog::Remove(_) => {}
        }
        self.dialog = Some(dialog);
        cx.notify();
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        self.dialog_error = None;
        self.dialog_notice = None;
        // 弹窗里的输入框消失后，把键盘焦点还给主界面，快捷键才继续可用。
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// 打开账户设置弹窗前，把当前账户的设置填进输入框。
    fn load_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = self.state.read(cx).session.account().config.clone();
        let mut fill = |input: &Entity<InputState>, text: String| {
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        };
        if let SpreadMode::Fixed { points } = config.spread {
            fill(&self.spread_points, format_param(points));
        }
        // 杠杆无限时自定义框留空。
        fill(
            &self.leverage_input,
            if config.leverage.is_finite() {
                format_param(config.leverage)
            } else {
                String::new()
            },
        );
        fill(&self.commission_input, format_param(config.commission_per_lot));
        fill(&self.stop_out_input, format_param(config.stop_out_level));
    }

    /// 打开品种规格弹窗前，把当前品种的规格填进输入框。
    fn load_instrument(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let instrument = self.state.read(cx).session.instrument().clone();
        let values = [
            instrument.digits as f64,
            instrument.contract_size,
            instrument.min_lot,
            instrument.lot_step,
            instrument.max_lot,
            instrument.utc_offset_minutes as f64 / 60.0,
        ];
        for (input, value) in self.instrument_inputs.iter().zip(values) {
            let text = format_param(value);
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    /// 品种规格弹窗里第几个框改了：填的是合法数字就立刻生效，不合法就把原因显示在弹窗里。
    fn apply_instrument_field(&mut self, position: usize, cx: &mut Context<Self>) {
        if self.dialog != Some(Dialog::Instrument) {
            return;
        }
        let Ok(Some(value)) = Self::read_number(&self.instrument_inputs[position], cx) else {
            return;
        };
        let mut request = json!({"cmd": "instrument"});
        request[INSTRUMENT_FIELDS[position].0] = json!(value);
        let response = self.execute(request, cx);
        self.dialog_error = (response["ok"] != true).then(|| {
            response["error"]
                .as_str()
                .unwrap_or(pick("设置失败", "Could not apply the setting"))
                .to_string()
        });
    }

    /// 品种规格恢复成程序自带的默认值，并把输入框重新填一遍。
    fn reset_instrument(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.command(json!({"cmd": "instrument", "reset": true}), cx);
        self.load_instrument(window, cx);
        self.dialog_error = None;
    }

    /// 按了 Esc：让各个图表窗格把画线工具放下。返回是不是真的有窗格拿着工具。
    fn cancel_drawing_tools(&mut self, cx: &mut Context<Self>) -> bool {
        let mut cancelled = false;
        for pane in &self.panes {
            cancelled |= pane.update(cx, |pane, cx| pane.cancel_tool(cx));
        }
        cancelled
    }

    /// 报告弹窗里点了一笔交易：选中它，并把它已有的备注填进备注框。
    fn select_trade(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let note = self
            .state
            .read(cx)
            .session
            .account()
            .history()
            .iter()
            .rev()
            .find(|trade| trade.id == id)
            .map(|trade| trade.note.clone())
            .unwrap_or_default();
        self.selected_trade = Some(id);
        self.dialog_error = None;
        self.dialog_notice = None;
        self.note_input.update(cx, |input, cx| {
            input.set_value(note, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// 把备注框里的字存到选中的那笔交易上。
    fn save_note(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_trade else {
            self.dialog_error = Some(pick("先在成交列表里点一笔交易，再写备注", "Click a trade in the list first, then write the note").to_string());
            cx.notify();
            return;
        };
        let text = self.note_input.read(cx).value().to_string();
        let response = self.execute(json!({"cmd": "note", "id": id, "text": text}), cx);
        self.show_dialog_result(&response, tr!("交易 #{id} 的备注已保存", "Note saved on trade #{id}"), cx);
    }

    /// 把当前账户的成交记录和报告导出成 CSV。
    fn export_report(&mut self, cx: &mut Context<Self>) {
        let response = self.execute(json!({"cmd": "export_report"}), cx);
        let message = response["message"].as_str().unwrap_or(pick("已导出", "Exported")).to_string();
        self.show_dialog_result(&response, message, cx);
    }

    /// 弹窗里的一次操作做完了：成功就显示 `success`，失败就显示原因。
    fn show_dialog_result(&mut self, response: &Value, success: String, cx: &mut Context<Self>) {
        if response["ok"] == true {
            self.dialog_error = None;
            self.dialog_notice = Some(success);
        } else {
            self.dialog_notice = None;
            self.dialog_error = Some(
                response["error"]
                    .as_str()
                    .unwrap_or(pick("操作失败", "The action failed"))
                    .to_string(),
            );
        }
        cx.notify();
    }

    /// 账户设置弹窗里某个数字框改了：填的是合法数字就立刻生效，不合法就把原因显示在弹窗里。
    /// 框还空着或没输完时先不动。
    fn apply_setting(&mut self, setting: Setting, cx: &mut Context<Self>) {
        if self.dialog != Some(Dialog::Settings) {
            return;
        }
        let input = match setting {
            Setting::SpreadPoints => &self.spread_points,
            Setting::Leverage => &self.leverage_input,
            Setting::Commission => &self.commission_input,
            Setting::StopOut => &self.stop_out_input,
        };
        let Ok(Some(value)) = Self::read_number(input, cx) else {
            return;
        };
        let request = match setting {
            Setting::SpreadPoints => {
                // 现在用的是数据自带的点差时，改这个数字先不生效，等用户点"固定"。
                let fixed = matches!(
                    self.state.read(cx).session.account().config.spread,
                    SpreadMode::Fixed { .. }
                );
                if !fixed {
                    return;
                }
                json!({"cmd": "spread", "points": value})
            }
            Setting::Leverage => json!({"cmd": "leverage", "value": value}),
            Setting::Commission => json!({"cmd": "commission", "value": value}),
            Setting::StopOut => json!({"cmd": "stop_out", "value": value}),
        };
        let response = self.execute(request, cx);
        self.dialog_error = (response["ok"] != true).then(|| {
            response["error"]
                .as_str()
                .unwrap_or(pick("设置失败", "Could not apply the setting"))
                .to_string()
        });
    }

    /// 弹窗里点了"确定"。成功就关掉弹窗，失败则把原因显示在弹窗里。
    fn confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog else { return };
        // 账户设置是改一项生效一项，报告只是看；它们的按钮都只是关掉弹窗。
        if matches!(dialog, Dialog::Settings | Dialog::Report | Dialog::Instrument) {
            self.close_dialog(window, cx);
            return;
        }
        // 金额框留空就用默认的 10000。
        let amount = match Self::read_number(&self.dialog_amount, cx) {
            Ok(Some(amount)) => amount,
            Ok(None) => 10_000.0,
            Err(()) if matches!(dialog, Dialog::Remove(_)) => 10_000.0,
            Err(()) => {
                self.dialog_error = Some(pick("金额要填一个数字", "The amount must be a number").to_string());
                cx.notify();
                return;
            }
        };
        let request = match dialog {
            Dialog::Reset => json!({"cmd": "reset", "balance": amount}),
            Dialog::NewAccount => {
                let name = self.dialog_name.read(cx).value().trim().to_string();
                let mut request = json!({"cmd": "account_add", "balance": amount});
                if !name.is_empty() {
                    request["name"] = json!(name);
                }
                request
            }
            Dialog::Remove(index) => json!({"cmd": "account_remove", "index": index + 1}),
            // 上面已经提前返回了，这里只是为了把所有情况列全。
            Dialog::Settings | Dialog::Report | Dialog::Instrument => return,
        };
        let response = self.execute(request, cx);
        if response["ok"] == true {
            self.close_dialog(window, cx);
        } else {
            self.dialog_error = Some(
                response["error"]
                    .as_str()
                    .unwrap_or(pick("操作失败", "The action failed"))
                    .to_string(),
            );
            cx.notify();
        }
    }

    /// 执行一条命令并返回应答。
    fn execute(&mut self, request: Value, cx: &mut Context<Self>) -> Value {
        let response = self.state.update(cx, |state, cx| {
            let response = state.execute(&request);
            cx.notify();
            response
        });
        self.sync_theme(cx);
        response
    }

    fn command(&mut self, request: Value, cx: &mut Context<Self>) {
        self.execute(request, cx);
    }

    fn set_status(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let message = message.into();
        self.state.update(cx, |state, cx| {
            state.status = message;
            cx.notify();
        });
    }

    /// 读一个输入框里的数字。空着返回 `Ok(None)`，填了但不是数字返回 `Err`。
    fn read_number(input: &Entity<InputState>, cx: &Context<Self>) -> Result<Option<f64>, ()> {
        let text = input.read(cx).value();
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        text.parse::<f64>().map(Some).map_err(|_| ())
    }

    fn submit_order(&mut self, side: Side, cx: &mut Context<Self>) {
        let Ok(Some(lots)) = Self::read_number(&self.lots, cx) else {
            self.set_status(pick("失败：手数要填一个数字", "Failed: lots must be a number"), cx);
            return;
        };
        let (Ok(stop_loss), Ok(take_profit), Ok(price)) = (
            Self::read_number(&self.stop_loss, cx),
            Self::read_number(&self.take_profit, cx),
            Self::read_number(&self.price, cx),
        ) else {
            self.set_status(pick("失败：价格要填数字，不设就留空", "Failed: prices must be numbers; leave a field empty to skip it"), cx);
            return;
        };
        let side_name = match side {
            Side::Buy => "buy",
            Side::Sell => "sell",
        };
        let command = match self.order_choice {
            OrderChoice::Market => side_name.to_string(),
            OrderChoice::Limit => format!("{side_name}_limit"),
            OrderChoice::Stop => format!("{side_name}_stop"),
        };
        let mut request = json!({"cmd": command, "lots": lots});
        if let Some(stop_loss) = stop_loss {
            request["sl"] = json!(stop_loss);
        }
        if let Some(take_profit) = take_profit {
            request["tp"] = json!(take_profit);
        }
        if self.order_choice != OrderChoice::Market {
            let Some(price) = price else {
                self.set_status(pick("失败：挂单要填挂单价", "Failed: a pending order needs a price"), cx);
                return;
            };
            request["price"] = json!(price);
        }
        self.command(request, cx);
    }

    fn change_speed(&mut self, direction: i32, cx: &mut Context<Self>) {
        let current = self.state.read(cx).session.clock().speed;
        let index = SPEEDS
            .iter()
            .position(|&speed| speed >= current)
            .unwrap_or(SPEEDS.len() - 1) as i32;
        let next = (index + direction).clamp(0, SPEEDS.len() as i32 - 1) as usize;
        self.command(json!({"cmd": "speed", "value": SPEEDS[next]}), cx);
    }

    fn import_csv(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(pick("选择 tick 的 CSV 文件", "Choose a tick CSV file").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let path = path.to_string_lossy().to_string();
            let _ = this.update(cx, |this, cx| {
                this.command(json!({"cmd": "import", "path": path}), cx);
            });
        })
        .detach();
    }

    // ---- 各个区域 ----

    fn toolbar(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let session = &state.session;
        let playing = session.is_playing();
        let unit = session.clock().unit;
        let speed = session.clock().speed;
        let layout = state.layout;
        let time = session
            .current_time_ms()
            .map_or_else(|| "--".to_string(), |time_ms| state.display_time(time_ms));
        let progress = session.progress();
        let blind = state.blind;

        let logo = div()
            .flex()
            .items_center()
            .gap_2()
            .child(img(self.logo.clone()).w(px(20.0)).h(px(20.0)))
            .child(div().text_sm().child("Pricelapse"));

        let separator = || div().w(px(1.0)).h_4().mx_1().bg(palette.border);

        let mut bar = div()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .py_1()
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .child(logo)
            .child(separator())
            .child(
                button("back", pick("后退", "Back"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.command(json!({"cmd": "back"}), cx),
                )),
            )
            .child(
                button("toggle", if playing { pick("暂停", "Pause") } else { pick("播放", "Play") }, playing, palette).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "toggle"}), cx)
                    }),
                ),
            )
            .child(
                button("step", pick("前进", "Step"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.command(json!({"cmd": "step"}), cx),
                )),
            )
            .child(separator())
            .child(
                button("unit-tick", pick("逐 tick", "Tick"), unit == StepUnit::Tick, palette).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "unit", "value": "tick"}), cx)
                    }),
                ),
            )
            .child(
                button("unit-minute", pick("逐分钟", "Minute"), unit == StepUnit::Minute, palette).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "unit", "value": "minute"}), cx)
                    }),
                ),
            )
            .child(separator())
            .child(div().text_xs().text_color(palette.muted).child(pick("速度", "Speed")))
            .child(
                button("slower", "－", false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.change_speed(-1, cx),
                )),
            )
            .child(
                div()
                    .w(px(52.0))
                    .text_xs()
                    .flex()
                    .justify_center()
                    .child(format!("{speed}×")),
            )
            .child(
                button("faster", "＋", false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.change_speed(1, cx),
                )),
            )
            .child(separator())
            .child(div().text_xs().child(time))
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(format!("{:.1}%", progress * 100.0)),
            )
            // 跳到指定的时间：填好按回车，或者点"跳转"。
            .child(div().w(px(184.0)).child(Input::new(&self.time_input)))
            .child(
                button("jump", pick("跳转", "Go"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| this.jump_to_time(window, cx),
                )),
            )
            // 随机挑一段行情重新开始；盲测打开时界面上不显示日期。
            .child(
                button("random-start", pick("随机起点", "Random"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "random_start"}), cx)
                    },
                )),
            )
            .child(
                button("blind", pick("盲测", "Blind"), blind, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.command(json!({"cmd": "blind"}), cx),
                )),
            )
            .child(div().flex_1())
            .child(div().text_xs().text_color(palette.muted).child(pick("窗格", "Panes")));

        for panes in [1usize, 2, 4] {
            bar = bar.child(
                button(("layout", panes), panes.to_string(), layout == panes, palette).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "layout", "panes": panes}), cx)
                    }),
                ),
            );
        }
        bar.child(separator())
            .child(
                button("grid", pick("网格", "Grid"), state.grid, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.command(json!({"cmd": "grid"}), cx),
                )),
            )
            .child(
                button(
                    "colors",
                    if state.red_rises { pick("红涨绿跌", "Red up") } else { pick("绿涨红跌", "Green up") },
                    false,
                    palette,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.command(json!({"cmd": "candle_colors"}), cx)
                })),
            )
            .child(
                button("theme", if state.dark { pick("深色", "Dark") } else { pick("浅色", "Light") }, false, palette).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "theme"}), cx)
                    }),
                ),
            )
            .child(
                // 按钮上写的是点了之后换成哪种语言，看不懂当前语言的人也认得出来。
                button("language", pick("English", "中文"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.command(json!({"cmd": "language"}), cx),
                )),
            )
    }

    /// 工具栏下面的进度条：整份数据从头到尾，亮的部分是已经放过的。
    /// 在上面按住拖动（或直接点一下），松手就跳到那个位置。
    fn scrubber(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let session = &state.session;
        let progress = session.progress();
        let pending = state.pending_jump;
        let date = |time_ms: i64| state.zone.format(time_ms)[..10].to_string();
        let (start_label, end_label) = match session.time_range() {
            // 盲测时两头不写日期。
            Some(_) if state.blind => (pick("开头", "Start").to_string(), pick("结尾", "End").to_string()),
            Some((first, last)) => (date(first), date(last)),
            None => (String::new(), String::new()),
        };
        let hint = match (self.scrub, pending) {
            (Some(fraction), _) => tr!(
                "松手：{}", "Release: {}",
                session
                    .time_at_progress(fraction)
                    .map_or("--".to_string(), |time_ms| state.display_time(time_ms))
            ),
            (None, Some(time_ms)) => {
                tr!("回到 {} 重新回放？", "Go back to {} and replay?", state.display_time(time_ms))
            }
            (None, None) => pick("按住进度条拖动，可以回到之前的时间重新放", "Drag the bar to go back to an earlier time and replay").to_string(),
        };

        let bounds_cell = self.scrub_bounds.clone();
        // 拖动中显示鼠标的位置；拖完还没确认时显示打算回到的位置。
        let preview = self
            .scrub
            .or_else(|| pending.map(|time_ms| session.progress_at_time(time_ms)));
        let track = palette.control;
        let played = palette.accent;
        let marker = palette.text;
        let bar = div()
            .id("scrubber")
            .flex_1()
            .h(px(16.0))
            .cursor_pointer()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        bounds_cell.set(Some(bounds));
                        let x = f64::from(bounds.origin.x);
                        let y = f64::from(bounds.origin.y);
                        let width = f64::from(bounds.size.width);
                        let height = f64::from(bounds.size.height);
                        let middle = y + height / 2.0 - 2.0;
                        window.paint_quad(fill(rect(x, middle, width, 4.0), track));
                        window.paint_quad(fill(rect(x, middle, width * progress, 4.0), played));
                        // 当前回放位置
                        window.paint_quad(fill(
                            rect(x + width * progress - 1.5, y + 2.0, 3.0, height - 4.0),
                            marker,
                        ));
                        // 拖动时：松手会跳到的位置
                        if let Some(fraction) = preview {
                            window.paint_quad(fill(
                                rect(x + width * fraction - 1.5, y, 3.0, height),
                                played,
                            ));
                        }
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.scrub = this.scrub_fraction(event.position);
                    cx.notify();
                }),
            );

        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .text_xs()
            .child(div().text_color(palette.muted).child(start_label))
            .child(bar)
            .child(div().text_color(palette.muted).child(end_label))
            .child(
                div()
                    .w(px(300.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_color(if self.scrub.is_some() || pending.is_some() {
                                palette.text
                            } else {
                                palette.muted
                            })
                            .child(hint),
                    )
                    // 拖完之后在这里点"确定"才真正跳过去（图上那条线旁边也有同样的按钮）。
                    .when(pending.is_some() && self.scrub.is_none(), |row| {
                        row.child(div().flex_1())
                            .child(
                                button("jump-cancel", pick("取消", "Cancel"), false, palette).on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.command(json!({"cmd": "jump_cancel"}), cx)
                                    }),
                                ),
                            )
                            .child(
                                button("jump-confirm", pick("确定", "OK"), true, palette).on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.command(json!({"cmd": "jump_confirm"}), cx)
                                    }),
                                ),
                            )
                    }),
            )
    }

    /// 鼠标的横坐标落在进度条的什么位置（0 到 1）。
    fn scrub_fraction(&self, position: gpui::Point<Pixels>) -> Option<f64> {
        let bounds = self.scrub_bounds.get()?;
        let width = f64::from(bounds.size.width);
        if width <= 0.0 {
            return None;
        }
        let offset = f64::from(position.x) - f64::from(bounds.origin.x);
        Some((offset / width).clamp(0.0, 1.0))
    }

    /// 跳到工具栏时间框里填的时间。
    fn jump_to_time(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.time_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            self.set_status(pick("失败：先填要跳到的时间，例如 2024-01-12 09:30", "Failed: enter the time to jump to first, for example 2024-01-12 09:30"), cx);
            return;
        }
        self.command(json!({"cmd": "seek", "time": text}), cx);
        // 跳完把键盘焦点还给主界面，这样马上可以按空格播放。
        window.focus(&self.focus, cx);
    }

    fn sidebar(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let instrument = state.session.instrument().clone();
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut list = div()
            .id("symbol-list")
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let mut shown = 0;
        for (index, dataset) in state.datasets.iter().enumerate() {
            let matches = query.is_empty()
                || dataset.symbol.to_lowercase().contains(&query)
                || dataset.label().to_lowercase().contains(&query);
            if !matches {
                continue;
            }
            shown += 1;
            let selected = index == state.current_dataset;
            list = list.child(
                div()
                    .id(("dataset", index))
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if selected {
                        palette.selected
                    } else {
                        palette.control
                    })
                    .text_color(if selected {
                        palette.on_color
                    } else {
                        palette.text
                    })
                    .hover(|style| style.opacity(0.85))
                    .child(div().text_sm().child(dataset.symbol.clone()))
                    .child(div().text_xs().opacity(0.7).child(dataset.label()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "symbol", "index": index}), cx)
                    })),
            );
        }
        if shown == 0 {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(pick("没有匹配的标的", "No matching symbols")),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(220.0))
            .flex_shrink_0()
            .p_2()
            .bg(palette.panel)
            .border_r_1()
            .border_color(palette.border)
            .child(div().text_xs().text_color(palette.muted).child(pick("标的", "Symbols")))
            .child(Input::new(&self.search))
            .child(list)
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(tr!(
                        "{}：{} 位小数，一手 {}", "{}: {} decimals, {} per lot",
                        instrument.symbol,
                        instrument.digits,
                        format_param(instrument.contract_size)
                    )),
            )
            .child(
                button("instrument-open", pick("品种规格…", "Instrument…"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.open_dialog(Dialog::Instrument, window, cx)
                    },
                )),
            )
            .child(
                button("import", pick("导入 tick CSV…", "Import tick CSV…"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.import_csv(cx),
                )),
            )
    }

    fn chart_area(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let layout = self.state.read(cx).layout;
        let pane = |index: usize| -> AnyElement {
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(self.panes[index].clone())
                .into_any_element()
        };
        let row = |indices: &[usize]| {
            let mut row = div().flex().flex_1().min_h_0().min_w_0();
            for &index in indices {
                row = row.child(pane(index));
            }
            row
        };
        let area = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(palette.background)
            // 点一下图表就把键盘焦点从输入框拿回来，这样空格等快捷键马上可用。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                }),
            );
        match layout {
            4 => area.child(row(&[0, 1])).child(row(&[2, 3])),
            2 => area.child(row(&[0, 1])),
            _ => area.child(row(&[0])),
        }
    }

    fn labeled_input(label: &'static str, input: &Entity<InputState>, palette: &Palette) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(52.0))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(label),
            )
            .child(div().flex_1().min_w_0().child(Input::new(input)))
    }

    fn order_panel(&self, palette: &Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let state = self.state.read(cx);
        let session = &state.session;
        let account = session.account();
        let instrument = session.instrument();
        let digits = instrument.digits as usize;
        let config = account.config.clone();
        let quote = account.quote();
        let choice = self.order_choice;

        let price_text = |price: Option<f64>| {
            price.map_or("--".to_string(), |price| format!("{price:.digits$}"))
        };
        let spread_points = quote.map_or("--".to_string(), |quote| {
            tr!("{:.0} 点", "{:.0} pts", quote.spread() / instrument.point)
        });

        let quote_box = div()
            .flex()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .p_2()
                    .rounded_md()
                    .bg(palette.control)
                    .child(div().text_xs().text_color(palette.muted).child(pick("卖出价 bid", "Bid (sell at)")))
                    .child(div().text_color(palette.sell).child(price_text(quote.map(|q| q.bid)))),
            )
            .child(
                div()
                    .flex_1()
                    .p_2()
                    .rounded_md()
                    .bg(palette.control)
                    .child(div().text_xs().text_color(palette.muted).child(pick("买入价 ask", "Ask (buy at)")))
                    .child(div().text_color(palette.buy).child(price_text(quote.map(|q| q.ask)))),
            );

        let mut kinds = div().flex().gap_1();
        for (id, label, value) in [
            ("kind-market", pick("市价", "Market"), OrderChoice::Market),
            ("kind-limit", pick("限价挂单", "Limit"), OrderChoice::Limit),
            ("kind-stop", pick("突破挂单", "Stop"), OrderChoice::Stop),
        ] {
            kinds = kinds.child(button(id, label, choice == value, palette).on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.order_choice = value;
                    cx.notify();
                }),
            ));
        }

        let mut form = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(kinds)
            .child(Self::labeled_input(pick("手数", "Lots"), &self.lots, palette));
        if choice != OrderChoice::Market {
            form = form.child(Self::labeled_input(pick("挂单价", "Price"), &self.price, palette));
        }
        form = form
            .child(Self::labeled_input(pick("止损价", "SL"), &self.stop_loss, palette))
            .child(Self::labeled_input(pick("止盈价", "TP"), &self.take_profit, palette))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        action_button("buy", pick("买入", "Buy"), palette.buy, palette).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.submit_order(Side::Buy, cx),
                        )),
                    )
                    .child(
                        action_button("sell", pick("卖出", "Sell"), palette.sell, palette).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.submit_order(Side::Sell, cx)
                            }),
                        ),
                    ),
            );

        let account_box = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(field_row(pick("余额", "Balance"), money(account.balance()), palette))
            .child(field_row(pick("净值", "Equity"), money(account.equity()), palette))
            .child(field_row(
                pick("浮动盈亏", "Floating P/L"),
                signed_money(account.floating_profit()),
                palette,
            ))
            .child(field_row(pick("已用保证金", "Used margin"), money(account.margin()), palette))
            .child(field_row(pick("可用保证金", "Free margin"), money(account.free_margin()), palette))
            .child(field_row(
                pick("保证金比例", "Margin level"),
                account
                    .margin_level()
                    .map_or("--".to_string(), |level| format!("{level:.0}%")),
                palette,
            ));

        let mut positions = div().flex().flex_col().gap_1();
        if account.positions().is_empty() {
            positions = positions.child(div().text_xs().text_color(palette.muted).child(pick("没有持仓", "No open positions")));
        }
        for position in account.positions() {
            let id = position.id;
            let profit = account.position_profit(position);
            let locked = account.is_position_locked(position);
            let side = match position.side {
                Side::Buy => (pick("多", "Long"), palette.buy),
                Side::Sell => (pick("空", "Short"), palette.sell),
            };
            let stops = tr!(
                "止损 {}  止盈 {}", "SL {}  TP {}",
                price_text(position.stop_loss),
                price_text(position.take_profit)
            );
            positions = positions.child(
                div()
                    .p_1()
                    .rounded_sm()
                    .bg(palette.control)
                    .text_xs()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().text_color(side.1).child(side.0))
                            .child(tr!(
                                "#{id}  {} 手 @ {:.digits$}", "#{id}  {} lots @ {:.digits$}",
                                position.lots, position.open_price
                            ))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_color(if profit >= 0.0 {
                                        palette.buy
                                    } else {
                                        palette.sell
                                    })
                                    .child(signed_money(profit)),
                            )
                            .child(
                                button(
                                    ("close", id as usize),
                                    if locked { pick("T+1 锁定", "T+1 locked") } else { pick("平仓", "Close") },
                                    false,
                                    palette,
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.command(json!({"cmd": "close", "id": id}), cx)
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().text_color(palette.muted).child(stops))
                            .child(div().flex_1())
                            .child(
                                // 把上面"止损价""止盈价"两个框里的值套用到这笔持仓；留空表示取消。
                                button(("modify", id as usize), pick("套用止损止盈", "Apply SL/TP"), false, palette)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, _, cx| {
                                            match (
                                                Self::read_number(&this.stop_loss, cx),
                                                Self::read_number(&this.take_profit, cx),
                                            ) {
                                                (Ok(stop_loss), Ok(take_profit)) => this.command(
                                                    json!({
                                                        "cmd": "modify",
                                                        "id": id,
                                                        "sl": stop_loss,
                                                        "tp": take_profit,
                                                    }),
                                                    cx,
                                                ),
                                                _ => this.set_status(
                                                    pick("失败：止损价、止盈价要填数字，不设就留空", "Failed: stop loss and take profit must be numbers; leave empty to skip"),
                                                    cx,
                                                ),
                                            }
                                        },
                                    )),
                            ),
                    ),
            );
        }

        let mut orders_header = div()
            .flex()
            .items_center()
            .gap_1()
            .pt_2()
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(tr!("订单列表（{}）", "Positions ({})", account.positions().len())),
            )
            .child(div().flex_1());
        if !account.positions().is_empty() {
            for (id, label, filter) in [
                ("close-all", pick("全部平仓", "Close all"), "all"),
                ("close-profit", pick("平盈利", "Winners"), "profit"),
                ("close-loss", pick("平亏损", "Losers"), "loss"),
            ] {
                orders_header = orders_header.child(button(id, label, false, palette).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "close_all", "filter": filter}), cx)
                    }),
                ));
            }
        }

        let mut pending = div().flex().flex_col().gap_1();
        for order in account.pending() {
            let id = order.id;
            let side = match order.side {
                Side::Buy => pick("买", "Buy "),
                Side::Sell => pick("卖", "Sell "),
            };
            let kind = match order.kind {
                OrderKind::Limit { .. } => pick("限价", "limit"),
                _ => pick("突破", "stop"),
            };
            pending = pending.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .p_1()
                    .rounded_sm()
                    .bg(palette.control)
                    .text_xs()
                    .child(tr!(
                        "#{id}  {side}{kind}  {} 手 @ {:.digits$}", "#{id}  {side}{kind}  {} lots @ {:.digits$}",
                        order.lots,
                        order.price()
                    ))
                    .child(div().flex_1())
                    .child(button(("cancel", id as usize), pick("撤单", "Cancel"), false, palette).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.command(json!({"cmd": "cancel", "id": id}), cx)
                        }),
                    )),
            );
        }

        // ---- 最上面一行：当前账户（点开可以切换），右边是设置和重置 ----
        let account_count = session.account_count();
        let active_account = session.active_account();
        let menu_open = self.account_menu_open;
        let account_header = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id("account-select")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(palette.control)
                    .hover(|style| style.opacity(0.85))
                    .child(
                        div()
                            .text_sm()
                            .overflow_hidden()
                            .child(session.account_name().to_string()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(palette.muted)
                            .child(if menu_open {
                                pick("收起", "Hide").to_string()
                            } else {
                                tr!("切换（{account_count}）", "Switch ({account_count})")
                            }),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.account_menu_open = !this.account_menu_open;
                        cx.notify();
                    })),
            )
            .child(
                button("settings-open", pick("账户设置", "Settings"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.open_dialog(Dialog::Settings, window, cx)
                    },
                )),
            )
            .child(
                button("reset-open", pick("重置账户", "Reset"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| this.open_dialog(Dialog::Reset, window, cx),
                )),
            );

        // ---- 账户列表：点开才显示 ----
        let mut account_list = div().flex().flex_col().gap_1();
        if menu_open {
            for (index, (name, listed)) in session.accounts().enumerate() {
                let selected = index == active_account;
                let mut row = div()
                    .id(("account", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_xs()
                    .bg(if selected {
                        palette.selected
                    } else {
                        palette.control
                    })
                    .text_color(if selected {
                        palette.on_color
                    } else {
                        palette.text
                    })
                    .hover(|style| style.opacity(0.85))
                    .child(div().child(name.to_string()))
                    .child(div().flex_1())
                    .child(
                        div()
                            .opacity(0.8)
                            .child(tr!("净值 {}", "Equity {}", money(listed.equity()))),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.account_menu_open = false;
                        this.command(json!({"cmd": "account_switch", "index": index + 1}), cx);
                    }));
                if account_count > 1 {
                    row = row.child(
                        button(("account-remove", index), pick("删除", "Delete"), false, palette).on_click(
                            cx.listener(move |this, _: &ClickEvent, window, cx| {
                                // 点的是"删除"，不要顺带触发这一行的"切换"。
                                cx.stop_propagation();
                                this.open_dialog(Dialog::Remove(index), window, cx);
                            }),
                        ),
                    );
                }
                account_list = account_list.child(row);
            }
            account_list = account_list.child(
                button("account-new", pick("＋ 新建账户", "＋ New account"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.open_dialog(Dialog::NewAccount, window, cx)
                    },
                )),
            );
        }

        // 按现在的可用保证金和杠杆最多能开多少手，显示在手数框下面。
        let max_buy = account.max_lots(Side::Buy);
        let max_sell = account.max_lots(Side::Sell);
        let leverage_text = if config.leverage.is_finite() {
            tr!("杠杆 1:{}", "Leverage 1:{}", format_param(config.leverage))
        } else {
            pick("杠杆无限", "Unlimited leverage").to_string()
        };
        let capacity = div()
            .text_xs()
            .text_color(palette.muted)
            .child(tr!(
                "{leverage_text}，最多可买 {max_buy:.2} 手、可卖 {max_sell:.2} 手", "{leverage_text}, max buy {max_buy:.2} / sell {max_sell:.2} lots"
            ));

        // ---- 交易报告：面板里放最常看的几项，其余在"详细报告"里 ----
        let report = state.report();
        let record = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(field_row(
                pick("已平仓", "Closed trades"),
                tr!(
                    "{} 笔（赚 {} / 亏 {}）", "{} ({} won / {} lost)",
                    report.trades, report.wins, report.losses
                ),
                palette,
            ))
            .child(field_row(pick("胜率", "Win rate"), percent_text(report.win_rate), palette))
            .child(field_row(
                pick("净盈亏", "Net profit"),
                tr!(
                    "{}（{:+.2}%）", "{} ({:+.2}%)",
                    signed_money(report.net_profit),
                    report.return_percent
                ),
                palette,
            ))
            .child(field_row(pick("盈利因子", "Profit factor"), ratio_text(report.profit_factor), palette))
            .child(field_row(pick("盈亏比", "Payoff ratio"), ratio_text(report.payoff_ratio), palette))
            .child(field_row(
                pick("最大回撤", "Max drawdown"),
                tr!(
                    "{}（{:.2}%）", "{} ({:.2}%)",
                    money(report.max_drawdown),
                    report.max_drawdown_percent
                ),
                palette,
            ));
        let record_header = div()
            .flex()
            .items_center()
            .pt_2()
            .child(div().text_xs().text_color(palette.muted).child(pick("交易报告", "Report")))
            .child(div().flex_1())
            .child(
                button("report-open", pick("详细报告", "Full report"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.open_dialog(Dialog::Report, window, cx)
                    },
                )),
            );

        div()
            .id("order-panel")
            .flex()
            .flex_col()
            .gap_2()
            .w(px(300.0))
            .flex_shrink_0()
            .p_2()
            .overflow_y_scroll()
            .bg(palette.panel)
            .border_l_1()
            .border_color(palette.border)
            .child(account_header)
            .when(menu_open, |panel| panel.child(account_list))
            .child(account_box)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .pt_2()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(pick("下单", "Order"))
                    .child(tr!("点差 {spread_points}", "Spread {spread_points}")),
            )
            .child(quote_box)
            .child(capacity)
            .child(form)
            .child(orders_header)
            .child(positions)
            .when(!account.pending().is_empty(), |panel| {
                panel
                    .child(section_title(pick("挂单", "Pending orders"), palette))
                    .child(pending)
            })
            .child(record_header)
            .child(record)
    }

    /// 详细交易报告：全部统计项，加上最近的成交明细。
    fn report_body(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let account = state.session.account();
        let digits = state.session.instrument().digits as usize;
        let report = state.report();
        let optional_money = |value: Option<f64>| value.map_or("--".to_string(), money);
        let side_rate = |trades: usize, wins: usize| {
            if trades == 0 {
                pick("0 笔", "0").to_string()
            } else {
                tr!(
                    "{trades} 笔，胜率 {:.0}%", "{trades}, win rate {:.0}%",
                    wins as f64 / trades as f64 * 100.0
                )
            }
        };
        let holding = report.average_holding_ms.map_or("--".to_string(), |ms| {
            let minutes = ms / 60_000;
            if minutes >= 60 {
                tr!("{} 小时 {} 分", "{} h {} min", minutes / 60, minutes % 60)
            } else if minutes >= 1 {
                tr!("{minutes} 分 {} 秒", "{minutes} min {} s", ms / 1000 % 60)
            } else {
                tr!("{} 秒", "{} s", ms / 1000)
            }
        });

        let column = || div().flex().flex_col().gap_1().flex_1().min_w_0();
        let left = column()
            .child(field_row(pick("已平仓", "Closed trades"), tr!("{} 笔", "{}", report.trades), palette))
            .child(field_row(
                pick("赚 / 亏 / 平", "Won / lost / even"),
                format!("{} / {} / {}", report.wins, report.losses, report.breakeven),
                palette,
            ))
            .child(field_row(pick("胜率", "Win rate"), percent_text(report.win_rate), palette))
            .child(field_row(pick("净盈亏", "Net profit"), signed_money(report.net_profit), palette))
            .child(field_row(
                pick("收益率", "Return"),
                format!("{:+.2}%", report.return_percent),
                palette,
            ))
            .child(field_row(pick("总盈利", "Gross profit"), money(report.gross_profit), palette))
            .child(field_row(pick("总亏损", "Gross loss"), money(report.gross_loss), palette))
            .child(field_row(pick("盈利因子", "Profit factor"), ratio_text(report.profit_factor), palette))
            .child(field_row(pick("手续费合计", "Total commission"), money(report.commission), palette));
        let right = column()
            .child(field_row(pick("平均盈利", "Average win"), optional_money(report.average_win), palette))
            .child(field_row(pick("平均亏损", "Average loss"), optional_money(report.average_loss), palette))
            .child(field_row(pick("盈亏比", "Payoff ratio"), ratio_text(report.payoff_ratio), palette))
            .child(field_row(
                pick("平均每笔", "Average per trade"),
                report.expectancy.map_or("--".to_string(), signed_money),
                palette,
            ))
            .child(field_row(pick("最大单笔盈利", "Largest win"), optional_money(report.largest_win), palette))
            .child(field_row(pick("最大单笔亏损", "Largest loss"), optional_money(report.largest_loss), palette))
            .child(field_row(
                pick("最大回撤", "Max drawdown"),
                tr!(
                    "{}（{:.2}%）", "{} ({:.2}%)",
                    money(report.max_drawdown),
                    report.max_drawdown_percent
                ),
                palette,
            ))
            .child(field_row(
                pick("最多连赚 / 连亏", "Longest win / loss streak"),
                format!(
                    "{} / {}",
                    report.max_consecutive_wins, report.max_consecutive_losses
                ),
                palette,
            ))
            .child(field_row(pick("平均持仓", "Average holding time"), holding, palette));
        let breakdown = column()
            .child(field_row(
                pick("多单", "Long trades"),
                side_rate(report.long_trades, report.long_wins),
                palette,
            ))
            .child(field_row(
                pick("空单", "Short trades"),
                side_rate(report.short_trades, report.short_wins),
                palette,
            ))
            .child(field_row(
                pick("平仓方式", "Exits"),
                tr!(
                    "止盈 {}  止损 {}  手动 {}  强平 {}", "TP {}  SL {}  manual {}  stop-out {}",
                    report.closed_by_take_profit,
                    report.closed_by_stop_loss,
                    report.closed_manually,
                    report.closed_by_stop_out
                ),
                palette,
            ));

        // 最近的成交，新的在上面。
        let mut trades = div()
            .id("report-trades")
            .flex()
            .flex_col()
            .gap_1()
            .max_h(px(132.0))
            .overflow_y_scroll();
        let history = account.history();
        if history.is_empty() {
            trades = trades.child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(pick("还没有平仓的交易。", "No closed trades yet.")),
            );
        }
        let selected = self.selected_trade;
        let selected_color = palette.control;
        for (row, trade) in history.iter().rev().take(50).enumerate() {
            let (side, color) = match trade.side {
                Side::Buy => (pick("多", "Long"), palette.buy),
                Side::Sell => (pick("空", "Short"), palette.sell),
            };
            let id = trade.id;
            trades = trades.child(
                div()
                    .id(("report-trade", row))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_xs()
                    .when(selected == Some(id), |row| row.bg(selected_color))
                    .hover(move |style| style.bg(selected_color))
                    // 点一笔交易：选中它，下面的备注框就是写给它的。
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.select_trade(id, window, cx)
                    }))
                    .child(div().w(px(32.0)).flex_shrink_0().text_color(color).child(side))
                    .child(
                        div()
                            .w(px(150.0))
                            .flex_shrink_0()
                            .text_color(palette.muted)
                            .child(state.display_time(trade.close_time_ms)),
                    )
                    .child(div().w(px(150.0)).flex_shrink_0().child(tr!(
                        "{} 手 {:.digits$} → {:.digits$}", "{} lots {:.digits$} → {:.digits$}",
                        trade.lots, trade.open_price, trade.close_price
                    )))
                    .child(
                        div()
                            .w(px(80.0))
                            .flex_shrink_0()
                            .text_color(palette.muted)
                            .child(trade.reason.label()),
                    )
                    // 备注：一行放不下就截掉，完整的在备注框和导出的文件里。
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(palette.muted)
                            .child(trade.note.clone()),
                    )
                    .child(
                        div()
                            .text_color(if trade.profit >= 0.0 {
                                palette.buy
                            } else {
                                palette.sell
                            })
                            .child(signed_money(trade.profit)),
                    ),
            );
        }

        let curve = Self::equity_chart(state.equity_curve(), palette);
        let note_label = match selected {
            Some(id) => tr!("备注 #{id}", "Note #{id}"),
            None => pick("备注", "Note").to_string(),
        };
        let note_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(64.0))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(note_label),
            )
            .child(div().flex_1().min_w_0().child(Input::new(&self.note_input)))
            .child(
                button("note-save", pick("保存备注", "Save note"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.save_note(cx),
                )),
            )
            .child(
                button("report-export", pick("导出 CSV", "Export CSV"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| this.export_report(cx),
                )),
            );

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().gap_4().child(left).child(right))
            .child(breakdown)
            .child(curve)
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(pick("最近的成交（最多显示 50 笔）。点一笔可以给它写备注。", "Recent trades (up to 50). Click one to write a note on it.")),
            )
            .child(trades)
            .child(note_row)
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(pick("回放往回跳时被取消的未平仓订单不计入报告。", "Open orders cancelled by a backward jump are not counted in the report.")),
            )
    }

    /// 资金曲线：从初始资金开始，每平掉一笔往右走一格。虚线是初始资金的位置。
    fn equity_chart(points: Vec<(i64, f64)>, palette: &Palette) -> Div {
        let initial = points.first().map_or(0.0, |point| point.1);
        let last = points.last().map_or(initial, |point| point.1);
        let low = points.iter().map(|point| point.1).fold(f64::MAX, f64::min);
        let high = points.iter().map(|point| point.1).fold(f64::MIN, f64::max);
        let label = if points.len() < 2 {
            pick("资金曲线：平掉第一笔之后这里会画出来", "Equity curve: it appears after the first closed trade").to_string()
        } else {
            tr!(
                "资金曲线：{} → {}（最高 {}，最低 {}）", "Equity curve: {} → {} (high {}, low {})",
                money(initial),
                money(last),
                money(high),
                money(low)
            )
        };
        let line = if last >= initial {
            palette.buy
        } else {
            palette.sell
        };
        let baseline = palette.muted.opacity(0.6);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xs().text_color(palette.muted).child(label))
            .child(
                div()
                    .h(px(88.0))
                    .w_full()
                    .rounded_sm()
                    .bg(palette.background)
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                let left = f64::from(bounds.origin.x) + 6.0;
                                let top = f64::from(bounds.origin.y) + 6.0;
                                let width = f64::from(bounds.size.width) - 12.0;
                                let height = f64::from(bounds.size.height) - 12.0;
                                if points.len() < 2 || width <= 0.0 || height <= 0.0 {
                                    return;
                                }
                                let span = (high - low).max(1e-9);
                                let y_of = |balance: f64| top + (high - balance) / span * height;
                                let x_of = |index: usize| {
                                    left + index as f64 / (points.len() - 1) as f64 * width
                                };
                                let base_y = y_of(initial).round();
                                let mut offset = 0.0;
                                while offset < width {
                                    window.paint_quad(fill(
                                        rect(left + offset, base_y, 5.0_f64.min(width - offset), 1.0),
                                        baseline,
                                    ));
                                    offset += 9.0;
                                }
                                let mut builder = PathBuilder::stroke(px(1.5));
                                for (index, (_, balance)) in points.iter().enumerate() {
                                    let target =
                                        point(px(x_of(index) as f32), px(y_of(*balance) as f32));
                                    if index == 0 {
                                        builder.move_to(target);
                                    } else {
                                        builder.line_to(target);
                                    }
                                }
                                if let Ok(path) = builder.build() {
                                    window.paint_path(path, line);
                                }
                            },
                        )
                        .size_full(),
                    ),
            )
    }

    /// 品种规格弹窗的内容。每一项改了立刻生效。
    fn instrument_body(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let (symbol, name) = {
            let instrument = self.state.read(cx).session.instrument();
            (instrument.symbol.clone(), instrument.display_name())
        };
        let mut body = div().flex().flex_col().gap_2().child(
            div()
                .text_xs()
                .text_color(palette.muted)
                .child(tr!(
                    "{symbol}（{name}）的规格。改了立刻生效，之后的盈亏和保证金按新规格算。每个品种各记各的，下次打开还在。", "Specification of {symbol} ({name}). Changes apply immediately and affect profit and margin from then on. Each symbol keeps its own, and it is remembered next time."
                )),
        );
        for ((_, label, hint), input) in INSTRUMENT_FIELDS.iter().zip(&self.instrument_inputs) {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(80.0))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(palette.muted)
                            .child(label.get()),
                    )
                    .child(div().w(px(110.0)).flex_shrink_0().child(Input::new(input)))
                    .child(div().flex_1().min_w_0().text_xs().text_color(palette.muted).child(hint.get())),
            );
        }
        body.child(
            div().flex().child(
                button("instrument-reset", pick("恢复默认规格", "Restore defaults"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| this.reset_instrument(window, cx),
                )),
            ),
        )
    }

    /// 账户设置弹窗的内容。每一项改了立刻生效，作用在当前账户上。
    fn settings_body(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let account = state.session.account();
        let config = account.config.clone();
        let fixed_spread = matches!(config.spread, SpreadMode::Fixed { .. });
        let label = |text: &'static str| {
            div()
                .w(px(80.0))
                .flex_shrink_0()
                .text_xs()
                .text_color(palette.muted)
                .child(text)
        };
        let unit = |text: &'static str| div().text_xs().text_color(palette.muted).child(text);
        let row = || div().flex().flex_wrap().items_center().gap_1();

        let spread = row()
            .child(label(pick("点差", "Spread")))
            .child(
                button("spread-data", pick("用数据自带的", "From data"), !fixed_spread, palette).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "spread", "mode": "data"}), cx)
                    }),
                ),
            )
            .child(button("spread-fixed", pick("固定", "Fixed"), fixed_spread, palette).on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    match Self::read_number(&this.spread_points, cx) {
                        Ok(Some(points)) => {
                            this.command(json!({"cmd": "spread", "points": points}), cx)
                        }
                        _ => {
                            this.dialog_error = Some(pick("固定点差要填一个数字（单位：点）", "The fixed spread must be a number (in points)").to_string());
                            cx.notify();
                        }
                    }
                }),
            ))
            .child(div().w(px(72.0)).child(Input::new(&self.spread_points)))
            .child(unit(pick("点", "pts")));

        let settlement = row()
            .child(label(pick("交收", "Settlement")))
            .child(
                button("t0", "T+0", config.settlement == Settlement::T0, palette).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "settlement", "value": "T0"}), cx)
                    }),
                ),
            )
            .child(
                button("t1", "T+1", config.settlement == Settlement::T1, palette).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "settlement", "value": "T1"}), cx)
                    }),
                ),
            )
            .child(unit(pick("T+1：当天开的仓当天不能平", "T+1: positions opened today cannot be closed today")));

        let short = row()
            .child(label(pick("做空", "Short selling")))
            .child(
                button("short-on", pick("允许", "Allowed"), config.allow_short, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "allow_short", "value": true}), cx)
                    },
                )),
            )
            .child(
                button("short-off", pick("禁止", "Not allowed"), !config.allow_short, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.command(json!({"cmd": "allow_short", "value": false}), cx)
                    },
                )),
            );

        // 杠杆：常用的几档直接点，也可以自己填；"无限"表示开仓不占保证金。
        let mut leverage = row().child(label(pick("杠杆", "Leverage")));
        for preset in [1.0, 10.0, 50.0, 100.0, 200.0, 500.0] {
            leverage = leverage.child(
                button(
                    ("leverage", preset as usize),
                    format!("1:{preset}"),
                    config.leverage == preset,
                    palette,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.command(json!({"cmd": "leverage", "value": preset}), cx);
                    this.leverage_input.update(cx, |input, cx| {
                        input.set_value(format_param(preset), window, cx)
                    });
                })),
            );
        }
        leverage = leverage.child(
            button(
                "leverage-unlimited",
                pick("无限", "Unlimited"),
                config.leverage.is_infinite(),
                palette,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.command(json!({"cmd": "leverage", "value": "unlimited"}), cx);
                this.leverage_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            })),
        );
        let custom_leverage = row()
            .child(label(pick("自定义", "Custom")))
            .child(unit("1:"))
            .child(div().w(px(84.0)).child(Input::new(&self.leverage_input)));

        let commission = row()
            .child(label(pick("手续费", "Commission")))
            .child(div().w(px(84.0)).child(Input::new(&self.commission_input)))
            .child(unit(pick("每手单边，开仓平仓各收一次", "per lot per side, charged on open and on close")));

        let stop_out = row()
            .child(label(pick("强平线", "Stop-out")))
            .child(div().w(px(84.0)).child(Input::new(&self.stop_out_input)))
            .child(unit(pick("%，净值 ÷ 已用保证金低于它就强平；0 表示不强平", "%: stop-out when equity ÷ used margin falls below it; 0 turns it off")));

        let capacity = div()
            .text_xs()
            .text_color(palette.muted)
            .child(tr!(
                "按现在的资金和杠杆：最多可买 {:.2} 手，可卖 {:.2} 手。下单超过会被拒绝。", "With the current funds and leverage: at most {:.2} lots to buy, {:.2} to sell. Larger orders are rejected.",
                account.max_lots(Side::Buy),
                account.max_lots(Side::Sell)
            ));

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(spread)
            .child(settlement)
            .child(short)
            .child(leverage)
            .child(custom_leverage)
            .child(commission)
            .child(stop_out)
            .child(capacity)
    }

    /// 弹窗：半透明的底盖住整个界面，中间一张卡片。
    fn dialog_element(
        &self,
        dialog: Dialog,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (account_name, removing) = {
            let session = &self.state.read(cx).session;
            let removing = match dialog {
                Dialog::Remove(index) => session
                    .accounts()
                    .nth(index)
                    .map(|(name, _)| name.to_string()),
                _ => None,
            };
            (session.account_name().to_string(), removing)
        };
        let note = |text: &'static str| div().text_xs().text_color(palette.muted).child(text);

        let (title, body, confirm_label, cancellable, width) = match dialog {
            Dialog::Reset => (
                tr!("重置账户「{account_name}」", "Reset account \"{account_name}\""),
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(note(
                        pick("这个账户的持仓、挂单和战绩会全部清空，按下面的金额重新开始。回放位置和账户设置不变。", "This account's positions, pending orders and history will all be cleared, and it starts again with the amount below. The replay position and the account settings stay."),
                    ))
                    .child(Self::labeled_input(pick("金额", "Amount"), &self.dialog_amount, palette)),
                pick("重置", "Reset"),
                true,
                380.0,
            ),
            Dialog::NewAccount => (
                pick("新建模拟账户", "New simulated account").to_string(),
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(note(
                        pick("新账户和现有账户看的是同一条行情，资金和持仓各算各的。点差、杠杆等设置先沿用当前账户的，建好后可以再改。", "The new account watches the same prices as the others; its funds and positions are its own. Spread, leverage and other settings start as a copy of the current account's and can be changed afterwards."),
                    ))
                    .child(Self::labeled_input(pick("名字", "Name"), &self.dialog_name, palette))
                    .child(Self::labeled_input(pick("金额", "Amount"), &self.dialog_amount, palette)),
                pick("新建", "Create"),
                true,
                380.0,
            ),
            Dialog::Remove(_) => (
                tr!("删除账户「{}」", "Delete account \"{}\"", removing.unwrap_or_default()),
                div().child(note(pick("这个账户的持仓、挂单和战绩会一起删掉，删了找不回来。", "This account's positions, pending orders and history are deleted with it and cannot be recovered."))),
                pick("删除", "Delete"),
                true,
                380.0,
            ),
            Dialog::Settings => (
                tr!("账户设置「{account_name}」", "Account settings \"{account_name}\""),
                self.settings_body(palette, cx),
                pick("完成", "Done"),
                false,
                520.0,
            ),
            Dialog::Report => (
                tr!("交易报告「{account_name}」", "Report \"{account_name}\""),
                self.report_body(palette, cx),
                pick("关闭", "Close"),
                false,
                700.0,
            ),
            Dialog::Instrument => (
                pick("品种规格", "Instrument").to_string(),
                self.instrument_body(palette, cx),
                pick("完成", "Done"),
                false,
                560.0,
            ),
        };

        let mut buttons = div().flex().justify_end().gap_2();
        if cancellable {
            buttons = buttons.child(
                button("dialog-cancel", pick("取消", "Cancel"), false, palette).on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| this.close_dialog(window, cx),
                )),
            );
        }
        buttons = buttons.child(
            button("dialog-confirm", confirm_label, true, palette).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| this.confirm_dialog(window, cx),
            )),
        );

        let card = div()
            .w(px(width))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(palette.border)
            .bg(palette.panel)
            .shadow_lg()
            // 点卡片里面不算"点了卡片外面"。
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().text_sm().child(title))
            .child(body)
            .children(self.dialog_error.clone().map(|error| {
                div()
                    .text_xs()
                    .text_color(palette.sell)
                    .child(tr!("失败：{error}", "Failed: {error}"))
            }))
            .children(self.dialog_notice.clone().map(|notice| {
                div()
                    .text_xs()
                    .text_color(palette.buy)
                    .child(notice)
            }))
            .child(buttons);

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.55))
            // 点卡片外面等于取消。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| this.close_dialog(window, cx)),
            )
            .child(card)
    }

    fn status_bar(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let now = state.session.current_time_ms().unwrap_or(0);
        let api: SharedString = match state.api_port {
            Some(port) => tr!("本地接口 127.0.0.1:{port}", "Local API 127.0.0.1:{port}").into(),
            None => pick("本地接口未开启（端口被占用）", "Local API is off (the port is in use)").into(),
        };
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_1()
            .text_xs()
            .bg(palette.panel)
            .border_t_1()
            .border_color(palette.border)
            .child(div().child(state.status.clone()))
            .child(div().flex_1())
            .child(
                div()
                    .text_color(palette.muted)
                    .child(state.dataset_label()),
            )
            .child(
                button("zone", state.zone.label(now), self.zone_menu_open, palette).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.zone_menu_open = !this.zone_menu_open;
                        cx.notify();
                    }),
                ),
            )
            .child(div().text_color(palette.muted).child(api))
    }

    /// 右下角弹出的时区列表：上面是常用的几个，下面是全部整点偏移。
    fn zone_menu(&self, palette: &Palette, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let current = state.zone;
        let now = state.session.current_time_ms().unwrap_or(0);
        let choice = |id: usize, zone: Zone, label: String, cx: &mut Context<Self>| {
            button(("zone-choice", id), label, zone == current, palette).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.zone_menu_open = false;
                    this.command(json!({"cmd": "timezone", "value": zone.key()}), cx);
                },
            ))
        };
        let common = [
            (Zone::UTC, "UTC".to_string()),
            (Zone::London, Zone::London.label(now)),
            (Zone::NewYork, Zone::NewYork.label(now)),
            (Zone::Fixed(480), pick("北京 UTC+8", "Beijing UTC+8").to_string()),
            (Zone::Fixed(540), pick("东京 UTC+9", "Tokyo UTC+9").to_string()),
        ];
        let mut common_row = div().flex().flex_wrap().gap_1();
        for (index, (zone, label)) in common.into_iter().enumerate() {
            common_row = common_row.child(choice(index, zone, label, cx));
        }
        let mut offsets = div().flex().flex_wrap().gap_1();
        for hours in -12..=14 {
            let zone = Zone::Fixed(hours * 60);
            let label = if hours == 0 { "0".to_string() } else { format!("{hours:+}") };
            offsets = offsets.child(choice((hours + 100) as usize, zone, label, cx).w(px(34.0)));
        }
        let note = |text: &'static str| div().text_xs().text_color(palette.muted).child(text);
        div()
            .absolute()
            .bottom(px(32.0))
            .right(px(12.0))
            .w(px(370.0))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(palette.border)
            .bg(palette.panel)
            .shadow_lg()
            .occlude()
            .child(note(pick("显示时区", "Display time zone")))
            .child(common_row)
            .child(note(pick("比 UTC 快几小时", "Hours ahead of UTC")))
            .child(offsets)
            .child(note(pick(
                "图表、报告和跳转时间都按选中的时区。伦敦和纽约自动处理夏令时。K 线仍按 UTC 切分。",
                "Charts, reports and the jump time use the selected zone. London and New York follow daylight saving time. Bars are still split by UTC.",
            )))
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_language(window, cx);
        let palette = {
            let state = self.state.read(cx);
            Palette::new(state.dark, state.red_rises)
        };
        let dialog = self
            .dialog
            .map(|dialog| self.dialog_element(dialog, &palette, cx));
        let zone_menu = self.zone_menu_open.then(|| self.zone_menu(&palette, cx));
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(palette.background)
            .text_color(palette.text)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            // 拖进度条时鼠标可能移到条外面，所以移动和松手在整个窗口上接。
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.scrub.is_none() {
                    return;
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    if let Some(fraction) = this.scrub_fraction(event.position) {
                        this.scrub = Some(fraction);
                    }
                } else {
                    this.scrub = None;
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if let Some(fraction) = this.scrub.take() {
                        // 往回拖：先预览，等点"确定"才跳。往后拖没有需要确认的东西，直接跳。
                        let progress = this.state.read(cx).session.progress();
                        let command = if fraction < progress {
                            "jump_preview"
                        } else {
                            "seek"
                        };
                        this.command(json!({"cmd": command, "progress": fraction}), cx);
                    }
                }),
            )
            .child(self.toolbar(&palette, cx))
            .child(self.scrubber(&palette, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(&palette, cx))
                    .child(self.chart_area(&palette, cx))
                    .child(self.order_panel(&palette, cx)),
            )
            .child(self.status_bar(&palette, cx))
            .children(zone_menu)
            .children(dialog)
    }
}
