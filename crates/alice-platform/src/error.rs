//! Ошибки платформенного слоя.
//!
//! Различие между «возможность отсутствует в системе» ([`PlatformError::Unavailable`])
//! и «операция не поддерживается платформой по устройству»
//! ([`PlatformError::Unsupported`]) принципиально: первое — это честное
//! состояние окружения (нет аудиоустройства, нет systemd, нет `ssh`), второе —
//! свойство самой платформы (журнал systemd в Windows). Ни то, ни другое не
//! подменяется фиктивным успехом.

use std::path::PathBuf;

/// Результат платформенной операции.
pub type Result<T> = std::result::Result<T, PlatformError>;

/// Ошибка платформенного слоя.
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    /// Возможность отсутствует в этой системе: нет API, службы, устройства или
    /// программы. Это не отказ и не ошибка логики, а состояние окружения.
    #[error("возможность недоступна: {what} (причина: {why})")]
    Unavailable {
        /// Чего не хватает.
        what: String,
        /// Почему недоступно.
        why: String,
    },
    /// Операция не поддерживается платформой по её устройству.
    #[error("операция не поддерживается этой платформой: {0}")]
    Unsupported(String),
    /// Отказ в доступе: права, песочница или политика.
    #[error("отказано в доступе: {0}")]
    Denied(String),
    /// Объект не найден.
    #[error("не найдено: {0}")]
    NotFound(String),
    /// Некорректный аргумент (в том числе попытка инъекции).
    #[error("некорректный аргумент: {0}")]
    InvalidArgument(String),
    /// Истёк верхний предел времени операции.
    #[error("истёк тайм-аут: {0}")]
    Timeout(String),
    /// Прочий сбой системного вызова.
    #[error("сбой системного вызова: {0}")]
    Failed(String),
}

impl PlatformError {
    /// Возможность недоступна.
    pub fn unavailable(what: impl Into<String>, why: impl Into<String>) -> Self {
        Self::Unavailable {
            what: what.into(),
            why: why.into(),
        }
    }

    /// Операция не поддерживается платформой.
    pub fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported(what.into())
    }

    /// Отказ в доступе.
    pub fn denied(what: impl Into<String>) -> Self {
        Self::Denied(what.into())
    }

    /// Объект не найден.
    pub fn not_found(what: impl Into<String>) -> Self {
        Self::NotFound(what.into())
    }

    /// Некорректный аргумент.
    pub fn invalid(what: impl Into<String>) -> Self {
        Self::InvalidArgument(what.into())
    }

    /// Истёк тайм-аут.
    pub fn timeout(what: impl Into<String>) -> Self {
        Self::Timeout(what.into())
    }

    /// Прочий сбой.
    pub fn failed(what: impl Into<String>) -> Self {
        Self::Failed(what.into())
    }

    /// Это «возможность недоступна»?
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable { .. })
    }

    /// Это «не поддерживается платформой»?
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported(_))
    }
}

impl From<std::io::Error> for PlatformError {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::NotFound => Self::not_found(error.to_string()),
            std::io::ErrorKind::PermissionDenied => Self::denied(error.to_string()),
            std::io::ErrorKind::TimedOut => Self::timeout(error.to_string()),
            std::io::ErrorKind::InvalidInput => Self::invalid(error.to_string()),
            _ => Self::failed(error.to_string()),
        }
    }
}

/// Ошибка для операции с конкретным путём.
///
/// Вид ошибки ввода-вывода сохраняется: «файла нет» и «нет прав» — разные
/// состояния, и вызывающий не должен получать их одним и тем же кодом.
pub fn path_error(path: &std::path::Path, error: std::io::Error) -> PlatformError {
    let detailed = format!("{} ({error})", display_path(path));
    match error.kind() {
        std::io::ErrorKind::NotFound => PlatformError::not_found(detailed),
        std::io::ErrorKind::PermissionDenied => PlatformError::denied(detailed),
        std::io::ErrorKind::TimedOut => PlatformError::timeout(detailed),
        std::io::ErrorKind::InvalidInput => PlatformError::invalid(detailed),
        _ => PlatformError::failed(detailed),
    }
}

/// Читаемое представление пути (без паники на не-UTF-8 путях).
pub fn display_path(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Нормализованный абсолютный путь (без символических ссылок).
pub fn canonicalize(path: &std::path::Path) -> Result<PathBuf> {
    path.canonicalize().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            PlatformError::not_found(display_path(path))
        } else {
            PlatformError::from(error)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_map_to_typed_variants() {
        let not_found: PlatformError =
            std::io::Error::new(std::io::ErrorKind::NotFound, "нет файла").into();
        assert!(matches!(not_found, PlatformError::NotFound(_)));

        let denied: PlatformError =
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "нет прав").into();
        assert!(matches!(denied, PlatformError::Denied(_)));

        let timed: PlatformError =
            std::io::Error::new(std::io::ErrorKind::TimedOut, "долго").into();
        assert!(matches!(timed, PlatformError::Timeout(_)));
    }

    #[test]
    fn unavailable_and_unsupported_are_distinguishable() {
        let unavailable = PlatformError::unavailable("аудио", "нет устройства");
        assert!(unavailable.is_unavailable());
        assert!(!unavailable.is_unsupported());

        let unsupported = PlatformError::unsupported("журнал systemd");
        assert!(unsupported.is_unsupported());
        assert!(!unsupported.is_unavailable());
    }
}
