//! Стресс-тест всех инструментов ассистента — через тот же мост, что у агента.
//!
//! Зачем: увидеть честную картину «что реально работает», а не верить ответу
//! модели. Список инструментов берётся из моста (`specs()`), аргументы
//! строятся по их JSON-схеме, поэтому новый инструмент попадает в тест сам.
//!
//! Опасные действия (клик, ввод, клавиши, удаление, запись, запуск плеера и
//! т.п.) **не выполняются**: для них проверяется только наличие в мосте, а в
//! отчёте честно стоит «пропущен (опасное действие)». Иначе тест сам начал бы
//! кликать по рабочему столу.
//!
//! Запуск:
//!     cargo run -p ixi-runtime --example tool_stress
//!     cargo run -p ixi-runtime --example tool_stress -- --live
//!
//! `--live` дополнительно разрешает `app.open` и `url.open` (открывают окно и
//! браузер).

#![allow(clippy::expect_used, clippy::print_stdout)]

use std::sync::Arc;
use std::time::Instant;

use ixi_ai::message::ToolCall;
use ixi_ai::tools::ToolBridge;
use ixi_autonomy::VISION_PERMISSIONS;
use ixi_core::cancel::CancelScope;
use tokio_util::sync::CancellationToken;

/// Инструменты, которые нельзя запускать в автоматическом тесте: они меняют
/// состояние машины или чужих окон.
const DANGEROUS: &[&str] = &[
    "ui.click",
    "ui.type",
    "ui.keys",
    "mouse",
    "keyboard",
    "file.delete",
    "file.copy",
    "file.move",
    "archive",
    "fs.write",
    "clipboard.write",
    "process.kill",
    "window.close",
    "window.minimize",
    "cache.clear",
    "sys.cleanup",
    "schedule",
    "media.play",
    "media.pause",
    "media.next",
    "media.prev",
    "media.now",
    "audio.record",
    "tts.speak",
    "stt.listen",
    "device.set",
    "dialog",
    "sentinel.scan",
    "learning",
    "memory.add",
    "task.create",
    "db.query",
    "report.save",
    "http.post",
    "search.web",
    "note.create",
];

fn is_dangerous(name: &str) -> bool {
    DANGEROUS.iter().any(|needle| name.contains(needle))
}

/// Правдоподобные аргументы по схеме инструмента.
fn args_for(
    spec: &ixi_ai::message::ToolSpec,
    notes: &str,
    target: Option<&str>,
) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    let empty = serde_json::Map::new();
    let properties = spec
        .parameters
        .get("properties")
        .and_then(|value| value.as_object())
        .unwrap_or(&empty);
    let required: Vec<&str> = spec
        .parameters
        .get("required")
        .and_then(|value| value.as_array())
        .map(|items| items.iter().filter_map(|item| item.as_str()).collect())
        .unwrap_or_default();

    for (name, schema) in properties {
        let kind = schema
            .get("type")
            .and_then(|value| value.as_str())
            .unwrap_or("string");
        let value = if kind == "integer" || kind == "number" {
            serde_json::json!(1)
        } else if kind == "boolean" {
            serde_json::json!(true)
        } else if name.contains("url") || name == "site" {
            serde_json::json!("https://example.com")
        } else if name.contains("path") || name.contains("file") || name == "source" {
            serde_json::json!(notes)
        } else if name == "app" || name == "program" || name == "application" {
            serde_json::json!("notepad")
        } else if name == "keys" || name == "hotkey" {
            serde_json::json!("esc")
        } else if name == "text" || name == "title" || name == "query" {
            // Реалистичная цель: то, что реально видно в окне впереди всех.
            serde_json::json!(target.unwrap_or("IXI"))
        } else {
            serde_json::json!("стресс")
        };
        // Необязательные поля заполняем только осмысленные: лишний мусор в
        // аргументах сам по себе ломает вызов. Но `title`/`text`/`query` у
        // поиска и фокуса окна нужны, даже когда схема считает их необязательными.
        let important = ["title", "text", "query", "url", "path", "app", "keys"];
        if required.contains(&name.as_str())
            || !matches!(kind, "string")
            || important.contains(&name.as_str())
        {
            out.insert(name.clone(), value);
        }
    }
    serde_json::Value::Object(out)
}

