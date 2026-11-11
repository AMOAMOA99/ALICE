//! Расписания: хранение, захват срабатываний, события и журнал запусков.
//!
//! Модуль только хранит и решает «что пора выполнить»: арифметика времени
//! живёт в `ixi_core::schedule`, а выполнение действий остаётся в ядре
//! (`ixi-desktop-core`). Планировщик в проекте один; здесь его база.
//!
//! # Жизненный цикл задания
//!
//! 1. [`MemoryDb::save_schedule_draft`] сохраняет **выключенный** черновик.
//! 2. [`MemoryDb::set_schedule_enabled`] включает его: это согласие человека.
//! 3. Время: [`MemoryDb::claim_due_schedule_notifications`] захватывает
//!    сработавшие задания по политике пропусков. События:
//!    [`MemoryDb::queue_schedule_event`] ставит запуск в очередь.
//! 4. Ядро выполняет действие и вызывает [`MemoryDb::finish_schedule_run`].
//!    Сбой повторяется с отсрочкой (разовые) либо ждёт следующего срабатывания
//!    (повторяющиеся); после трёх сбоев подряд задание приостанавливается.

use ixi_core::schedule::{plan_runs, MissedPolicy, Trigger};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use crate::db::{now_millis, DbError, MemoryDb};
use crate::feature_store::{args_contain_secret, DueScheduleNotification, SAFE_AUTOMATION_TOOLS};

/// Допуск опоздания по умолчанию, мс.
pub const DEFAULT_GRACE_MS: i64 = 60_000;
/// Сколько сбоев подряд приостанавливают задание.
pub const MAX_CONSECUTIVE_FAILURES: i64 = 3;
/// Наименьший промежуток между запусками по событию, мс.
pub const MIN_EVENT_INTERVAL_MS: i64 = 30_000;
/// Отсрочки повтора разового задания после сбоя, мс.
const RETRY_BACKOFF_MS: [i64; 3] = [60_000, 300_000, 900_000];
/// Верхняя граница допуска опоздания, мс (сутки).
const MAX_GRACE_MS: i64 = 86_400_000;

fn logic(message: impl Into<String>) -> DbError {
    DbError::Logic(message.into())
}

/// Что делает задание, когда срабатывает.
#[derive(Debug, Clone, PartialEq)]
pub enum ScheduledAction {
    /// Показать уведомление в ленте событий.
    Notify {
        /// Текст уведомления.
        message: String,
    },
    /// Запустить сохранённый и включённый макрос.
    Macro {
        /// Идентификатор макроса.
        macro_id: String,
    },
    /// Выполнить инструмент из списка безопасной автоматизации.
    Tool {
        /// Имя инструмента.
        tool: String,
        /// Аргументы инструмента (объект JSON).
        args: Value,
    },
}

impl ScheduledAction {
    /// Разобрать и проверить действие из спецификации.
    ///
    /// # Errors
    /// Неизвестный вид, лишние поля, инструмент вне списка, секреты в аргументах.
    pub fn from_json(action: &Value) -> Result<Self, DbError> {
        let object = action
            .as_object()
            .ok_or_else(|| logic("action должен быть объектом"))?;
        if object
            .keys()
            .any(|key| !["kind", "args"].contains(&key.as_str()))
        {
            return Err(logic("расписание содержит неизвестные поля"));
        }
        let args = object
            .get("args")
            .and_then(Value::as_object)
            .ok_or_else(|| logic("action требует объект args"))?;
        match object
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "notify" => {
                let message = args
                    .get("message")
                    .and_then(Value::as_str)
                    .ok_or_else(|| logic("notify action требует args.message"))?;
                if args.len() != 1 || message.trim().is_empty() || message.chars().count() > 500 {
                    return Err(logic(
                        "notify допускает только message длиной 1–500 символов",
                    ));
                }
                Ok(Self::Notify {
                    message: message.to_string(),
                })
            }
            "tool" => {
                if args.len() != 2 {
                    return Err(logic("tool action допускает только поля tool и args"));
                }
                let tool = args
                    .get("tool")
                    .and_then(Value::as_str)
                    .ok_or_else(|| logic("tool action требует args.tool"))?;
                if !SAFE_AUTOMATION_TOOLS.contains(&tool) {
                    return Err(logic(format!(
                        "инструмент «{tool}» не входит в список безопасной автоматизации"
                    )));
                }
                let tool_args = args
                    .get("args")
                    .filter(|value| value.is_object())
                    .ok_or_else(|| logic("tool action требует объект args.args"))?;
                if args_contain_secret(tool_args) {
                    return Err(logic("аргументы похожи на секрет; сохранение запрещено"));
                }
                if tool_args.to_string().len() > 4096 {
                    return Err(logic("аргументы инструмента длиннее 4 КБ"));
                }
                Ok(Self::Tool {
                    tool: tool.to_string(),
                    args: tool_args.clone(),
                })
            }
            "macro" => {
                let macro_id = args
                    .get("macroId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| logic("macro action требует args.macroId"))?;
                if args.len() != 1
                    || macro_id.is_empty()
                    || macro_id.len() > 64
                    || !macro_id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    return Err(logic(
                        "macro допускает только macroId (буквы, цифры, - и _)",
                    ));
                }
                Ok(Self::Macro {
                    macro_id: macro_id.to_string(),
                })
            }
            _ => Err(logic("неподдерживаемый вид действия расписания")),
        }
    }

    /// Короткое описание для ленты событий и интерфейса.
    pub fn summary(&self) -> String {
        match self {
            Self::Notify { message } => message.clone(),
            Self::Tool { tool, .. } => format!("выполнить {tool}"),
            Self::Macro { macro_id } => format!("запустить макрос {macro_id}"),
        }
    }

    /// Вид действия.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Notify { .. } => "notify",
            Self::Tool { .. } => "tool",
            Self::Macro { .. } => "macro",
        }
    }
}

