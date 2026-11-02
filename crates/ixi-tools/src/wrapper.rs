//! Обёртка исполнения с предпроверками и аудитом (Шаги 5.3–5.5).
//!
//! Каждый вызов инструмента проходит через единый контур:
//! 1. разбор аргументов (JSON);
//! 2. предпроверка (типы, пути, разрешения, платформа, риск, подтверждение);
//! 3. тестовый режим (dry-run) — показать действие без исполнения;
//! 4. исполнение с тайм-аутом контракта и отменой;
//! 5. запись аудита (без секретов и значений аргументов).
//!
//! Планировщик (ixi-tasks) при этом НЕ изменяется: обёртка реализует
//! `ToolExecutor` и падает в существующий реестр — критерий этапа.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use ixi_core::result::OperationResult;
use ixi_tasks::executor::ToolExecutor;

use crate::audit::{now_millis, sanitize_text, AuditLog, AuditRecord};
use crate::base::{args_or_fail, boxed};
use crate::contract::{ContractedTool, ToolContract};
use crate::safety::preflight;

/// Контекст исполнения инструментов (разрешения пользователя, журнал, корни).
pub struct ToolContext {
    /// Выданные пользователю разрешения (имена).
    pub allowed_permissions: Vec<String>,
    /// Поддерживается ли инструмент на текущей платформе (обходит cfg);
    /// по умолчанию true — сама реализация отвечает за платформу.
    pub platform_supported: bool,
    /// Единый журнал аудита.
    pub audit: Arc<AuditLog>,
    /// Инициатор вызовов (для аудита), например «cli» или «runtime».
    pub initiator: String,
}

impl Default for ToolContext {
    fn default() -> Self {
        Self {
            allowed_permissions: Vec::new(),
            platform_supported: true,
            audit: Arc::new(AuditLog::new()),
            initiator: "runtime".to_string(),
        }
    }
}

/// Обёртка contracted-инструмента в общий интерфейс планировщика.
pub struct AuditedTool {
    inner: Arc<dyn ContractedTool>,
    ctx: Arc<ToolContext>,
    /// Имя инструмента из контракта (для трейта `ToolExecutor::name`).
    name: String,
}

impl AuditedTool {
    /// Новая обёртка.
    pub fn new(inner: Arc<dyn ContractedTool>, ctx: Arc<ToolContext>) -> Self {
        let name = inner.contract().name;
        Self { inner, ctx, name }
    }

    /// Полный контракт внутреннего инструмента.
    pub fn tool_contract(&self) -> ToolContract {
        self.inner.contract()
    }