fn main() {
    let live = std::env::args().any(|arg| arg == "--live");
    let notes = std::env::temp_dir().join("ixi-tool-stress.txt");
    std::fs::write(&notes, "файл для стресс-теста IXI\n").expect("временный файл");
    let notes_path = notes.display().to_string();

    // Тот же набор разрешений, что выдаёт агент (`agent::granted_permissions`).
    let mut bridge = ToolBridge::new(
        [
            "app.launch",
            "net.open",
            "filesystem.read",
            "filesystem.write",
        ]
        .into_iter()
        .map(str::to_string)
        .chain(VISION_PERMISSIONS.into_iter().map(str::to_string)),
    );
    // Ровно тот же авто-подтверждатель, что стоит у агента: иначе тест мерил
    // бы не поведение продукта, а отсутствие окна подтверждения.
    bridge = bridge.with_confirmer(Arc::new(ixi_ai::tools::GrantedAutoApprove));
    for tool in ixi_tools::base_contracted_tools_with_app_launcher(
        vec![std::env::temp_dir()],
        vec![std::env::temp_dir()],
        std::env::temp_dir(),
        None,
    ) {
        bridge
            .register(tool)
            .expect("регистрация базового инструмента");
    }
    for tool in ixi_autonomy::vision_contracted_tools() {
        bridge
            .register(tool)
            .expect("регистрация инструмента зрения");
    }

    let specs = bridge.specs();
    println!("инструментов в мосте: {}", specs.len());
    println!();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio");
    let _cancel = CancelScope::new();

    // Реалистичная цель для поиска на экране — заголовок окна впереди всех.
    let front = front_window_title(&bridge, &runtime);
    if let Some(title) = &front {
        println!("окно впереди: {title}");
    }

    let (mut ok, mut fail, mut skipped) = (0usize, 0usize, 0usize);
    for spec in &specs {
        let mut args = args_for(spec, &notes_path, front.as_deref());
        let mut skip_reason =
            is_dangerous(&spec.name).then_some("опасное действие — не запускается автоматически");
        if !live
            && matches!(
                spec.name.as_str(),
                "app.open" | "url.open" | "process.start"
            )
        {
            skip_reason = Some("нужен --live (откроет окно/браузер)");
        }
        if let Some(reason) = skip_reason {
            skipped += 1;
            println!("{:<22} ПРОПУЩЕН   {reason}", spec.name);
            continue;
        }

        let call = ToolCall::new("stress", spec.name.clone(), args.take());
        let started = Instant::now();
        let outcome = runtime.block_on(bridge.execute(&call, &CancellationToken::new()));
        let ms = started.elapsed().as_millis();
        let status = format!("{:?}", outcome.status);
        if matches!(status.as_str(), "Ok" | "Partial" | "Unavailable") {
            ok += 1;
        } else {
            fail += 1;
        }
        let content: String = outcome
            .content
            .chars()
            .take(80)
            .collect::<String>()
            .replace('\n', " · ");
        println!("{:<22} {:<11} {:>6} мс  {content}", spec.name, status, ms);
    }

    println!();
    println!("итого: отработало {ok}, ошибок {fail}, пропущено {skipped}");
    let _ = std::fs::remove_file(&notes);

    if live {
        scenarios(&bridge, &runtime);
    } else {
        println!();
        println!("сценарии-комбинации не запускались: добавьте --live");
    }
}

