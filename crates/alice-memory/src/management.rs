//! Управление памятью (Шаг 8.7 спеки).
//!
//! Пользователь может: просматривать записи, изменять их, удалять,
//! экспортировать, импортировать и отключать категории памяти.
//! Экспорт/импорт — самодостаточный JSON без внешних сервисов.

use rusqlite::{OptionalExtension, Row};

use crate::corrections::{AdaptiveRule, Correction};
use crate::db::{now_millis, DbError, Domain, MemoryDb};
use crate::long_term::MemoryEntry;
use crate::stats::{Stat, TaskRecord};

/// Отчёт об очистке исторических записей.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RetentionReport {
    /// Удалено записей истории задач.
    pub task_history: usize,
    /// Удалено результатов инструментов.
    pub tool_results: usize,
    /// Удалено устаревших агрегатов статистики.
    pub statistics: usize,
    /// Удалено старых изменений записей памяти.
    pub entry_history: usize,
}

/// Пара ключ-значение (домен `settings`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SettingPair {
    /// Ключ.
    pub key: String,
    /// Значение.
    pub value: String,
}

/// Заметка пользователя.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Note {
    /// Идентификатор.
    pub id: i64,
    /// Заголовок.
    pub title: String,
    /// Текст.
    pub body: String,
    /// Источник.
    pub source: String,
    /// Время создания (мс Unix).
    pub created_at_ms: i64,
    /// Время изменения (мс Unix).
    pub updated_at_ms: i64,
    /// Отключена.
    pub disabled: bool,
}

/// Сводка по домену памяти.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainOverview {
    /// Домен.
    pub domain: String,
    /// Число записей.
    pub count: i64,
    /// Домен отключён.
    pub disabled: bool,
}

/// Полный снимок памяти (для экспорта/импорта).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MemorySnapshot {
    /// Формат данных.
    pub format: String,
    /// Версия схемы на момент экспорта.
    pub schema_version: i64,
    /// Настройки.
    pub settings: Vec<SettingPair>,
    /// Записи долговременной памяти.
    pub entries: Vec<MemoryEntry>,
    /// Заметки.
    pub notes: Vec<Note>,
    /// Исправления.
    pub corrections: Vec<Correction>,
    /// Адаптивные правила.
    pub rules: Vec<AdaptiveRule>,
    /// История задач.
    pub task_history: Vec<TaskRecord>,
    /// Статистика.
    pub stats: Vec<Stat>,
    /// Отключённые категории.
    pub disabled_domains: Vec<String>,
}

/// Формат файла экспорта.
pub const SNAPSHOT_FORMAT: &str = "alice.memory.snapshot.v1";

/// Режим импорта.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// Дополнить существующие данные (без удаления).
    Merge,
    /// Заменить содержимое доменов данными из снимка.
    Replace,
}

/// Отчёт об импорте.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportReport {
    /// Импортировано настроек.
    pub settings: i64,
    /// Импортировано записей памяти.
    pub entries: i64,
    /// Импортировано заметок.
    pub notes: i64,
    /// Импортировано исправлений.
    pub corrections: i64,
    /// Импортировано версий правил.
    pub rules: i64,
    /// Импортировано записей истории задач.
    pub task_history: i64,
    /// Импортировано записей статистики.
    pub stats: i64,
}

fn note_from_row(row: &Row<'_>) -> rusqlite::Result<Note> {
    Ok(Note {
        id: row.get("id")?,
        title: row.get("title")?,
        body: row.get("body")?,
        source: row.get("source")?,
        created_at_ms: row.get("created_at_ms")?,
        updated_at_ms: row.get("updated_at_ms")?,
        disabled: row.get::<_, i64>("disabled")? != 0,
    })
}

