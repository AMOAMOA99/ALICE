//! Долговременная память (Шаг 8.3 спеки).
//!
//! Записи хранятся с источником, временем создания и историей изменений;
//! поддерживаются категории: предпочтения, проекты, сокращения, правила,
//! приложения, заметки. Любую запись можно прочитать, изменить и удалить.

use rusqlite::{OptionalExtension, Row};

use crate::db::{now_millis, DbError, Domain, MemoryDb};

/// Категории долговременной памяти (домен `memory_entries`).
pub const CATEGORY_PREFERENCES: &str = "preferences";
/// Проекты пользователя.
pub const CATEGORY_PROJECTS: &str = "projects";
/// Пользовательские сокращения.
pub const CATEGORY_ABBREVIATIONS: &str = "abbreviations";
/// Пользовательские правила поведения.
pub const CATEGORY_RULES: &str = "rules";
/// Приложения и их псевдонимы.
pub const CATEGORY_APPS: &str = "apps";
/// Особенности взаимодействия (стиль, формальность и т.п.).
pub const CATEGORY_INTERACTION: &str = "interaction";
/// Проверенные сценарии компьютерного взаимодействия (Шаг 12.6.1.11).
pub const CATEGORY_EXPERIENCE: &str = "experience";

/// Все категории долговременной памяти.
pub const CATEGORIES: [&str; 7] = [
    CATEGORY_PREFERENCES,
    CATEGORY_PROJECTS,
    CATEGORY_ABBREVIATIONS,
    CATEGORY_RULES,
    CATEGORY_APPS,
    CATEGORY_INTERACTION,
    CATEGORY_EXPERIENCE,
];

/// Проверить, что категория известна.
fn validate_category(category: &str) -> Result<(), DbError> {
    if CATEGORIES.contains(&category) {
        Ok(())
    } else {
        Err(DbError::Logic(format!(
            "неизвестная категория памяти '{category}'"
        )))
    }
}

/// Запись долговременной памяти.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MemoryEntry {
    /// Идентификатор записи.
    pub id: i64,
    /// Категория (см. `CATEGORY_*`).
    pub category: String,
    /// Ключ записи (уникален внутри категории).
    pub key: String,
    /// Значение.
    pub value: String,
    /// Источник: кто/что создал запись.
    pub source: String,
    /// Время создания (мс Unix).
    pub created_at_ms: i64,
    /// Время последнего изменения (мс Unix).
    pub updated_at_ms: i64,
    /// Запись отключена (не участвует в работе, но хранится).
    pub disabled: bool,
}

/// Изменение записи памяти (история).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EntryChange {
    /// Идентификатор записи.
    pub entry_id: i64,
    /// Категория.
    pub category: String,
    /// Ключ.
    pub key: String,
    /// Прежнее значение (None при создании).
    pub old_value: Option<String>,
    /// Новое значение.
    pub new_value: String,
    /// Источник изменения.
    pub source: String,
    /// Время изменения (мс Unix).
    pub changed_at_ms: i64,
}

fn entry_from_row(row: &Row<'_>) -> rusqlite::Result<MemoryEntry> {
    Ok(MemoryEntry {
        id: row.get("id")?,
        category: row.get("domain")?,
        key: row.get("key")?,
        value: row.get("value")?,
        source: row.get("source")?,
        created_at_ms: row.get("created_at_ms")?,
        updated_at_ms: row.get("updated_at_ms")?,
        disabled: row.get::<_, i64>("disabled")? != 0,
    })
}

