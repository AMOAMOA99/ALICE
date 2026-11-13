//! Терминальный интерфейс IXI — каркас из [`docs/TUI.md`](../../docs/TUI.md).
//!
//! Полноэкранный клиент ядра: запускает `ixi-core-daemon`, говорит с ним по
//! JSON-RPC поверх stdio и показывает шапку, ленту, статус и ввод. Системные
//! действия, разрешения и подтверждения остаются в ядре: TUI не получает
//! секретов и не обходит PDP, а недоступное честно называет недоступным.
//!
//! Кроме экрана есть неинтерактивный режим `--prompt`: ответ печатается в
//! stdout, пояснения — в stderr, запрос подтверждения завершает работу с кодом
//! 2. Молча подтверждать действия нельзя: это обошло бы PDP.

mod app;
mod daemon;
mod panels;
mod ui;

use std::io::{stdout, Read};
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use serde_json::{json, Value};

/// Как часто перерисовывать экран без ввода (спиннер и приход ответа).
const TICK: Duration = Duration::from_millis(120);
/// Как часто однострочный режим проверяет очередь подтверждений.
const CONFIRM_POLL: Duration = Duration::from_millis(900);
/// Сколько ждать отменённый запрос, прежде чем погасить ядро.
const CANCEL_WAIT: Duration = Duration::from_secs(10);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    match run(&args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("ixi-tui: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    let options = options(args)?;
    if options.help {
        print!("{}", usage());
        return Ok(ExitCode::SUCCESS);
    }
    let daemon = Arc::new(daemon::Daemon::start(options.daemon.as_deref())?);
    if options.check {
        check(&daemon)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(prompt) = options.prompt {
        let text = if prompt == "-" { read_stdin()? } else { prompt };
        return ask_once(&daemon, &text);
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
            match event {
                Event::Key(key) => {
                    // Windows присылает и Press, и Release: обрабатываем нажатие.
                    if key.kind == KeyEventKind::Press {
                        app.on_key(key);
                    }
                }
                Event::Paste(text) => app.on_paste(&text),
                _ => {}
            }
        }
        app.tick();
    }
    daemon.request_shutdown();
    Ok(ExitCode::SUCCESS)
}

/// Ключи командной строки.
#[derive(Default)]
struct Options {
    daemon: Option<String>,
    /// Проверить связь с ядром и выйти: печатает состояние без экрана.
    check: bool,
    /// Один запрос без экрана: текст или `-` для чтения stdin.
    prompt: Option<String>,
    /// Показать справку и выйти.
    help: bool,
}

/// Разобрать `--daemon <путь>` / `--daemon=<путь>` / `--check` / `--prompt <текст>`.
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
        } else if argument == "--prompt" {
            let prompt = rest
                .next()
                .ok_or_else(|| "после --prompt нужен текст или «-» для stdin".to_string())?;
            options.prompt = Some(prompt.clone());
        } else if let Some(prompt) = argument.strip_prefix("--prompt=") {
            options.prompt = Some(prompt.to_string());
        } else if argument == "--help" || argument == "-h" {
            options.help = true;
        } else {
            return Err(format!(
                "неизвестный аргумент «{argument}»: поддерживаются --daemon, --check, --prompt и --help"
            ));
        }
    }
    if options.check && options.prompt.is_some() {
        return Err("--check и --prompt несовместимы: выберите один режим".to_string());
    }
    Ok(options)
}

/// Что печатает однострочный режим: ответ, пояснения и код возврата.
struct OnceReport {
    answer: Option<String>,
    notes: Vec<String>,
    code: u8,
}

