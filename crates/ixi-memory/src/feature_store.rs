//! Локальные хранилища для пользовательских функций, не запускающие действия сами.

// User-facing behavior is documented by the IPC registry. This module is the
// persistence adapter; execution remains in the core and is deliberately absent.
#![allow(missing_docs)]

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use crate::db::{now_millis, DbError, MemoryDb};

/// Одноразовое уведомление, атомарно захваченное scheduler-ом.
#[derive(Debug, Clone)]
pub struct DueScheduleNotification {
    /// Идентификатор задания.
    pub id: String,
    /// Отображаемое имя расписания.
    pub name: String,
    /// Текст уведомления.
    pub message: String,
    /// Запланированное время, Unix ms.
    pub scheduled_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMacro {
    pub id: String,
    pub name: String,
    pub steps: serde_json::Value,
    pub enabled: bool,
    pub version: u32,
    pub created_ms: i64,
    pub updated_ms: i64,
}

fn macro_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<UserMacro> {
    let steps: String = row.get(2)?;
    Ok(UserMacro {
        id: row.get(0)?,
        name: row.get(1)?,
        steps: serde_json::from_str(&steps).unwrap_or(serde_json::Value::Null),
        enabled: row.get::<_, i64>(3)? != 0,
        version: row.get(4)?,
        created_ms: row.get(5)?,
        updated_ms: row.get(6)?,
    })
}

fn args_contain_secret(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(object) => object.iter().any(|(key, value)| {
            let key = key.to_lowercase();
            [
                "password",
                "passwd",
                "secret",
                "token",
                "api_key",
                "credential",
            ]
            .iter()
            .any(|needle| key.contains(needle))
                || args_contain_secret(value)
        }),
        serde_json::Value::Array(items) => items.iter().any(args_contain_secret),
        serde_json::Value::String(text) => {
            let lower = text.to_lowercase();
            [
                "password=",
                "passwd=",
                "secret=",
                "token=",
                "api_key=",
                "bearer ",
            ]
            .iter()
            .any(|needle| lower.contains(needle))
        }
        _ => false,
    }
}

