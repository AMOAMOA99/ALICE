//! Ошибки голосового контура.
//!
//! Различие то же, что и во всём проекте: «возможности нет» (`Unavailable`) —
//! честное состояние окружения, «не поддерживается» (`Unsupported`) — свойство
//! платформы или режима, а сбой устройства — отдельный `Device`. Ни одна из
//! этих ошибок не превращается в «успешно распознано».

use std::time::Duration;

use alice_platform::PlatformError;

/// Результат голосовой операции.
pub type Result<T> = std::result::Result<T, VoiceError>;

/// Ошибка голосового контура.
#[derive(Debug, thiserror::Error)]
pub enum VoiceError {
    /// Возможность недоступна в этом окружении (нет Python, библиотеки, модели,
    /// микрофона). Это не отказ в доступе и не сбой логики.
    #[error("голосовая возможность недоступна: {what} (причина: {why})")]
    Unavailable {
        /// Чего не хватает.
        what: String,
        /// Почему недоступно.
        why: String,
    },
    /// Режим не поддерживается платформой или реализацией.
    #[error("голосовой режим не поддерживается: {0}")]
    Unsupported(String),
    /// Истёк верхний предел времени.
    #[error("истёк тайм-аут: {what} за {after:?}")]
    Timeout {
        /// Что не успело.
        what: String,
        /// Отведённое время.
        after: Duration,
    },
    /// Операция отменена пользователем или вызывающим кодом.
    #[error("голосовая операция отменена")]
    Cancelled,
    /// Сбой устройства ввода или его состояние.
    #[error("ошибка устройства ввода: {0}")]
    Device(String),
    /// Сбой внешнего движка распознавания.
    #[error("ошибка распознавания: {0}")]
    Engine(String),
    /// Некорректные параметры.
    #[error("некорректные параметры: {0}")]
    Invalid(String),
    /// Очередь синтеза переполнена.
    #[error("очередь синтеза переполнена: {0}")]
    Busy(String),
    /// Не хватило памяти под модель синтеза (отказ журнала VRAM).
    ///
    /// Отдельно от [`VoiceError::Unavailable`]: окружение в порядке, модель
    /// установлена, но сейчас её память занята более важным компонентом.
    #[error("синтез речи не получил VRAM: {0}")]
    Resources(String),
    /// Ошибка ввода-вывода (PCM-поток, временный файл).
    #[error("ошибка ввода-вывода: {0}")]
    Io(String),
}

impl VoiceError {
    /// Возможность недоступна?
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable { .. })
    }

    /// Режим не поддерживается?
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported(_))
    }

    /// Это отмена?
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    /// Создать `Unavailable`.
    pub fn unavailable(what: impl Into<String>, why: impl Into<String>) -> Self {
        Self::Unavailable {
            what: what.into(),
            why: why.into(),
        }
    }
}

impl From<PlatformError> for VoiceError {
    fn from(error: PlatformError) -> Self {
        match error {
            PlatformError::Unavailable { what, why } => Self::Unavailable { what, why },
            PlatformError::Unsupported(what) => Self::Unsupported(what),
            PlatformError::Denied(message) => {
                Self::Device(format!("отказано в доступе: {message}"))
            }
            PlatformError::NotFound(message) => Self::Unavailable {
                what: "устройство ввода".into(),
                why: message,
            },
            PlatformError::InvalidArgument(message) => Self::Invalid(message),
            PlatformError::Timeout(message) => Self::Timeout {
                what: message,
                after: Duration::ZERO,
            },
            PlatformError::Failed(message) => Self::Device(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_errors_keep_their_meaning() {
        let unavailable: VoiceError =
            PlatformError::unavailable("микрофон", "нет устройства").into();
        assert!(unavailable.is_unavailable());

        let unsupported: VoiceError = PlatformError::unsupported("X11").into();
        assert!(unsupported.is_unsupported());

        let denied: VoiceError = PlatformError::denied("нет прав").into();
        assert!(matches!(denied, VoiceError::Device(_)));

        let invalid: VoiceError = PlatformError::invalid("формат").into();
        assert!(matches!(invalid, VoiceError::Invalid(_)));
    }

    #[test]
    fn cancellation_is_not_reported_as_success() {
        let cancelled = VoiceError::Cancelled;
        assert!(cancelled.is_cancelled());
        assert!(!cancelled.is_unavailable());
    }
}