/// Разобрать ответ `send_command` без экрана.
///
/// Ответ модели идёт в stdout, действия и источники — в stderr: скрипт,
/// читающий stdout, не должен получать служебные строки. Ошибка — код 1.
fn once_report(result: &Value) -> OnceReport {
    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let mut notes = Vec::new();
    let text = result
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    // stdout — только успешный ответ: при ok=false текст может быть обрывком,
    // и скрипт не должен принять его за готовый результат.
    let answer = if ok { text.map(str::to_string) } else { None };
    if !ok {
        if let Some(text) = text {
            notes.push(format!("неполный текст: {text}"));
        }
    }
    if let Some(error) = result.get("error").and_then(Value::as_str) {
        if !error.trim().is_empty() {
            notes.push(format!("ошибка: {error}"));
        }
    }
    if let Some(actions) = result.get("actions").and_then(Value::as_array) {
        for action in actions.iter().filter_map(Value::as_str) {
            notes.push(format!("действие: {action}"));
        }
    }
    if let Some(sources) = result.get("sources").and_then(Value::as_array) {
        for source in sources {
            let title = source
                .get("title")
                .and_then(Value::as_str)
                .filter(|title| !title.trim().is_empty());
            let url = source
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            notes.push(match title {
                Some(title) => format!("источник: {title} — {url}"),
                None => format!("источник: {url}"),
            });
        }
    }
    if ok && answer.is_none() {
        notes.push("ответ без текста: ядро не вернуло содержимое".to_string());
    }
    if !ok && text.is_none() && !notes.iter().any(|note| note.starts_with("ошибка:")) {
        notes.push("ядро ответило ok=false без текста и без причины".to_string());
    }
    OnceReport {
        answer,
        notes,
        code: if ok { 0 } else { 1 },
    }
}

/// Один запрос без экрана: ответ в stdout, подтверждения — не подтверждаются.
fn ask_once(daemon: &daemon::Daemon, text: &str) -> Result<ExitCode, String> {
    if text.trim().is_empty() {
        return Err("пустая просьба: --prompt требует текст или «-» для stdin".to_string());
    }
    let (sender, receiver) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let reply = daemon.call("send_command", json!({ "text": text, "voice": false }));
            let _ = sender.send(reply);
        });
        let reply = loop {
            match receiver.recv_timeout(CONFIRM_POLL) {
                Ok(reply) => break Some(reply),
                Err(RecvTimeoutError::Timeout) => {
                    // Ядро ждёт человека: однострочный режим не имеет права
                    // ответить «да» за него, поэтому отменяет и выходит.
                    if let Ok(pending) = daemon.call("permission_pending", json!({})) {
                        if let Some(item) = pending.as_array().and_then(|items| items.first()) {
                            match panels::confirmation_line(item) {
                                Some((id, line)) => eprintln!(
                                    "ixi-tui: требуется подтверждение #{id}: {line}\n\
                                     подтвердите в интерактивном режиме: /allow {id} или /deny {id};\n\
                                     однострочный режим действия не подтверждает"
                                ),
                                None => eprintln!(
                                    "ixi-tui: требуется подтверждение, но ядро вернуло запрос \
                                     неизвестного вида: {item}\n\
                                     однострочный режим действия не подтверждает"
                                ),
                            }
                            daemon.fire("core_cancel", json!({}));
                            // Дать ядру шанс завершить запрос самому; если не
                            // успело — процесс гасится, чтобы не остался висеть.
                            let _ = receiver.recv_timeout(CANCEL_WAIT);
                            daemon.terminate();
                            break None;
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    break Some(Err("канал ядра закрылся: ответ не придёт".to_string()))
                }
            }
        };
        let Some(reply) = reply else {
            return Ok(ExitCode::from(2));
        };
        match reply {
            Ok(result) => {
                let report = once_report(&result);
                for note in &report.notes {
                    eprintln!("ixi-tui: {note}");
                }
                match report.answer {
                    Some(answer) => println!("{answer}"),
                    None if report.code == 0 => eprintln!("ixi-tui: ответ получен, но текста нет"),
                    None => {}
                }
                Ok(ExitCode::from(report.code))
            }
            Err(error) => {
                eprintln!("ixi-tui: ошибка запроса: {error}");
                Ok(ExitCode::from(1))
            }
        }
    })
}

