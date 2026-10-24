//! Шина событий ALICE (шаг 2.4 спеки, компонент S1.1).
//!
//! Гарантии:
//! - конечные очереди на подписчика (никакой бесконечной очереди);
//! - события заполняются ядром (id, время, schema_version), источники
//!   не подделывают служебные поля;
//! - потеря события при переполнении — явная, с журналом и счётчиком;
//! - защита от циклической генерации — ограничение глубины публикаций.
//!
//! См. также [`correlation`] — корреляция событий в «сценарии» (Sentinel, Этап 7),
//! [`store`] — персистентная история событий, [`integrity`] — контроль целостности.

pub mod correlation;
pub mod etw;
pub mod guard;
pub mod integrity;
pub mod normalize;
pub mod reaction;
pub mod sentinel;
pub mod store;

pub use correlation::{Correlator, Finding, Severity};
pub use guard::{Detection, Guard, GuardLedger, RiskLevel};
pub use integrity::{FileState, IntegrityFinding, IntegrityManifest, IntegrityMonitor};
pub use normalize::{normalize, NormalizeError, NormalizedObservation, SystemEventKind};
pub use reaction::{policy_for, reactions_for, Reaction, ReactionLevel};
pub use sentinel::{SentinelConfig, SentinelEngine};
pub use store::{EventStore, StoreError, StoreStats, StoredEvent};

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tracing::{error, trace, warn};

/// Версия схемы события. Изменение структуры события требует её подъёма
/// и обработки потребителей (шаг 2.4: schema_version обязателен).
pub const EVENT_SCHEMA_VERSION: u32 = 1;

/// Максимум вложенных публикаций (публикация из обработчика события).
/// Выше — циклическая генерация, публикатор получает ошибку (шаг 2.4).
const MAX_PUBLISH_DEPTH: u32 = 32;

/// Типы событий Релиза 1 (список спеки). Расширяется версионированием.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// Запуск приложения.
    ApplicationStarted,
    /// Модуль готов.
    ModuleReady,
    /// Отказ модуля.
    ModuleFailed,
    /// Создана задача.
    TaskCreated,
    /// Задача завершена.
    TaskCompleted,
    /// Задача завершилась ошибкой.
    TaskFailed,
    /// Активирован резервный механизм.
    FallbackActivated,
    /// Изменена конфигурация.
    ConfigurationChanged,
    /// Обнаружено давление на ресурсы.
    ResourcePressureDetected,
    /// Создан процесс в ОС (ETW).
    ProcessStart,
    /// Процесс завершён (ETW).
    ProcessEnd,
    /// Событие системного журнала (ETW).
    System,
}

impl EventKind {
    /// Каноничное имя события в snake_case (совпадает со спекой).
    pub fn as_str(&self) -> &'static str {
        match self {
            EventKind::ApplicationStarted => "application_started",
            EventKind::ModuleReady => "module_ready",
            EventKind::ModuleFailed => "module_failed",
            EventKind::TaskCreated => "task_created",
            EventKind::TaskCompleted => "task_completed",
            EventKind::TaskFailed => "task_failed",
            EventKind::FallbackActivated => "fallback_activated",
            EventKind::ConfigurationChanged => "configuration_changed",
            EventKind::ResourcePressureDetected => "resource_pressure_detected",
            EventKind::ProcessStart => "process_start",
            EventKind::ProcessEnd => "process_end",
            EventKind::System => "system",
        }
    }
}

/// Событие ядра. Служебные поля заполняются шиной.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Монотонный идентификатор (порядок потока).
    pub id: u64,
    /// Тип события (контракт из списка `EventKind`).
    pub kind: EventKind,
    /// Unix-время публикации, миллисекунды.
    pub timestamp_ms: u64,
    /// Источник события (имя компонента).
    pub source: String,
    /// Версия схемы события.
    pub schema_version: u32,
    /// Идентификатор задачи, если событие связано с задачей.
    pub task_id: Option<String>,
    /// Структурированные данные (JSON-объект; контракт по схеме версии).
    pub payload: Option<String>,
}

/// Ошибки шины.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BusError {
    /// Циклическая генерация: глубина публикаций превышена.
    #[error("превышена глубина публикаций — цикл событий?")]
    CyclicPublish,
    /// Шина закрыта (остановка ядра).
    #[error("шина событий остановлена")]
    Closed,
}

/// Итог доставки события подписчикам.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishStats {
    /// К каким подписчикам ушло без потерь.
    pub delivered: usize,
    /// К которым не поместилось и было выброшено с журналом.
    pub dropped: usize,
}

/// Подписка: приёмная сторона канала ограниченной ёмкости.
pub struct Subscription {
    receiver: mpsc::Receiver<Event>,
    name: String,
}

impl Subscription {
    /// Имя подписчика (для журнала потерь).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Получение следующего события.
    pub async fn recv(&mut self) -> Option<Event> {
        self.receiver.recv().await
    }

    /// Попытка сразу получить событие, если очередь не пуста.
    pub fn try_recv(&mut self) -> Option<Event> {
        self.receiver.try_recv().ok()
    }
}