impl MemoryDb {
    /// Записать предпочтение/факт в долговременную память.
    ///
    /// Если ключ уже существует — значение обновляется, время создания
    /// сохраняется, а изменение попадает в историю.
    ///
    /// # Errors
    /// Неизвестная категория, отключённая категория или ошибка SQLite.
    pub fn remember(
        &self,
        category: &str,
        key: &str,
        value: &str,
        source: &str,
    ) -> Result<i64, DbError> {
        validate_category(category)?;
        // rules живут в той же таблице, но у них отдельный домен. Раньше
        // отключение rules не мешало писать правила: проверялись только
        // preferences. Теперь проверяется домен самой категории.
        let domain = if category == CATEGORY_RULES {
            Domain::Rules
        } else {
            Domain::Preferences
        };
        self.ensure_domain_enabled(domain)?;
        let now = now_millis();
        let conn = self.lock();
        let existing: Option<(i64, String)> = conn
            .query_row(
                "SELECT id, value FROM memory_entries WHERE domain = ?1 AND key = ?2",
                rusqlite::params![category, key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let (id, old_value) = match existing {
            Some((id, old)) => {
                conn.execute(
                    "UPDATE memory_entries SET value = ?1, source = ?2, updated_at_ms = ?3, disabled = 0 WHERE id = ?4",
                    rusqlite::params![value, source, now, id],
                )?;
                (id, Some(old))
            }
            None => {
                conn.execute(
                    "INSERT INTO memory_entries (domain, key, value, source, created_at_ms, updated_at_ms, disabled)\n\
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5, 0)",
                    rusqlite::params![category, key, value, source, now],
                )?;
                (conn.last_insert_rowid(), None)
            }
        };
        conn.execute(
            "INSERT INTO memory_entry_history (entry_id, domain, key, old_value, new_value, source, changed_at_ms)\n\
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![id, category, key, old_value, value, source, now],
        )?;
        Ok(id)
    }

    /// Прочитать запись по категории и ключу.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn recall(&self, category: &str, key: &str) -> Result<Option<MemoryEntry>, DbError> {
        let conn = self.lock();
        conn.query_row(
            "SELECT * FROM memory_entries WHERE domain = ?1 AND key = ?2",
            rusqlite::params![category, key],
            entry_from_row,
        )
        .optional()
        .map_err(DbError::from)
    }

    /// Список записей категории (или всех категорий при `None`).
    /// Отключённые записи по умолчанию не возвращаются.
    ///
    /// # Errors
    /// Неизвестная категория или ошибка SQLite.
    pub fn entries(
        &self,
        category: Option<&str>,
        include_disabled: bool,
    ) -> Result<Vec<MemoryEntry>, DbError> {
        if let Some(c) = category {
            validate_category(c)?;
        }
        let mut sql = String::from("SELECT * FROM memory_entries WHERE 1 = 1");
        if category.is_some() {
            sql.push_str(" AND domain = ?1");
        }
        if !include_disabled {
            sql.push_str(" AND disabled = 0");
        }
        sql.push_str(" ORDER BY domain, key");
        let conn = self.lock();
        let mut stmt = conn.prepare(&sql)?;
        let rows = match category {
            Some(c) => stmt.query_map([c], entry_from_row)?,
            None => stmt.query_map([], entry_from_row)?,
        };
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Изменить значение записи по идентификатору (с записью в историю).
    ///
    /// # Errors
    /// Запись не найдена или ошибка SQLite.
    pub fn update_entry(&self, id: i64, value: &str, source: &str) -> Result<MemoryEntry, DbError> {
        let now = now_millis();
        let conn = self.lock();
        let current: Option<MemoryEntry> = conn
            .query_row(
                "SELECT * FROM memory_entries WHERE id = ?1",
                [id],
                entry_from_row,
            )
            .optional()?;
        let current =
            current.ok_or_else(|| DbError::Logic(format!("запись памяти id={id} не найдена")))?;
        conn.execute(
            "UPDATE memory_entries SET value = ?1, source = ?2, updated_at_ms = ?3 WHERE id = ?4",
            rusqlite::params![value, source, now, id],
        )?;
        conn.execute(
            "INSERT INTO memory_entry_history (entry_id, domain, key, old_value, new_value, source, changed_at_ms)\n\
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![id, current.category, current.key, current.value, value, source, now],
        )?;
        drop(conn);
        self.recall(&current.category, &current.key)
            .map(|e| e.ok_or_else(|| DbError::Logic("запись исчезла после обновления".into())))?
    }

    /// Удалить запись по идентификатору.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn forget_entry(&self, id: i64) -> Result<bool, DbError> {
        let conn = self.lock();
        let n = conn.execute("DELETE FROM memory_entries WHERE id = ?1", [id])?;
        Ok(n > 0)
    }

    /// Отключить/включить запись без удаления.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn set_entry_disabled(&self, id: i64, disabled: bool) -> Result<bool, DbError> {
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE memory_entries SET disabled = ?1, updated_at_ms = ?2 WHERE id = ?3",
            rusqlite::params![i64::from(disabled), now_millis(), id],
        )?;
        Ok(n > 0)
    }

    /// История изменений записи (по категории и ключу), новые — первыми.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn entry_history(&self, category: &str, key: &str) -> Result<Vec<EntryChange>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT entry_id, domain, key, old_value, new_value, source, changed_at_ms\n\
             FROM memory_entry_history WHERE domain = ?1 AND key = ?2 ORDER BY changed_at_ms DESC, id DESC",
        )?;
        let rows = stmt.query_map(rusqlite::params![category, key], |row| {
            Ok(EntryChange {
                entry_id: row.get(0)?,
                category: row.get(1)?,
                key: row.get(2)?,
                old_value: row.get(3)?,
                new_value: row.get(4)?,
                source: row.get(5)?,
                changed_at_ms: row.get(6)?,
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
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn remember_recall_update_history_and_forget() {
        let db = MemoryDb::open_in_memory().unwrap();
        let id = db
            .remember(CATEGORY_PREFERENCES, "язык", "русский", "user:cli")
            .unwrap();
        let e = db.recall(CATEGORY_PREFERENCES, "язык").unwrap().unwrap();
        assert_eq!(e.id, id);
        assert_eq!(e.value, "русский");
        assert_eq!(e.source, "user:cli");
        assert!(!e.disabled);

        // Повторная запись обновляет значение и сохраняет время создания.
        let id2 = db
            .remember(CATEGORY_PREFERENCES, "язык", "английский", "user:voice")
            .unwrap();
        assert_eq!(id, id2);
        let e2 = db.recall(CATEGORY_PREFERENCES, "язык").unwrap().unwrap();
        assert_eq!(e2.value, "английский");
        assert_eq!(e2.created_at_ms, e.created_at_ms);
        assert!(e2.updated_at_ms >= e2.created_at_ms);

        let history = db.entry_history(CATEGORY_PREFERENCES, "язык").unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].old_value.as_deref(), Some("русский"));
        assert_eq!(history[1].old_value, None);

        // Изменение по id и удаление.
        db.update_entry(id, "немецкий", "user:cli").unwrap();
        assert_eq!(
            db.recall(CATEGORY_PREFERENCES, "язык")
                .unwrap()
                .unwrap()
                .value,
            "немецкий"
        );
        assert!(db.forget_entry(id).unwrap());
        assert!(db.recall(CATEGORY_PREFERENCES, "язык").unwrap().is_none());
        assert!(!db.forget_entry(id).unwrap());
    }

    #[test]
    fn unknown_category_is_rejected() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db.remember("bogus", "k", "v", "test").is_err());
        assert!(db.entries(Some("bogus"), false).is_err());
    }

    #[test]
    fn rules_domain_gates_rules_category_only() {
        let started = Instant::now();
        let db = MemoryDb::open_in_memory().unwrap();
        db.disable_domain(Domain::Rules).unwrap();
        assert!(db
            .remember(CATEGORY_RULES, "be_polite", "true", "test")
            .is_err());
        assert!(db
            .remember(CATEGORY_PREFERENCES, "theme", "dark", "test")
            .is_ok());
        db.enable_domain(Domain::Rules).unwrap();
        assert!(db
            .remember(CATEGORY_RULES, "be_polite", "true", "test")
            .is_ok());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn disabled_entries_are_hidden_but_listable() {
        let db = MemoryDb::open_in_memory().unwrap();
        let id = db
            .remember(CATEGORY_APPS, "браузер", "firefox", "user")
            .unwrap();
        assert!(db.set_entry_disabled(id, true).unwrap());
        assert_eq!(db.entries(Some(CATEGORY_APPS), false).unwrap().len(), 0);
        assert_eq!(db.entries(Some(CATEGORY_APPS), true).unwrap().len(), 1);
    }
}
