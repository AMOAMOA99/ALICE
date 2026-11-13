//! Процесс ядра IXI для оболочек (этап 13, ADR-0023).
//!
//! Общается с Electron (и любым другим клиентом) по JSON-RPC 2.0 поверх stdio:
//! одна строка — один запрос, одна строка — один ответ. В stdout попадают
//! только протокольные сообщения; диагностика идёт в stderr.
//!
//! Ядро не зависит от UI: тот же `ixi-desktop-core`, что используют Tauri и
//! Electron. Никаких фиктивных данных: ошибка — это ошибка.

use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::runtime::Runtime;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INTERNAL_ERROR: i64 = -32603;

type Output = Arc<Mutex<std::io::Stdout>>;

fn send(output: &Output, message: &Value) {
    let Ok(mut stdout) = output.lock() else {
        return;
    };
    if writeln!(stdout, "{message}").is_err() {
        return;
    }
    let _ = stdout.flush();
}

fn error_reply(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
}

async fn handle(desktop: Arc<ixi_desktop_core::Desktop>, output: Output, line: String) {
    let request: Value = match serde_json::from_str(&line) {
        Ok(value) => value,
        Err(error) => {
            send(
                &output,
                &error_reply(
                    Value::Null,
                    PARSE_ERROR,
                    &format!("Некорректный JSON: {error}"),
                ),
            );
            return;
        }
    };

    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        send(
            &output,
            &error_reply(id, INVALID_REQUEST, "Запрос без метода"),
        );
        return;
    };

    let args = request.get("params").cloned().unwrap_or_else(|| json!({}));

    if method == "core_status" {
        send(
            &output,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "state": "ready",
                    "version": ixi_desktop_core::version(),
                    "commands": ixi_desktop_core::COMMANDS,
                    "pid": std::process::id(),
                },
            }),
        );
        return;
    }

    if method == "core_shutdown" {
        send(
            &output,
            &json!({ "jsonrpc": "2.0", "id": id, "result": "bye" }),
        );
        std::process::exit(0);
    }

    if method == "core_cancel" {
        // Транспортный вызов, не команда реестра: отмена относится к каналу
        // оболочки, а не к доменной операции. Ответ честный: `cancelled`
        // истинно только если запрос действительно выполнялся.
        let cancelled = ixi_desktop_core::cancel_active(&desktop);
        send(
            &output,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "cancelled": cancelled },
            }),
        );
        return;
    }

    if !ixi_desktop_core::COMMANDS.contains(&method) {
        send(
            &output,
            &error_reply(
                id,
                METHOD_NOT_FOUND,
                &format!("Неизвестная команда ядра: {method}"),
            ),
        );
        return;
    }

    match ixi_desktop_core::dispatch(&desktop, method, args).await {
        Ok(result) => send(
            &output,
            &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        ),
        Err(message) => send(&output, &error_reply(id, INTERNAL_ERROR, &message)),
    }
}

fn main() {
    // stdout — только протокол: журнал ядра уходит в stderr, иначе его
    // строки перемешаются с ответами JSON-RPC.
    ixi_core::logging::set_console(ixi_core::logging::Console::Stderr);

    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("[ixi-core] не удалось создать runtime: {error}");
            std::process::exit(1);
        }
    };

    let desktop = ixi_desktop_core::start();
    let output: Output = Arc::new(Mutex::new(std::io::stdout()));

    send(
        &output,
        &json!({
            "jsonrpc": "2.0",
            "method": "core_ready",
            "params": {
                "version": ixi_desktop_core::version(),
                "commands": ixi_desktop_core::COMMANDS.len(),
                "pid": std::process::id(),
            },
        }),
    );

    let stdin = std::io::stdin();
    let pending = Arc::new(AtomicUsize::new(0));
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        let desktop = Arc::clone(&desktop);
        let output = Arc::clone(&output);
        let counter = Arc::clone(&pending);
        counter.fetch_add(1, Ordering::SeqCst);
        runtime.spawn(async move {
            handle(desktop, output, line).await;
            counter.fetch_sub(1, Ordering::SeqCst);
        });
    }

    // Родитель закрыл stdin — оболочка завершилась. Даём начатым запросам
    // ответить, иначе клиент потеряет уже принятые команды.
    while pending.load(Ordering::SeqCst) > 0 {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::process::exit(0);
}