/// Счётчики шины.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BusStats {
    /// Всего опубликовано.
    pub published: u64,
    /// Всего выброшено из-за переполнений.
    pub dropped: u64,
}

struct Subscriber {
    id: u64,
    name: Arc<String>,
    sender: mpsc::Sender<Event>,
}

impl std::fmt::Debug for Subscriber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscriber")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("queue_capacity", &self.sender.capacity())
            .finish()
    }
}

/// Шина событий (интерфейс асинхронный, чтобы не блокировать runtime).
#[derive(Debug, Default)]
pub struct EventBus {
    seq: AtomicU64,
    next_sub_id: AtomicU64,
    published: AtomicU64,
    dropped: AtomicU64,
    subscribers: Mutex<Vec<Subscriber>>,
    /// Глубина вложенных публикаций (защита от циклов; Sync через atomic).
    depth: std::sync::atomic::AtomicU32,
}

impl EventBus {
    /// Новая шина.
    pub fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            next_sub_id: AtomicU64::new(0),
            published: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            subscribers: Mutex::new(Vec::new()),
            depth: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// Подписка с собственной ограниченной очередью.
    pub fn subscribe(&self, name: impl Into<String>, capacity: usize) -> Subscription {
        let (sender, receiver) = mpsc::channel(capacity.max(1));
        let name: Arc<String> = Arc::new(name.into());
        let id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        self.locked().push(Subscriber {
            id,
            name: name.clone(),
            sender,
        });
        trace!(target: "events::bus", "подписчик {name} подключён (ёмкость {capacity})");
        Subscription {
            receiver,
            name: name.to_string(),
        }
    }

    /// Отписка по имени (защищает от утечки при перезапуске модуля).
    pub fn unsubscribe(&self, name: &str) -> usize {
        let mut subs = self.locked();
        let before = subs.len();
        subs.retain(|s| s.name.as_str() != name);
        before - subs.len()
    }

    /// Блокировка списка подписчиков с восстановлением после паники:
    /// внутренняя структура шины не имеет промежуточных состояний, поэтому
    /// состояние после паники другого обработчика остаётся корректным.
    fn locked(&self) -> std::sync::MutexGuard<'_, Vec<Subscriber>> {
        use std::sync::PoisonError;
        self.subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Публикация события: служебные поля заполняются шиной.
    /// Переполнение очереди подписчика — потеря для этого подписчика,
    /// фиксируемая в журнале и счётчиках (шаг 2.4).
    pub async fn publish(
        &self,
        kind: EventKind,
        source: impl AsRef<str>,
        payload: Option<String>,
    ) -> Result<PublishStats, BusError> {
        self.publish_with_task(kind, source, payload, None).await
    }

    /// Публикация события с привязкой к задаче.
    pub async fn publish_with_task(
        &self,
        kind: EventKind,
        source: impl AsRef<str>,
        payload: Option<String>,
        task_id: Option<String>,
    ) -> Result<PublishStats, BusError> {
        // Защита от циклической генерации (шаг 2.4): атомарный инкремент,
        // чтобы параллельные публикации не затирали значения друг друга.
        let was = self.depth.fetch_add(1, Ordering::Relaxed);
        if was >= MAX_PUBLISH_DEPTH {
            self.depth.fetch_sub(1, Ordering::Relaxed);
            error!(target: "events::bus", "циклическая генерация событий: глубина {was}");
            return Err(BusError::CyclicPublish);
        }

        let event = Event {
            id: self.seq.fetch_add(1, Ordering::Relaxed),
            kind: kind.clone(),
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            source: source.as_ref().to_string(),
            schema_version: EVENT_SCHEMA_VERSION,
            task_id,
            payload,
        };

        let mut stats = PublishStats {
            delivered: 0,
            dropped: 0,
        };

        {
            let subs = self.locked();
            for sub in subs.iter() {
                match sub.sender.try_send(event.clone()) {
                    Ok(()) => {
                        stats.delivered += 1;
                    }
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        stats.dropped += 1;
                        warn!(
                            target: "events::bus",
                            "потеря события '{}' для подписчика '{}' (полная очередь)",
                            kind.as_str(),
                            sub.name
                        );
                    }
                    // Приёмник закрыт — устаревшая подписка; не блокируем поток.
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        stats.dropped += 1;
                        trace!(target: "events::bus", "подписчик '{}' закрыт", sub.name);
                    }
                }
            }
        }

        self.published.fetch_add(1, Ordering::Relaxed);
        if stats.dropped > 0 {
            self.dropped
                .fetch_add(stats.dropped as u64, Ordering::Relaxed);
        }
        self.depth.fetch_sub(1, Ordering::Relaxed);

        Ok(stats)
    }

    /// Текущие счётчики.
    pub fn stats(&self) -> BusStats {
        BusStats {
            published: self.published.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
        }
    }

    /// Число активных подписчиков.
    pub fn subscriber_count(&self) -> usize {
        self.locked().len()
    }
}
