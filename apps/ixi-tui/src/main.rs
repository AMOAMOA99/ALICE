//! Терминальный интерфейс IXI — каркас из [`docs/TUI.md`](../../docs/TUI.md).
//!
//! Полноэкранный клиент ядра: запускает `ixi-core-daemon`, говорит с ним по
//! JSON-RPC поверх stdio и показывает шапку, ленту, статус и ввод. Системные
//! действия, разрешения и подтверждения остаются в ядре: TUI не получает
//! секретов и не обходит PDP, а недоступное честно называет недоступным.
//!
//! Что уже работает: `/help`, `/status`, `/model`, `/clear`, `/quit`, история
//! ввода, прокрутка ленты, ответ модели с действиями инструментов и
//! источниками. Чего пока нет: потоковой выдачи, отмены запроса, голоса и
//! панелей памяти/файлов/расписаний.

mod app;
mod daemon;
mod panels;
mod ui;

use std::io::stdout;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

/// Как часто перерисовывать экран без ввода (спиннер и приход ответа).
const TICK: Duration = Duration::from_millis(120);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ixi-tui: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let options = options(args)?;
    let daemon = Arc::new(daemon::Daemon::start(options.daemon.as_deref())?);
    if options.check {
        return check(&daemon);
    }
    let mut app = app::App::new(Arc::clone(&daemon));
    // Шапка заполняется настоящим ответом ядра; если его нет — в ленте ошибка.
    app.start();

    let _screen = Screen::start()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))
        .map_err(|error| format!("терминал не создан: {error}"))?;
    loop {
        terminal
            .draw(|frame| ui::draw(frame, &app))
            .map_err(|error| format!("кадр не нарисован: {error}"))?;
        if app.should_quit() {
            break;
        }
        app.tick();
        if event::poll(TICK).map_err(|error| format!("ввод недоступен: {error}"))? {
            let event = event::read().map_err(|error| format!("ввод недоступен: {error}"))?;
            if let Event::Key(key) = event {
                // Windows присылает и Press, и Release: обрабатываем нажатие.
                if key.kind == KeyEventKind::Press {
                    app.on_key(key);
                }
            }
        }
        app.tick();
    }
    daemon.request_shutdown();
    Ok(())
}

/// Ключи командной строки.
#[derive(Default)]
struct Options {
    daemon: Option<String>,
    /// Проверить связь с ядром и выйти: печатает состояние без экрана.
    check: bool,
}

/// Разобрать `--daemon <путь>` / `--daemon=<путь>` / `--check`.
fn options(args: &[String]) -> Result<Options, String> {
    let mut rest = args.iter().skip(1);
    let mut options = Options::default();
    while let Some(argument) = rest.next() {
        if argument == "--daemon" {
            let path = rest
                .next()
                .ok_or_else(|| "после --daemon нужен путь к ixi-core-daemon".to_string())?;
            options.daemon = Some(path.clone());
        } else if let Some(path) = argument.strip_prefix("--daemon=") {
            options.daemon = Some(path.to_string());
        } else if argument == "--check" {
            options.check = true;
        } else {
            return Err(format!(
                "неизвестный аргумент «{argument}»: поддерживаются --daemon <путь> и --check"
            ));
        }
    }
    Ok(options)
}

/// Проверка связи без экрана: тот же клиент, те же команды, обычный вывод.
///
/// Нужна для smoke-прогона и для машин без TTY: полноэкранный режим здесь не
/// включается, а состояние печатается как есть — без выдуманных значений.
fn check(daemon: &daemon::Daemon) -> Result<(), String> {
    let state = daemon.call("system_state", serde_json::json!({}))?;
    let version = daemon.version();
    let core = state
        .pointer("/core/status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("неизвестно");
    let degraded = state
        .pointer("/core/degraded")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let model = state
        .pointer("/ai/model")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("не названа");
    let profile = state
        .pointer("/profile")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("неизвестен");
    println!("ядро: {version} · {} команд", daemon.commands());
    println!(
        "состояние: {core}{}",
        if degraded { " (DEGRADED)" } else { "" }
    );
    println!("профиль: {profile}");
    println!("модель: {model}");
    println!("данные: {}", daemon::data_dir());
    match daemon.call("core_status", serde_json::json!({})) {
        Ok(status) => match status.get("commands").and_then(serde_json::Value::as_array) {
            Some(commands) => println!("каталог команд: {}", commands.len()),
            None => println!("каталог команд: ядро не вернуло список"),
        },
        Err(error) => println!("каталог команд: недоступен ({error})"),
    }
    Ok(())
}

/// Полноэкранный режим с восстановлением терминала на выходе (и при панике).
struct Screen;

impl Screen {
    fn start() -> Result<Self, String> {
        enable_raw_mode().map_err(|error| format!("raw-режим не включён: {error}"))?;
        execute!(stdout(), EnterAlternateScreen)
            .map_err(|error| format!("альтернативный экран не открыт: {error}"))?;
        Ok(Self)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(stdout(), LeaveAlternateScreen);
    }
}
