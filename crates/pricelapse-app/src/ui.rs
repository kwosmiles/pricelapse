//! 几个到处都用的小控件。

use gpui::{Div, ElementId, SharedString, Stateful, div, prelude::*, px};

use crate::palette::Palette;

/// 一个小按钮。`selected` 为真时用强调色显示（表示"当前选中"或"已打开"）。
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    palette: &Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .px_2()
        .py(px(3.0))
        .rounded_sm()
        .text_xs()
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
        .hover(|style| style.opacity(0.8))
        .child(label.into())
}

/// 一个带底色的大按钮，用于买入、卖出。
pub fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    color: gpui::Hsla,
    palette: &Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .py_2()
        .rounded_md()
        .text_sm()
        .cursor_pointer()
        .bg(color)
        .text_color(palette.on_color)
        .hover(|style| style.opacity(0.85))
        .child(label.into())
}

/// 金额保留两位小数。极小的负数会显示成 "-0.00"，这里统一成 "0.00"。
pub fn money(value: f64) -> String {
    let value = if value.abs() < 0.005 { 0.0 } else { value };
    format!("{value:.2}")
}

/// 带正负号的金额，用于盈亏。
pub fn signed_money(value: f64) -> String {
    let value = if value.abs() < 0.005 { 0.0 } else { value };
    format!("{value:+.2}")
}

/// 比例显示成百分比，例如 0.625 显示成 "62.5%"；算不出来时显示 "--"。
pub fn percent_text(value: Option<f64>) -> String {
    value.map_or("--".to_string(), |value| format!("{:.1}%", value * 100.0))
}

/// 比值保留两位小数；算不出来时（例如一笔都没亏过，没法算盈利因子）显示 "--"。
pub fn ratio_text(value: Option<f64>) -> String {
    value.map_or("--".to_string(), |value| format!("{value:.2}"))
}

/// 一行"名字 …… 数值"。
pub fn field_row(
    name: impl Into<SharedString>,
    value: impl Into<SharedString>,
    palette: &Palette,
) -> Div {
    div()
        .flex()
        .justify_between()
        .text_xs()
        .child(div().text_color(palette.muted).child(name.into()))
        .child(div().text_color(palette.text).child(value.into()))
}

/// 小节标题。
pub fn section_title(title: impl Into<SharedString>, palette: &Palette) -> Div {
    div()
        .text_xs()
        .text_color(palette.muted)
        .pt_2()
        .child(title.into())
}
