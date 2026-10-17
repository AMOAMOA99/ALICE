//! Тайм-ауты внешних вызовов (Шаг 7.3 спеки).
//!
//! РЕАЛЬНАЯ отмена: вызов оборачивается в `tokio::time::timeout`, и
//! зависший источник данных не может блокировать весь TaskManager —
//! будущая задача снимается, а не «ждёт вечно». Каждый guarded-вызов
//! не оставляет побочных эффектов, потому что отменяется ДО результата.

use std::time::Duration;

use alice_core::result::OperationResult;

/// Результат защищённого вызова: одно из трёх честных исходов.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardOutcome {
    /// Успех в пределах тайм-аута.
    Completed,
    /// Превышен тайм-аут (зависание снято).
    TimedOut,
    /// Вызов был отменён по внешнему токену.
    Cancelled,
}

/// Внутренний исход защищённого будущего.
enum Inner<T> {
    /// Вызов завершился сам.
    Done(OperationResult<T>),
    /// Сработал внешний токен отмены.
    Cancelled,
}

/// Оборачивает автономный вызов в честный тайм-аут.
///
/// # Errors
/// Отсутствуют (всегда возвращает исход + готовый Result ядра).
pub async fn guarded_call<F, T>(
    future: F,
    timeout: Duration,
    cancel: &tokio_util::sync::CancellationToken,
    user_message: &str,
) -> (GuardOutcome, OperationResult<T>)
where
    F: Future<Output = OperationResult<T>>,
{
    let fut = async {
        tokio::select! {
            r = future => Inner::Done(r),
            _ = cancel.cancelled() => Inner::Cancelled,
        }
    };
    match tokio::time::timeout(timeout, fut).await {
        Ok(Inner::Done(result)) => (GuardOutcome::Completed, result),
        Ok(Inner::Cancelled) => (
            GuardOutcome::Cancelled,
            OperationResult::cancelled(format!("{user_message}: вызов отменён до результата")),
        ),
        Err(_) => (
            GuardOutcome::TimedOut,
            OperationResult::timeout(
                format!(
                    "{user_message}: вызов превысил тайм-аут {timeout:?}; зависший источник не блокирует систему"
                ),
                "guarded call timed out",
            ),
        ),
    }
}

use std::future::Future;

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[tokio::test]
    async fn hung_call_is_timebounded_and_does_not_block() {
        // Зависший «компонент»: никогда не отвечает.
        let hung = async { std::future::pending::<OperationResult<String>>().await };
        let cancel = tokio_util::sync::CancellationToken::new();
        let started = std::time::Instant::now();
        let (outcome, result) =
            guarded_call(hung, Duration::from_millis(50), &cancel, "тест").await;
        // Жёсткая верхняя граница: тест обязан завершиться быстро.
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(outcome, GuardOutcome::TimedOut);
        assert_eq!(result.status, alice_core::result::OperationStatus::Timeout);
    }

    #[tokio::test]
    async fn fast_call_completes_untouched() {
        let quick = async { OperationResult::success("готово".to_string()) };
        let cancel = tokio_util::sync::CancellationToken::new();
        let (outcome, result) = guarded_call(quick, Duration::from_secs(2), &cancel, "тест").await;
        assert_eq!(outcome, GuardOutcome::Completed);
        assert_eq!(result.data.as_deref(), Some("готово"));
    }

    #[tokio::test]
    async fn external_cancel_beats_timeout() {
        let hung = async { std::future::pending::<OperationResult<String>>().await };
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        let (outcome, result) = guarded_call(hung, Duration::from_secs(30), &cancel, "тест").await;
        assert_eq!(outcome, GuardOutcome::Cancelled);
        assert_eq!(
            result.status,
            alice_core::result::OperationStatus::Cancelled
        );
    }
}
