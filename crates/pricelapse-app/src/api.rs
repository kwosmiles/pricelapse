//! 给 AI 和脚本用的本地接口。
//!
//! 程序启动后在 `127.0.0.1` 上监听一个端口（只接受本机连接）。协议是一行一个 JSON：
//! 发一行请求，收一行应答。界面上的按钮走的是同一套命令，所以界面能做的事接口都能做。
//!
//! 命令行里可以直接用 `pricelapse ctl buy lots=0.1 sl=2300` 这样的写法。

use pricelapse_core::i18n::*;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use serde_json::{Map, Value, json};

pub const DEFAULT_PORT: u16 = 7421;

/// 接口线程转给界面线程处理的一条请求。
pub struct ApiRequest {
    pub body: Value,
    pub reply: Sender<Value>,
}

/// 启动监听线程。返回的接收端由界面线程定时取。
pub fn start_server(port: u16) -> io::Result<Receiver<ApiRequest>> {
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let (sender, receiver) = mpsc::channel::<ApiRequest>();
    thread::Builder::new()
        .name("pricelapse-api".to_string())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let sender = sender.clone();
                let _ = thread::Builder::new()
                    .name("pricelapse-api-conn".to_string())
                    .spawn(move || serve_connection(stream, sender));
            }
        })?;
    Ok(receiver)
}

fn serve_connection(stream: TcpStream, sender: Sender<ApiRequest>) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(line) {
            Err(error) => json!({"ok": false, "error": tr!("请求不是合法的 JSON：{error}", "The request is not valid JSON: {error}")}),
            Ok(body) => {
                let (reply, wait) = mpsc::channel();
                if sender.send(ApiRequest { body, reply }).is_err() {
                    json!({"ok": false, "error": pick("程序正在退出", "The app is shutting down")})
                } else {
                    wait.recv_timeout(Duration::from_secs(15)).unwrap_or_else(
                        |_| json!({"ok": false, "error": pick("程序没有在 15 秒内应答", "The app did not answer within 15 seconds")}),
                    )
                }
            }
        };
        if writeln!(writer, "{response}").is_err() {
            break;
        }
    }
}

/// 作为客户端发一条请求，等一行应答。
pub fn send(port: u16, request: &Value) -> io::Result<Value> {
    let stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    let mut writer = stream.try_clone()?;
    writeln!(writer, "{request}")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    serde_json::from_str(line.trim())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn parse_scalar(text: &str) -> Value {
    match text {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" | "none" => Value::Null,
        _ => match text.parse::<f64>() {
            Ok(number) if number.is_finite() => json!(number),
            _ => Value::String(text.to_string()),
        },
    }
}

/// 把命令行参数变成一条请求。两种写法都行：
///
/// - `buy lots=0.1 sl=2300`
/// - `'{"cmd":"buy","lots":0.1}'`
pub fn request_from_args(args: &[String]) -> Result<Value, String> {
    let first = args.first().ok_or(pick("缺少命令，例如：pricelapse ctl state", "Missing command, for example: pricelapse ctl state"))?;
    if first.trim_start().starts_with('{') {
        return serde_json::from_str(&args.join(" ")).map_err(|error| tr!("JSON 写错了：{error}", "Malformed JSON: {error}"));
    }
    let mut request = Map::new();
    request.insert("cmd".to_string(), Value::String(first.clone()));
    for argument in &args[1..] {
        let (key, value) = argument
            .split_once('=')
            .ok_or_else(|| tr!("参数 \"{argument}\" 要写成 名字=值", "Argument \"{argument}\" must be written as name=value"))?;
        request.insert(key.to_string(), parse_scalar(value));
    }
    Ok(Value::Object(request))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn key_value_arguments_become_a_request() {
        let request = request_from_args(&args("buy lots=0.1 sl=2300 note=hello on=true tp=null"));
        assert_eq!(
            request,
            Ok(json!({"cmd": "buy", "lots": 0.1, "sl": 2300.0, "note": "hello", "on": true, "tp": null}))
        );
    }

    #[test]
    fn raw_json_is_passed_through() {
        let request = request_from_args(&[r#"{"cmd":"close","id":3}"#.to_string()]);
        assert_eq!(request, Ok(json!({"cmd": "close", "id": 3})));
    }

    #[test]
    fn mistakes_are_explained() {
        assert!(request_from_args(&[]).is_err());
        assert!(request_from_args(&args("buy lots")).is_err());
        assert!(request_from_args(&["{broken".to_string()]).is_err());
    }

    #[test]
    fn server_answers_requests_over_tcp() {
        // 端口 0 让系统挑一个空闲端口，避免和正在运行的程序冲突。
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let receiver = start_server(port).unwrap();
        let worker = thread::spawn(move || {
            let request = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
            let echoed = request.body["cmd"].clone();
            request.reply.send(json!({"ok": true, "echo": echoed})).unwrap();
        });
        let response = send(port, &json!({"cmd": "ping"})).unwrap();
        worker.join().unwrap();
        assert_eq!(response, json!({"ok": true, "echo": "ping"}));
    }
}
