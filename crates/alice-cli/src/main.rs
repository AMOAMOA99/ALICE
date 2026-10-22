//! ALICE CLI — текстовый вход в ядро и в собранный runtime.
//!
//! Обязанности:
//! - запускаться;
//! - загружать конфигурацию (с деградацией на default-слой, без краша);
//! - создавать журнал;
//! - проверять состояние ядра (`--self-check`);
//! - отвечать на просьбу без окна (`ask "<текст>"`);
//! - корректно завершаться;
//! - сообщать о критических ошибках (код выхода 1).

use std::path::PathBuf;
use std::time::Duration;

use alice_core::{CoreRuntime, InitError};

/// Коды выхода (контракт оператора/CI):
/// 0 — штатное завершение; 1 — критическая ошибка (запуск или завершение).
const EXIT_OK: i32 = 0;
const EXIT_FATAL: i32 = 1;

/// Аргументы:
/// - `--config <ПУТЬ>` — путь пользовательской конфигурации (по умолчанию `config/alice.toml`);
/// - `--self-check` — проверка состояния ядра с немедленным штатным завершением;
/// - `ask "<текст>"` — ответить на просьбу без окна;
/// - `--profile Eco|Balanced|Performance` — профиль ресурсов для `ask`.
#[derive(Debug)]
struct Cli {
    config: PathBuf,
    self_check: bool,
    ask: Option<String>,
    profile: String,
    /// Автоматически подтверждать рискованные действия (только в `ask`).
    auto_confirm: bool,
}

fn parse_args() -> Result<Cli, String> {
    let mut config = PathBuf::from("config/alice.toml");
    let mut self_check = false;
    let mut ask = None;
    let mut profile = "Balanced".to_string();
    let mut auto_confirm = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                let value = args.next().ok_or("--config: указан без значения")?;
                config = PathBuf::from(value);
            }
            "--self-check" => self_check = true,
            "ask" => {
                let value = args.next().ok_or("ask: не указан текст просьбы")?;
                ask = Some(value);
            }
            "--profile" => {
                let value = args.next().ok_or("--profile: указан без значения")?;
                profile = match value.to_lowercase().as_str() {
                    "eco" => "Eco".to_string(),
                    "balanced" => "Balanced".to_string(),
                    "performance" => "Performance".to_string(),
                    other => {
                        return Err(format!(
                            "--profile: неизвестный профиль '{other}' (Eco, Balanced, Performance)"
                        ))
                    }
                };
            }
            "--auto-confirm" => auto_confirm = true,
            "--help" | "-h" => {
                println!("ALICE CORE v{}", env!("CARGO_PKG_VERSION"));
                println!("Использование:");
                println!("  alice-cli [--config <путь>] [--self-check]");
                println!(
                    "  alice-cli ask \"<текст>\" [--profile Eco|Balanced|Performance] [--auto-confirm]"
                );
                println!("  --auto-confirm: автоматически подтверждать рискованные действия");
                return Err("__help__".to_string());
            }
            other => return Err(format!("неизвестный аргумент: '{other}' (см. --help)")),
        }
    }

    Ok(Cli {
        config,
        self_check,
        ask,
        profile,
        auto_confirm,
    })
}

#[tokio::main]
async fn main() {
    // До любых координатных запросов и до создания окон.
    alice_runtime::prepare_process();
    let cli = match parse_args() {
        Ok(cli) => cli,
        Err(e) => {
            if e == "__help__" {
                std::process::exit(EXIT_OK);
            }
            eprintln!("Критическая ошибка: {e}");
            std::process::exit(EXIT_FATAL);
        }
    };

    std::process::exit(execute(cli).await);
}