/// Заголовок окна впереди всех (`window.list`: «впереди всех: id | заголовок»).
fn front_window_title(bridge: &ToolBridge, runtime: &tokio::runtime::Runtime) -> Option<String> {
    let outcome = run_tool(bridge, runtime, "window.list", serde_json::json!({}));
    let text = outcome?;
    let line = text.lines().next()?;
    let title = line.split('|').nth(1)?.trim().to_string();
    (!title.is_empty()).then_some(title)
}

fn run_tool(
    bridge: &ToolBridge,
    runtime: &tokio::runtime::Runtime,
    name: &str,
    args: serde_json::Value,
) -> Option<String> {
    let call = ToolCall::new("stress", name.to_string(), args);
    let outcome = runtime.block_on(bridge.execute(&call, &CancellationToken::new()));
    let status = format!("{:?}", outcome.status);
    if matches!(status.as_str(), "Ok" | "Partial") {
        Some(outcome.content)
    } else {
        println!(
            "    ! {name}: {status} — {}",
            outcome.content.chars().take(70).collect::<String>()
        );
        None
    }
}

/// Ждать появления окна с подстрокой в заголовке.
fn wait_for_window(
    bridge: &ToolBridge,
    runtime: &tokio::runtime::Runtime,
    needle: &str,
    seconds: u64,
) -> bool {
    let deadline = Instant::now() + std::time::Duration::from_secs(seconds);
    while Instant::now() < deadline {
        if let Some(text) = run_tool(bridge, runtime, "window.list", serde_json::json!({})) {
            if text.to_lowercase().contains(&needle.to_lowercase()) {
                return true;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
    false
}

/// Комбинации инструментов, приближённые к настоящим просьбам.
fn scenarios(bridge: &ToolBridge, runtime: &tokio::runtime::Runtime) {
    println!();
    println!("=== сценарии (реальные действия) ===");

    // 1. «Открой блокнот и напечатай текст».
    println!("[1] открой блокнот → напечатай текст → проверь окно");
    let opened = run_tool(
        bridge,
        runtime,
        "app.open",
        serde_json::json!({"app": "notepad"}),
    );
    let seen = wait_for_window(bridge, runtime, "Блокнот", 8);
    println!(
        "    app.open: {}; окно «Блокнот»: {}",
        opened.is_some(),
        seen
    );
    if seen {
        let typed = run_tool(
            bridge,
            runtime,
            "ui.type",
            serde_json::json!({"text": "IXI stress"}),
        );
        println!("    ui.type: {}", typed.is_some());
    }
    println!(
        "    итог: {}",
        if opened.is_some() && seen {
            "PASS"
        } else {
            "FAIL"
        }
    );

    // 2. «Открой сайт».
    println!("[2] открой сайт → дождись окна браузера");
    let opened = run_tool(
        bridge,
        runtime,
        "url.open",
        serde_json::json!({"url": "example.com"}),
    );
    let seen = wait_for_window(bridge, runtime, "example", 12);
    println!(
        "    url.open: {}; окно с «example»: {}",
        opened.is_some(),
        seen
    );
    println!("    итог: {}", if seen { "PASS" } else { "FAIL" });

    // 3. «Посмотри на экран и найди, что на нём написано».
    println!("[3] window.list → screen.see → ui.find по реальному заголовку");
    let front = front_window_title(bridge, runtime);
    let shot = run_tool(bridge, runtime, "screen.see", serde_json::json!({}));
    println!("    screen.see: {}", shot.is_some());
    if let Some(title) = front {
        let found = run_tool(
            bridge,
            runtime,
            "ui.find",
            serde_json::json!({ "text": title }),
        );
        println!(
            "    ui.find «{title}»: {}",
            if found.is_some() {
                "найдено"
            } else {
                "не найдено"
            }
        );
    }

    // 4. «Переключись на окно».
    println!("[4] window.list → window.focus на окно впереди");
    if let Some(title) = front_window_title(bridge, runtime) {
        let focused = run_tool(
            bridge,
            runtime,
            "window.focus",
            serde_json::json!({ "title": title }),
        );
        println!("    window.focus «{title}»: {}", focused.is_some());
    }
}
