//! Инициализация журналирования (обязанность минимального приложения, Шаг 1.3).
//!
//! Два приёмника: консоль (оператор) + файл `logs/alice.log` (диагностика).
//! Запрещено попадание секретов и приватных данных в журнал — это
//! контролируется дисциплиной вызовов (docs/PROJECT.md).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::filter::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::config::AppConfig;

/// Приёмник консольного слоя журнала.
///
/// Обычные приложения пишут в stdout. Процесс, у которого stdout занят
/// протоколом (JSON-RPC ядра), обязан писать журнал в stderr — иначе
/// строки журнала смешаются с ответами.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Console {
    /// Стандартный вывод — обычные приложения.
    Stdout,
    /// Стандартный поток ошибок — процессы, чей stdout занят протоколом.
    Stderr,
}

static CONSOLE_STDERR: AtomicBool = AtomicBool::new(false);

/// Выбрать приёмник консольного журнала. Нужно вызвать до инициализации
/// журнала (до `Runtime::start`); повторные вызовы меняют только будущие слои.
pub fn set_console(console: Console) {
    CONSOLE_STDERR.store(console == Console::Stderr, Ordering::Relaxed);
}

/// Писатель консольного слоя: stdout или stderr выбирается при каждой записи,
/// поэтому слой имеет один тип независимо от приёмника.
struct ConsoleWriter;

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for ConsoleWriter {
    type Writer = Box<dyn std::io::Write + 'a>;

    fn make_writer(&'a self) -> Self::Writer {
        if CONSOLE_STDERR.load(Ordering::Relaxed) {
            Box::new(std::io::stderr())
        } else {
            Box::new(std::io::stdout())
        }
    }
}

/// Инициализирует журнал. Возвращает guard неблокирующего писателя файла:
/// его нужно удерживать до конца работы (иначе записи теряются).
pub fn init(app: &AppConfig) -> Result<WorkerGuard, String> {
    let log_dir = Path::new(&app.log.dir);
    std::fs::create_dir_all(log_dir).map_err(|e| {
        format!(
            "не удалось создать каталог журнала {}: {e}",
            log_dir.display()
        )
    })?;

    let file_writer = tracing_appender::rolling::daily(log_dir, "alice.log");
    let (non_blocking_file, guard) = tracing_appender::non_blocking(file_writer);

    // Явная переменная окружения (RUST_LOG) перекрывает настройку профиля.
    let env_filter = std::env::var("RUST_LOG")
        .ok()
        .map(EnvFilter::new)
        .unwrap_or_else(|| EnvFilter::new(app.log.level.to_string()));

    let console_layer = tracing_subscriber::fmt::layer().with_writer(ConsoleWriter);
    let file_layer = tracing_subscriber::fmt::layer().with_writer(non_blocking_file);

    // Повторная инициализация не должна ронять процесс: второй runtime (или
    // тест в том же процессе) уже имеет глобальный подписчик, и журнал
    // работает. `.init()` в этом случае паникует — это не ошибка журнала.
    let _ = tracing_subscriber::registry()
        .with(env_filter)
        .with(console_layer)
        .with(file_layer)
        .try_init();

    Ok(guard)
}
