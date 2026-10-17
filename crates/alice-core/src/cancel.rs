//! Механизм отмены длительных операций (Шаг 2.7 спеки).
//!
//! Требования спеки:
//! - отмену поддерживает каждая длительная задача (лучшие усилия);
//! - отмена распространяется на ожидающие операции и фоновые процессы;
//! - **запрет ложного отрицания**: нельзя утверждать, что действие отменено,
//!   если его необратимая часть уже выполнена — сообщаем фактическое
//!   состояние через Result-модель (статус `Ok` с пометкой, либо `Cancelled`
//!   только если работа действительно не была выполнена).
//!
//! Инструмент: токен отмены `tokio_util` + обёртка выполнения
//! `run_cancelable`, которая честно различает три исхода:
//! 1. работа завершилась до отмены → её реальный результат;
//! 2. работа завершилась, хотя отмена уже требовалась → реальный результат
//!    с пометкой `partial_info = "выполнено после запроса отмены"`;
//! 3. работа прервана отменой → `Cancelled` (без данных, факт в сообщении).

use std::future::Future;

use tokio_util::sync::CancellationToken;

use crate::result::OperationResult;

/// Точка отмены длительной операции.
///
/// Явно передаётся исполнителю (внедрение через аргумент — без глобального
/// состояния). Дочерние токены связываются с родителем: отмена родителя
/// каскадно отменяет потомков (планировщик → операции → процессы).
#[derive(Debug, Clone, Default)]
pub struct CancelScope {
    token: CancellationToken,
}

impl CancelScope {
    /// Новая область отмены.
    pub fn new() -> Self {
        Self {
            token: CancellationToken::new(),
        }
    }

    /// Токен, совместимый с Tokyo-экосистемой (для передачи в библиотеки).
    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    /// Запрошена ли отмена.
    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Требует отмены всех связанных операций.
    pub fn cancel(&self) {
        self.token.cancel();
    }

    /// Дочерняя область: наследует отмену родителя, может быть отменена и сама.
    pub fn child(&self) -> CancelScope {
        CancelScope {
            token: self.token.child_token(),
        }
    }

    /// Выполняет `work`, честно различая исходы отмены.
    ///
    /// Future должна быть структурно отменяемой (использовать
    /// `tokio::time::timeout`, `select!`, `sleep` — точки останова).
    /// Блокирующие CPU-участки отменой не прерываются — для них
    /// возвращается фактический результат по завершении.
    pub async fn run_cancelable<D>(
        &self,
        work: impl Future<Output = OperationResult<D>>,
    ) -> OperationResult<D> {
        // Соперничает работа и запрос отмены. Смещение `biased` опрашивает
        // ветку работы первой: при одновременной готовности фактический
        // результат предпочитается «отмене» (запрет ложного отрицания).
        let outcome: OperationResult<D> = tokio::select! {
            biased;
            completed = work => completed,
            _ = self.token.cancelled() => OperationResult::cancelled(
                "операция отменена до завершения",
            ),
        };

        // Честное отражение: если работа завершилась, а отмена уже требовалась,
        // НЕ притворяемся, что «не удалось отменить» — сообщаем факт.
        if outcome.is_success() && self.token.is_cancelled() {
            let mut r = outcome;
            r.partial_info = Some("завершено после запроса отмены".to_string());
            return r;
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use crate::result::OperationStatus;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::time::{sleep, Duration as TDuration};

    #[tokio::test]
    async fn cancel_during_progress_reports_cancelled() {
        let scope = CancelScope::new();
        let in_flight = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&in_flight);

        let work = async move {
            flag.store(true, Ordering::Relaxed);
            sleep(TDuration::from_secs(60)).await;
            OperationResult::<()>::success(())
        };

        // Отмена приходит во время ожидания — результат Cancelled.
        // Проверяем через отдельную задачу: отмена через 100 мс.
        let cancel_scope = scope.clone();
        tokio::spawn(async move {
            sleep(TDuration::from_millis(100)).await;
            cancel_scope.cancel();
        });

        let r = scope.run_cancelable(work).await;
        assert_eq!(r.status, OperationStatus::Cancelled);
        // Сопережаем учёт отмены области.
        assert!(scope.is_cancelled());
        let _ = in_flight.load(Ordering::Relaxed);
    }

    #[tokio::test]
    async fn completed_work_stays_successful_even_if_cancel_requested() {
        // Запрет ложного отрицания спеки: если работа УЖЕ готова к моменту
        // опроса (выполнилась) — статус остаётся успехом, с пометкой о факте.
        let scope = CancelScope::new();
        scope.cancel(); // отмена запрошена preliminarily

        let r = scope
            .run_cancelable(async { OperationResult::<u32>::success(42) })
            .await;
        assert_eq!(r.status, OperationStatus::Ok);
        // Фиксация факта: работа выполнена ПОСЛЕ запроса отмены.
        assert!(r
            .partial_info
            .as_deref()
            .is_some_and(|s| s.contains("завершено после запроса отмены")));
    }

    #[tokio::test]
    async fn child_token_propagates_parent_cancel() {
        let parent = CancelScope::new();
        let child = parent.child();
        assert!(!child.is_cancelled());

        parent.cancel();
        assert!(child.is_cancelled());

        // Дочерняя отмена НЕ затрагивает родителя.
        let child_scope = parent.child();
        child_scope.cancel();
        assert!(child_scope.is_cancelled());
        // Родитель был отменён ранее — сформируем отдельную пару.
        let p2 = CancelScope::new();
        let c2 = p2.child();
        c2.cancel();
        assert!(
            !p2.is_cancelled(),
            "отмена потомка не должна каскадно срабатывать вверх"
        );
        let _ = c2.token().is_cancelled();
    }

    #[tokio::test]
    async fn scope_is_shareable_between_tasks() {
        let scope = CancelScope::new();
        let handle_scope = scope.clone();
        let handle = tokio::spawn(async move {
            handle_scope
                .run_cancelable(async { OperationResult::<u8>::success(1) })
                .await
        });
        // Работа мгновенна, выполняется до отмены — результат факт.
        let result = handle.await.expect("задача завершилась паникой");
        assert!(result.is_success());
    }
}