/// Когда срабатывает задание.
#[derive(Debug, Clone, PartialEq)]
pub enum TriggerSpec {
    /// По времени.
    Time(Trigger),
    /// При изменении файла или каталога.
    FileChanged {
        /// Отслеживаемый путь.
        path: String,
    },
    /// При запуске IXI.
    Startup,
}

impl TriggerSpec {
    /// Разобрать форму триггера (проверки «в будущем» и «внутри корней» — выше).
    ///
    /// # Errors
    /// Неизвестный вид, лишние поля, неверные значения.
    pub fn parse(value: &Value) -> Result<Self, DbError> {
        const KEYS: [&str; 9] = [
            "kind",
            "atMs",
            "intervalMs",
            "anchorMs",
            "time",
            "days",
            "utcOffsetMin",
            "path",
            "event",
        ];
        let object = value
            .as_object()
            .ok_or_else(|| logic("trigger должен быть объектом"))?;
        if object.keys().any(|key| !KEYS.contains(&key.as_str())) {
            return Err(logic("расписание содержит неизвестные поля"));
        }
        match object.get("kind").and_then(Value::as_str).unwrap_or_default() {
            "at" | "every" | "daily" | "weekly" => {
                Trigger::parse(value).map(Self::Time).map_err(DbError::Logic)
            }
            "system_event" => match object.get("event").and_then(Value::as_str) {
                Some("startup") => Ok(Self::Startup),
                _ => Err(logic(
                    "поддерживается только system_event=startup: событие resume требует сигнала питания, которого нет",
                )),
            },
            "file_changed" => {
                let path = object
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| logic("file_changed trigger требует явный path"))?;
                if path.is_empty() || path.len() > 1024 || path.chars().any(char::is_control) {
                    return Err(logic("path триггера пуст, слишком длинный или с управляющими символами"));
                }
                Ok(Self::FileChanged {
                    path: path.to_string(),
                })
            }
            _ => Err(logic("неподдерживаемый вид триггера расписания")),
        }
    }

    /// Имя вида для колонки `trigger_kind`.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Time(Trigger::At { .. }) => "at",
            Self::Time(Trigger::Every { .. }) => "every",
            Self::Time(Trigger::Daily { .. }) => "daily",
            Self::Time(Trigger::Weekly { .. }) => "weekly",
            Self::FileChanged { .. } => "file_changed",
            Self::Startup => "system_event",
        }
    }

    /// Описание для интерфейса.
    pub fn describe(&self) -> String {
        match self {
            Self::Time(trigger) => trigger.describe(),
            Self::FileChanged { path } => format!("при изменении {path}"),
            Self::Startup => "при запуске IXI".to_string(),
        }
    }
}

/// Разобранная и проверенная спецификация расписания.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSpec {
    /// Триггер.
    pub trigger: TriggerSpec,
    /// Действие.
    pub action: ScheduledAction,
    /// Политика пропущенных срабатываний.
    pub policy: MissedPolicy,
    /// Допуск опоздания, мс.
    pub grace_ms: i64,
}

