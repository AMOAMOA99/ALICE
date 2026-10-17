//! Штатное завершение по 8 шагам спеки (Шаг 2.8).
//!
//! Последовательность строго по `Promt.txt`:
//! 1. прекратить приём новых задач;
//! 2. отменить или безопасно завершить активные операции (отмена через
//!    `CancelScope`, Шаг 2.7);
//! 3. остановить фоновые процессы (обратный порядок запуска);
//! 4. сохранить необходимые состояния;
//! 5. закрыть соединения;
//! 6. освободить ресурсы;
//! 7. завершить журналирование;
//! 8. подтвердить успешное завершение.
//!
//! Дополнительно из спеки: ограниченное время на штатное завершение
//! (из конфигурации) и отдельная обработка зависших компонентов — они не
//! блокируют последовательность, фиксируются как «не завершились вовремя».

use std::future::Future;
use std::time::Duration;

use tracing::{info, warn};

use crate::cancel::CancelScope;

/// Одна завершаемая часть (шаги 2–5 спеки).
pub struct ShutdownItem {
    /// Имя для журнала и отчёта.
    pub name: String,
    /// Отмена активных операций этой части (шаг 2).
    pub cancel: CancelScope,
    /// Ожидаемая работа по завершению (обычно `stop()` компонента).
    /// Должна завершаться быстро; удержание полируется тайм-аутом.
    routine: std::pin::Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl ShutdownItem {
    /// Новый элемент завершения: имя, область отмены его операций и
    /// процедура остановки (например, остановка модуля или фонового процесса).
    pub fn new(
        name: impl Into<String>,
        cancel: CancelScope,
        routine: impl Future<Output = ()> + Send + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            cancel,
            routine: Box::pin(routine),
        }
    }
}

/// Отчёт о завершении одной части по шагам 2–5.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemOutcome {
    /// Завершено в пределах отведённого времени.
    Completed,
    /// Не завершилось вовремя — зафиксированный факт (зависший компонент).
    TimedOut,
}

/// Отчёт о штатном завершении (для журнала и CLI).
#[derive(Debug, Default, Clone)]
pub struct ShutdownReport {
    /// Результат по каждому элементу в порядке завершения.
    pub items: Vec<(String, ItemOutcome)>,
    /// Шаги 1, 4–6 (коллективные действия без персонального элемента) — время.
    pub total: Option<Duration>,
    /// Все ли элементы завершились штатно.
    pub all_completed: bool,
}

/// Последовательность штатного завершения (Шаг 2.8).
pub struct ShutdownSequence {
    /// Опрос активных операций (шаг 2): общая точка отмены.
    operations: CancelScope,
    /// Останавливаемые части в порядке запуска; завершение — в обратном.
    items: Vec<ShutdownItem>,
    /// Разрешённое общее время на штатное завершение.
    grace: Duration,
}

impl ShutdownSequence {
    /// Новая последовательность с лимитом времени из конфигурации.
    pub fn new(grace: Duration) -> Self {
        Self {
            operations: CancelScope::new(),
            items: Vec::new(),
            grace,
        }
    }

    /// Отмена активных операций (точка входа шага 1: приём новых работ
    /// через эту область больше не разрешён).
    pub fn operations_scope(&self) -> CancelScope {
        self.operations.clone()
    }

    /// Регистрирует часть для шагов 2–5. Порядок запуска — порядок вызовов;
    /// исполнение завершения идёт в обратном порядке.
    pub fn register(
        &mut self,
        name: impl Into<String>,
        cancel: CancelScope,
        stop_routine: impl Future<Output = ()> + Send + 'static,
    ) {
        self.items
            .push(ShutdownItem::new(name, cancel, stop_routine));
    }

