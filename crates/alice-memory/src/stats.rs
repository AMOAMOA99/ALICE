//! Статистическое обучение (Шаг 8.5 спеки).
//!
//! Накапливает минимальную статистику успехов/отказов инструментов и
//! сценариев, ранжирует варианты, находит повторяющиеся задачи и оценивает
//! длительность. Ранжирование полностью детерминировано: без случайности
//! поведение системы не меняется «само по себе». Изменение выбора возможно
//! только через проверку качества (см. `evaluation`).

use rusqlite::{OptionalExtension, Row};

use crate::db::{now_millis, DbError, Domain, MemoryDb};

/// Область статистики: инструменты.
pub const SCOPE_TOOL: &str = "tool";
/// Область статистики: сценарии/маршруты.
pub const SCOPE_SCENARIO: &str = "scenario";

/// Накопленная статистика по имени в области.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Stat {
    /// Область (`tool`/`scenario`).
    pub scope: String,
    /// Имя (инструмент/сценарий).
    pub name: String,
    /// Успешных выполнений.
    pub successes: i64,
    /// Отказов.
    pub failures: i64,
    /// Суммарная длительность (мс).
    pub total_duration_ms: i64,
    /// Общее число наблюдений.
    pub samples: i64,
    /// Время последнего обновления (мс Unix).
    pub updated_at_ms: i64,
}

impl Stat {
    /// Средняя длительность (0 наблюдений → 0.0).
    pub fn avg_duration_ms(&self) -> f64 {
        if self.samples <= 0 {
            0.0
        } else {
            self.total_duration_ms as f64 / self.samples as f64
        }
    }
}

/// Ранжированный вариант.
#[derive(Debug, Clone, PartialEq)]
pub struct Ranked {
    /// Имя варианта.
    pub name: String,
    /// Оценка (сглаженная доля успехов в диапазоне 0..1).
    pub score: f64,
    /// Наблюдаемая доля успехов (без сглаживания).
    pub success_rate: f64,
    /// Число наблюдений.
    pub samples: i64,
    /// Средняя длительность (мс).
    pub avg_duration_ms: f64,
}

/// Повторяющаяся задача (по одинаковому описанию).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatedTask {
    /// Описание задачи.
    pub summary: String,
    /// Сколько раз встречалось.
    pub count: i64,
}

/// Запись истории задач.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TaskRecord {
    /// Идентификатор строки.
    pub id: i64,
    /// Идентификатор задачи.
    pub task_id: String,
    /// Инициатор.
    pub initiator: String,
    /// Краткое описание.
    pub summary: String,
    /// Итоговый статус.
    pub status: String,
    /// Время (мс Unix).
    pub created_at_ms: i64,
}

/// Результат выполнения инструмента.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolResultRecord {
    /// Идентификатор строки.
    pub id: i64,
    /// Задача.
    pub task_id: Option<String>,
    /// Инструмент.
    pub tool: String,
    /// Статус.
    pub status: String,
    /// Длительность (мс).
    pub duration_ms: i64,
    /// Время (мс Unix).
    pub created_at_ms: i64,
}

