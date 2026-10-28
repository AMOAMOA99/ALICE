//! Модель отказов (Шаг 7.1 спеки).
//!
//! Единый каталог видов отказов, которые Fault Tolerance Manager умеет
//! различать. Каждый вид определяет политику реагирования: можно ли
//! ретраить, есть ли смысл в резерве, требует ли вмешательства пользователя.

/// Вид отказа компонента или операции.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// Зависание (процесс жив, ответа нет).
    Hang,
    /// Аварийное завершение процесса.
    Crash,
    /// Превышен тайм-аут операции.
    Timeout,
    /// Нехватка памяти (запуск/исполнение невозможны).
    MemoryShortage,
    /// Повреждение конфигурации.
    ConfigCorruption,
    /// Недоступность сети.
    NetworkUnavailable,
    /// Несовместимость модуля (версия контракта/платформа).
    ModuleIncompatible,
    /// Ошибка модели (ИИ вернул отказ или мусор).
    ModelError,
    /// Повреждение базы данных.
    DatabaseCorruption,
    /// Неудачное обновление компонента.
    FailedUpdate,
}

impl FaultKind {
    /// Стабильное имя (для журналов и отчётов).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hang => "hang",
            Self::Crash => "crash",
            Self::Timeout => "timeout",
            Self::MemoryShortage => "memory-shortage",
            Self::ConfigCorruption => "config-corruption",
            Self::NetworkUnavailable => "network-unavailable",
            Self::ModuleIncompatible => "module-incompatible",
            Self::ModelError => "model-error",
            Self::DatabaseCorruption => "database-corruption",
            Self::FailedUpdate => "failed-update",
        }
    }

    /// Имеет ли смысл повторить операцию после этого отказа.
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::Hang | Self::Timeout | Self::MemoryShortage | Self::NetworkUnavailable
        )
    }

    /// Имеет ли смысл активировать резервную цепочку.
    pub fn fallback_applicable(self) -> bool {
        !matches!(self, Self::ConfigCorruption | Self::FailedUpdate)
    }

    /// Требуется ли сообщить пользователю о характере отказа
    /// (повреждение данных и обновлений всегда видны пользователю).
    pub fn needs_user_report(self) -> bool {
        matches!(
            self,
            Self::ConfigCorruption | Self::DatabaseCorruption | Self::FailedUpdate
        )
    }
}

/// Зарегистрированный отказ: кто, когда, что.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultRecord {
    /// Имя компонента.
    pub component: String,
    /// Вид отказа.
    pub kind: FaultKind,
    /// Момент регистрации (мс Unix).
    pub at_millis: u64,
    /// Техническое пояснение (без секретов).
    pub detail: String,
}
