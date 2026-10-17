//! Вспомогательный процесс-плагин для проверки изоляции (Шаг 10.4).
//!
//! Обмен построчный JSON. Режимы (первый аргумент) позволяют проверить
//! устойчивость ядра к сбоям: `--crash-on-init` (аварийный выход),
//! `--panic-on-invoke` (паника), `--hang` (зависание, проверка таймаута).

use std::io::{self, BufRead, Write};
use std::time::Duration;

use alice_plugins::demo::convert;
use serde_json::{json, Value};

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    match mode.as_str() {
        "--crash-on-init" => std::process::exit(3),
        "--hang" => loop {
            std::thread::sleep(Duration::from_secs(3600));
        },
        _ => {}
    }

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(e) => {
                respond(
                    &mut stdout,
                    &json!({ "ok": false, "error": format!("bad request: {e}") }),
                );
                continue;
            }
        };
        let op = request.get("op").and_then(Value::as_str).unwrap_or("");
        if op == "stop" {
            respond(&mut stdout, &json!({ "ok": true }));
            break;
        }
        let response = match op {
            "init" => json!({ "ok": true }),
            "invoke" => {
                if mode == "--panic-on-invoke" {
                    panic!("плагин упал при вызове");
                }
                let tool = request.get("tool").and_then(Value::as_str).unwrap_or("");
                let args = request.get("args").and_then(Value::as_str).unwrap_or("");
                if tool.ends_with(".convert") {
                    match convert(args) {
                        Ok(result) => json!({ "ok": true, "result": result }),
                        Err(e) => json!({ "ok": false, "error": e }),
                    }
                } else {
                    json!({ "ok": false, "error": format!("неизвестный инструмент: {tool}") })
                }
            }
            "diagnostics" => {
                // Окружение очищено: переменные ядра не должны быть видны.
                let isolated = std::env::var("ALICE_PLUGIN_ISOLATED").unwrap_or_default();
                let path_present = std::env::var("PATH").is_ok();
                let grants = std::env::var("ALICE_PLUGIN_GRANTS").unwrap_or_default();
                json!({
                    "ok": true,
                    "result": format!("isolated={isolated} path={path_present} grants={grants}")
                })
            }
            other => json!({ "ok": false, "error": format!("неизвестная операция: {other}") }),
        };
        respond(&mut stdout, &response);
    }
}

fn respond(stdout: &mut io::Stdout, value: &Value) {
    let _ = writeln!(stdout, "{value}");
    let _ = stdout.flush();
}
