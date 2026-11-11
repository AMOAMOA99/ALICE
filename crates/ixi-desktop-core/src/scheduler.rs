//! Исполнитель расписаний: выполняет то, что хранилище признало наступившим.
//!
//! Хранение и решение «пора ли» живут в `ixi-memory` (`schedule_store`), а
//! арифметика времени — в `ixi_core::schedule`. Здесь только исполнение:
//!
//! * `notify` — запись в ленту событий;
//! * `tool` — вызов инструмента из списка безопасной автоматизации через тот
//!   же мост и ту же матрицу разрешений, что и просьба пользователя.
//!   Происхождение — `Trusted`: задание создал и включил сам человек.
//!   Подтверждающий — `GrantedAutoApprove`: опасное без человека не выполняется;
//! * `macro` — запуск сохранённого включённого макроса тем же исполнителем,
//!   что и ручной `macro_run` (`crate::macros`);
//! * события — наблюдение за файлами опросом (без новых зависимостей) и запуск
//!   «при старте IXI».
//!
//! Ошибка одного задания не останавливает worker: она записывается в журнал
//! запусков, а повторы и автопауза решает хранилище. Отказ самой базы worker
//! тоже переживает: соединение закрывается, поток ждёт с растущей паузой
//! (1 с → 60 с) и открывает базу заново, вместо того чтобы замолчать навсегда.
//! Соединение одно на весь поток: `open_secure` выполняет полный
//! `PRAGMA integrity_check`, и повторять его дважды в секунду незачем.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use ixi_core::journal::{Chain, JournalSink};
use ixi_memory::feature_store::DueScheduleNotification;
use ixi_memory::schedule_store::ScheduledAction;
use ixi_memory::MemoryDb;
use ixi_security::Provenance;

use crate::Desktop;

/// Как часто опрашиваются отслеживаемые файлы, мс.
const WATCH_POLL_MS: i64 = 5_000;
/// Сколько записей каталога учитывается в его «отпечатке».
const MAX_DIR_ENTRIES: usize = 10_000;
/// Длина результата инструмента в журнале запусков (символов).
const RESULT_CHARS: usize = 300;
/// Пауза между проходами worker-а, мс.
pub(crate) const TICK_MS: u64 = 500;
/// Первая пауза после отказа базы, мс.
pub(crate) const RETRY_START_MS: u64 = 1_000;
/// Предел паузы после отказов, мс.
const RETRY_MAX_MS: u64 = 60_000;

/// Отпечаток файла или каталога: `(записей, суммарный размер, новейшая правка мс)`.
type Signature = (u64, u64, u128);

/// Состояние наблюдения за одним путём.
struct WatchState {
    path: String,
    /// Отпечаток, от которого считаем изменения; `None` — пути нет.
    baseline: Option<Signature>,
    /// Изменение, замеченное один раз: стреляем, когда оно устоялось.
    pending: Option<Option<Signature>>,
}

/// Наблюдатель за файлами в расписаниях «при изменении».
#[derive(Default)]
pub(crate) struct FileWatch {
    state: HashMap<String, WatchState>,
    last_poll_ms: i64,
}

impl FileWatch {
    /// Опросить пути и поставить в очередь задания, у которых изменение устоялось.
    ///
    /// Первое наблюдение лишь запоминает исходное состояние: запуск IXI не
    /// считается изменением. Изменение должно продержаться два опроса подряд,
    /// иначе копирование большого файла вызывало бы действие на полпути.
    fn poll(&mut self, db: &MemoryDb, now: i64) {
        if now - self.last_poll_ms < WATCH_POLL_MS {
            return;
        }
        self.last_poll_ms = now;
        let Ok(watches) = db.enabled_file_watches() else {
            return;
        };
        let roots = db.filesystem_roots().unwrap_or_default();
        let active: HashSet<&str> = watches.iter().map(|(id, _)| id.as_str()).collect();
        self.state.retain(|id, _| active.contains(id.as_str()));
        for (id, path) in &watches {
            if !inside_roots(path, &roots) {
                continue;
            }
            let current = signature(Path::new(path));
            let entry = self.state.entry(id.clone()).or_insert_with(|| WatchState {
                path: path.clone(),
                baseline: current,
                pending: None,
            });
            if entry.path != *path {
                entry.path = path.clone();
                entry.baseline = current;
                entry.pending = None;
                continue;
            }
            if current == entry.baseline {
                entry.pending = None;
                continue;
            }
            if entry.pending == Some(current) {
                let queued = db
                    .queue_schedule_event(id, now, "изменился отслеживаемый путь")
                    .unwrap_or(false);
                // Не поставили (идёт предыдущий запуск или рано): изменение
                // не теряем, увидим его на следующем опросе.
                if queued {
                    entry.baseline = current;
                    entry.pending = None;
                }
            } else {
                entry.pending = Some(current);
            }
        }
    }
}