impl MemoryDb {
    /// Отключён ли домен.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn is_domain_disabled(&self, domain: Domain) -> Result<bool, DbError> {
        let conn = self.lock();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM disabled_domains WHERE domain = ?1",
                [domain.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Проверить, что домен включён (иначе запись запрещена).
    ///
    /// # Errors
    /// `DbError::Logic`, если категория отключена пользователем.
    pub(crate) fn ensure_domain_enabled(&self, domain: Domain) -> Result<(), DbError> {
        if self.is_domain_disabled(domain)? {
            Err(DbError::Logic(format!(
                "категория памяти '{}' отключена пользователем",
                domain.as_str()
            )))
        } else {
            Ok(())
        }
    }

    /// Отключить категорию памяти (запись в неё запрещена, чтение остаётся).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn disable_domain(&self, domain: Domain) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO disabled_domains (domain, disabled_at_ms) VALUES (?1, ?2)\n\
             ON CONFLICT(domain) DO UPDATE SET disabled_at_ms = excluded.disabled_at_ms",
            rusqlite::params![domain.as_str(), now_millis()],
        )?;
        Ok(())
    }

    /// Включить категорию памяти обратно.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn enable_domain(&self, domain: Domain) -> Result<bool, DbError> {
        let conn = self.lock();
        let n = conn.execute(
            "DELETE FROM disabled_domains WHERE domain = ?1",
            [domain.as_str()],
        )?;
        Ok(n > 0)
    }

    /// Отключённые категории.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn disabled_domains(&self) -> Result<Vec<String>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT domain FROM disabled_domains ORDER BY domain")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Сводка по всем доменам (для просмотра пользователем).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn overview(&self) -> Result<Vec<DomainOverview>, DbError> {
        let mut out = Vec::new();
        for domain in Domain::all() {
            // preferences и rules живут в одной таблице memory_entries.
            // Раньше оба домена считали всю таблицу и одна запись удваивала
            // итог. Разделяем по категории, чтобы отчёт был честным.
            let (table, filter) = match domain {
                Domain::Preferences => ("memory_entries", " WHERE domain != 'rules'"),
                Domain::Rules => ("memory_entries", " WHERE domain = 'rules'"),
                other => (other.as_str(), ""),
            };
            let conn = self.lock();
            let count: i64 = conn.query_row(
                &format!("SELECT COUNT(*) FROM {table}{filter}"),
                [],
                |row| row.get(0),
            )?;
            drop(conn);
            out.push(DomainOverview {
                domain: domain.as_str().to_string(),
                count,
                disabled: self.is_domain_disabled(domain)?,
            });
        }
        Ok(out)
    }

    /// Добавить заметку.
    ///
    /// # Errors
    /// Ошибки SQLite или отключённая категория заметок.
    pub fn add_note(&self, title: &str, body: &str, source: &str) -> Result<Note, DbError> {
        self.ensure_domain_enabled(Domain::Notes)?;
        if title.trim().is_empty() {
            return Err(DbError::Logic(
                "заголовок заметки не может быть пустым".into(),
            ));
        }
        let now = now_millis();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO notes (title, body, source, created_at_ms, updated_at_ms, disabled)\n\
             VALUES (?1, ?2, ?3, ?4, ?4, 0)",
            rusqlite::params![title, body, source, now],
        )?;
        let id = conn.last_insert_rowid();
        conn.query_row("SELECT * FROM notes WHERE id = ?1", [id], note_from_row)
            .map_err(DbError::from)
    }

    /// Список заметок (новые первыми).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn notes(&self, include_disabled: bool) -> Result<Vec<Note>, DbError> {
        let conn = self.lock();
        let sql = if include_disabled {
            "SELECT * FROM notes ORDER BY created_at_ms DESC, id DESC"
        } else {
            "SELECT * FROM notes WHERE disabled = 0 ORDER BY created_at_ms DESC, id DESC"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], note_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Изменить заметку.
    ///
    /// # Errors
    /// Заметка не найдена или ошибка SQLite.
    pub fn update_note(&self, id: i64, title: &str, body: &str) -> Result<Note, DbError> {
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE notes SET title = ?1, body = ?2, updated_at_ms = ?3 WHERE id = ?4",
            rusqlite::params![title, body, now_millis(), id],
        )?;
        if n == 0 {
            return Err(DbError::Logic(format!("заметка id={id} не найдена")));
        }
        conn.query_row("SELECT * FROM notes WHERE id = ?1", [id], note_from_row)
            .map_err(DbError::from)
    }

    /// Удалить заметку.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn delete_note(&self, id: i64) -> Result<bool, DbError> {
        let conn = self.lock();
        let n = conn.execute("DELETE FROM notes WHERE id = ?1", [id])?;
        Ok(n > 0)
    }

    /// Экспортировать память в JSON.
    ///
    /// # Errors
    /// Ошибки SQLite или сериализации.
    pub fn export_json(&self) -> Result<String, DbError> {
        let snapshot = self.snapshot()?;
        serde_json::to_string_pretty(&snapshot)
            .map_err(|e| DbError::Logic(format!("не удалось сериализовать память: {e}")))
    }

    /// Собрать снимок памяти.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn snapshot(&self) -> Result<MemorySnapshot, DbError> {
        let settings = {
            let conn = self.lock();
            let mut stmt = conn.prepare("SELECT key, value FROM settings ORDER BY key")?;
            let rows = stmt.query_map([], |row| {
                Ok(SettingPair {
                    key: row.get(0)?,
                    value: row.get(1)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };
        let entries = self.entries(None, true)?;
        let notes = self.notes(true)?;
        let corrections = self.corrections(None)?;
        let rules = {
            let conn = self.lock();
            let mut stmt = conn.prepare("SELECT * FROM adaptive_rules ORDER BY name, version")?;
            let rows = stmt.query_map([], |row| {
                Ok(AdaptiveRule {
                    id: row.get("id")?,
                    name: row.get("name")?,
                    version: row.get("version")?,
                    scope: row.get("scope")?,
                    pattern: row.get("pattern")?,
                    replacement: row.get("replacement")?,
                    active: row.get::<_, i64>("active")? != 0,
                    created_at_ms: row.get("created_at_ms")?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };
        let task_history = self.task_history(usize::MAX)?;
        let mut stats = Vec::new();
        for scope in [crate::stats::SCOPE_TOOL, crate::stats::SCOPE_SCENARIO] {
            stats.extend(self.stats(scope)?);
        }
        let disabled_domains = self.disabled_domains()?;
        Ok(MemorySnapshot {
            format: SNAPSHOT_FORMAT.to_string(),
            schema_version: self.schema_version()?,
            settings,
            entries,
            notes,
            corrections,
            rules,
            task_history,
            stats,
            disabled_domains,
        })
    }

    /// Импортировать память из JSON.
    ///
    /// # Errors
    /// Некорректный JSON/формат или ошибка SQLite (транзакция откатывается).
    pub fn import_json(&self, json: &str, mode: ImportMode) -> Result<ImportReport, DbError> {
        let snapshot: MemorySnapshot = serde_json::from_str(json)
            .map_err(|e| DbError::Logic(format!("некорректный JSON памяти: {e}")))?;
        if snapshot.format != SNAPSHOT_FORMAT {
            return Err(DbError::Logic(format!(
                "неизвестный формат снимка памяти '{}'",
                snapshot.format
            )));
        }
        self.import_snapshot(&snapshot, mode)
    }

    /// Импортировать память с явным подтверждением разрушающего режима.
    ///
    /// `ImportMode::Replace` стирает текущее содержимое доменов. Чтобы защитить
    /// память от случайной перезаписи (например, из UI), этот метод требует
    /// `confirmed = true` для `Replace`. Для `Merge` подтверждение не требуется.
    ///
    /// # Errors
    /// `DbError::Logic`, если `Replace` без подтверждения; иначе как у
    /// [`MemoryDb::import_json`].
    pub fn import_json_confirmed(
        &self,
        json: &str,
        mode: ImportMode,
        confirmed: bool,
    ) -> Result<ImportReport, DbError> {
        if mode == ImportMode::Replace && !confirmed {
            return Err(DbError::Logic(
                "импорт в режиме Replace требует явного подтверждения (confirmed = true)".into(),
            ));
        }
        self.import_json(json, mode)
    }

    /// Удалить исторические записи старше `cutoff_ms`.
    ///
    /// Предпочтения, правила и заметки не затрагиваются: очищаются только
    /// история задач, результаты инструментов, агрегаты статистики и журнал
    /// изменений записей. Операция выполняется одной транзакцией.
    ///
    /// # Errors
    /// Ошибки SQLite (транзакция откатывается).
    pub fn prune_older_than(&self, cutoff_ms: i64) -> Result<RetentionReport, DbError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let task_history = tx.execute(
            "DELETE FROM task_history WHERE created_at_ms < ?1",
            [cutoff_ms],
        )?;
        let tool_results = tx.execute(
            "DELETE FROM tool_results WHERE created_at_ms < ?1",
            [cutoff_ms],
        )?;
        let statistics = tx.execute(
            "DELETE FROM statistics WHERE updated_at_ms < ?1",
            [cutoff_ms],
        )?;
        let entry_history = tx.execute(
            "DELETE FROM memory_entry_history WHERE changed_at_ms < ?1",
            [cutoff_ms],
        )?;
        tx.commit()?;
        Ok(RetentionReport {
            task_history,
            tool_results,
            statistics,
            entry_history,
        })
    }

    /// Импортировать снимок памяти.
    ///
    /// # Errors
    /// Ошибки SQLite (транзакция откатывается).
    pub fn import_snapshot(
        &self,
        snapshot: &MemorySnapshot,
        mode: ImportMode,
    ) -> Result<ImportReport, DbError> {
        let mut report = ImportReport::default();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        if mode == ImportMode::Replace {
            tx.execute_batch(
                "DELETE FROM settings;\n\
                 DELETE FROM memory_entries;\n\
                 DELETE FROM memory_entry_history;\n\
                 DELETE FROM notes;\n\
                 DELETE FROM corrections;\n\
                 DELETE FROM adaptive_rules;\n\
                 DELETE FROM rule_evaluations;\n\
                 DELETE FROM task_history;\n\
                 DELETE FROM statistics;\n\
                 DELETE FROM disabled_domains;",
            )?;
        }
        for s in &snapshot.settings {
            tx.execute(
                "INSERT INTO settings (key, value, updated_at_ms) VALUES (?1, ?2, ?3)\n\
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at_ms = excluded.updated_at_ms",
                rusqlite::params![s.key, s.value, now_millis()],
            )?;
            report.settings += 1;
        }
        for e in &snapshot.entries {
            tx.execute(
                "INSERT INTO memory_entries (domain, key, value, source, created_at_ms, updated_at_ms, disabled)\n\
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)\n\
                 ON CONFLICT(domain, key) DO UPDATE SET value = excluded.value, source = excluded.source,\n\
                     updated_at_ms = excluded.updated_at_ms, disabled = excluded.disabled",
                rusqlite::params![
                    e.category,
                    e.key,
                    e.value,
                    e.source,
                    e.created_at_ms,
                    e.updated_at_ms,
                    i64::from(e.disabled)
                ],
            )?;
            report.entries += 1;
        }
        for n in &snapshot.notes {
            tx.execute(
                "INSERT INTO notes (title, body, source, created_at_ms, updated_at_ms, disabled)\n\
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    n.title,
                    n.body,
                    n.source,
                    n.created_at_ms,
                    n.updated_at_ms,
                    i64::from(n.disabled)
                ],
            )?;
            report.notes += 1;
        }
        for c in &snapshot.corrections {
            tx.execute(
                "INSERT INTO corrections (task_id, original, corrected, scope, status, created_at_ms)\n\
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![c.task_id, c.original, c.corrected, c.scope, c.status, c.created_at_ms],
            )?;
            report.corrections += 1;
        }
        for r in &snapshot.rules {
            let changed = tx.execute(
                "INSERT OR IGNORE INTO adaptive_rules (name, version, scope, pattern, replacement, active, created_at_ms)\n\
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    r.name,
                    r.version,
                    r.scope,
                    r.pattern,
                    r.replacement,
                    i64::from(r.active),
                    r.created_at_ms
                ],
            )?;
            report.rules += changed as i64;
        }
        for t in &snapshot.task_history {
            tx.execute(
                "INSERT INTO task_history (task_id, initiator, summary, status, created_at_ms)\n\
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![t.task_id, t.initiator, t.summary, t.status, t.created_at_ms],
            )?;
            report.task_history += 1;
        }
        for s in &snapshot.stats {
            tx.execute(
                "INSERT INTO statistics (scope, name, successes, failures, total_duration_ms, samples, updated_at_ms)\n\
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)\n\
                 ON CONFLICT(scope, name) DO UPDATE SET\n\
                     successes = successes + excluded.successes,\n\
                     failures = failures + excluded.failures,\n\
                     total_duration_ms = total_duration_ms + excluded.total_duration_ms,\n\
                     samples = samples + excluded.samples,\n\
                     updated_at_ms = excluded.updated_at_ms",
                rusqlite::params![
                    s.scope,
                    s.name,
                    s.successes,
                    s.failures,
                    s.total_duration_ms,
                    s.samples,
                    now_millis()
                ],
            )?;
            report.stats += 1;
        }
        for d in &snapshot.disabled_domains {
            // Проверяем имя домена (защита от мусора в файле).
            Domain::parse(d)?;
            tx.execute(
                "INSERT INTO disabled_domains (domain, disabled_at_ms) VALUES (?1, ?2)\n\
                 ON CONFLICT(domain) DO UPDATE SET disabled_at_ms = excluded.disabled_at_ms",
                rusqlite::params![d, now_millis()],
            )?;
        }
        tx.commit()?;
        Ok(report)
    }

    /// Найти кандидатов на дубликаты в памяти.
    ///
    /// Это **отчёт**, а не автоматическое удаление: Guard-style правило —
    /// ничего не стирать без подтверждения. Дубликатами считаются:
    /// - записи с одинаковым доменом и нормализованным значением, но разными
    ///   ключами (повторный факт);
    /// - заметки с одинаковой нормализованной парой «заголовок + текст».
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn find_duplicates(&self) -> Result<DedupReport, DbError> {
        let entries = self.entries(None, true)?;
        let mut entry_groups: std::collections::BTreeMap<(String, String), Vec<i64>> =
            std::collections::BTreeMap::new();
        for e in &entries {
            // Записи с одним ключом не могут дублироваться (UNIQUE(domain,key));
            // ищем повторные факты под разными ключами.
            entry_groups
                .entry((e.category.clone(), normalize_text(&e.value)))
                .or_default()
                .push(e.id);
        }
        let entry_groups: Vec<DedupGroup> = entry_groups
            .into_iter()
            .filter(|(_, ids)| ids.len() > 1)
            .map(|((domain, value), duplicates)| DedupGroup {
                domain,
                value,
                duplicates,
            })
            .collect();

        let notes = self.notes(true)?;
        let mut note_groups: std::collections::BTreeMap<(String, String), Vec<i64>> =
            std::collections::BTreeMap::new();
        for n in &notes {
            note_groups
                .entry((normalize_text(&n.title), normalize_text(&n.body)))
                .or_default()
                .push(n.id);
        }
        let note_groups: Vec<DedupGroup> = note_groups
            .into_iter()
            .filter(|(_, ids)| ids.len() > 1)
            .map(|((title, body), duplicates)| DedupGroup {
                domain: title,
                value: body,
                duplicates,
            })
            .collect();

        let total_duplicates = entry_groups
            .iter()
            .map(|g| g.duplicates.len().saturating_sub(1))
            .chain(
                note_groups
                    .iter()
                    .map(|g| g.duplicates.len().saturating_sub(1)),
            )
            .sum();
        Ok(DedupReport {
            entry_groups,
            note_groups,
            total_duplicates,
        })
    }
}

/// Нормализация текста для сравнения: строчные, схлопывание пробелов.
fn normalize_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Группа кандидатов-дубликатов.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DedupGroup {
    /// Домен/заголовок группы.
    pub domain: String,
    /// Значение/текст группы.
    pub value: String,
    /// Идентификаторы записей/заметок.
    pub duplicates: Vec<i64>,
}

/// Отчёт о дубликатах (без автоматического удаления).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DedupReport {
    /// Группы дублирующихся записей памяти.
    pub entry_groups: Vec<DedupGroup>,
    /// Группы дублирующихся заметок.
    pub note_groups: Vec<DedupGroup>,
    /// Общее число лишних копий (группа из n → n−1 дубль).
    pub total_duplicates: usize,
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use std::time::{Duration, Instant};

    use super::*;
    use crate::long_term::{CATEGORY_PREFERENCES, CATEGORY_RULES};

    #[test]
    fn disabled_category_blocks_writes_but_not_reads() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.remember(CATEGORY_PREFERENCES, "a", "1", "test").unwrap();
        db.disable_domain(Domain::Preferences).unwrap();
        assert!(db.is_domain_disabled(Domain::Preferences).unwrap());
        assert!(db.remember(CATEGORY_PREFERENCES, "b", "2", "test").is_err());
        // Чтение по-прежнему работает.
        assert!(db.remember(CATEGORY_PREFERENCES, "a", "1", "test").is_err());
        assert_eq!(
            db.entries(Some(CATEGORY_PREFERENCES), true).unwrap().len(),
            1
        );
        assert!(db.enable_domain(Domain::Preferences).unwrap());
        db.remember(CATEGORY_PREFERENCES, "b", "2", "test").unwrap();
        assert_eq!(db.disabled_domains().unwrap().len(), 0);
    }

    #[test]
    fn overview_counts_all_domains() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.remember(CATEGORY_PREFERENCES, "k", "v", "t").unwrap();
        db.add_note("n", "b", "t").unwrap();
        let ov = db.overview().unwrap();
        assert_eq!(ov.len(), Domain::all().len());
        let prefs = ov.iter().find(|d| d.domain == "preferences").unwrap();
        assert_eq!(prefs.count, 1);
        let notes = ov.iter().find(|d| d.domain == "notes").unwrap();
        assert_eq!(notes.count, 1);
    }

    #[test]
    fn dedup_finds_repeated_facts_and_notes_without_deleting() {
        let db = MemoryDb::open_in_memory().unwrap();
        // Повторные факты под разными ключами (одинаковое значение).
        db.remember(CATEGORY_PREFERENCES, "city_a", "Москва", "test")
            .unwrap();
        db.remember(CATEGORY_PREFERENCES, "city_b", "  москва ", "test")
            .unwrap();
        db.remember(CATEGORY_PREFERENCES, "unique", "значение", "test")
            .unwrap();
        // Дубликат заметки.
        db.add_note("Заголовок", "текст заметки", "test").unwrap();
        db.add_note("  заголовок ", "Текст заметки", "test")
            .unwrap();
        db.add_note("другая", "заметка", "test").unwrap();

        let report = db.find_duplicates().unwrap();
        // Одна группа записей (город) + одна группа заметок.
        assert!(!report.entry_groups.is_empty());
        assert!(!report.note_groups.is_empty());
        assert!(report.total_duplicates >= 2);
        // Ничего не удалено.
        assert_eq!(db.entries(None, true).unwrap().len(), 3);
        assert_eq!(db.notes(true).unwrap().len(), 3);
    }

    #[test]
    fn dedup_reports_empty_for_unique_data() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.remember(CATEGORY_PREFERENCES, "a", "1", "test").unwrap();
        db.remember(CATEGORY_PREFERENCES, "b", "2", "test").unwrap();
        db.add_note("один", "раз", "test").unwrap();
        let report = db.find_duplicates().unwrap();
        assert!(report.entry_groups.is_empty());
        assert!(report.note_groups.is_empty());
        assert_eq!(report.total_duplicates, 0);
    }

    #[test]
    fn overview_does_not_double_count_memory_entries() {
        let started = Instant::now();
        let db = MemoryDb::open_in_memory().unwrap();
        db.remember(CATEGORY_PREFERENCES, "theme", "dark", "test")
            .unwrap();
        db.remember(CATEGORY_RULES, "be_polite", "true", "test")
            .unwrap();
        let overview = db.overview().unwrap();
        let preferences = overview
            .iter()
            .find(|item| item.domain == "preferences")
            .unwrap();
        let rules = overview.iter().find(|item| item.domain == "rules").unwrap();
        assert_eq!(preferences.count, 1);
        assert_eq!(rules.count, 1);
        assert_eq!(overview.iter().map(|item| item.count).sum::<i64>(), 2);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn prune_removes_only_old_transient_rows() {
        let started = Instant::now();
        let db = MemoryDb::open_in_memory().unwrap();
        let old = now_millis() - 10 * 24 * 60 * 60 * 1000;
        let new = now_millis();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO task_history (task_id, initiator, summary, status, created_at_ms)\n\
                 VALUES ('old', 'user', 'старое', 'ok', ?1)",
                [old],
            )?;
            conn.execute(
                "INSERT INTO task_history (task_id, initiator, summary, status, created_at_ms)\n\
                 VALUES ('new', 'user', 'новое', 'ok', ?1)",
                [new],
            )?;
            conn.execute(
                "INSERT INTO tool_results (tool, status, duration_ms, created_at_ms)\n\
                 VALUES ('old', 'ok', 1, ?1)",
                [old],
            )?;
            conn.execute(
                "INSERT INTO tool_results (tool, status, duration_ms, created_at_ms)\n\
                 VALUES ('new', 'ok', 1, ?1)",
                [new],
            )?;
            conn.execute(
                "INSERT INTO statistics (scope, name, successes, failures, total_duration_ms, samples, updated_at_ms)\n\
                 VALUES ('tool', 'old', 1, 0, 1, 1, ?1)",
                [old],
            )?;
            conn.execute(
                "INSERT INTO statistics (scope, name, successes, failures, total_duration_ms, samples, updated_at_ms)\n\
                 VALUES ('tool', 'new', 1, 0, 1, 1, ?1)",
                [new],
            )?;
            conn.execute(
                "INSERT INTO memory_entry_history (entry_id, domain, key, old_value, new_value, source, changed_at_ms)\n\
                 VALUES (1, 'preferences', 'old', NULL, 'v', 'test', ?1)",
                [old],
            )?;
            conn.execute(
                "INSERT INTO memory_entry_history (entry_id, domain, key, old_value, new_value, source, changed_at_ms)\n\
                 VALUES (1, 'preferences', 'new', NULL, 'v', 'test', ?1)",
                [new],
            )?;
            Ok(())
        })
        .unwrap();

        let cutoff = now_millis() - 5 * 24 * 60 * 60 * 1000;
        let report = db.prune_older_than(cutoff).unwrap();
        assert_eq!(report.task_history, 1);
        assert_eq!(report.tool_results, 1);
        assert_eq!(report.statistics, 1);
        assert_eq!(report.entry_history, 1);

        let counts = db
            .with_conn(|conn| {
                let tasks: i64 =
                    conn.query_row("SELECT COUNT(*) FROM task_history", [], |row| row.get(0))?;
                let tools: i64 =
                    conn.query_row("SELECT COUNT(*) FROM tool_results", [], |row| row.get(0))?;
                let stats: i64 =
                    conn.query_row("SELECT COUNT(*) FROM statistics", [], |row| row.get(0))?;
                let history: i64 =
                    conn.query_row("SELECT COUNT(*) FROM memory_entry_history", [], |row| {
                        row.get(0)
                    })?;
                Ok((tasks, tools, stats, history))
            })
            .unwrap();
        assert_eq!(counts, (1, 1, 1, 1));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn notes_crud() {
        let db = MemoryDb::open_in_memory().unwrap();
        let n = db.add_note("Купить", "молоко", "user").unwrap();
        assert!(!n.disabled);
        db.update_note(n.id, "Купить", "молоко и хлеб").unwrap();
        assert_eq!(db.notes(false).unwrap()[0].body, "молоко и хлеб");
        assert!(db.delete_note(n.id).unwrap());
        assert!(db.notes(false).unwrap().is_empty());
    }

    #[test]
    fn export_import_roundtrip_merge_and_replace() {
        let source = MemoryDb::open_in_memory().unwrap();
        source
            .remember(CATEGORY_PREFERENCES, "язык", "русский", "user")
            .unwrap();
        source.add_note("n1", "тело", "user").unwrap();
        source
            .record_tool_result(None, "tool-a", "ok", 5, true)
            .unwrap();
        source.record_correction(None, "x", "y", "scope").unwrap();
        let (rule, _) = source.propose_rule("r", "s", "a", "b").unwrap();
        source.activate_rule("r", rule.version).unwrap();
        source.set_setting("k", "v").unwrap();
        source.disable_domain(Domain::Notes).unwrap();
        let json = source.export_json().unwrap();

        // Merge в пустую базу.
        let target = MemoryDb::open_in_memory().unwrap();
        let report = target.import_json(&json, ImportMode::Merge).unwrap();
        assert_eq!(report.settings, 1);
        assert_eq!(report.entries, 1);
        assert_eq!(report.notes, 1);
        assert_eq!(report.corrections, 1);
        assert_eq!(report.rules, 1);
        assert_eq!(report.stats, 1);
        assert!(target.is_domain_disabled(Domain::Notes).unwrap());
        assert_eq!(
            target
                .recall(CATEGORY_PREFERENCES, "язык")
                .unwrap()
                .unwrap()
                .value,
            "русский"
        );
        let stats = target.stats(crate::stats::SCOPE_TOOL).unwrap();
        assert_eq!(stats[0].successes, 1);

        // Повторный merge не дублирует статистику, а суммирует.
        target.import_json(&json, ImportMode::Merge).unwrap();
        let stats = target.stats(crate::stats::SCOPE_TOOL).unwrap();
        assert_eq!(stats[0].successes, 2);

        // Replace очищает домены перед вставкой.
        target
            .remember(CATEGORY_PREFERENCES, "лишнее", "1", "t")
            .unwrap();
        target.import_json(&json, ImportMode::Replace).unwrap();
        assert!(target
            .recall(CATEGORY_PREFERENCES, "лишнее")
            .unwrap()
            .is_none());
        assert_eq!(
            target.stats(crate::stats::SCOPE_TOOL).unwrap()[0].successes,
            1
        );
    }

    #[test]
    fn replace_import_requires_confirmation() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.remember(CATEGORY_PREFERENCES, "keep", "value", "test")
            .unwrap();
        let json = db.export_json().unwrap();

        // Replace без подтверждения — отказ, данные целы.
        let err = db
            .import_json_confirmed(&json, ImportMode::Replace, false)
            .unwrap_err();
        assert!(err.to_string().contains("подтверждения"));
        assert_eq!(db.entries(None, true).unwrap().len(), 1);

        // Merge не требует подтверждения.
        assert!(db
            .import_json_confirmed(&json, ImportMode::Merge, false)
            .is_ok());

        // Replace с подтверждением — работает.
        assert!(db
            .import_json_confirmed(&json, ImportMode::Replace, true)
            .is_ok());
    }

    #[test]
    fn import_rejects_bad_format() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db.import_json("не json", ImportMode::Merge).is_err());
        let bad = r#"{"format":"other","schema_version":1,"settings":[],"entries":[],"notes":[],"corrections":[],"rules":[],"task_history":[],"stats":[],"disabled_domains":[]}"#;
        assert!(db.import_json(bad, ImportMode::Merge).is_err());
    }
}
