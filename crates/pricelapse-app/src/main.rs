//! Pricelapse：K 线回放和模拟下单。
//!
//! 直接运行打开界面；`pricelapse ctl <命令>` 给正在运行的程序发一条命令（给 AI 和脚本用）。

mod api;
mod chart;
mod drawing;
mod palette;
mod persist;
mod state;
mod ui;
mod workspace;

use pricelapse_core::i18n::*;
use gpui::{
    App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size,
};
use gpui_component::Root;
use gpui_component::theme::{Theme, ThemeMode};
use gpui_platform::application;

use crate::workspace::Workspace;

const USAGE: &str = "\
Pricelapse：K 线回放和模拟下单

用法：
  pricelapse                     打开界面
  pricelapse ctl <命令> [名字=值 ...]   给正在运行的程序发一条命令
  pricelapse ctl '<JSON>'        同上，直接写 JSON
  pricelapse ctl help            列出全部命令

选项：
  --port <端口>   本地接口的端口，默认 7421；也可以用环境变量 PRICELAPSE_PORT
  --no-api        不开本地接口

例子：
  pricelapse ctl state
  pricelapse ctl buy lots=0.1 sl=2300 tp=2400
  pricelapse ctl close id=1
  pricelapse ctl speed value=600
  pricelapse ctl quit
";

const USAGE_EN: &str = "\
Pricelapse: candlestick replay and paper trading

Usage:
  pricelapse                     open the app
  pricelapse ctl <command> [name=value ...]   send one command to the running app
  pricelapse ctl '<JSON>'        the same, written as JSON
  pricelapse ctl help            list all commands

Options:
  --port <port>   port of the local API, 7421 by default; the PRICELAPSE_PORT environment variable also works
  --no-api        do not open the local API

Examples:
  pricelapse ctl state
  pricelapse ctl buy lots=0.1 sl=2300 tp=2400
  pricelapse ctl close id=1
  pricelapse ctl speed value=600
  pricelapse ctl quit
";

fn main() {
    // 命令行里的提示也用上次在界面上选的语言。
    if let Ok(Some(saved)) = persist::read(&persist::state_path(&state::data_dir())) {
        set_language(Language::parse(&saved.ui.language).unwrap_or_default());
    }
    let usage = pick(USAGE, USAGE_EN);
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut port = std::env::var("PRICELAPSE_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(api::DEFAULT_PORT);
    let mut enable_api = true;

    // 全局选项可以写在子命令前面。
    while let Some(first) = args.first().cloned() {
        match first.as_str() {
            "--port" => {
                let Some(value) = args.get(1).and_then(|value| value.parse::<u16>().ok()) else {
                    eprintln!("{}", tr!("--port 后面要跟一个端口号", "--port needs a port number after it"));
                    std::process::exit(2);
                };
                port = value;
                args.drain(..2);
            }
            "--no-api" => {
                enable_api = false;
                args.remove(0);
            }
            _ => break,
        }
    }

    match args.first().map(String::as_str) {
        Some("ctl") => std::process::exit(run_client(port, &args[1..])),
        Some("--help" | "-h" | "help") => print!("{usage}"),
        Some(other) => {
            eprintln!("{}\n\n{usage}", tr!("不认识的参数 {other}", "Unknown argument {other}"));
            std::process::exit(2);
        }
        None => run_app(enable_api.then_some(port)),
    }
}

fn run_client(port: u16, args: &[String]) -> i32 {
    let request = match api::request_from_args(args) {
        Ok(request) => request,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    match api::send(port, &request) {
        Ok(response) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&response).unwrap_or_else(|_| response.to_string())
            );
            if response["ok"] == true { 0 } else { 1 }
        }
        Err(error) => {
            eprintln!("{}", tr!("连不上 127.0.0.1:{port}：{error}\nPricelapse 是否正在运行？", "Cannot connect to 127.0.0.1:{port}: {error}\nIs Pricelapse running?"));
            3
        }
    }
}

fn run_app(port: Option<u16>) {
    application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);

        let (receiver, active_port) = match port {
            Some(port) => match api::start_server(port) {
                Ok(receiver) => (Some(receiver), Some(port)),
                Err(error) => {
                    eprintln!("{}", tr!("本地接口没开起来（127.0.0.1:{port}）：{error}", "The local API could not start (127.0.0.1:{port}): {error}"));
                    (None, None)
                }
            },
            None => (None, None),
        };

        let bounds = Bounds::centered(None, size(px(1440.0), px(860.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Pricelapse".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let workspace = cx.new(|cx| Workspace::new(receiver, active_port, window, cx));
                cx.new(|cx| Root::new(workspace, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