/// Путь лежит внутри разрешённого корня и не уходит наверх через `..`.
fn inside_roots(path: &str, roots: &[String]) -> bool {
    let candidate = Path::new(path);
    !candidate
        .components()
        .any(|part| matches!(part, Component::ParentDir))
        && roots.iter().any(|root| candidate.starts_with(root))
}

fn modified_ms(meta: &std::fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_millis())
}

/// Отпечаток пути; `None`, если пути нет или он недоступен.
fn signature(path: &Path) -> Option<Signature> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.is_file() {
        return Some((1, meta.len(), modified_ms(&meta)));
    }
    let mut count = 0u64;
    let mut total = 0u64;
    let mut newest = modified_ms(&meta);
    for entry in std::fs::read_dir(path)
        .ok()?
        .take(MAX_DIR_ENTRIES)
        .flatten()
    {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        count += 1;
        total = total.saturating_add(meta.len());
        newest = newest.max(modified_ms(&meta));
    }
    Some((count, total, newest))
}

/// Одно срабатывание: захватить наступившее, выполнить, закрыть в журнале.
///
/// Соединение приходит снаружи: worker держит его между проходами, чтобы не
/// платить за `open_secure` (полный `integrity_check`) дважды в секунду.
///
/// # Errors
/// Только отказ базы или ленты событий: ошибки самих действий записываются
/// в журнал запусков и сюда не поднимаются.
pub(crate) fn run_due(
    desktop: &Arc<Desktop>,
    watch: &mut FileWatch,
    db: &Arc<MemoryDb>,
) -> Result<usize, String> {
    let now = ixi_memory::now_millis();
    watch.poll(db, now);
    let mut due = db.pending_schedule_notifications().map_err(|error| {
        format!("Не удалось восстановить захваченные задания scheduler-а: {error}")
    })?;
    due.extend(
        db.claim_due_schedule_notifications(now)
            .map_err(|error| format!("Не удалось забрать задания scheduler-а: {error}"))?,
    );
    let count = due.len();
    let mut first_error = None;
    for job in due {
        if let Err(error) = run_job(desktop, db, &job) {
            first_error.get_or_insert(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(count),
    }
}

/// Поставить в очередь задания «при запуске IXI».
pub(crate) fn fire_startup(db: &MemoryDb) {
    let _ = db.fire_startup_schedules(ixi_memory::now_millis());
}

/// Следующая пауза после отказа: удвоение до предела.
pub(crate) fn next_retry_ms(current: u64) -> u64 {
    current.saturating_mul(2).min(RETRY_MAX_MS)
}

/// Состояние worker-а между тиками: соединение, флаг стартовых заданий и пауза.
///
/// Существует отдельно от цикла, чтобы правило «отказ не убивает worker» было
/// проверяемым без настоящего `Desktop`: цикл лишь спит столько, сколько скажет
/// состояние, и повторяет шаг.
pub(crate) struct WorkerState {
    db: Option<Arc<MemoryDb>>,
    startup_fired: bool,
    pause_ms: u64,
}

impl WorkerState {
    pub(crate) fn new() -> Self {
        Self {
            db: None,
            startup_fired: false,
            pause_ms: RETRY_START_MS,
        }
    }

    /// Открытое соединение, если оно есть.
    pub(crate) fn connection(&self) -> Option<&Arc<MemoryDb>> {
        self.db.as_ref()
    }

    /// Принять открытое соединение. `true` — сейчас нужно поставить в очередь
    /// задания «при запуске IXI»; повторно этого не случится даже после
    /// переоткрытия базы.
    pub(crate) fn connected(&mut self, db: Arc<MemoryDb>) -> bool {
        self.db = Some(db);
        if self.startup_fired {
            return false;
        }
        self.startup_fired = true;
        true
    }

    /// Отказ базы: соединение закрыто. Вернуть паузу до следующей попытки.
    pub(crate) fn failed(&mut self) -> u64 {
        self.db = None;
        let pause = self.pause_ms;
        self.pause_ms = next_retry_ms(pause);
        pause
    }

    /// Успешный проход: пауза сбрасывается. Вернуть паузу до следующего тика.
    pub(crate) fn succeeded(&mut self) -> u64 {
        self.pause_ms = RETRY_START_MS;
        TICK_MS
    }
}

/// Сообщить об отказе worker-а в локальную ленту: без паники и без секретов.
pub(crate) fn report_failure(desktop: &Desktop, text: &str) {
    let _ = emit(desktop, "scheduler", text.to_string(), "warn");
}

/// Записать событие в ленту; `false` — лента заблокирована.
fn emit(desktop: &Desktop, name: &str, text: String, level: &'static str) -> bool {
    desktop
        .events
        .lock()
        .map(|mut log| {
            log.push(
                "schedule_notification",
                "scheduler",
                format!("{name}: {text}"),
                level,
            );
        })
        .is_ok()
}

fn run_job(
    desktop: &Arc<Desktop>,
    db: &Arc<MemoryDb>,
    job: &DueScheduleNotification,
) -> Result<(), String> {
    match &job.action {
        ScheduledAction::Notify { message } => {
            if !emit(desktop, &job.name, message.clone(), "info") {
                return Err("Event feed заблокирован; уведомление осталось pending".to_string());
            }
            db.finish_schedule_run(
                &job.id,
                job.scheduled_ms,
                true,
                "notification emitted to local event feed",
            )
            .map(|_| ())
            .map_err(|error| {
                format!("Уведомление создано, но история scheduler-а не закрыта: {error}")
            })
        }
        ScheduledAction::Tool { tool, args } => {
            let outcome = ToolRunner::new(db).and_then(|runner| runner.run(tool, args));
            finish_action(desktop, db, job, tool, outcome)
        }
        ScheduledAction::Macro { macro_id } => {
            let outcome = crate::macros::run_macro(db, macro_id).and_then(|report| {
                if report.ok() {
                    Ok(report.summary())
                } else {
                    Err(report.summary())
                }
            });
            finish_action(desktop, db, job, "макрос", outcome)
        }
    }
}

/// Записать итог действия в ленту и закрыть запуск в журнале.
fn finish_action(
    desktop: &Arc<Desktop>,
    db: &Arc<MemoryDb>,
    job: &DueScheduleNotification,
    label: &str,
    outcome: Result<String, String>,
) -> Result<(), String> {
    let (success, detail, level) = match &outcome {
        Ok(text) => (true, text.clone(), "info"),
        Err(reason) => (false, reason.clone(), "warn"),
    };
    let _ = emit(
        desktop,
        &job.name,
        if success {
            format!("{label}: выполнено")
        } else {
            format!("{label}: не выполнено ({detail})")
        },
        level,
    );
    db.finish_schedule_run(&job.id, job.scheduled_ms, success, &detail)
        .map(|_| ())
        .map_err(|error| format!("Запуск выполнен, но история scheduler-а не закрыта: {error}"))
}

/// Исполнитель инструментов без человека рядом: один мост и одна цепочка
/// журнала на весь запуск (задание или макрос из многих шагов).
///
/// Каждый вызов проходит тот же мост и ту же матрицу разрешений, что и
/// просьба пользователя. Происхождение — `Trusted`: задание или макрос создал
/// и включил сам человек. Подтверждающий — `GrantedAutoApprove`: опасное
/// (высокий риск) без человека не выполняется.
pub(crate) struct ToolRunner {
    bridge: ixi_ai::tools::ToolBridge,
    chain: Chain,
}

impl ToolRunner {
    /// Собрать исполнитель; запись журнала идёт в базу `db`.
    pub(crate) fn new(db: &Arc<MemoryDb>) -> Result<Self, String> {
        let bridge = ixi_runtime::agent::build_tool_bridge_with(Some(Arc::new(
            ixi_ai::tools::GrantedAutoApprove,
        )))
        .map_err(|error| format!("мост инструментов не собран: {error}"))?;
        let sink: Arc<dyn JournalSink> = db.clone();
        let chain = Chain::new(ixi_memory::new_correlation_id(), sink);
        Ok(Self { bridge, chain })
    }

    /// Выполнить один инструмент; `Ok` — текст результата, `Err` — причина.
    ///
    /// Контракт проверяется мостом, а не списком: если инструмент исчез из
    /// реестра или стал небезопасным, он не запустится.
    pub(crate) fn run(&self, tool: &str, args: &serde_json::Value) -> Result<String, String> {
        if self.bridge.contract(tool).is_none() {
            return Err(format!("инструмент «{tool}» не зарегистрирован"));
        }
        let call = ixi_ai::message::ToolCall::new("scheduler", tool.to_string(), args.clone());
        let cancel = tokio_util::sync::CancellationToken::new();
        let future = self
            .bridge
            .execute_in_chain(&call, &cancel, Provenance::Trusted, &self.chain);
        // Два пути вызова. Поток планировщика не асинхронный: там поднимается
        // собственный runtime ровно на вызов. Запуск из диспетчера ядра идёт
        // внутрь async-задачи: вложенный runtime там создать и бросить нельзя,
        // поэтому блокируем поток задачи через `block_in_place`.
        let outcome = match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| handle.block_on(future))
            }
            Ok(_) => {
                return Err("инструмент нельзя запускать внутри однопоточного runtime".to_string())
            }
            Err(_) => {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| format!("runtime не создан: {error}"))?;
                runtime.block_on(future)
            }
        };
        let content: String = outcome.content.chars().take(RESULT_CHARS).collect();
        if outcome.is_success() {
            Ok(content)
        } else {
            Err(format!("{}: {content}", outcome.status))
        }
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn signature_changes_when_a_directory_gains_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let before = signature(dir.path());
        std::fs::write(dir.path().join("a.txt"), b"hello").unwrap();
        let after = signature(dir.path());
        assert_ne!(before, after);
        assert_eq!(after.map(|s| s.0), Some(1));
    }

    #[test]
    fn missing_path_has_no_signature() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(signature(&dir.path().join("нет")), None);
    }

    #[test]
    fn retry_pause_doubles_and_stops_at_the_ceiling() {
        assert_eq!(TICK_MS, 500);
        assert_eq!(next_retry_ms(RETRY_START_MS), 2_000);
        assert_eq!(next_retry_ms(32_000), RETRY_MAX_MS);
        assert_eq!(next_retry_ms(RETRY_MAX_MS), RETRY_MAX_MS);
        assert_eq!(next_retry_ms(u64::MAX), RETRY_MAX_MS);
    }

    #[test]
    fn worker_retries_after_a_failure_and_fires_startup_once() {
        let mut state = WorkerState::new();
        assert!(state.connection().is_none());

        // Отказ не оставляет соединения и удлиняет паузу: worker повторит шаг,
        // вместо того чтобы завершиться и замолчать до перезапуска.
        assert_eq!(state.failed(), RETRY_START_MS);
        assert_eq!(state.failed(), 2 * RETRY_START_MS);
        assert_eq!(state.failed(), 4 * RETRY_START_MS);
        assert!(state.connection().is_none());

        // База открылась: задания «при запуске IXI» — только один раз.
        let db = Arc::new(MemoryDb::open_in_memory().unwrap());
        assert!(state.connected(Arc::clone(&db)));
        assert!(state.connection().is_some());
        assert_eq!(state.succeeded(), TICK_MS);

        // Переоткрытие после очередного отказа стартовые задания не повторяет.
        assert!(!state.connected(db));

        // Успешный проход сбросил паузу: следующий отказ снова ждёт секунду.
        assert_eq!(state.failed(), RETRY_START_MS);
        assert!(state.connection().is_none());
    }

    #[test]
    fn roots_guard_rejects_outside_and_traversal() {
        let roots = vec!["/data/work".to_string()];
        assert!(inside_roots("/data/work/reports", &roots));
        assert!(!inside_roots("/data/other", &roots));
        assert!(!inside_roots("/data/work/../secret", &roots));
        assert!(!inside_roots("/data/work", &[]));
    }
}
