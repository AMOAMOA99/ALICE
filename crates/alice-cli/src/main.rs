//! ALICE CLI — точка входа минимального приложения (Этап 1, Шаг 1.3).
//!
//! Обязанности первого приложения по спеки:
//! - запускаться;
//! - загружать конфигурацию (с деградацией на default-слой, без краша);
//! - создавать журнал;
//! - проверять состояние ядра;
//! - корректно завершаться;
//! - сообщать о критических ошибках (код выхода 1).
//!
//! На этом шаге тяжёлые модели и сложные интеграции не подключаются.

use std::path::PathBuf;
use std::time::Duration;

use alice_core::{CoreRuntime, InitError};

/// Коды выхода (контракт оператора/CI):
/// 0 — штатное завершение; 1 — критическая ошибка (запуск или завершение).
const EXIT_OK: i32 = 0;
const EXIT_FATAL: i32 = 1;

/// Аргументы v1:
/// - `--config <ПУТЬ>` — путь пользовательской конфигурации (по умолчанию `config/alice.toml`);
/// - `--self-check` — проверка состояния ядра с немедленным штатным завершением.
#[derive(Debug)]
struct Cli {
    config: PathBuf,
    self_check: bool,
}

fn parse_args() -> Result<Cli, String> {
    let mut config = PathBuf::from("config/alice.toml");
    let mut self_check = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                let value = args.next().ok_or("--config: указан без значения")?;
                config = PathBuf::from(value);
            }
            "--self-check" => self_check = true,
            "--help" | "-h" => {
                println!("ALICE CORE v{}", env!("CARGO_PKG_VERSION"));
                println!("Использование: alice-cli [--config <путь>] [--self-check]");
                return Err("__help__".to_string());
            }
            other => return Err(format!("неизвестный аргумент: '{other}' (см. --help)")),
        }
    }

    Ok(Cli { config, self_check })
}

#[tokio::main]
async fn main() {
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
