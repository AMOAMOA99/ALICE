//! Ошибки ИИ-слоя (Шаг 12.1).
//!
//! Правило проекта: отсутствие возможности — это [`AiError::Unavailable`] или
//! [`AiError::Unsupported`] с причиной, а не выдуманный успешный ответ.

use std::fmt;
use std::time::Duration;

/// Результат операции ИИ-слоя.
pub type Result<T> = std::result::Result<T, AiError>;

/// Ошибка ИИ-слоя.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiError {
    /// Возможности нет на этой машине (нет runtime, модели, устройства).
    Unavailable {
        /// Что именно недоступно.
        what: String,
        /// Причина, по которой это недоступно.
        why: String,
    },

    /// Возможность не поддерживается выбранной реализацией.
    Unsupported(String),

    /// Операция не уложилась в верхнюю границу времени.
    Timeout {
        /// Что не успело.
        what: String,
        /// Верхняя граница времени.
        after: Duration,
    },

    /// Операция отменена пользователем или родительской задачей.
    Cancelled,

    /// Запрос не помещается в контекстное окно даже после сжатия.
    ContextOverflow {
        /// Лимит контекста модели.
        limit: usize,
        /// Оценка требуемого объёма.
        estimated: usize,
    },

    /// Провайдер ответил ошибкой.
    Provider {
        /// Идентификатор провайдера.
        provider: String,
        /// HTTP-код, если он был.
        status: Option<u16>,
        /// Сообщение провайдера (уже без секретов).
        message: String,
    },

    /// Некорректный запрос или аргументы.
    Invalid(String),

    /// Действие запрещено разрешениями.
    Denied(String),

    /// Ни одна модель не подходит под требования и ресурсы.
    NoModel(String),

    /// Ошибка ввода-вывода (файлы моделей, процессы runtime).
    Io(String),
}

impl AiError {
    /// Удобный конструктор «недоступно».
    pub fn unavailable(what: impl Into<String>, why: impl Into<String>) -> Self {
        Self::Unavailable {
            what: what.into(),
            why: why.into(),
        }
    }

    /// Отмена — не ошибка отказа, а отдельный исход.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    /// Стоит ли повторять запрос (для планировщика и резервных моделей).
    pub fn retryable(&self) -> bool {
        match self {
            Self::Timeout { .. } | Self::Unavailable { .. } => true,
            Self::Provider { status, .. } => match status {
                Some(code) => *code == 429 || *code >= 500,
                None => true,
            },
            Self::Cancelled
            | Self::Unsupported(_)
            | Self::ContextOverflow { .. }
            | Self::Invalid(_)
            | Self::Denied(_)
            | Self::NoModel(_)
            | Self::Io(_) => false,
        }
    }
}

impl fmt::Display for AiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable { what, why } => {
                write!(formatter, "недоступно: {what} ({why})")
            }
            Self::Unsupported(what) => write!(formatter, "не поддерживается: {what}"),
            Self::Timeout { what, after } => {
                write!(formatter, "тайм-аут: {what} не завершилось за {after:?}")
            }
            Self::Cancelled => write!(formatter, "операция отменена"),
            Self::ContextOverflow { limit, estimated } => write!(
                formatter,
                "контекст переполнен: требуется ~{estimated} токенов при лимите {limit}"
            ),
            Self::Provider {
                provider,
                status,
                message,
            } => match status {
                Some(code) => write!(
                    formatter,
                    "провайдер {provider} вернул ошибку (HTTP {code}): {message}"
                ),
                None => write!(formatter, "провайдер {provider} вернул ошибку: {message}"),
            },
            Self::Invalid(reason) => write!(formatter, "некорректный запрос: {reason}"),
            Self::Denied(reason) => write!(formatter, "запрещено: {reason}"),
            Self::NoModel(reason) => write!(formatter, "нет подходящей модели: {reason}"),
            Self::Io(reason) => write!(formatter, "ошибка ввода-вывода: {reason}"),
        }
    }
}

impl std::error::Error for AiError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_and_unsupported_are_not_success() {
        let unavailable = AiError::unavailable("модель", "нет файла");
        assert!(unavailable.to_string().contains("недоступно"));
        assert!(unavailable.retryable());
        assert!(!AiError::Unsupported("нет".into()).retryable());
    }

    #[test]
    fn cancellation_is_distinct_from_failure() {
        assert!(AiError::Cancelled.is_cancelled());
        assert!(!AiError::Cancelled.retryable());
        assert!(!AiError::Timeout {
            what: "запрос".into(),
            after: Duration::from_secs(1)
        }
        .is_cancelled());
    }

    #[test]
    fn provider_errors_map_to_retryability() {
        let limited = AiError::Provider {
            provider: "local".into(),
            status: Some(429),
            message: "too many requests".into(),
        };
        assert!(limited.retryable());
        assert!(limited.to_string().contains("HTTP 429"));

        let bad = AiError::Provider {
            provider: "local".into(),
            status: Some(400),
            message: "bad request".into(),
        };
        assert!(!bad.retryable());
        assert!(bad.to_string().contains("HTTP 400"));
    }
}