fn stat_from_row(row: &Row<'_>) -> rusqlite::Result<Stat> {
    Ok(Stat {
        scope: row.get("scope")?,
        name: row.get("name")?,
        successes: row.get("successes")?,
        failures: row.get("failures")?,
        total_duration_ms: row.get("total_duration_ms")?,
        samples: row.get("samples")?,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

impl MemoryDb {
    /// Записать факт выполнения инструмента (и в историю результатов).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn record_tool_result(
        &self,
        task_id: Option<&str>,
        tool: &str,
        status: &str,
        duration_ms: i64,
        success: bool,
    ) -> Result<(), DbError> {
        self.ensure_domain_enabled(Domain::ToolResults)?;
        let now = now_millis();
        {
            let conn = self.lock();
            conn.execute(
                "INSERT INTO tool_results (task_id, tool, status, duration_ms, created_at_ms)\n\
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![task_id, tool, status, duration_ms.max(0), now],
            )?;
        }
        self.record_outcome(SCOPE_TOOL, tool, success, duration_ms)
    }

    /// Записать исход сценария/маршрута.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn record_scenario_outcome(
        &self,
        scenario: &str,
        success: bool,
        duration_ms: i64,
    ) -> Result<(), DbError> {
        self.record_outcome(SCOPE_SCENARIO, scenario, success, duration_ms)
    }

    fn record_outcome(
        &self,
        scope: &str,
        name: &str,
        success: bool,
        duration_ms: i64,
    ) -> Result<(), DbError> {
        self.ensure_domain_enabled(Domain::Statistics)?;
        let now = now_millis();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO statistics (scope, name, successes, failures, total_duration_ms, samples, updated_at_ms)\n\
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)\n\
             ON CONFLICT(scope, name) DO UPDATE SET\n\
                 successes = successes + excluded.successes,\n\
                 failures = failures + excluded.failures,\n\
                 total_duration_ms = total_duration_ms + excluded.total_duration_ms,\n\
                 samples = samples + 1,\n\
                 updated_at_ms = excluded.updated_at_ms",
            rusqlite::params![
                scope,
                name,
                i64::from(success),
                i64::from(!success),
                duration_ms.max(0),
                now
            ],
        )?;
        Ok(())
    }

    /// Записать факт задачи в историю.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn record_task(
        &self,
        task_id: &str,
        initiator: &str,
        summary: &str,
        status: &str,
    ) -> Result<(), DbError> {
        self.ensure_domain_enabled(Domain::TaskHistory)?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO task_history (task_id, initiator, summary, status, created_at_ms)\n\
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![task_id, initiator, summary, status, now_millis()],
        )?;
        Ok(())
    }

    /// Последние записи истории задач (новые первыми).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn task_history(&self, limit: usize) -> Result<Vec<TaskRecord>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, task_id, initiator, summary, status, created_at_ms\n\
             FROM task_history ORDER BY created_at_ms DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |row| {
            Ok(TaskRecord {
                id: row.get(0)?,
                task_id: row.get(1)?,
                initiator: row.get(2)?,
                summary: row.get(3)?,
                status: row.get(4)?,
                created_at_ms: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Статистика по имени.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn stat(&self, scope: &str, name: &str) -> Result<Option<Stat>, DbError> {
        let conn = self.lock();
        conn.query_row(
            "SELECT * FROM statistics WHERE scope = ?1 AND name = ?2",
            rusqlite::params![scope, name],
            stat_from_row,
        )
        .optional()
        .map_err(DbError::from)
    }

    /// Вся статистика области.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn stats(&self, scope: &str) -> Result<Vec<Stat>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT * FROM statistics WHERE scope = ?1 ORDER BY name")?;
        let rows = stmt.query_map([scope], stat_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Ранжировать варианты детерминированно.
    ///
    /// Оценка — сглаженная доля успехов `(успехи + 1) / (наблюдения + 2)`
    /// (нейтрально 0.5 при отсутствии данных). Порядок: оценка по убыванию,
    /// затем средняя длительность по возрастанию, затем имя по возрастанию.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn rank(&self, scope: &str, candidates: &[String]) -> Result<Vec<Ranked>, DbError> {
        let all = self.stats(scope)?;
        let mut ranked: Vec<Ranked> = candidates
            .iter()
            .map(|name| {
                let stat = all.iter().find(|s| &s.name == name);
                let (successes, failures, samples, total) = match stat {
                    Some(s) => (s.successes, s.failures, s.samples, s.total_duration_ms),
                    None => (0, 0, 0, 0),
                };
                let score = (successes as f64 + 1.0) / (samples as f64 + 2.0);
                let success_rate = if samples > 0 {
                    successes as f64 / samples as f64
                } else {
                    0.0
                };
                let avg_duration_ms = if samples > 0 {
                    total as f64 / samples as f64
                } else {
                    0.0
                };
                let _ = failures;
                Ranked {
                    name: name.clone(),
                    score,
                    success_rate,
                    samples,
                    avg_duration_ms,
                }
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    a.avg_duration_ms
                        .partial_cmp(&b.avg_duration_ms)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(ranked)
    }

    /// Ранжировать инструменты (область [`SCOPE_TOOL`]).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn rank_tools(&self, candidates: &[String]) -> Result<Vec<Ranked>, DbError> {
        self.rank(SCOPE_TOOL, candidates)
    }

    /// Выбрать инструмент с лучшей оценкой.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn choose_tool(&self, candidates: &[String]) -> Result<Option<Ranked>, DbError> {
        Ok(self.rank_tools(candidates)?.into_iter().next())
    }

    /// Выбрать маршрут (сценарий) с лучшей оценкой.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn choose_route(&self, candidates: &[String]) -> Result<Option<Ranked>, DbError> {
        Ok(self.rank(SCOPE_SCENARIO, candidates)?.into_iter().next())
    }

    /// Оценка длительности инструмента на основе истории.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn estimate_duration_ms(&self, tool: &str) -> Result<Option<f64>, DbError> {
        Ok(self.stat(SCOPE_TOOL, tool)?.map(|s| s.avg_duration_ms()))
    }

    /// Повторяющиеся задачи: описания, встречавшиеся не меньше `min_count`.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn repeated_tasks(&self, min_count: i64) -> Result<Vec<RepeatedTask>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT summary, COUNT(*) AS c FROM task_history\n\
             GROUP BY summary HAVING c >= ?1 ORDER BY c DESC, summary",
        )?;
        let rows = stmt.query_map([min_count], |row| {
            Ok(RepeatedTask {
                summary: row.get(0)?,
                count: row.get(1)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn stats_accumulate_and_rank_deterministically() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.record_tool_result(None, "fast", "ok", 10, true).unwrap();
        db.record_tool_result(None, "fast", "ok", 10, true).unwrap();
        db.record_tool_result(None, "slow", "ok", 500, true)
            .unwrap();
        db.record_tool_result(None, "slow", "fail", 500, false)
            .unwrap();

        let stat = db.stat(SCOPE_TOOL, "fast").unwrap().unwrap();
        assert_eq!(stat.samples, 2);
        assert_eq!(stat.successes, 2);
        assert_eq!(stat.avg_duration_ms(), 10.0);

        let candidates = vec![
            "slow".to_string(),
            "fast".to_string(),
            "unknown".to_string(),
        ];
        let ranked = db.rank_tools(&candidates).unwrap();
        // fast: (2+1)/(2+2)=0.75; unknown: 0.5; slow: (1+1)/(2+2)=0.5,
        // у unknown средняя длительность 0 -> выше slow.
        let order: Vec<&str> = ranked.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(order, vec!["fast", "unknown", "slow"]);
        assert_eq!(db.choose_tool(&candidates).unwrap().unwrap().name, "fast");

        // Детерминированность: повторный вызов даёт тот же порядок.
        let again = db.rank_tools(&candidates).unwrap();
        assert_eq!(
            order,
            again.iter().map(|r| r.name.as_str()).collect::<Vec<_>>()
        );
        assert_eq!(db.estimate_duration_ms("slow").unwrap(), Some(500.0));
    }

    #[test]
    fn routes_and_repeated_tasks() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.record_scenario_outcome("safe", true, 100).unwrap();
        db.record_scenario_outcome("risky", false, 100).unwrap();
        let routes = vec!["risky".to_string(), "safe".to_string()];
        assert_eq!(db.choose_route(&routes).unwrap().unwrap().name, "safe");

        for _ in 0..3 {
            db.record_task("t1", "user", "открой почту", "ok").unwrap();
        }
        db.record_task("t2", "user", "посчитай", "ok").unwrap();
        let repeated = db.repeated_tasks(2).unwrap();
        assert_eq!(
            repeated,
            vec![RepeatedTask {
                summary: "открой почту".into(),
                count: 3,
            }]
        );
        assert_eq!(db.task_history(10).unwrap().len(), 4);
    }
}