/// Разобрать спецификацию: `{trigger, action, missed?, graceMs?}`.
///
/// # Errors
/// Любое нарушение формы или значений.
pub fn parse_spec(spec: &Value) -> Result<ParsedSpec, DbError> {
    let object = spec
        .as_object()
        .ok_or_else(|| logic("спецификация расписания должна быть объектом"))?;
    if object
        .keys()
        .any(|key| !["trigger", "action", "missed", "graceMs"].contains(&key.as_str()))
    {
        return Err(logic("расписание содержит неизвестные поля"));
    }
    let trigger = TriggerSpec::parse(
        object
            .get("trigger")
            .ok_or_else(|| logic("расписание требует объекты trigger и action"))?,
    )?;
    let action = ScheduledAction::from_json(
        object
            .get("action")
            .ok_or_else(|| logic("расписание требует объекты trigger и action"))?,
    )?;
    let policy = match object.get("missed") {
        None => MissedPolicy::Skip,
        Some(value) => {
            let text = value
                .as_str()
                .ok_or_else(|| logic("missed должен быть строкой"))?;
            MissedPolicy::parse(text).map_err(DbError::Logic)?
        }
    };
    let grace_ms = match object.get("graceMs") {
        None => DEFAULT_GRACE_MS,
        Some(value) => value
            .as_i64()
            .filter(|grace| (0..=MAX_GRACE_MS).contains(grace))
            .ok_or_else(|| logic("graceMs должен быть от 0 до 86400000"))?,
    };
    Ok(ParsedSpec {
        trigger,
        action,
        policy,
        grace_ms,
    })
}

fn parse_stored(serialized: &str) -> Result<ParsedSpec, DbError> {
    let spec: Value = serde_json::from_str(serialized)
        .map_err(|error| logic(format!("повреждена спецификация расписания: {error}")))?;
    parse_spec(&spec)
}

