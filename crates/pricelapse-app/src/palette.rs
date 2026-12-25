//! 界面和图表的配色。深色、浅色两套，涨跌颜色可以对调。

use gpui::{Hsla, rgb};

#[derive(Clone, Copy)]
pub struct Palette {
    /// 图表和窗口的底色。
    pub background: Hsla,
    /// 侧栏、工具栏的底色。
    pub panel: Hsla,
    /// 按钮、输入区的底色。
    pub control: Hsla,
    /// 选中的按钮的底色。
    pub selected: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub grid: Hsla,
    pub rising: Hsla,
    pub falling: Hsla,
    pub crosshair: Hsla,
    pub accent: Hsla,
    pub buy: Hsla,
    pub sell: Hsla,
    pub line_ma: Hsla,
    pub line_ema: Hsla,
    /// 主图上有多个指标时依次使用的颜色。
    pub line_colors: [Hsla; 5],
    pub on_color: Hsla,
}

impl Palette {
    /// `red_rises` 为真时红涨绿跌（国内习惯），否则绿涨红跌（国际习惯）。
    pub fn new(dark: bool, red_rises: bool) -> Self {
        let green: Hsla = rgb(0x26a69a).into();
        let red: Hsla = rgb(0xef5350).into();
        let (rising, falling) = if red_rises { (red, green) } else { (green, red) };
        if dark {
            Self {
                background: rgb(0x131722).into(),
                panel: rgb(0x1a1e2b).into(),
                control: rgb(0x262b3a).into(),
                selected: rgb(0x2962ff).into(),
                border: rgb(0x2a2f3d).into(),
                text: rgb(0xd1d4dc).into(),
                muted: rgb(0x787b86).into(),
                grid: rgb(0x1f2430).into(),
                rising,
                falling,
                crosshair: rgb(0x758696).into(),
                accent: rgb(0x2962ff).into(),
                buy: rgb(0x1e9e8f).into(),
                sell: rgb(0xd9453f).into(),
                line_ma: rgb(0xf5a623).into(),
                line_ema: rgb(0x42a5f5).into(),
                line_colors: [
                    rgb(0xf5a623).into(),
                    rgb(0x42a5f5).into(),
                    rgb(0xab47bc).into(),
                    rgb(0x26c6da).into(),
                    rgb(0xec407a).into(),
                ],
                on_color: rgb(0xffffff).into(),
            }
        } else {
            Self {
                background: rgb(0xffffff).into(),
                panel: rgb(0xf4f5f7).into(),
                control: rgb(0xe6e8ec).into(),
                selected: rgb(0x2962ff).into(),
                border: rgb(0xd5d8de).into(),
                text: rgb(0x1c2030).into(),
                muted: rgb(0x6a6f7d).into(),
                grid: rgb(0xeceef2).into(),
                rising,
                falling,
                crosshair: rgb(0x9aa0ae).into(),
                accent: rgb(0x2962ff).into(),
                buy: rgb(0x1e9e8f).into(),
                sell: rgb(0xd9453f).into(),
                line_ma: rgb(0xe08a00).into(),
                line_ema: rgb(0x1976d2).into(),
                line_colors: [
                    rgb(0xe08a00).into(),
                    rgb(0x1976d2).into(),
                    rgb(0x8e24aa).into(),
                    rgb(0x00838f).into(),
                    rgb(0xc2185b).into(),
                ],
                on_color: rgb(0xffffff).into(),
            }
        }
    }
}