/// Основной поток выполнения. Возвращает код выхода.
async fn execute(cli: Cli) -> i32 {
    println!("ALICE CORE v{} запускается...", env!("CARGO_PKG_VERSION"));

    if let Some(text) = cli.ask.clone() {
        return ask(&cli, &text).await;
    }

    let (mut runtime, guard) = match CoreRuntime::init(&cli.config) {
        Ok(pair) => pair,
        Err(e @ InitError::Logging(_)) | Err(e @ InitError::State(_)) => {
            eprintln!("Критическая ошибка запуска: {e}");
            return EXIT_FATAL;
        }
    };

    println!("Состояние ядра: {}", runtime.diagnostics());
    if runtime.is_degraded() {
        println!("Режим: DEGRADED — пользовательская конфигурация не применена, см. журнал");
    }

    if cli.self_check {
        // Проверка состояния ядра и немедленное штатное завершение.
        return match do_exit(&mut runtime, guard).await {
            Ok(()) => EXIT_OK,
            Err(e) => {
                eprintln!("Критическая ошибка завершения: {e}");
                EXIT_FATAL
            }
        };
    }

    // Ожидание сигнала остановки (Ctrl+C) — штатная остановка для v1.
    if let Err(e) = tokio::signal::ctrl_c().await {
        drop(guard);
        eprintln!("Критическая ошибка: сигнал остановки недоступен: {e}");
        return EXIT_FATAL;
    }

    do_exit(&mut runtime, guard)
        .await
        .map_or(EXIT_FATAL, |()| EXIT_OK)
}

/// Ответить на просьбу без окна.
///
/// Сборка runtime и запуск модели блокируют поток (llama-server стартует
/// несколько секунд), поэтому они выполняются в `spawn_blocking`: внутри
/// асинхронного контекста создавать вложенный runtime нельзя. Завершение
/// остаётся асинхронным и ограничено тем же тайм-аутом, что и `--self-check`.
async fn ask(cli: &Cli, text: &str) -> i32 {
    let config = cli.config.clone();
    let profile = cli.profile.clone();
    let phrase = text.to_string();
    let auto_confirm = cli.auto_confirm;

    let result = tokio::task::spawn_blocking(move || {
        let runtime = alice_runtime::Runtime::start(&config, &profile)?;
        println!("Состояние ядра: {}", runtime.diagnostics());
        if runtime.is_degraded() {
            println!("Режим: DEGRADED — пользовательская конфигурация не применена, см. журнал");
        }
        let answer = runtime.ask_confirmed(&phrase, auto_confirm)?;
        Ok::<_, String>((runtime, answer))
    })
    .await;

    let (runtime, answer) = match result {
        Ok(Ok(pair)) => pair,
        Ok(Err(error)) => {
            eprintln!("Не удалось выполнить: {error}");
            return EXIT_FATAL;
        }
        Err(error) => {
            eprintln!("Не удалось выполнить: {error}");
            return EXIT_FATAL;
        }
    };

    println!("Алиса: {}", answer.text);
    for action in &answer.actions {
        println!("  действие: {action}");
    }

    let timeout = Duration::from_secs(15);
    match tokio::time::timeout(timeout, runtime.shutdown()).await {
        Ok(Ok(())) => EXIT_OK,
        Ok(Err(error)) => {
            eprintln!("Критическая ошибка завершения: {error}");
            EXIT_FATAL
        }
        Err(_) => {
            eprintln!("Критическая ошибка завершения: не уложилась в {timeout:?}");
            EXIT_FATAL
        }
    }
}

/// Штатное завершение, ограниченное по времени (шаг 2.8).
/// Истечение тайм-аута — честный отказ, а не «успех».
async fn do_exit(runtime: &mut CoreRuntime, guard: WorkerGuardType) -> Result<(), String> {
    let timeout = Duration::from_secs(runtime.config.lifecycle.shutdown_timeout_sec);
    match tokio::time::timeout(timeout, runtime.shutdown(guard)).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "штатное завершение не уложилось в {timeout:?} (шаг 2.8)"
        )),
    }
}

// Псевдоним типа для читаемости: guard неблокирующего писателя журнала.
type WorkerGuardType = tracing_appender::non_blocking::WorkerGuard;