impl MemoryDb {
    /// Сохранить расписание **выключенным**; включение — отдельное решение человека.
    ///
    /// # Errors
    /// Неверное имя или спецификация; одноразовый момент не в будущем; путь
    /// триггера вне разрешённых корней.
    pub fn save_schedule_draft(&self, name: &str, specification: &str) -> Result<String, DbError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            return Err(logic(
                "название расписания должно быть длиной 1–80 символов",
            ));
        }
        let spec: Value = serde_json::from_str(specification)
            .map_err(|error| logic(format!("спецификация расписания не JSON: {error}")))?;
        let parsed = parse_spec(&spec)?;
        match &parsed.trigger {
            TriggerSpec::Time(Trigger::At { at_ms }) if *at_ms <= now_millis() => {
                return Err(logic("одноразовый триггер должен быть назначен на будущее"));
            }
            TriggerSpec::FileChanged { path } => {
                let candidate = std::path::Path::new(path);
                if candidate
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir))
                {
                    return Err(logic("path триггера не должен содержать «..»"));
                }
                let roots = self.filesystem_roots()?;
                if !roots.iter().any(|root| candidate.starts_with(root)) {
                    return Err(logic(
                        "file_changed trigger должен входить в разрешённый корень",
                    ));
                }
            }
            _ => {}
        }
        if let ScheduledAction::Macro { macro_id } = &parsed.action {
            if self.user_macro(macro_id)?.is_none() {
                return Err(logic("макрос из расписания не найден"));
            }
        }
        let id = crate::new_correlation_id();
        let now = now_millis();
        let serialized = serde_json::to_string(&spec).map_err(|error| logic(error.to_string()))?;
        let kind = parsed.trigger.kind_name();
        let policy = parsed.policy.as_text();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO scheduled_jobs(id, name, specification, enabled, next_run_ms,
                                            missed_policy, trigger_kind, created_ms, updated_ms)
                 VALUES (?1, ?2, ?3, 0, NULL, ?4, ?5, ?6, ?6)",
                params![id, name, serialized, policy, kind, now],
            )?;
            Ok(id)
        })
    }

    /// Все расписания с описанием, счётчиками и последними запусками.
    pub fn schedule_drafts(&self) -> Result<Vec<Value>, DbError> {
        self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, name, specification, enabled, next_run_ms, last_run_ms, updated_ms,
                        trigger_kind, missed_policy, run_count, fail_count,
                        consecutive_failures, paused_reason
                 FROM scheduled_jobs ORDER BY updated_ms DESC",
            )?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, i64>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, i64>(11)?,
                    row.get::<_, Option<String>>(12)?,
                ))
            })?;
            let jobs = rows.collect::<Result<Vec<_>, _>>()?;
            let mut out = Vec::with_capacity(jobs.len());
            for (
                id,
                name,
                spec,
                enabled,
                next,
                last,
                updated,
                kind,
                policy,
                runs,
                fails,
                streak,
                paused,
            ) in jobs
            {
                let parsed = parse_stored(&spec).ok();
                let recent = recent_runs(conn, &id, 5)?;
                out.push(serde_json::json!({
                    "id": id,
                    "name": name,
                    "specification": serde_json::from_str::<Value>(&spec).unwrap_or(Value::Null),
                    "enabled": enabled != 0,
                    "nextRunMs": next,
                    "lastRunMs": last,
                    "updatedMs": updated,
                    "triggerKind": kind,
                    "trigger": parsed.as_ref().map(|p| p.trigger.describe()),
                    "actionKind": parsed.as_ref().map(|p| p.action.kind()),
                    "missedPolicy": policy,
                    "runCount": runs,
                    "failCount": fails,
                    "consecutiveFailures": streak,
                    "pausedReason": paused,
                    "runs": recent,
                }));
            }
            Ok(out)
        })
    }

    /// Журнал запусков одного задания, новые первыми.
    pub fn schedule_runs(&self, id: &str, limit: usize) -> Result<Vec<Value>, DbError> {
        self.with_conn(|conn| recent_runs(conn, id, limit))
    }

    /// Включить или выключить расписание.
    ///
    /// Включение пересчитывает следующий запуск и сбрасывает счётчик сбоев и
    /// причину паузы. `Ok(false)` — задания нет или оно уже в нужном состоянии.
    ///
    /// # Errors
    /// Одноразовый момент уже прошёл; спецификация повреждена.
    pub fn set_schedule_enabled(&self, id: &str, enabled: bool) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            let now = now_millis();
            if !enabled {
                let changed = conn.execute(
                    "UPDATE scheduled_jobs SET enabled = 0, next_run_ms = NULL, updated_ms = ?1
                     WHERE id = ?2 AND enabled = 1",
                    params![now, id],
                )?;
                return Ok(changed > 0);
            }
            let row: Option<String> = conn
                .query_row(
                    "SELECT specification FROM scheduled_jobs WHERE id = ?1 AND enabled = 0",
                    [id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(serialized) = row else {
                return Ok(false);
            };
            let parsed = parse_stored(&serialized)?;
            let next = match &parsed.trigger {
                TriggerSpec::Time(Trigger::At { at_ms }) => {
                    if *at_ms <= now {
                        return Err(logic("активируются только будущие одноразовые расписания"));
                    }
                    Some(*at_ms)
                }
                TriggerSpec::Time(trigger) => Some(
                    trigger
                        .next_after(now)
                        .ok_or_else(|| logic("у расписания нет будущих срабатываний"))?,
                ),
                TriggerSpec::FileChanged { .. } | TriggerSpec::Startup => None,
            };
            let changed = conn.execute(
                "UPDATE scheduled_jobs
                 SET enabled = 1, next_run_ms = ?1, updated_ms = ?2,
                     consecutive_failures = 0, paused_reason = NULL
                 WHERE id = ?3 AND enabled = 0",
                params![next, now, id],
            )?;
            Ok(changed > 0)
        })
    }

    /// Удалить выключенное расписание.
    pub fn delete_schedule_draft(&self, id: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM scheduled_jobs WHERE id = ?1 AND enabled = 0",
                [id],
            )
            .map(|changed| changed > 0)
            .map_err(DbError::from)
        })
    }

    /// Атомарно захватить задания, срок которых наступил, по политике пропусков.
    ///
    /// Для каждого задания решает [`plan_runs`]: какие срабатывания выполнить,
    /// сколько пропущено и когда следующее. Повреждённое задание
    /// приостанавливается, а не мешает остальным.
    pub fn claim_due_schedule_notifications(
        &self,
        now: i64,
    ) -> Result<Vec<DueScheduleNotification>, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let due = {
                let mut statement = tx.prepare(
                    "SELECT id, name, specification, next_run_ms FROM scheduled_jobs
                     WHERE enabled = 1 AND next_run_ms IS NOT NULL AND next_run_ms <= ?1
                     ORDER BY next_run_ms LIMIT 100",
                )?;
                let rows = statement.query_map([now], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                })?;
                rows.collect::<Result<Vec<_>, _>>()?
            };
            let mut claimed = Vec::new();
            for (id, name, serialized, scheduled_ms) in due {
                let parsed = match parse_stored(&serialized) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        park_job(&tx, &id, scheduled_ms, now, &error.to_string())?;
                        continue;
                    }
                };
                let TriggerSpec::Time(trigger) = &parsed.trigger else {
                    // У событийного задания срока быть не должно: сбрасываем.
                    tx.execute(
                        "UPDATE scheduled_jobs SET next_run_ms = NULL WHERE id = ?1",
                        [&id],
                    )?;
                    continue;
                };
                let plan = plan_runs(trigger, scheduled_ms, now, parsed.policy, parsed.grace_ms);
                for moment in &plan.run_at {
                    tx.execute(
                        "INSERT INTO scheduled_job_runs(job_id, scheduled_ms, started_ms, completed_ms, status, detail)
                         VALUES (?1, ?2, ?3, NULL, 'claimed', '')",
                        params![id, moment, now],
                    )?;
                    claimed.push(DueScheduleNotification {
                        id: id.clone(),
                        name: name.clone(),
                        message: parsed.action.summary(),
                        action: parsed.action.clone(),
                        scheduled_ms: *moment,
                    });
                }
                if plan.missed > 0 {
                    let detail = format!(
                        "пропущено срабатываний: {}; политика {}{}",
                        plan.missed,
                        parsed.policy.as_text(),
                        if plan.truncated { "; простой слишком долгий, счёт оборван" } else { "" },
                    );
                    tx.execute(
                        "INSERT INTO scheduled_job_runs(job_id, scheduled_ms, started_ms, completed_ms, status, detail)
                         VALUES (?1, ?2, ?3, ?3, 'missed', ?4)",
                        params![id, scheduled_ms, now, detail],
                    )?;
                }
                match plan.next {
                    Some(next) => tx.execute(
                        "UPDATE scheduled_jobs SET next_run_ms = ?1, last_run_ms = ?2, updated_ms = ?2
                         WHERE id = ?3 AND enabled = 1",
                        params![next, now, id],
                    )?,
                    None => tx.execute(
                        "UPDATE scheduled_jobs SET enabled = 0, next_run_ms = NULL,
                         last_run_ms = ?1, updated_ms = ?1 WHERE id = ?2 AND enabled = 1",
                        params![now, id],
                    )?,
                };
            }
            tx.commit()?;
            Ok(claimed)
        })
    }

    /// Захваченные, но не закрытые запуски: доставка «хотя бы один раз» после
    /// перезапуска. Тем же путём выполняются запуски, поставленные событием.
    pub fn pending_schedule_notifications(&self) -> Result<Vec<DueScheduleNotification>, DbError> {
        self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT r.job_id, j.name, j.specification, r.scheduled_ms
                 FROM scheduled_job_runs r JOIN scheduled_jobs j ON j.id = r.job_id
                 WHERE r.status = 'claimed' ORDER BY r.started_ms LIMIT 100",
            )?;
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?;
            let pending = rows.collect::<Result<Vec<_>, _>>()?;
            let mut out = Vec::with_capacity(pending.len());
            for (id, name, serialized, scheduled_ms) in pending {
                match parse_stored(&serialized) {
                    Ok(parsed) => out.push(DueScheduleNotification {
                        id,
                        name,
                        message: parsed.action.summary(),
                        action: parsed.action,
                        scheduled_ms,
                    }),
                    Err(error) => {
                        conn.execute(
                            "UPDATE scheduled_job_runs SET status = 'failed', completed_ms = ?1, detail = ?2
                             WHERE job_id = ?3 AND scheduled_ms = ?4 AND status = 'claimed'",
                            params![now_millis(), error.to_string(), id, scheduled_ms],
                        )?;
                    }
                }
            }
            Ok(out)
        })
    }

    /// Отметить, что уведомление опубликовано в ленту событий.
    pub fn complete_schedule_notification(
        &self,
        id: &str,
        scheduled_ms: i64,
    ) -> Result<bool, DbError> {
        self.finish_schedule_run(
            id,
            scheduled_ms,
            true,
            "notification emitted to local event feed",
        )
    }

    /// Закрыть запуск: успех или сбой, со счётчиками, повтором и автопаузой.
    ///
    /// `Ok(false)` — такого захваченного запуска нет (уже закрыт).
    pub fn finish_schedule_run(
        &self,
        id: &str,
        scheduled_ms: i64,
        success: bool,
        detail: &str,
    ) -> Result<bool, DbError> {
        let detail: String = detail.chars().take(500).collect();
        self.with_conn(|conn| {
            let now = now_millis();
            let tx = conn.unchecked_transaction()?;
            let changed = tx.execute(
                "UPDATE scheduled_job_runs SET status = ?1, completed_ms = ?2, detail = ?3
                 WHERE job_id = ?4 AND scheduled_ms = ?5 AND status = 'claimed'",
                params![if success { "completed" } else { "failed" }, now, detail, id, scheduled_ms],
            )?;
            if changed == 0 {
                return Ok(false);
            }
            if success {
                tx.execute(
                    "UPDATE scheduled_jobs SET run_count = run_count + 1,
                     consecutive_failures = 0, updated_ms = ?1 WHERE id = ?2",
                    params![now, id],
                )?;
            } else {
                tx.execute(
                    "UPDATE scheduled_jobs SET fail_count = fail_count + 1,
                     consecutive_failures = consecutive_failures + 1, updated_ms = ?1 WHERE id = ?2",
                    params![now, id],
                )?;
                let state: Option<(i64, String)> = tx
                    .query_row(
                        "SELECT consecutive_failures, trigger_kind FROM scheduled_jobs WHERE id = ?1",
                        [id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                if let Some((streak, kind)) = state {
                    if streak >= MAX_CONSECUTIVE_FAILURES {
                        tx.execute(
                            "UPDATE scheduled_jobs SET enabled = 0, next_run_ms = NULL,
                             paused_reason = ?1, updated_ms = ?2 WHERE id = ?3",
                            params![
                                format!("приостановлено автоматически: {streak} сбоя подряд"),
                                now,
                                id
                            ],
                        )?;
                    } else if kind == "at" {
                        let index = usize::try_from(streak - 1).unwrap_or(0).min(RETRY_BACKOFF_MS.len() - 1);
                        tx.execute(
                            "UPDATE scheduled_jobs SET enabled = 1, next_run_ms = ?1, updated_ms = ?2
                             WHERE id = ?3 AND enabled = 0",
                            params![now + RETRY_BACKOFF_MS[index], now, id],
                        )?;
                    }
                }
            }
            tx.commit()?;
            Ok(true)
        })
    }

    /// Поставить запуск по событию в очередь выполнения.
    ///
    /// `Ok(false)` — задание не событийное или выключено, предыдущий запуск ещё
    /// не закрыт либо с него прошло меньше [`MIN_EVENT_INTERVAL_MS`]: частые
    /// события не превращаются в лавину действий.
    pub fn queue_schedule_event(&self, id: &str, now: i64, detail: &str) -> Result<bool, DbError> {
        let detail: String = detail.chars().take(200).collect();
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let row: Option<(i64, Option<i64>)> = tx
                .query_row(
                    "SELECT enabled, last_run_ms FROM scheduled_jobs
                     WHERE id = ?1 AND trigger_kind IN ('file_changed', 'system_event')",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((enabled, last_run)) = row else {
                return Ok(false);
            };
            if enabled == 0 || last_run.is_some_and(|last| now - last < MIN_EVENT_INTERVAL_MS) {
                return Ok(false);
            }
            let open: i64 = tx.query_row(
                "SELECT COUNT(*) FROM scheduled_job_runs WHERE job_id = ?1 AND status = 'claimed'",
                [id],
                |row| row.get(0),
            )?;
            if open > 0 {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO scheduled_job_runs(job_id, scheduled_ms, started_ms, completed_ms, status, detail)
                 VALUES (?1, ?2, ?2, NULL, 'claimed', ?3)",
                params![id, now, detail],
            )?;
            tx.execute(
                "UPDATE scheduled_jobs SET last_run_ms = ?1, updated_ms = ?1 WHERE id = ?2",
                params![now, id],
            )?;
            tx.commit()?;
            Ok(true)
        })
    }

    /// Поставить в очередь все включённые задания «при запуске IXI».
    pub fn fire_startup_schedules(&self, now: i64) -> Result<usize, DbError> {
        let ids: Vec<String> = self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT id FROM scheduled_jobs WHERE enabled = 1 AND trigger_kind = 'system_event'",
            )?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })?;
        let mut queued = 0;
        for id in ids {
            if self.queue_schedule_event(&id, now, "запуск IXI")? {
                queued += 1;
            }
        }
        Ok(queued)
    }

    /// Включённые задания «при изменении файла»: `(id, путь)`.
    pub fn enabled_file_watches(&self) -> Result<Vec<(String, String)>, DbError> {
        let rows: Vec<(String, String)> = self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT id, specification FROM scheduled_jobs
                 WHERE enabled = 1 AND trigger_kind = 'file_changed'",
            )?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })?;
        Ok(rows
            .into_iter()
            .filter_map(
                |(id, serialized)| match parse_stored(&serialized).ok()?.trigger {
                    TriggerSpec::FileChanged { path } => Some((id, path)),
                    _ => None,
                },
            )
            .collect())
    }
}