    /// Признак тестового режима из аргументов (Шаг 5.4).
    fn dry_run_from(args: &serde_json::Map<String, Value>) -> bool {
        args.get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// Абстрактное имя для ContractedTool-объекта (обёртка его считает своим).
    pub fn tool_name(&self) -> String {
        self.inner.contract().name
    }
}

impl ToolExecutor for AuditedTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let inner = Arc::clone(&self.inner);
        let ctx = Arc::clone(&self.ctx);
        let args_owned = args.to_string();
        let cancel_owned = cancel.clone();
        boxed(async move {
            let started = Instant::now();
            let contract = inner.contract();

            // 1. Разбор аргументов (Шаг 5.3 пункт 1 в терминах схемы).
            let map = match args_or_fail(&args_owned) {
                Ok(m) => m,
                Err(e) => {
                    ctx.audit.record(AuditRecord {
                        at_millis: now_millis(),
                        initiator: ctx.initiator.clone(),
                        tool: contract.name.clone(),
                        tool_version: contract.version,
                        action: "вызов с повреждёнными аргументами".to_string(),
                        status: e.status,
                        user_confirmed: false,
                        reason: e.technical_reason.clone(),
                    });
                    return Ok(e);
                }
            };
            let dry_run = Self::dry_run_from(&map);

            // 2. Предпроверка (Шаг 5.3).
            let pf = preflight(
                &contract,
                &map,
                &ctx.allowed_permissions,
                ctx.platform_supported,
                dry_run,
            );
            if !pf.violations.is_empty() {
                let reason = pf.violations.join("; ");
                ctx.audit.record(AuditRecord {
                    at_millis: now_millis(),
                    initiator: ctx.initiator.clone(),
                    tool: contract.name.clone(),
                    tool_version: contract.version,
                    action: "вызов не прошёл предпроверку".to_string(),
                    status: ixi_core::result::OperationStatus::Fail,
                    user_confirmed: false,
                    reason: Some(reason.clone()),
                });
                return Ok(OperationResult::failure(
                    "инструмент отклонён до исполнения",
                    reason,
                ));
            }

            // 3. Подтверждение пользователя (Шаг 5.3 пункт 7).
            if pf.confirmation_needed {
                ctx.audit.record(AuditRecord {
                    at_millis: now_millis(),
                    initiator: ctx.initiator.clone(),
                    tool: contract.name.clone(),
                    tool_version: contract.version,
                    action: "требуется подтверждение".to_string(),
                    status: ixi_core::result::OperationStatus::Fail,
                    user_confirmed: false,
                    reason: Some(
                        "опасное действие требует подтверждения, confirm не передан".to_string(),
                    ),
                });
                return Ok(OperationResult::confirm_required(format!(
                    "опасный инструмент '{}' требует подтверждения (риск {:?}); передайте \"confirm\": true",
                    contract.name, contract.risk
                )));
            }

            // 4. Тестовый режим (Шаг 5.4): показать действие без исполнения.
            if dry_run {
                let description = sanitize_text(&inner.describe_action(&args_owned));
                ctx.audit.record(AuditRecord {
                    at_millis: now_millis(),
                    initiator: ctx.initiator.clone(),
                    tool: contract.name.clone(),
                    tool_version: contract.version,
                    action: description.clone(),
                    status: ixi_core::result::OperationStatus::Ok,
                    user_confirmed: true,
                    reason: Some("dry-run: исполнение не проводилось".to_string()),
                });
                return Ok(OperationResult::success(format!("[dry-run] {description}")));
            }

            // 5. Исполнение с тайм-аутом контракта (пункт 9) и отменой.
            let timeout = contract.timeout;
            let runner = inner.execute(&args_owned, &cancel_owned);
            let outcome = match tokio::time::timeout(timeout, runner).await {
                Ok(result) => result,
                Err(_) => OperationResult::timeout(
                    format!(
                        "инструмент '{}' превысил тайм-аут {:?}",
                        contract.name, timeout
                    ),
                    format!("timeout after {timeout:?}"),
                ),
            };

            let elapsed = started.elapsed();
            ctx.audit.record(AuditRecord {
                at_millis: now_millis(),
                initiator: ctx.initiator.clone(),
                tool: contract.name.clone(),
                tool_version: contract.version,
                action: "исполнение".to_string(),
                status: outcome.status,
                user_confirmed: map.get("confirm").and_then(Value::as_bool).unwrap_or(false),
                reason: outcome.technical_reason.clone(),
            });

            Ok(outcome.with_duration(elapsed))
        })
    }
}

/// Сборка входных аргументов в JSON-строку (помощник для тестов и CLI).
pub fn build_args(pairs: &[(&str, Value)]) -> String {
    let mut map = serde_json::Map::new();
    for (k, v) in pairs {
        map.insert((*k).to_string(), v.clone());
    }
    Value::Object(map).to_string()
}

/// Аргументы тестового режима: `dry_run=true` + дополнительные поля.
pub fn dry_run_args(extra: &[(&str, Value)]) -> String {
    let mut pairs: Vec<(&str, Value)> = vec![("dry_run", json!(true))];
    for (k, v) in extra {
        pairs.push((k, v.clone()));
    }
    build_args(&pairs)
}
