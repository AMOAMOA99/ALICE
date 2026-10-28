//! Result-модель операций (шаг 2.6 спеки, компонент S0.1).
//!
//! Все инструменты и шаги планировщика возвращают стандартизированный
//! результат. Главный запрет: никогда не превращать ошибку в `Ok`.

use std::fmt;
use std::time::Duration;

/// Статус выполнения операции — полный набор из спеки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationStatus {
    /// Успешное выполнение.
    Ok,
    /// Отказ.
    Fail,
    /// Тайм-аут.
    Timeout,
    /// Отмена.
    Cancelled,
    /// Частичный успех.
    Partial,
    /// Временная недоступность.
    Unavailable,
    /// Требуется подтверждение пользователя.
    ConfirmRequired,
}

impl fmt::Display for OperationStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            OperationStatus::Ok => "ok",
            OperationStatus::Fail => "fail",
            OperationStatus::Timeout => "timeout",
            OperationStatus::Cancelled => "cancelled",
            OperationStatus::Partial => "partial",
            OperationStatus::Unavailable => "unavailable",
            OperationStatus::ConfirmRequired => "confirm_required",
        };
        f.write_str(s)
    }
}

/// Стандартизированный результат операции.
///
/// - `data` — полезные данные (обобщение через значение, сериализуемое при необходимости);
/// - `user_message` — сообщение для пользователя;
/// - `technical_reason` — техническая причина ошибки (для журнала);
/// - `duration` — длительность выполнения;
/// - `retry_hint` — сведения о повторной попытке;
/// - `partial_info` — информация о частичном выполнении.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationResult<D = ()> {
    /// Статус выполнения (см. `OperationStatus`).
    pub status: OperationStatus,
    /// Полезные данные при успехе/частичном успехе.
    pub data: Option<D>,
    /// Сообщение для пользователя.
    pub user_message: Option<String>,
    /// Техническая причина ошибки (для журнала, не для пользователя).
    pub technical_reason: Option<String>,
    /// Длительность выполнения.
    pub duration: Option<Duration>,
    /// Подсказка о повторной попытке.
    pub retry_hint: Option<String>,
    /// Информация о частичном выполнении.
    pub partial_info: Option<String>,
}

impl<D> OperationResult<D> {
    /// Успех с данными.
    pub fn success(data: D) -> Self {
        Self {
            status: OperationStatus::Ok,
            data: Some(data),
            ..Self::none()
        }
    }

    /// Успех без данных.
    pub fn success_unit() -> Self
    where
        D: Default,
    {
        Self {
            status: OperationStatus::Ok,
            data: Some(D::default()),
            ..Self::none()
        }
    }

    /// Отказ: обязательны пользовательское сообщение и техническая причина.
    /// Запрет пустого отказа — нельзя сообщать об ошибке без причины.
    pub fn failure(user_message: impl Into<String>, technical_reason: impl Into<String>) -> Self {
        Self {
            status: OperationStatus::Fail,
            data: None,
            user_message: Some(user_message.into()),
            technical_reason: Some(technical_reason.into()),
            ..Self::none()
        }
    }

    /// Отказ с указанием на повторную попытку.
    pub fn failure_retryable(
        user_message: impl Into<String>,
        technical_reason: impl Into<String>,
        retry_hint: impl Into<String>,
    ) -> Self {
        let mut r = Self::failure(user_message, technical_reason);
        r.retry_hint = Some(retry_hint.into());
        r
    }

    /// Тайм-аут: операция не завершена, повтор возможен.
    pub fn timeout(user_message: impl Into<String>, technical_reason: impl Into<String>) -> Self {
        Self {
            status: OperationStatus::Timeout,
            data: None,
            user_message: Some(user_message.into()),
            technical_reason: Some(technical_reason.into()),
            ..Self::none()
        }
    }

    /// Отмена: требование спеки — сообщать фактическое состояние,
    /// если необратимая часть могла быть выполнена (`fact`).
    pub fn cancelled(fact: impl Into<String>) -> Self {
        Self {
            status: OperationStatus::Cancelled,
            data: None,
            user_message: Some(fact.into()),
            ..Self::none()
        }
    }

    /// Частичный успех.
    pub fn partial(data: D, partial_info: impl Into<String>) -> Self {
        Self {
            status: OperationStatus::Partial,
            data: Some(data),
            partial_info: Some(partial_info.into()),
            ..Self::none()
        }
    }

    /// Временная недоступность.
    pub fn unavailable(
        user_message: impl Into<String>,
        technical_reason: impl Into<String>,
    ) -> Self {
        Self {
            status: OperationStatus::Unavailable,
            data: None,
            user_message: Some(user_message.into()),
            technical_reason: Some(technical_reason.into()),
            ..Self::none()
        }
    }