fn recent_runs(conn: &rusqlite::Connection, id: &str, limit: usize) -> Result<Vec<Value>, DbError> {
    let limit = i64::try_from(limit.clamp(1, 200)).unwrap_or(50);
    let mut statement = conn.prepare(
        "SELECT scheduled_ms, started_ms, completed_ms, status, detail
         FROM scheduled_job_runs WHERE job_id = ?1
         ORDER BY COALESCE(started_ms, scheduled_ms) DESC, id DESC LIMIT ?2",
    )?;
    let rows = statement.query_map(params![id, limit], |row| {
        Ok(serde_json::json!({
            "scheduledMs": row.get::<_, i64>(0)?,
            "startedMs": row.get::<_, Option<i64>>(1)?,
            "completedMs": row.get::<_, Option<i64>>(2)?,
            "status": row.get::<_, String>(3)?,
            "detail": row.get::<_, String>(4)?,
        }))
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
}

/// Приостановить повреждённое задание, оставив след в журнале запусков.
fn park_job(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    scheduled_ms: i64,
    now: i64,
    reason: &str,
) -> Result<(), DbError> {
    tx.execute(
        "UPDATE scheduled_jobs SET enabled = 0, next_run_ms = NULL, paused_reason = ?1, updated_ms = ?2
         WHERE id = ?3",
        params![reason, now, id],
    )?;
    tx.execute(
        "INSERT INTO scheduled_job_runs(job_id, scheduled_ms, started_ms, completed_ms, status, detail)
         VALUES (?1, ?2, ?3, ?3, 'failed', ?4)",
        params![id, scheduled_ms, now, reason],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use serde_json::json;

    fn db() -> MemoryDb {
        MemoryDb::open_in_memory().unwrap()
    }

    fn notify(text: &str) -> Value {
        json!({"kind": "notify", "args": {"message": text}})
    }

    fn save(db: &MemoryDb, trigger: Value, action: Value, extra: Option<(&str, Value)>) -> String {
        let mut spec = json!({"trigger": trigger, "action": action});
        if let Some((key, value)) = extra {
            spec[key] = value;
        }
        db.save_schedule_draft("тест", &spec.to_string()).unwrap()
    }

    fn next_run(db: &MemoryDb, id: &str) -> Option<i64> {
        db.with_conn(|conn| {
            conn.query_row(
                "SELECT next_run_ms FROM scheduled_jobs WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .map_err(DbError::from)
        })
        .unwrap()
    }

    fn enabled(db: &MemoryDb, id: &str) -> bool {
        db.with_conn(|conn| {
            conn.query_row(
                "SELECT enabled FROM scheduled_jobs WHERE id = ?1",
                [id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(DbError::from)
        })
        .unwrap()
            != 0
    }

    #[test]
    fn recurring_job_stays_enabled_and_moves_to_the_next_slot() {
        let db = db();
        let id = save(
            &db,
            json!({"kind": "every", "intervalMs": 60_000}),
            notify("пульс"),
            None,
        );
        assert!(db.set_schedule_enabled(&id, true).unwrap());
        let first = next_run(&db, &id).unwrap();
        let due = db.claim_due_schedule_notifications(first).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].scheduled_ms, first);
        assert!(enabled(&db, &id));
        assert_eq!(next_run(&db, &id), Some(first + 60_000));
    }

    #[test]
    fn catch_up_runs_only_the_newest_missed_slots() {
        let db = db();
        let id = save(
            &db,
            json!({"kind": "every", "intervalMs": 60_000}),
            notify("наверстать"),
            Some(("missed", json!("catch_up:2"))),
        );
        db.set_schedule_enabled(&id, true).unwrap();
        let first = next_run(&db, &id).unwrap();
        let due = db
            .claim_due_schedule_notifications(first + 180_010)
            .unwrap();
        let moments: Vec<i64> = due.iter().map(|d| d.scheduled_ms).collect();
        assert_eq!(moments, vec![first + 120_000, first + 180_000]);
        let runs = db.schedule_runs(&id, 10).unwrap();
        assert!(runs.iter().any(|run| run["status"] == "missed"));
    }

    #[test]
    fn daily_job_gets_a_future_slot_on_enable() {
        let db = db();
        let id = save(
            &db,
            json!({"kind": "daily", "time": "09:00", "utcOffsetMin": 0}),
            notify("утро"),
            None,
        );
        db.set_schedule_enabled(&id, true).unwrap();
        assert!(next_run(&db, &id).unwrap() > now_millis());
    }

    #[test]
    fn tool_action_must_be_allowlisted_and_free_of_secrets() {
        let db = db();
        let at = json!({"kind": "at", "atMs": now_millis() + 60_000});
        let ok = json!({"kind": "tool", "args": {"tool": "volume.set", "args": {"percent": 25}}});
        assert!(db
            .save_schedule_draft(
                "громкость",
                &json!({"trigger": at, "action": ok}).to_string()
            )
            .is_ok());
        for bad in [
            json!({"kind": "tool", "args": {"tool": "system.process.terminate", "args": {"pid": 1}}}),
            json!({"kind": "tool", "args": {"tool": "memory.search", "args": {"token": "abc"}}}),
            json!({"kind": "tool", "args": {"tool": "volume.set"}}),
            json!({"kind": "approved_macro", "args": {"macroId": "x"}}),
            json!({"kind": "tool", "args": {"tool": "timer.create", "args": {"minutes": 1}}}),
        ] {
            let spec = json!({"trigger": at, "action": bad}).to_string();
            assert!(db.save_schedule_draft("плохо", &spec).is_err(), "{bad}");
        }
    }

    #[test]
    fn macro_action_needs_an_existing_macro() {
        let db = db();
        let at = json!({"kind": "at", "atMs": now_millis() + 60_000});
        let missing =
            json!({"trigger": at, "action": {"kind": "macro", "args": {"macroId": "nope"}}})
                .to_string();
        assert!(db.save_schedule_draft("нет", &missing).is_err());
        let saved = db
            .save_user_macro("Утро", r#"[{"tool":"volume.set","args":{"percent":20}}]"#)
            .unwrap();
        let ok = json!({"trigger": at, "action": {"kind": "macro", "args": {"macroId": saved.id}}})
            .to_string();
        let id = db.save_schedule_draft("утренний макрос", &ok).unwrap();
        assert!(db.set_schedule_enabled(&id, true).unwrap());
        let weird = json!({"trigger": at, "action": {"kind": "macro", "args": {"macroId": "a/b"}}})
            .to_string();
        assert!(db.save_schedule_draft("плохо", &weird).is_err());
    }

    #[test]
    fn unsupported_events_are_refused_honestly() {
        let db = db();
        let spec = json!({
            "trigger": {"kind": "system_event", "event": "resume"},
            "action": notify("после сна"),
        })
        .to_string();
        assert!(db.save_schedule_draft("сон", &spec).is_err());
    }

    #[test]
    fn repeated_failures_retry_then_pause_the_job() {
        let db = db();
        let at_ms = now_millis() + 60_000;
        let id = save(
            &db,
            json!({"kind": "at", "atMs": at_ms}),
            notify("сбой"),
            None,
        );
        db.set_schedule_enabled(&id, true).unwrap();
        for attempt in 1..=MAX_CONSECUTIVE_FAILURES {
            let when = next_run(&db, &id).unwrap();
            let due = db.claim_due_schedule_notifications(when).unwrap();
            assert_eq!(due.len(), 1, "попытка {attempt}");
            assert!(db
                .finish_schedule_run(&id, due[0].scheduled_ms, false, "не вышло")
                .unwrap());
        }
        assert!(!enabled(&db, &id));
        assert_eq!(next_run(&db, &id), None);
        let listed = db.schedule_drafts().unwrap();
        assert!(listed[0]["pausedReason"].as_str().is_some());
        assert_eq!(listed[0]["failCount"], MAX_CONSECUTIVE_FAILURES);
    }

    #[test]
    fn success_resets_the_failure_streak_and_counts_runs() {
        let db = db();
        let id = save(
            &db,
            json!({"kind": "every", "intervalMs": 60_000}),
            notify("ok"),
            None,
        );
        db.set_schedule_enabled(&id, true).unwrap();
        let first = next_run(&db, &id).unwrap();
        let due = db.claim_due_schedule_notifications(first).unwrap();
        assert!(db
            .finish_schedule_run(&id, due[0].scheduled_ms, true, "готово")
            .unwrap());
        assert!(!db
            .finish_schedule_run(&id, due[0].scheduled_ms, true, "дубль")
            .unwrap());
        assert_eq!(db.schedule_drafts().unwrap()[0]["runCount"], 1);
    }

    #[test]
    fn startup_event_is_queued_once_and_rate_limited() {
        let db = db();
        let id = save(
            &db,
            json!({"kind": "system_event", "event": "startup"}),
            notify("привет"),
            None,
        );
        db.set_schedule_enabled(&id, true).unwrap();
        assert_eq!(next_run(&db, &id), None);
        let now = now_millis();
        assert_eq!(db.fire_startup_schedules(now).unwrap(), 1);
        assert_eq!(db.fire_startup_schedules(now + 1).unwrap(), 0);
        let pending = db.pending_schedule_notifications().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].message, "привет");
        assert!(db
            .finish_schedule_run(&id, pending[0].scheduled_ms, true, "ok")
            .unwrap());
        // Интервал ещё не прошёл: новое событие не ставится.
        assert_eq!(db.fire_startup_schedules(now + 5_000).unwrap(), 0);
        assert_eq!(
            db.fire_startup_schedules(now + MIN_EVENT_INTERVAL_MS + 1)
                .unwrap(),
            1
        );
    }

    #[test]
    fn file_trigger_needs_an_allowed_root() {
        let db = db();
        let spec = json!({
            "trigger": {"kind": "file_changed", "path": "C:\\Users\\me\\Downloads"},
            "action": notify("новый файл"),
        })
        .to_string();
        assert!(db.save_schedule_draft("загрузки", &spec).is_err());
        let traversal = json!({
            "trigger": {"kind": "file_changed", "path": "C:\\root\\..\\secret"},
            "action": notify("x"),
        })
        .to_string();
        assert!(db.save_schedule_draft("обход", &traversal).is_err());
    }
}