/// Прочитать stdin целиком: `--prompt -` для скриптов.
fn read_stdin() -> Result<String, String> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|error| format!("stdin не прочитан: {error}"))?;
    Ok(text)
}

/// Краткая справка по режимам.
fn usage() -> &'static str {
    "\
ixi-tui — терминальный клиент IXI

использование:
  ixi-tui [--daemon <путь>]            полноэкранный интерфейс
  ixi-tui [--daemon <путь>] --check    состояние ядра без экрана
  ixi-tui [--daemon <путь>] --prompt <текст|->  один запрос без экрана

  --prompt -                          прочитать просьбу из stdin

коды возврата --prompt:
  0 — ответ получен (ok=true)
  1 — ошибка модели или запроса
  2 — ядро ждёт подтверждения; однострочный режим его не даёт

ядро ищется рядом с ixi-tui или задаётся IXI_CORE_DAEMON.
переменные: IXI_DATA_DIR, IXI_CORE_DAEMON.
"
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
        execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)
            .map_err(|error| format!("альтернативный экран не открыт: {error}"))?;
        Ok(Self)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(stdout(), DisableBracketedPaste);
        let _ = execute!(stdout(), LeaveAlternateScreen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn prompt_with_equals_is_parsed() {
        let parsed = options(&args(&["ixi-tui", "--prompt=привет"]));
        assert!(matches!(parsed, Ok(Options { prompt: Some(ref text), .. }) if text == "привет"));
    }

    #[test]
    fn prompt_without_text_is_an_error() {
        assert!(options(&args(&["ixi-tui", "--prompt"])).is_err());
    }

    #[test]
    fn check_and_prompt_do_not_mix() {
        assert!(options(&args(&["ixi-tui", "--check", "--prompt", "x"])).is_err());
    }

    #[test]
    fn help_is_a_separate_mode() {
        let parsed = options(&args(&["ixi-tui", "--help"]));
        assert!(matches!(parsed, Ok(Options { help: true, .. })));
    }

    #[test]
    fn successful_answer_is_text_with_code_zero() {
        let report = once_report(&json!({
            "ok": true,
            "text": "ответ",
            "durationMs": 12,
        }));
        assert_eq!(report.code, 0);
        assert_eq!(report.answer.as_deref(), Some("ответ"));
        assert!(report.notes.is_empty(), "{:?}", report.notes);
    }

    #[test]
    fn failure_without_text_explains_itself() {
        let report = once_report(&json!({ "ok": false }));
        assert_eq!(report.code, 1);
        assert!(report.answer.is_none());
        assert!(
            report.notes.iter().any(|note| note.contains("без текста")),
            "{:?}",
            report.notes
        );
    }

    #[test]
    fn actions_and_sources_stay_out_of_stdout() {
        let report = once_report(&json!({
            "ok": true,
            "text": "готово",
            "actions": ["открыл окно"],
            "sources": [{ "title": "документ", "url": "file:///doc" }],
        }));
        assert_eq!(report.answer.as_deref(), Some("готово"));
        assert!(report.notes.iter().any(|note| note.contains("открыл окно")));
        assert!(report
            .notes
            .iter()
            .any(|note| note.contains("документ — file:///doc")));
    }

    #[test]
    fn empty_text_is_not_printed_as_an_answer() {
        let report = once_report(&json!({ "ok": true, "text": "   " }));
        assert!(report.answer.is_none());
        assert!(report.notes.iter().any(|note| note.contains("без текста")));
    }

    #[test]
    fn failed_reply_keeps_text_off_stdout() {
        let report = once_report(&json!({ "ok": false, "text": "обрывок" }));
        assert_eq!(report.code, 1);
        assert!(report.answer.is_none());
        assert!(
            report
                .notes
                .iter()
                .any(|note| note.contains("неполный текст: обрывок")),
            "{:?}",
            report.notes
        );
    }
}