    /// Требуется подтверждение (шаг 4.3).
    pub fn confirm_required(user_message: impl Into<String>) -> Self {
        Self {
            status: OperationStatus::ConfirmRequired,
            data: None,
            user_message: Some(user_message.into()),
            ..Self::none()
        }
    }

    /// Установка длительности выполнения.
    pub fn with_duration(mut self, duration: Duration) -> Self {
        self.duration = Some(duration);
        self
    }

    fn none() -> Self {
        Self {
            status: OperationStatus::Ok,
            data: None,
            user_message: None,
            technical_reason: None,
            duration: None,
            retry_hint: None,
            partial_info: None,
        }
    }

    /// Операция считается успешной для потока задач только при `Ok | Partial`.
    /// Все остальные статусы — не успех.
    pub fn is_success(&self) -> bool {
        matches!(self.status, OperationStatus::Ok | OperationStatus::Partial)
    }
}

impl<D> fmt::Display for OperationResult<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.status)?;
        if let Some(m) = &self.user_message {
            write!(f, ": {m}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_carries_data() {
        let r: OperationResult<u32> = OperationResult::success(42);
        assert_eq!(r.status, OperationStatus::Ok);
        assert_eq!(r.data, Some(42));
        assert!(r.is_success());
    }

    #[test]
    fn failure_requires_reasons() {
        let r = OperationResult::<()>::failure("не удалось открыть файл", "fs error 5");
        assert_eq!(r.status, OperationStatus::Fail);
        assert!(!r.is_success());
        assert!(r.user_message.is_some());
        assert!(r.technical_reason.is_some());
    }

    #[test]
    fn timeout_is_not_success() {
        let r = OperationResult::<()>::timeout("истекло время", "10 s elapsed");
        assert_eq!(r.status, OperationStatus::Timeout);
        assert!(!r.is_success());
    }

    #[test]
    fn cancelled_reports_fact_not_denial() {
        let r = OperationResult::<()>::cancelled("внешний процесс уже удалил файл");
        assert_eq!(r.status, OperationStatus::Cancelled);
        assert!(r.user_message.is_some());
        assert!(!r.is_success());
    }

    #[test]
    fn partial_is_success_with_info() {
        let r = OperationResult::partial(3, "обработано 3 из 5 файлов");
        assert!(r.is_success());
        assert_eq!(r.partial_info.as_deref(), Some("обработано 3 из 5 файлов"));
    }

    #[test]
    fn unavailable_and_confirm_are_not_success() {
        assert!(!OperationResult::<()>::unavailable("нет доступа", "err").is_success());
        assert!(!OperationResult::<()>::confirm_required("подтвердите действие").is_success());
    }

    #[test]
    fn retry_hint_only_for_failure_retryable() {
        let r = OperationResult::<()>::failure_retryable(
            "недоступен",
            "conn refused",
            "повтор через 2 с",
        );
        assert_eq!(r.retry_hint.as_deref(), Some("повтор через 2 с"));
        assert!(!r.is_success());
    }

    #[test]
    fn all_statuses_present() {
        // Защита от случайного сужения набора статусов спеки.
        for s in [
            OperationStatus::Ok,
            OperationStatus::Fail,
            OperationStatus::Timeout,
            OperationStatus::Cancelled,
            OperationStatus::Partial,
            OperationStatus::Unavailable,
            OperationStatus::ConfirmRequired,
        ] {
            assert!(!s.to_string().is_empty());
        }
    }

    #[test]
    fn step_2_6_full_field_contract() {
        // Контракт Шага 2.6: каждый пункт списка спеки представлен в модели.
        let mut r = OperationResult::<String>::failure("не удалось", "err");
        r.data.get_or_insert(String::new());
        let d = std::time::Duration::from_millis(5);
        let r = r.with_duration(d);

        // статус — различаем 7 состояний (проверено в all_statuses_present)
        assert_eq!(r.status, OperationStatus::Fail);
        // полезные данные
        assert!(r.data.is_some());
        // сообщение пользователя
        assert_eq!(r.user_message.as_deref(), Some("не удалось"));
        // техническая причина ошибки
        assert_eq!(r.technical_reason.as_deref(), Some("err"));
        // длительность
        assert_eq!(r.duration, Some(d));
        // сведения о повторной попытке
        assert!(r.retry_hint.is_none());
        let manual = OperationResult::<()>::failure_retryable("n", "t", "через 2 с");
        assert!(manual.retry_hint.is_some());
        // необходимость подтверждения
        assert_eq!(
            OperationResult::<()>::confirm_required("требуется подтверждение").status,
            OperationStatus::ConfirmRequired
        );
        // информация о частичном выполнении
        let partial = OperationResult::partial("данные", "3 из 5");
        assert_eq!(partial.partial_info.as_deref(), Some("3 из 5"));
        // запрет превращать ошибку в успех
        assert!(!r.is_success());
        assert!(partial.is_success());
    }
}