impl MemoryDb {
    pub fn save_user_macro(&self, name: &str, steps_json: &str) -> Result<UserMacro, DbError> {
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > 80
            || name.chars().any(char::is_control)
            || steps_json.len() > 256 * 1024
        {
            return Err(DbError::Logic(
                "название макроса (1–80 символов) или размер шагов некорректны".into(),
            ));
        }
        let steps: serde_json::Value = serde_json::from_str(steps_json)
            .map_err(|error| DbError::Logic(format!("шаги не являются JSON: {error}")))?;
        let list = steps
            .as_array()
            .ok_or_else(|| DbError::Logic("шаги макроса должны быть массивом".into()))?;
        if list.is_empty() || list.len() > 50 {
            return Err(DbError::Logic(
                "макрос должен содержать от 1 до 50 шагов".into(),
            ));
        }
        let serialized_steps =
            serde_json::to_string(&steps).map_err(|error| DbError::Logic(error.to_string()))?;
        for (index, step) in list.iter().enumerate() {
            let object = step
                .as_object()
                .ok_or_else(|| DbError::Logic(format!("шаг {} должен быть объектом", index + 1)))?;
            if object.len() != 2
                || !object.contains_key("tool")
                || !object.contains_key("args")
                || object
                    .get("tool")
                    .and_then(serde_json::Value::as_str)
                    .is_none()
                || !object.get("args").is_some_and(serde_json::Value::is_object)
            {
                return Err(DbError::Logic(format!(
                    "шаг {} должен иметь только поля tool и args",
                    index + 1
                )));
            }
            let tool = object
                .get("tool")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if ![
                "volume.set",
                "timer.create",
                "media.control",
                "file.find",
                "memory.search",
            ]
            .contains(&tool)
            {
                return Err(DbError::Logic(format!(
                    "инструмент «{tool}» не входит в allowlist безопасной записи макросов"
                )));
            }
            if args_contain_secret(object.get("args").unwrap_or(&serde_json::Value::Null)) {
                return Err(DbError::Logic(format!(
                    "шаг {} похож на секрет; сохранение запрещено",
                    index + 1
                )));
            }
        }
        let id = crate::new_correlation_id();
        let now = now_millis();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO user_macros(id, name, steps_json, enabled, version, created_ms, updated_ms)
                 VALUES (?1, ?2, ?3, 0, 1, ?4, ?4)",
                params![id, name, serialized_steps, now],
            )?;
            conn.query_row("SELECT id, name, steps_json, enabled, version, created_ms, updated_ms FROM user_macros WHERE id = ?1", [&id], macro_from_row)
                .map_err(DbError::from)
        })
    }

    pub fn user_macros(&self) -> Result<Vec<UserMacro>, DbError> {
        self.with_conn(|conn| {
            let mut statement = conn.prepare("SELECT id, name, steps_json, enabled, version, created_ms, updated_ms FROM user_macros ORDER BY updated_ms DESC")?;
            let rows = statement.query_map([], macro_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    pub fn user_macro(&self, id: &str) -> Result<Option<UserMacro>, DbError> {
        self.with_conn(|conn| conn.query_row(
            "SELECT id, name, steps_json, enabled, version, created_ms, updated_ms FROM user_macros WHERE id = ?1",
            [id], macro_from_row,
        ).optional().map_err(DbError::from))
    }

    pub fn user_macro_by_name(&self, name: &str) -> Result<Option<UserMacro>, DbError> {
        self.with_conn(|conn| conn.query_row(
            "SELECT id, name, steps_json, enabled, version, created_ms, updated_ms FROM user_macros WHERE name = ?1 COLLATE NOCASE ORDER BY updated_ms DESC LIMIT 1",
            [name], macro_from_row,
        ).optional().map_err(DbError::from))
    }

    pub fn set_user_macro_enabled(&self, id: &str, enabled: bool) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE user_macros SET enabled = ?1, updated_ms = ?2 WHERE id = ?3",
                params![if enabled { 1_i64 } else { 0_i64 }, now_millis(), id],
            )
            .map(|changed| changed > 0)
            .map_err(DbError::from)
        })
    }

    pub fn delete_user_macro(&self, id: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM user_macros WHERE id = ?1", [id])
                .map(|changed| changed > 0)
                .map_err(DbError::from)
        })
    }

    pub fn set_user_macro_enabled_checked(&self, id: &str, enabled: bool) -> Result<bool, DbError> {
        if enabled {
            return Err(DbError::Logic("макросы нельзя включать без валидатора plan-step, подтверждения и rollback executor".into()));
        }
        self.set_user_macro_enabled(id, false)
    }

    pub fn save_prompt_eval(
        &self,
        dataset_id: &str,
        candidate_a: &str,
        candidate_b: &str,
        metrics_json: &str,
        seed: i64,
    ) -> Result<String, DbError> {
        let metrics: serde_json::Value = serde_json::from_str(metrics_json)
            .map_err(|error| DbError::Logic(format!("метрики не являются JSON: {error}")))?;
        if !metrics.is_object()
            || metrics.as_object().is_some_and(|object| {
                object.len() != 2 || object.keys().any(|key| !["a", "b"].contains(&key.as_str()))
            })
        {
            return Err(DbError::Logic(
                "metricsJson должен содержать только варианты a и b".into(),
            ));
        }
        if [dataset_id, candidate_a, candidate_b]
            .iter()
            .any(|value| value.trim().is_empty() || value.len() > 4096)
        {
            return Err(DbError::Logic(
                "идентификатор набора/варианта пуст или слишком длинный".into(),
            ));
        }
        if seed < 0 {
            return Err(DbError::Logic("seed должен быть неотрицательным".into()));
        }
        let dataset_id = dataset_id.trim();
        let candidate_a = candidate_a.trim();
        let candidate_b = candidate_b.trim();
        let mut canonical_dataset = metrics.clone();
        if let Some(object) = canonical_dataset.as_object_mut() {
            object.remove("a");
            object.remove("b");
        }
        let canonical_json = serde_json::to_string(&canonical_dataset)
            .map_err(|error| DbError::Logic(error.to_string()))?;
        let checksum = format!("{:x}", sha2::Sha256::digest(canonical_json.as_bytes()));
        for side in ["a", "b"] {
            let value = metrics
                .get(side)
                .ok_or_else(|| DbError::Logic(format!("в metricsJson нет варианта {side}")))?;
            if !value.is_object() || value.as_object().is_some_and(|object| object.len() != 5) {
                return Err(DbError::Logic(format!(
                    "вариант {side} должен иметь ровно пять метрик"
                )));
            }
            for metric in ["quality", "latencyMs", "tokens", "errors", "cancelled"] {
                let valid = match metric {
                    "cancelled" => value.get(metric).is_some_and(serde_json::Value::is_boolean),
                    "quality" => value
                        .get(metric)
                        .and_then(serde_json::Value::as_f64)
                        .is_some_and(|number| number.is_finite() && (0.0..=1.0).contains(&number)),
                    _ => value
                        .get(metric)
                        .and_then(serde_json::Value::as_i64)
                        .is_some_and(|number| number >= 0),
                };
                if !valid {
                    return Err(DbError::Logic(format!(
                        "метрика {side}.{metric} отсутствует или имеет неверный тип"
                    )));
                }
            }
        }
        let id = crate::new_correlation_id();
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO prompt_eval_datasets(id, description, cases_json, checksum, created_ms)
                 VALUES (?1, 'Explicitly registered evaluation dataset version', '[]', ?2, ?3)",
                params![dataset_id, checksum, now_millis()],
            )?;
            tx.execute(
                "INSERT INTO prompt_eval_runs(id, dataset_id, candidate_a, candidate_b, metrics_json, seed, created_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, dataset_id, candidate_a, candidate_b, metrics_json, seed, now_millis()],
            )?;
            tx.commit()?;
            Ok(id)
        })
    }

    pub fn prompt_eval_runs(&self, limit: usize) -> Result<Vec<serde_json::Value>, DbError> {
        self.with_conn(|conn| {
            let mut statement = conn.prepare("SELECT id, dataset_id, candidate_a, candidate_b, metrics_json, seed, created_ms FROM prompt_eval_runs ORDER BY created_ms DESC LIMIT ?1")?;
            let rows = statement.query_map([limit.clamp(1, 200) as i64], |row| {
                let metrics: String = row.get(4)?;
                Ok(serde_json::json!({
                    "id": row.get::<_, String>(0)?, "datasetId": row.get::<_, String>(1)?,
                    "candidateA": row.get::<_, String>(2)?, "candidateB": row.get::<_, String>(3)?,
                    "metrics": serde_json::from_str::<serde_json::Value>(&metrics).unwrap_or(serde_json::Value::Null),
                    "seed": row.get::<_, i64>(5)?, "createdMs": row.get::<_, i64>(6)?,
                }))
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    pub fn save_schedule_draft(&self, name: &str, specification: &str) -> Result<String, DbError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            return Err(DbError::Logic(
                "название расписания должно быть длиной 1–80 символов".into(),
            ));
        }
        let spec: serde_json::Value = serde_json::from_str(specification)
            .map_err(|error| DbError::Logic(format!("спецификация расписания не JSON: {error}")))?;
        if !spec.is_object()
            || spec.as_object().is_some_and(|object| object.len() != 2)
            || !spec
                .get("trigger")
                .is_some_and(serde_json::Value::is_object)
            || !spec.get("action").is_some_and(serde_json::Value::is_object)
        {
            return Err(DbError::Logic(
                "расписание требует объекты trigger и action".into(),
            ));
        }
        let trigger = spec
            .get("trigger")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| DbError::Logic("trigger отсутствует".into()))?;
        let action = spec
            .get("action")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| DbError::Logic("action отсутствует".into()))?;
        if trigger
            .keys()
            .any(|key| !["kind", "atMs", "path", "event"].contains(&key.as_str()))
            || action
                .keys()
                .any(|key| !["kind", "args"].contains(&key.as_str()))
        {
            return Err(DbError::Logic(
                "расписание содержит неизвестные поля".into(),
            ));
        }
        let trigger_kind = trigger
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let action_kind = action
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if !["at", "file_changed", "system_event"].contains(&trigger_kind)
            || !["notify", "approved_macro"].contains(&action_kind)
        {
            return Err(DbError::Logic(
                "неподдерживаемый вид триггера или действия расписания".into(),
            ));
        }
        if trigger_kind == "at"
            && trigger
                .get("atMs")
                .and_then(serde_json::Value::as_i64)
                .is_some_and(|at| at <= now_millis())
        {
            return Err(DbError::Logic(
                "одноразовый триггер должен быть назначен на будущее".into(),
            ));
        }
        if trigger_kind == "at" && !trigger.get("atMs").is_some_and(serde_json::Value::is_i64) {
            return Err(DbError::Logic(
                "в trigger at требуется atMs в Unix ms".into(),
            ));
        }
        if trigger_kind == "system_event"
            && !trigger
                .get("event")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|event| ["startup", "resume"].contains(&event))
        {
            return Err(DbError::Logic(
                "поддерживаемые system_event: startup, resume".into(),
            ));
        }
        if trigger_kind == "file_changed" {
            let path = trigger
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| DbError::Logic("file_changed trigger требует явный path".into()))?;
            let roots = self.filesystem_roots()?;
            if !roots
                .iter()
                .any(|root| std::path::Path::new(path).starts_with(root))
            {
                return Err(DbError::Logic(
                    "file_changed trigger должен входить в разрешённый корень".into(),
                ));
            }
            return Err(DbError::Logic("file_changed расписания требуют фонового watcher, который ещё не подключён; черновик не сохранён".into()));
        }
        if trigger_kind == "system_event" {
            return Err(DbError::Logic("system_event расписания не поддерживаются активным scheduler; черновик не сохранён".into()));
        }
        if action_kind == "approved_macro"
            && !action
                .get("args")
                .and_then(serde_json::Value::as_object)
                .and_then(|args| args.get("macroId"))
                .and_then(serde_json::Value::as_str)
                .is_some()
        {
            return Err(DbError::Logic(
                "approved_macro action требует macroId".into(),
            ));
        }
        if action_kind == "approved_macro" {
            return Err(DbError::Logic(
                "исполнение расписаний выключено: для macro runtime executor не подключён".into(),
            ));
        }
        if action_kind == "notify" {
            let message = action
                .get("args")
                .and_then(|args| args.get("message"))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| DbError::Logic("notify action требует args.message".into()))?;
            let has_only_message = match action.get("args").and_then(serde_json::Value::as_object) {
                Some(args) => args.len() == 1,
                None => false,
            };
            if !has_only_message || message.trim().is_empty() || message.chars().count() > 500 {
                return Err(DbError::Logic(
                    "notify допускает только message длиной 1–500 символов".into(),
                ));
            }
        }
        let id = crate::new_correlation_id();
        let now = now_millis();
        let specification =
            serde_json::to_string(&spec).map_err(|error| DbError::Logic(error.to_string()))?;
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO scheduled_jobs(id, name, specification, enabled, next_run_ms, missed_policy, created_ms, updated_ms)
                 VALUES (?1, ?2, ?3, 0, NULL, 'skip', ?4, ?4)",
                params![id, name.trim(), specification, now],
            )?;
            Ok(id)
        })
    }

    pub fn schedule_drafts(&self) -> Result<Vec<serde_json::Value>, DbError> {
        self.with_conn(|conn| {
            let mut statement = conn.prepare("SELECT id, name, specification, enabled, next_run_ms, last_run_ms, updated_ms FROM scheduled_jobs ORDER BY updated_ms DESC")?;
            let rows = statement.query_map([], |row| {
                let spec: String = row.get(2)?;
                Ok(serde_json::json!({
                    "id": row.get::<_, String>(0)?, "name": row.get::<_, String>(1)?,
                    "specification": serde_json::from_str::<serde_json::Value>(&spec).unwrap_or(serde_json::Value::Null),
                    "enabled": row.get::<_, i64>(3)? != 0, "nextRunMs": row.get::<_, Option<i64>>(4)?,
                    "lastRunMs": row.get::<_, Option<i64>>(5)?, "updatedMs": row.get::<_, i64>(6)?,
                }))
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    pub fn set_schedule_enabled(&self, id: &str, enabled: bool) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            if enabled {
                let specification: String = tx.query_row(
                    "SELECT specification FROM scheduled_jobs WHERE id = ?1 AND enabled = 0",
                    [id],
                    |row| row.get(0),
                )?;
                let spec: serde_json::Value = serde_json::from_str(&specification)
                    .map_err(|error| DbError::Logic(format!("повреждён черновик расписания: {error}")))?;
                let trigger = spec.get("trigger").ok_or_else(|| DbError::Logic("trigger отсутствует".into()))?;
                let action = spec.get("action").ok_or_else(|| DbError::Logic("action отсутствует".into()))?;
                let at_ms = trigger.get("atMs").and_then(serde_json::Value::as_i64)
                    .ok_or_else(|| DbError::Logic("активируются только одноразовые расписания at".into()))?;
                let message = action.get("args").and_then(|args| args.get("message"))
                    .and_then(serde_json::Value::as_str);
                let is_notify = trigger.get("kind").and_then(serde_json::Value::as_str) == Some("at")
                    && action.get("kind").and_then(serde_json::Value::as_str) == Some("notify")
                    && action.get("args").and_then(serde_json::Value::as_object).is_some_and(|args| args.len() == 1)
                    && message.is_some_and(|message| !message.trim().is_empty() && message.chars().count() <= 500);
                if !is_notify || at_ms <= now_millis() {
                    return Err(DbError::Logic("активируются только будущие одноразовые уведомления".into()));
                }
                let changed = tx.execute(
                    "UPDATE scheduled_jobs SET enabled = 1, next_run_ms = ?1, updated_ms = ?2
                     WHERE id = ?3 AND enabled = 0",
                    params![at_ms, now_millis(), id],
                )?;
                tx.commit()?;
                Ok(changed > 0)
            } else {
                let changed = tx.execute(
                    "UPDATE scheduled_jobs SET enabled = 0, next_run_ms = NULL, updated_ms = ?1 WHERE id = ?2",
                    params![now_millis(), id],
                )?;
                tx.commit()?;
                Ok(changed > 0)
            }
        })
    }

    /// Атомарно захватить уведомления, срок которых уже наступил.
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
                let rows = statement.query_map([now], |row| Ok((
                    row.get::<_, String>(0)?, row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?, row.get::<_, i64>(3)?,
                )))?;
                rows.collect::<Result<Vec<_>, _>>()?
            };
            let mut notifications = Vec::new();
            let mut missed_jobs = Vec::new();
            for (id, name, serialized, scheduled_ms) in due {
                let spec: serde_json::Value = serde_json::from_str(&serialized)
                    .map_err(|error| DbError::Logic(format!("повреждён due schedule: {error}")))?;
                let message = spec.get("action").and_then(|action| action.get("args"))
                    .and_then(|args| args.get("message")).and_then(serde_json::Value::as_str)
                    .ok_or_else(|| DbError::Logic("due notification не содержит message".into()))?
                    .to_string();
                let missed = now.saturating_sub(scheduled_ms) > 60_000;
                if !missed {
                    tx.execute(
                        "UPDATE scheduled_jobs SET enabled = 0, next_run_ms = NULL,
                         last_run_ms = ?1, updated_ms = ?1 WHERE id = ?2 AND enabled = 1",
                        params![now, id],
                    )?;
                    tx.execute(
                        "INSERT INTO scheduled_job_runs(job_id, scheduled_ms, started_ms, completed_ms, status, detail)
                         VALUES (?1, ?2, ?3, NULL, 'claimed', '')",
                        params![id, scheduled_ms, now],
                    )?;
                    notifications.push(DueScheduleNotification { id, name, message, scheduled_ms });
                } else {
                    missed_jobs.push((id, scheduled_ms));
                }
            }
            for (id, scheduled_ms) in missed_jobs {
                tx.execute(
                    "UPDATE scheduled_jobs SET enabled = 0, next_run_ms = NULL,
                     last_run_ms = ?1, updated_ms = ?1 WHERE id = ?2 AND enabled = 1",
                    params![now, id],
                )?;
                tx.execute(
                    "INSERT INTO scheduled_job_runs(job_id, scheduled_ms, started_ms, completed_ms, status, detail)
                     VALUES (?1, ?2, ?3, ?3, 'missed', 'late by more than 60 seconds; skipped')",
                    params![id, scheduled_ms, now],
                )?;
            }
            tx.commit()?;
            Ok(notifications)
        })
    }

    /// Повторно отдать scheduler worker-у уведомления, захваченные до перезапуска,
    /// но не закрытые в журнале. Семантика доставки — at-least-once.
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
            pending
                .into_iter()
                .map(|(id, name, serialized, scheduled_ms)| {
                    let spec: serde_json::Value =
                        serde_json::from_str(&serialized).map_err(|error| {
                            DbError::Logic(format!("повреждён pending schedule: {error}"))
                        })?;
                    let message = spec
                        .get("action")
                        .and_then(|action| action.get("args"))
                        .and_then(|args| args.get("message"))
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| {
                            DbError::Logic("pending notification не содержит message".into())
                        })?;
                    Ok(DueScheduleNotification {
                        id,
                        name,
                        message: message.to_string(),
                        scheduled_ms,
                    })
                })
                .collect()
        })
    }

    /// Отметить, что уведомление успешно опубликовано в локальный event feed.
    pub fn complete_schedule_notification(
        &self,
        id: &str,
        scheduled_ms: i64,
    ) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE scheduled_job_runs SET status = 'completed', completed_ms = ?1,
             detail = 'notification emitted to local event feed'
             WHERE job_id = ?2 AND scheduled_ms = ?3 AND status = 'claimed'",
                params![now_millis(), id, scheduled_ms],
            )
            .map(|changed| changed > 0)
            .map_err(DbError::from)
        })
    }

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

    pub fn configure_integration(
        &self,
        kind: &str,
        endpoint: &str,
        enabled: bool,
    ) -> Result<String, DbError> {
        let endpoint = endpoint.trim();
        if endpoint.chars().any(char::is_control) {
            return Err(DbError::Logic(
                "endpoint содержит управляющие символы".into(),
            ));
        }
        let lower = endpoint.to_ascii_lowercase();
        let scheme_ok = match kind {
            "imap" => lower.starts_with("imaps://") || lower.starts_with("imap://"),
            "caldav" => lower.starts_with("https://") || lower.starts_with("http://"),
            "mqtt" => lower.starts_with("mqtts://") || lower.starts_with("mqtt://"),
            _ => false,
        };
        if !scheme_ok || endpoint.len() > 2048 || endpoint.contains('@') {
            return Err(DbError::Logic(
                "тип/endpoint интеграции некорректен; учётные данные в URL запрещены".into(),
            ));
        }
        let authority = endpoint
            .split_once("://")
            .map(|(_, rest)| rest.split('/').next().unwrap_or_default())
            .unwrap_or_default();
        if authority.is_empty()
            || authority.contains('@')
            || authority.starts_with('.')
            || authority.ends_with('.')
        {
            return Err(DbError::Logic(
                "endpoint должен содержать hostname без credentials".into(),
            ));
        }
        let digest = sha2::Sha256::digest(endpoint.trim().as_bytes());
        let id = format!("{kind}:{digest:x}");
        let endpoint = endpoint.trim().to_string();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO external_integrations(id, kind, endpoint, enabled, created_ms, updated_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(id) DO UPDATE SET enabled = excluded.enabled, updated_ms = excluded.updated_ms",
                params![id, kind, endpoint, if enabled { 1_i64 } else { 0_i64 }, now_millis()],
            )?;
            Ok(id)
        })
    }

    pub fn integrations(&self) -> Result<Vec<serde_json::Value>, DbError> {
        self.with_conn(|conn| {
            let mut statement = conn.prepare("SELECT id, kind, endpoint, enabled, created_ms, updated_ms FROM external_integrations ORDER BY kind, endpoint")?;
            let rows = statement.query_map([], |row| Ok(serde_json::json!({
                "id": row.get::<_, String>(0)?, "kind": row.get::<_, String>(1)?,
                "endpoint": row.get::<_, String>(2)?, "enabled": row.get::<_, i64>(3)? != 0,
                "createdMs": row.get::<_, i64>(4)?, "updatedMs": row.get::<_, i64>(5)?,
                "connected": false, "note": "Конфигурация сохранена; протокольный клиент ещё не подключён." 
            })))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    pub fn integration_endpoint(
        &self,
        id: &str,
    ) -> Result<Option<(String, String, bool)>, DbError> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT kind, endpoint, enabled FROM external_integrations WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? != 0)),
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    pub fn remove_integration(&self, id: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let credentials: Vec<String> = {
                let mut stmt =
                    tx.prepare("SELECT id FROM integration_credentials WHERE provider = ?1")?;
                let rows = stmt.query_map([id], |row| row.get(0))?;
                rows.collect::<Result<Vec<_>, _>>()?
            };
            for credential_id in credentials {
                tx.execute(
                    "DELETE FROM integration_tokens WHERE integration_id = ?1",
                    [&credential_id],
                )?;
                tx.execute(
                    "DELETE FROM integration_credentials WHERE id = ?1",
                    [&credential_id],
                )?;
            }
            tx.execute(
                "DELETE FROM integration_tokens WHERE integration_id = ?1",
                [id],
            )?;
            let changed = tx.execute("DELETE FROM external_integrations WHERE id = ?1", [id])?;
            tx.commit()?;
            Ok(changed > 0)
        })
    }

    pub fn create_mail_draft(&self, message_id: &str, body: &str) -> Result<String, DbError> {
        if message_id.trim().is_empty() || body.trim().is_empty() || body.chars().count() > 100_000
        {
            return Err(DbError::Logic(
                "черновик требует id письма и текст до 100000 символов".into(),
            ));
        }
        if message_id.chars().any(char::is_control) {
            return Err(DbError::Logic(
                "id письма содержит управляющие символы".into(),
            ));
        }
        let id = crate::new_correlation_id();
        let now = now_millis();
        self.with_conn(|conn| {
            conn.execute("INSERT INTO mail_drafts(id, message_id, body, created_ms, edited_ms) VALUES (?1, ?2, ?3, ?4, ?4)",
                params![id, message_id.trim(), body, now])?;
            Ok(id)
        })
    }

    pub fn mail_drafts(&self) -> Result<Vec<serde_json::Value>, DbError> {
        self.with_conn(|conn| {
            let mut statement = conn.prepare("SELECT id, message_id, body, created_ms, edited_ms FROM mail_drafts ORDER BY edited_ms DESC")?;
            let rows = statement.query_map([], |row| Ok(serde_json::json!({
                "id": row.get::<_, String>(0)?, "messageId": row.get::<_, String>(1)?,
                "body": row.get::<_, String>(2)?, "createdMs": row.get::<_, i64>(3)?,
                "editedMs": row.get::<_, i64>(4)?,
            })))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_schedule_requires_explicit_enable_and_is_claimed_once() {
        let db = MemoryDb::open_in_memory().unwrap();
        let at_ms = now_millis() + 60_000;
        let specification = serde_json::json!({
            "trigger": {"kind": "at", "atMs": at_ms},
            "action": {"kind": "notify", "args": {"message": "проверить отчёт"}}
        })
        .to_string();
        let id = db
            .save_schedule_draft("Напоминание", &specification)
            .unwrap();
        assert!(db
            .claim_due_schedule_notifications(at_ms)
            .unwrap()
            .is_empty());
        assert!(db.set_schedule_enabled(&id, true).unwrap());
        let due = db.claim_due_schedule_notifications(at_ms).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, id);
        assert_eq!(due[0].message, "проверить отчёт");
        assert!(db
            .claim_due_schedule_notifications(at_ms + 1)
            .unwrap()
            .is_empty());
        assert!(db.complete_schedule_notification(&id, at_ms).unwrap());
        assert!(!db.complete_schedule_notification(&id, at_ms).unwrap());
    }

    #[test]
    fn overdue_notification_is_recorded_as_missed_not_emitted() {
        let db = MemoryDb::open_in_memory().unwrap();
        let at_ms = now_millis() + 60_000;
        let specification = serde_json::json!({
            "trigger": {"kind": "at", "atMs": at_ms},
            "action": {"kind": "notify", "args": {"message": "не отправлять поздно"}}
        })
        .to_string();
        let id = db
            .save_schedule_draft("Пропущенное", &specification)
            .unwrap();
        db.set_schedule_enabled(&id, true).unwrap();
        assert!(db
            .claim_due_schedule_notifications(at_ms + 60_001)
            .unwrap()
            .is_empty());
        let status: String = db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT status FROM scheduled_job_runs WHERE job_id = ?1",
                    [&id],
                    |row| row.get(0),
                )
                .map_err(DbError::from)
            })
            .unwrap();
        assert_eq!(status, "missed");
    }

    #[test]
    fn unacknowledged_notification_is_replayed_after_worker_restart() {
        let db = MemoryDb::open_in_memory().unwrap();
        let at_ms = now_millis() + 60_000;
        let spec = serde_json::json!({
            "trigger": {"kind": "at", "atMs": at_ms},
            "action": {"kind": "notify", "args": {"message": "replay"}}
        })
        .to_string();
        let id = db.save_schedule_draft("Replay", &spec).unwrap();
        db.set_schedule_enabled(&id, true).unwrap();
        assert_eq!(db.claim_due_schedule_notifications(at_ms).unwrap().len(), 1);
        assert_eq!(
            db.pending_schedule_notifications().unwrap()[0].message,
            "replay"
        );
        assert!(db.complete_schedule_notification(&id, at_ms).unwrap());
        assert!(db.pending_schedule_notifications().unwrap().is_empty());
    }

    #[test]
    fn macro_store_is_inert_and_rejects_sensitive_tools_and_secret_arguments() {
        let db = MemoryDb::open_in_memory().unwrap();
        let saved = db
            .save_user_macro("Снимок", r#"[{"tool":"volume.set","args":{"percent":25}}]"#)
            .unwrap();
        assert!(!saved.enabled);
        assert!(db.set_user_macro_enabled_checked(&saved.id, true).is_err());
        assert!(db
            .save_user_macro(
                "Опасное",
                r#"[{"tool":"system.process.terminate","args":{"pid":1}}]"#,
            )
            .is_err());
        assert!(db
            .save_user_macro(
                "Секрет",
                r#"[{"tool":"memory.search","args":{"token":"abc"}}]"#,
            )
            .is_err());
        assert!(db
            .save_user_macro(
                "Вложенный секрет",
                r#"[{"tool":"memory.search","args":{"filter":{"credential":"abc"}}}]"#,
            )
            .is_err());
    }

    #[test]
    fn prompt_eval_rejects_invalid_ranges_and_accepts_typed_manual_metrics() {
        let db = MemoryDb::open_in_memory().unwrap();
        let metrics = serde_json::json!({
            "a": {"quality": 0.75, "latencyMs": 120, "tokens": 50, "errors": 0, "cancelled": false},
            "b": {"quality": 0.5, "latencyMs": 150, "tokens": 70, "errors": 1, "cancelled": false}
        })
        .to_string();
        assert!(db
            .save_prompt_eval("set-v1", "prompt-a", "prompt-b", &metrics, 17)
            .is_ok());
        let invalid = metrics.replace("0.75", "1.5");
        assert!(db
            .save_prompt_eval("set-v1", "a", "b", &invalid, 1)
            .is_err());
        assert!(db
            .save_prompt_eval("set-v1", "a", "b", &metrics, -1)
            .is_err());
    }
}
