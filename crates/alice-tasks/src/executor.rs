//! Исполнение плана с проверкой результата (Шаг 4.4 спеки).
//!
//! После каждого значимого шага: проверь результат, зафиксируй состояние,
//! обнови прогресс, определи возможность продолжения, остановись при
//! критической ошибке.
//!
//! Запрет спеки: НЕ повторять автоматически операции, которые могут создать
//! дубликаты или повторно отправить сообщение. Неидемпотентные шаги
//! не повторяются вовсе; продолжение — только через подтверждение и
//! проверку фактического состояния.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use alice_core::result::{OperationResult, OperationStatus};

use crate::plan::{ActionStep, Completion, OnError, RetryPolicy};
use crate::task::Task;

/// Результат исполнения одного шага.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepVerdict {
    /// Шаг завершён, продолжаем.
    Proceed,
    /// Шаг пропущен по правилу `OnError::Skip`, продолжаем.
    Skipped,
    /// Шаг требует отката (`OnError::Rollback`): число отзываемых шагов.
    RolledBack(usize),
    /// Критическая ошибка — план остановлен.
    Halted,
}

/// Интерфейс исполняемого инструмента (полный реестр — Этап 5).
pub trait ToolExecutor: Send + Sync {
    /// Стабильное имя инструмента.
    fn name(&self) -> &str;
    /// Исполнение: аргументы → результат Result-модели.
    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>>;
}

/// Доступ к инструментам на время исполнения.
pub trait ToolLookupOnly {
    /// Инструмент по имени, либо `None`.
    fn lookup(&self, name: &str) -> Option<&dyn ToolExecutor>;
}

/// Пошаговый исполнитель.
pub struct StepRunner;

impl StepRunner {
    /// Исполняет один шаг плана с проверками по Шагу 4.4.
    ///
    /// Повторный вызов для уже завершённого шага не запускает исполнение
    /// снова (правило против дубликатов): возвращается `Proceed` сразу.
    pub async fn run_step(
        task: &mut Task,
        step: &ActionStep,
        tools: &dyn ToolLookupOnly,
        cancel: &CancellationToken,
    ) -> StepVerdict {
        if task.is_step_completed(step.index) {
            // Уже сделано — второй раз не исполняем (против дубликатов).
            return StepVerdict::Proceed;
        }

        // Разрешённое число повторов: идемпотентные — по правилу,
        // неидемпотентные — ни одного.
        let max_retries = match &step.retry {
            RetryPolicy::Idempotent { max_retries } => *max_retries,
            RetryPolicy::NonIdempotent { .. } => 0,
        };

        let mut attempts = 0;
        loop {
            let Some(executor) = tools.lookup(step.tool.as_str()) else {
                task.record_error(
                    step.index,
                    format!("инструмент '{}' пропал во время исполнения", step.tool),
                    format!("tool '{}' unregistered mid-run", step.tool),
                );
                return StepVerdict::Halted;
            };

            let result = executor.execute(&step.args, cancel).await;

            // Отмена: честный факт (Шаг 2.7 внутри Result-модели).
            if cancel.is_cancelled() && !result.is_success() {
                task.record_error(step.index, "операция отменена", "user cancelled");
                return StepVerdict::Halted;
            }

            match Self::classify(step, &result) {
                Ok(()) => {
                    task.commit_step(step.index);
                    return StepVerdict::Proceed;
                }
                Err((user_reason, tech_reason)) => {
                    task.record_error(step.index, user_reason, tech_reason);
                }
            }

            attempts += 1;
            if attempts > max_retries {
                // Пункт «обработка ошибки» шага 4.2.
                return match step.on_error {
                    OnError::StopTask => StepVerdict::Halted,
                    OnError::Skip => StepVerdict::Skipped,
                    OnError::Rollback => {
                        let committed = task.completed_steps.clone();
                        task.record_error(
                            step.index,
                            "шаг не удался, план откатывается",
                            format!(
                                "rollback requested after step {}: completed={committed:?}",
                                step.index
                            ),
                        );
                        Self::rollback(task, step, tools, cancel).await
                    }
                };
            }
            // Мягкий перерыв перед повтором (только для идемпотентных).
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Классификация результата против условия завершения шага.
    fn classify(
        step: &ActionStep,
        result: &OperationResult<String>,
    ) -> Result<(), (String, String)> {
        let ok = match step.completion_condition {
            Completion::SuccessOrPartial => matches!(
                result.status,
                OperationStatus::Ok | OperationStatus::Partial
            ),
            Completion::StrictSuccess => result.status == OperationStatus::Ok,
        };
        if ok {
            return Ok(());
        }
        Err((
            result
                .user_message
                .clone()
                .unwrap_or_else(|| "шаг не завершён".to_string()),
            result
                .technical_reason
                .clone()
                .unwrap_or_else(|| format!("status={:?}", result.status)),
        ))
    }

    /// Откат шага: выполнить объявленную компенсацию (Фаза 3, `Action::inverse`).
    ///
    /// Откатывается именно провалившийся шаг: у него объявлено, чем его
    /// действие отменяется. Уже завершённые шаги откатываются только если
    /// у них тоже объявлена компенсация — иначе это были бы догадки.
    ///
    /// Итог — число шагов, которые компенсация **действительно** отменила.
    /// Прежде здесь возвращалось число выполненных шагов, то есть обещание
    /// отката, которого не происходило.
    async fn rollback(
        task: &mut Task,
        step: &ActionStep,
        tools: &dyn ToolLookupOnly,
        cancel: &CancellationToken,
    ) -> StepVerdict {
        let Some(inverse) = &step.inverse else {
            task.record_error(
                step.index,
                "откат не выполнен: обратное действие не объявлено",
                format!("step {} has no declared inverse", step.index),
            );
            return StepVerdict::RolledBack(0);
        };
        let Some(executor) = tools.lookup(inverse.tool.as_str()) else {
            task.record_error(
                step.index,
                "откат не выполнен: инструмент компенсации недоступен",
                format!("inverse tool '{}' not registered", inverse.tool),
            );
            return StepVerdict::RolledBack(0);
        };
        let result = executor.execute(&inverse.args, cancel).await;
        if result.is_success() {
            task.record_compensation(step.index, &inverse.tool);
            StepVerdict::RolledBack(1)
        } else {
            task.record_error(
                step.index,
                "откат не удался: компенсация не выполнена",
                format!(
                    "inverse '{}' failed: {}",
                    inverse.tool,
                    result
                        .technical_reason
                        .clone()
                        .unwrap_or_else(|| format!("status={:?}", result.status))
                ),
            );
            StepVerdict::RolledBack(0)
        }
    }
}