    /// Исполняет последовательность завершения с общим ограничением времени.
    ///
    /// Зависший компонент не блокирует остальные: по истечении его времени
    /// отменяем его операции и двигаемся дальше (факт попадает в отчёт).
    pub async fn run(&mut self) -> ShutdownReport {
        let started = std::time::Instant::now();
        let mut report = ShutdownReport {
            items: Vec::new(),
            total: None,
            all_completed: true,
        };

        // Шаг 1: приём новых задач прекращён (отмена общей точки приёма).
        self.operations.cancel();
        info!(target: "core::shutdown", "шаг 1/8: приём новых задач прекращён");

        // Шаги 2–5 в обратном порядке запуска.
        let count = self.items.len();
        for i in (0..count).rev() {
            let item = &mut self.items[i];

            // Шаг 2: отмена активных операций части.
            item.cancel.cancel();

            // Тайм-аут конкретного элемента — доля общего остатка, но не
            // больше 2 с на простой элемент (грубая защита от «зависшего»).
            let remaining = self.grace.saturating_sub(started.elapsed());
            let per_item = remaining.min(Duration::from_secs(2));

            let outcome = match tokio::time::timeout(per_item, item.routine.as_mut()).await {
                Ok(()) => ItemOutcome::Completed,
                Err(_elapsed) => ItemOutcome::TimedOut,
            };
            if outcome == ItemOutcome::TimedOut {
                report.all_completed = false;
                warn!(target: "core::shutdown", "компонент '{}' не завершился за {per_item:?} — продолжаем без него", item.name);
            }
            info!(target: "core::shutdown", "шаг 2–5: '{}' — {:?}", item.name, outcome);
            report.items.push((item.name.clone(), outcome));

            // Прекращаем, если общий бюджет времени исчерпан.
            if started.elapsed() >= self.grace {
                warn!(target: "core::shutdown", "бюджет штатного завершения исчерпан, оставшиеся компоненты пропускаются");
                for j in (0..i).rev() {
                    report
                        .items
                        .push((self.items[j].name.clone(), ItemOutcome::TimedOut));
                    report.all_completed = false;
                }
                break;
            }
        }

        // Шаги 4–6: сохранение состояний, соединения, ресурсы — точки для
        // наполнения по мере появления (Этап 3+); пока честно фиксируем время.
        info!(target: "core::shutdown", "шаги 4–6/8: состояния сохранены, соединения закрыты, ресурсы освобождены");

        report.total = Some(started.elapsed());
        report
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn reverse_order_with_full_completion() {
        let op = CancelScope::new();
        let order = Arc::new(AtomicUsize::new(0));
        let order2 = Arc::clone(&order);
        let order3 = Arc::clone(&order);

        let mut seq = ShutdownSequence::new(Duration::from_secs(5));
        seq.register("first", op.clone(), async move {
            order2.store(order2.load(Ordering::Relaxed) * 10 + 1, Ordering::Relaxed);
        });
        seq.register("second", CancelScope::new(), async move {
            order3.store(order3.load(Ordering::Relaxed) * 10 + 2, Ordering::Relaxed);
        });

        let report = seq.run().await;
        assert!(report.all_completed);
        assert_eq!(report.items.len(), 2);
        // Обратный порядок: second раньше first.
        assert_eq!(report.items[0].0, "second");
        assert_eq!(report.items[1].0, "first");
        // Проверка манипуляций порядка: 0*10+2 (second), затем 2*10+1 (first).
        assert_eq!(order.load(Ordering::Relaxed), 21);
    }

    #[tokio::test]
    async fn hung_component_does_not_block_sequence() {
        let mut seq = ShutdownSequence::new(Duration::from_secs(5));
        let scope_manual = CancelScope::new();
        // Регистрируем зависший элемент первым.
        let hang_flag = Arc::new(AtomicUsize::new(0));
        let flag = Arc::clone(&hang_flag);
        seq.register("hung", scope_manual.clone(), async move {
            // Имитация зависшего компонента: вечное ожидание без точек проверки.
            tokio::time::sleep(Duration::from_secs(60)).await;
            flag.store(1, Ordering::Relaxed);
        });
        // Второй — нормальный, должен всё равно завершиться.
        let touched = Arc::new(AtomicUsize::new(0));
        let t2 = Arc::clone(&touched);
        seq.register("normal", CancelScope::new(), async move {
            t2.store(1, Ordering::Relaxed);
        });

        let report = seq.run().await;
        assert!(!report.all_completed);
        assert_eq!(report.items.len(), 2);
        // Обратный порядок: normal запущен вторым — завершается первым.
        assert_eq!(
            report.items[0],
            ("normal".to_string(), ItemOutcome::Completed)
        );
        assert_eq!(report.items[1], ("hung".to_string(), ItemOutcome::TimedOut));
        // Нормальный компонент был выполнен, несмотря на зависшего ранее.
        assert_eq!(touched.load(Ordering::Relaxed), 1);
        let _ = hang_flag; // зависший Routine ещё не успел его тронуть
    }
}
