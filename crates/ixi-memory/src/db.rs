//! База данных памяти (Шаг 8.1 спеки).
//!
//! SQLite (ADR-0003): режим WAL, версионируемые миграции схемы,
//! `PRAGMA integrity_check` при открытии, автоматические бэкапы перед
//! миграциями и по требованию, ограниченное число копий и восстановление
//! с проверкой целостности.
//!
//! Домены памяти разделены таблицами: настройки, предпочтения, заметки,
//! пользовательские правила, история задач, результаты инструментов,
//! статистика, версии адаптивных правил.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};

/// Текущая версия схемы (последняя применённая миграция).
pub const SCHEMA_VERSION: i64 = 11;

/// Сколько резервных копий хранится (старые вытесняются).
pub const MAX_BACKUPS: usize = 5;

/// Замер показателя эволюции: `(измерение, значение, метод, испытаний,
/// неопределённость, время замера)`.
///
/// Кортеж назван, потому что в возвращаемом типе шесть полей подряд — по
/// сигнатуре невозможно понять, что где, и порядок легко перепутать.
pub type ProfileSample = (String, f64, String, u64, f64, u64);

/// Строка квеста из базы: `(цель, требуемые навыки, этапы, критерий успеха,
/// статус, время создания)`.
///
/// Массивы хранятся как JSON-строки, поэтому все поля — `String`.
pub type QuestRow = (String, String, String, String, String, u64);

/// Сколько ждать освобождения блокировки записи, прежде чем вернуть ошибку.
///
/// Без этого SQLite по умолчанию отвечает `SQLITE_BUSY` сразу, и параллельная
/// запись из второго процесса (desktop + CLI) выглядит как отказ базы.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Сериализует перенос открытой базы в зашифрованную.
///
/// Команды ядра открывают базу параллельно. Без замка два первых запроса
/// одновременно увидят открытый файл и станут переносить его в два временных
/// файла; второй `rename` проиграет и вернёт ошибку на ровном месте.
static MIGRATION_LOCK: Mutex<()> = Mutex::new(());

/// Ошибка работы с базой памяти.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// Ошибка SQLite.
    #[error("ошибка SQLite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// Ошибка ввода-вывода (каталоги бэкапов).
    #[error("ошибка ввода-вывода: {0}")]
    Io(#[from] std::io::Error),
    /// Проверка целостности не пройдена.
    #[error("проверка целостности базы не пройдена: {0}")]
    Integrity(String),
    /// Ошибка логики памяти (валидация, состояние).
    #[error("{0}")]
    Logic(String),
    /// Ошибка ключа шифрования базы (Фаза 7).
    #[error("ключ базы: {0}")]
    Key(String),
}

/// Домены памяти (Шаг 8.1): категории хранения и их отключаемость (8.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Domain {
    /// Настройки.
    Settings,
    /// Предпочтения.
    Preferences,
    /// Заметки.
    Notes,
    /// Пользовательские правила.
    Rules,
    /// История задач.
    TaskHistory,
    /// Результаты инструментов.
    ToolResults,
    /// Статистика.
    Statistics,
    /// Журнал (единая цепочка запроса, см. [`crate::journal`]).
    Journal,
}

impl Domain {
    /// Имя домена (совпадает с таблицей/скоупом в БД).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Preferences => "preferences",
            Self::Notes => "notes",
            Self::Rules => "rules",
            Self::TaskHistory => "task_history",
            Self::ToolResults => "tool_results",
            Self::Statistics => "statistics",
            Self::Journal => "journal",
        }
    }

    /// Разбор имени домена.
    pub fn parse(s: &str) -> Result<Self, DbError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "settings" => Ok(Self::Settings),
            "preferences" => Ok(Self::Preferences),
            "notes" => Ok(Self::Notes),
            "rules" => Ok(Self::Rules),
            "task_history" => Ok(Self::TaskHistory),
            "tool_results" => Ok(Self::ToolResults),
            "statistics" => Ok(Self::Statistics),
            "journal" => Ok(Self::Journal),
            other => Err(DbError::Logic(format!(
                "неизвестный домен памяти '{other}'"
            ))),
        }
    }

    /// Все домены (для обзора и управления).
    pub fn all() -> [Domain; 8] {
        [
            Self::Settings,
            Self::Preferences,
            Self::Notes,
            Self::Rules,
            Self::TaskHistory,
            Self::ToolResults,
            Self::Statistics,
            Self::Journal,
        ]
    }
}

/// Миграция схемы.
struct Migration {
    version: i64,
    sql: &'static str,
}

/// Последовательные миграции схемы (применяются по возрастанию версии).
fn migrations() -> Vec<Migration> {
    vec![
        Migration {
            version: 1,
            sql: r#"
-- Настройки (простые ключ-значение).
CREATE TABLE IF NOT EXISTS settings (
    key           TEXT PRIMARY KEY,
    value         TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

-- Предпочтения (Шаг 8.3): источник, время создания, изменяемость.
CREATE TABLE IF NOT EXISTS memory_entries (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    domain        TEXT NOT NULL,
    key           TEXT NOT NULL,
    value         TEXT NOT NULL,
    source        TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    disabled      INTEGER NOT NULL DEFAULT 0,
    UNIQUE(domain, key)
);

-- Заметки.
CREATE TABLE IF NOT EXISTS notes (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    title         TEXT NOT NULL,
    body          TEXT NOT NULL,
    source        TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    disabled      INTEGER NOT NULL DEFAULT 0
);

-- История изменений записей памяти (кто, когда, что изменил).
CREATE TABLE IF NOT EXISTS memory_entry_history (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    entry_id      INTEGER NOT NULL,
    domain        TEXT NOT NULL,
    key           TEXT NOT NULL,
    old_value     TEXT,
    new_value     TEXT NOT NULL,
    source        TEXT NOT NULL,
    changed_at_ms INTEGER NOT NULL
);

-- История задач.
CREATE TABLE IF NOT EXISTS task_history (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id       TEXT NOT NULL,
    initiator     TEXT NOT NULL,
    summary       TEXT NOT NULL,
    status        TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

-- Результаты инструментов.
CREATE TABLE IF NOT EXISTS tool_results (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id       TEXT,
    tool          TEXT NOT NULL,
    status        TEXT NOT NULL,
    duration_ms   INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL
);

-- Статистика инструментов и сценариев (Шаг 8.5).
CREATE TABLE IF NOT EXISTS statistics (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    scope             TEXT NOT NULL,
    name              TEXT NOT NULL,
    successes         INTEGER NOT NULL DEFAULT 0,
    failures          INTEGER NOT NULL DEFAULT 0,
    total_duration_ms INTEGER NOT NULL DEFAULT 0,
    samples           INTEGER NOT NULL DEFAULT 0,
    updated_at_ms     INTEGER NOT NULL,
    UNIQUE(scope, name)
);

-- Исправления пользователя (Шаг 8.4).
CREATE TABLE IF NOT EXISTS corrections (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id       TEXT,
    original      TEXT NOT NULL,
    corrected     TEXT NOT NULL,
    scope         TEXT NOT NULL,
    status        TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

-- Адаптивные правила и их версии (Шаг 8.4/8.6).
CREATE TABLE IF NOT EXISTS adaptive_rules (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT NOT NULL,
    version       INTEGER NOT NULL,
    scope         TEXT NOT NULL,
    pattern       TEXT NOT NULL,
    replacement   TEXT NOT NULL,
    active        INTEGER NOT NULL DEFAULT 0,
    created_at_ms INTEGER NOT NULL,
    UNIQUE(name, version)
);

-- Оценки версий правил (Шаг 8.6).
CREATE TABLE IF NOT EXISTS rule_evaluations (
    id                       INTEGER PRIMARY KEY AUTOINCREMENT,
    rule_name                TEXT NOT NULL,
    version                  INTEGER NOT NULL,
    total                    INTEGER NOT NULL,
    correct                  INTEGER NOT NULL,
    accuracy                 REAL NOT NULL,
    false_positives          INTEGER NOT NULL,
    needless_clarifications  INTEGER NOT NULL,
    created_at_ms            INTEGER NOT NULL
);

-- Отключённые категории памяти (Шаг 8.7).
CREATE TABLE IF NOT EXISTS disabled_domains (
    domain        TEXT PRIMARY KEY,
    disabled_at_ms INTEGER NOT NULL
);
"#,
        },
        Migration {
            version: 2,
            sql: r#"
-- Навыки Learning Core (Этап 9): только после тестов.
CREATE TABLE IF NOT EXISTS learning_skills (
    id            TEXT PRIMARY KEY,
    purpose       TEXT NOT NULL,
    steps         TEXT NOT NULL,
    permissions   TEXT NOT NULL,
    verification  TEXT NOT NULL,
    version       INTEGER NOT NULL,
    status        TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

-- Эксперименты Learning Core: гипотеза, база, кандидат, решение.
CREATE TABLE IF NOT EXISTS learning_experiments (
    id                TEXT PRIMARY KEY,
    hypothesis        TEXT NOT NULL,
    metric            TEXT NOT NULL,
    baseline          REAL NOT NULL,
    candidate         REAL NOT NULL,
    higher_is_better  INTEGER NOT NULL,
    min_gain          REAL NOT NULL,
    decision          TEXT NOT NULL,
    created_at_ms     INTEGER NOT NULL
);
"#,
        },
        Migration {
            version: 3,
            sql: r#"
-- Полнотекстовый поиск по памяти (FTS5). Внешнее содержимое — memory_entries,
-- синхронизация триггерами.
CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(
    key, value, domain, source,
    content='memory_entries',
    content_rowid='id'
);

CREATE TRIGGER IF NOT EXISTS memory_entries_ai AFTER INSERT ON memory_entries BEGIN
    INSERT INTO memory_fts(rowid, key, value, domain, source)
    VALUES (new.id, new.key, new.value, new.domain, new.source);
END;

CREATE TRIGGER IF NOT EXISTS memory_entries_ad AFTER DELETE ON memory_entries BEGIN
    INSERT INTO memory_fts(memory_fts, rowid, key, value, domain, source)
    VALUES ('delete', old.id, old.key, old.value, old.domain, old.source);
END;

CREATE TRIGGER IF NOT EXISTS memory_entries_au AFTER UPDATE ON memory_entries BEGIN
    INSERT INTO memory_fts(memory_fts, rowid, key, value, domain, source)
    VALUES ('delete', old.id, old.key, old.value, old.domain, old.source);
    INSERT INTO memory_fts(rowid, key, value, domain, source)
    VALUES (new.id, new.key, new.value, new.domain, new.source);
END;

INSERT INTO memory_fts(memory_fts) VALUES('rebuild');
"#,
        },
        Migration {
            version: 4,
            sql: r#"
-- История версий навыков: откат к предыдущему состоянию.
CREATE TABLE IF NOT EXISTS learning_skill_history (
    history_id    INTEGER PRIMARY KEY AUTOINCREMENT,
    skill_id      TEXT NOT NULL,
    purpose       TEXT NOT NULL,
    steps         TEXT NOT NULL,
    permissions   TEXT NOT NULL,
    verification  TEXT NOT NULL,
    version       INTEGER NOT NULL,
    status        TEXT NOT NULL,
    saved_at_ms   INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS learning_skill_history_skill
    ON learning_skill_history(skill_id, history_id);
"#,
        },
        Migration {
            version: 5,
            sql: r#"
-- Реестр источников автономного обучения (Этап 19): происхождение данных.
CREATE TABLE IF NOT EXISTS learning_sources (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    uri TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    license TEXT NOT NULL DEFAULT '',
    trust TEXT NOT NULL DEFAULT 'hypothesis',
    checksum TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'registered',
    added_at_ms INTEGER NOT NULL,
    last_indexed_at_ms INTEGER
);
"#,
        },
        Migration {
            version: 6,
            sql: r#"
-- Индекс источников (Этап 19): фрагменты текста с происхождением.
-- Контент хранится локально и только после явной индексации оператором.
CREATE TABLE IF NOT EXISTS learning_chunks (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id     INTEGER NOT NULL,
    ordinal       INTEGER NOT NULL,
    text          TEXT NOT NULL,
    checksum      TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    UNIQUE(source_id, ordinal)
);

CREATE INDEX IF NOT EXISTS learning_chunks_source
    ON learning_chunks(source_id, ordinal);
"#,
        },
        Migration {
            version: 7,
            sql: r#"
-- Evolution Engine: проверки показателей профиля (addendum §3).
CREATE TABLE IF NOT EXISTS evolution_profile_samples (
    dimension   TEXT NOT NULL,
    value       REAL NOT NULL,
    method      TEXT NOT NULL,
    trials      INTEGER NOT NULL,
    uncertainty REAL NOT NULL,
    at_ms      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS evolution_profile_dim
    ON evolution_profile_samples(dimension, at_ms);

-- Evolution Engine: граф навыков (addendum §4). Зависимости — JSON-массив.
CREATE TABLE IF NOT EXISTS evolution_skill_nodes (
    skill_id             TEXT PRIMARY KEY,
    dependencies          TEXT NOT NULL DEFAULT '[]',
    successful_trials    INTEGER NOT NULL DEFAULT 0,
    total_trials         INTEGER NOT NULL DEFAULT 0,
    updated_at_ms        INTEGER NOT NULL
);

-- Evolution Engine: квесты (addendum §5).
CREATE TABLE IF NOT EXISTS evolution_quests (
    quest_id         TEXT PRIMARY KEY,
    goal             TEXT NOT NULL,
    required_skills  TEXT NOT NULL DEFAULT '[]',
    stages           TEXT NOT NULL DEFAULT '[]',
    success_criteria  TEXT NOT NULL DEFAULT '[]',
    status           TEXT NOT NULL,
    created_at_ms    INTEGER NOT NULL,
    updated_at_ms    INTEGER NOT NULL
);
"#,
        },
        Migration {
            version: 8,
            sql: r#"
-- Обучение на опыте: повторяющиеся наблюдения (этап 19).
-- `kind` — класс: task (задача), task_sequence (последовательность),
-- error (ошибка), strategy (стратегия). `key` — нормализованный ключ
-- паттерна, по которому ведётся дедупликация и счёт повторений.
CREATE TABLE IF NOT EXISTS learning_experience (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    kind           TEXT NOT NULL,
    key            TEXT NOT NULL,
    summary        TEXT NOT NULL,
    count          INTEGER NOT NULL DEFAULT 1,
    first_seen_ms  INTEGER NOT NULL,
    last_seen_ms   INTEGER NOT NULL,
    UNIQUE(kind, key)
);

CREATE INDEX IF NOT EXISTS learning_experience_kind
    ON learning_experience(kind, count);
"#,
        },
        Migration {
            version: 9,
            sql: r#"
-- Единый журнал запроса (фаза 4): append-only цепочка
-- запрос→план→решение→действие→verify→опыт→навык. Одна строка — одно
-- событие одной цепочки; `correlation_id` связывает их все, `seq` задаёт
-- порядок внутри цепочки и во всём журнале.
CREATE TABLE IF NOT EXISTS journal (
    seq            INTEGER PRIMARY KEY AUTOINCREMENT,
    correlation_id TEXT NOT NULL,
    kind           TEXT NOT NULL,
    at_ms          INTEGER NOT NULL,
    actor          TEXT NOT NULL DEFAULT '',
    subject        TEXT NOT NULL DEFAULT '',
    status         TEXT NOT NULL DEFAULT '',
    provenance     TEXT NOT NULL DEFAULT '',
    payload        TEXT NOT NULL DEFAULT '{}'
);

CREATE INDEX IF NOT EXISTS journal_correlation
    ON journal(correlation_id, seq);

-- Журнал append-only: изменить или удалить запись нельзя даже из SQL.
-- Иначе «что произошло» стало бы тем, что кому-то удобнее, и разбор
-- инцидента опирался бы на переписанную историю.
CREATE TRIGGER IF NOT EXISTS journal_no_update
BEFORE UPDATE ON journal
BEGIN
    SELECT RAISE(ABORT, 'журнал доступен только для добавления');
END;

CREATE TRIGGER IF NOT EXISTS journal_no_delete
BEFORE DELETE ON journal
BEGIN
    SELECT RAISE(ABORT, 'журнал доступен только для добавления');
END;
"#,
        },
        Migration {
            version: 10,
            sql: r#"
-- Граф знаний (фаза 4): сущности, связи и упоминания. Связь хранит вес и
-- уровень добычи: «видно в данных» и «выведено догадкой» — разные знания, и
-- сливать их в одну уверенность значит терять разницу.
CREATE TABLE IF NOT EXISTS knowledge_entities (
    id            TEXT PRIMARY KEY,
    kind          TEXT NOT NULL,
    name          TEXT NOT NULL,
    aliases       TEXT NOT NULL DEFAULT '[]',
    mentions      INTEGER NOT NULL DEFAULT 0,
    first_seen_ms INTEGER NOT NULL,
    last_seen_ms  INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS knowledge_entities_kind
    ON knowledge_entities(kind, mentions DESC);

CREATE TABLE IF NOT EXISTS knowledge_relations (
    from_id      TEXT NOT NULL,
    to_id        TEXT NOT NULL,
    kind         TEXT NOT NULL,
    weight       INTEGER NOT NULL DEFAULT 1,
    tier         TEXT NOT NULL,
    last_seen_ms INTEGER NOT NULL,
    PRIMARY KEY (from_id, to_id, kind)
);

CREATE INDEX IF NOT EXISTS knowledge_relations_to
    ON knowledge_relations(to_id);

-- Упоминание — не связь: оно говорит, где сущность встретилась. Одна
-- сущность в одном источнике считается один раз, иначе повторное чтение
-- одного и того же раздувало бы вес.
CREATE TABLE IF NOT EXISTS knowledge_mentions (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    entity_id TEXT NOT NULL,
    source    TEXT NOT NULL,
    at_ms     INTEGER NOT NULL,
    UNIQUE(entity_id, source)
);

CREATE INDEX IF NOT EXISTS knowledge_mentions_entity
    ON knowledge_mentions(entity_id, at_ms);
"#,
        },
        Migration {
            version: 11,
            sql: r#"
-- Отзыв человека на ответ (фаза 6). Одна оценка на цепочку: мнение может
-- измениться, и текущим считается последнее — поэтому первичный ключ по
-- цепочке, а не накопительный счётчик оценок.
CREATE TABLE IF NOT EXISTS feedback (
    chain_id TEXT PRIMARY KEY,
    verdict  TEXT NOT NULL,
    comment  TEXT NOT NULL DEFAULT '',
    at_ms    INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS feedback_verdict
    ON feedback(verdict, at_ms DESC);
"#,
        },
    ]
}

/// Открытая база памяти.
pub struct MemoryDb {
    conn: Mutex<Connection>,
    path: Option<PathBuf>,
    /// Ключ SQLCipher, если база зашифрована. `None` — открытая база (тесты,
    /// перенос и режим без DPAPI на не-Windows).
    key: Option<Vec<u8>>,
}

impl MemoryDb {
    /// Открыть базу по пути: создать каталог, включить WAL, мигрировать,
    /// проверить целостность.
    ///
    /// Это открытая (незашифрованная) база — так открываются тесты, перенос
    /// и режим без DPAPI. Продуктовый путь — [`MemoryDb::open_secure`].
    ///
    /// # Errors
    /// Ошибки файловой системы, SQLite или несовместимой схемы.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path)?;
        Self::prepare(conn, Some(path), None)
    }

    /// Открыть зашифрованную базу с готовым ключом.
    ///
    /// Ключ передаётся вызывающим явно: [`MemoryDb`] не решает, откуда он
    /// взялся. Для продуктового пути есть [`MemoryDb::open_secure`].
    ///
    /// # Errors
    /// Ошибки файловой системы, SQLite, неверный ключ (`SQLITE_NOTADB`).
    pub fn open_with_key(path: impl AsRef<Path>, key: &[u8]) -> Result<Self, DbError> {
        if key.len() != ixi_platform::db_key::KEY_LEN {
            return Err(DbError::Key(format!(
                "длина ключа {} вместо {}",
                key.len(),
                ixi_platform::db_key::KEY_LEN
            )));
        }
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = open_with_key(&path, key)?;
        Self::prepare(conn, Some(path), Some(key.to_vec()))
    }

    /// Открыть базу так, как это делает приложение: зашифрованной, с ключом
    /// из DPAPI. Открытая база прежней версии переносится в зашифрованную
    /// один раз, с резервной копией.
    ///
    /// На не-Windows DPAPI отсутствует, и честный ответ — открытая база:
    /// приложение продолжает работать, но не делает вид, что зашифровано.
    ///
    /// # Errors
    /// Ошибки файловой системы, SQLite, DPAPI или переноса.
    pub fn open_secure(path: impl AsRef<Path>) -> Result<Self, DbError> {
        #[cfg(not(windows))]
        {
            let _ = path;
            return Self::open(path);
        }
        #[cfg(windows)]
        {
            let path = path.as_ref().to_path_buf();
            let data_dir = path
                .parent()
                .ok_or_else(|| DbError::Key(format!("у базы нет каталога: {}", path.display())))?;
            let key = ixi_platform::db_key::load_or_create(data_dir)
                .map_err(|error| DbError::Key(error.to_string()))?;
            if path.is_file() && is_plaintext_sqlite(&path)? {
                // Проверка внутри замка, а не только снаружи: пока ждали
                // очередь, перенос мог сделать другой поток.
                let _guard = MIGRATION_LOCK
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if path.is_file() && is_plaintext_sqlite(&path)? {
                    migrate_to_encrypted(&path, key.as_bytes())?;
                }
            }
            Self::open_with_key(&path, key.as_bytes())
        }
    }

    /// Открыть in-memory базу (для тестов и эфемерного режима).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::prepare(conn, None, None)
    }

    fn prepare(
        conn: Connection,
        path: Option<PathBuf>,
        key: Option<Vec<u8>>,
    ) -> Result<Self, DbError> {
        // Ждать освобождения блокировки, а не падать сразу с SQLITE_BUSY.
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // WAL даёт устойчивость к падениям на слабых машинах (ADR-0003).
        // In-memory база не поддерживает WAL — команда безвредна (игнорируем).
        conn.pragma_update(None, "journal_mode", "WAL").ok();
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;

        let db = Self {
            conn: Mutex::new(conn),
            path,
            key,
        };
        // Резервная копия перед применением миграций.
        if db.path.is_some() {
            let pending = db.pending_migrations()?;
            if !pending.is_empty() && db.is_initialized()? {
                // Копия делается только если база уже существует и не пуста.
                db.backup_now()?;
            }
        }
        db.migrate()?;
        db.integrity_check()?;
        Ok(db)
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Путь к файлу базы (None для in-memory).
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Записать настройку (домен `settings`).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO settings (key, value, updated_at_ms) VALUES (?1, ?2, ?3)\n\
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at_ms = excluded.updated_at_ms",
            rusqlite::params![key, value, now_millis()],
        )?;
        Ok(())
    }

    /// Прочитать настройку.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn get_setting(&self, key: &str) -> Result<Option<String>, DbError> {
        let conn = self.lock();
        let value: Option<String> = conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(value)
    }

    /// Удалить настройку.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn delete_setting(&self, key: &str) -> Result<bool, DbError> {
        let conn = self.lock();
        let n = conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(n > 0)
    }

    // -- Evolution Engine: персистентность --------------------------------

    /// Записать проверку показателя профиля развития.
    pub fn record_profile_sample(
        &self,
        dimension: &str,
        value: f64,
        method: &str,
        trials: u64,
        uncertainty: f64,
    ) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO evolution_profile_samples (dimension, value, method, trials, uncertainty, at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![dimension, value, method, trials as i64, uncertainty, now_millis()],
        )?;
        Ok(())
    }

    /// Загрузить все проверки показателей (по времени).
    pub fn profile_samples(&self) -> Result<Vec<ProfileSample>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT dimension, value, method, trials, uncertainty, at_ms
             FROM evolution_profile_samples ORDER BY at_ms",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, f64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)? as u64,
                row.get::<_, f64>(4)?,
                row.get::<_, i64>(5)? as u64,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Сохранить узел навыка (зависимости — JSON-массив).
    pub fn upsert_skill_node(
        &self,
        skill_id: &str,
        dependencies: &[String],
        successful_trials: u64,
        total_trials: u64,
    ) -> Result<(), DbError> {
        let deps = serde_json::to_string(dependencies)
            .map_err(|e| DbError::Logic(format!("json: {e}")))?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO evolution_skill_nodes
               (skill_id, dependencies, successful_trials, total_trials, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(skill_id) DO UPDATE SET
               dependencies = excluded.dependencies,
               successful_trials = excluded.successful_trials,
               total_trials = excluded.total_trials,
               updated_at_ms = excluded.updated_at_ms",
            rusqlite::params![
                skill_id,
                deps,
                successful_trials as i64,
                total_trials as i64,
                now_millis()
            ],
        )?;
        Ok(())
    }

    /// Загрузить узел навыка.
    pub fn skill_node(&self, skill_id: &str) -> Result<Option<(Vec<String>, u64, u64)>, DbError> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT dependencies, successful_trials, total_trials
                 FROM evolution_skill_nodes WHERE skill_id = ?1",
                [skill_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)? as u64,
                        row.get::<_, i64>(2)? as u64,
                    ))
                },
            )
            .optional()?;
        match row {
            Some((deps_json, ok, total)) => {
                let deps: Vec<String> = serde_json::from_str(&deps_json)
                    .map_err(|e| DbError::Logic(format!("json: {e}")))?;
                Ok(Some((deps, ok, total)))
            }
            None => Ok(None),
        }
    }

    /// Сохранить квест.
    pub fn save_quest(
        &self,
        quest_id: &str,
        goal: &str,
        required_skills: &[String],
        stages: &[String],
        success_criteria: &[String],
        status: &str,
    ) -> Result<(), DbError> {
        let json = |v: &[String]| -> Result<String, DbError> {
            serde_json::to_string(v).map_err(|e| DbError::Logic(format!("json: {e}")))
        };
        let conn = self.lock();
        conn.execute(
            "INSERT INTO evolution_quests
               (quest_id, goal, required_skills, stages, success_criteria, status, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
             ON CONFLICT(quest_id) DO UPDATE SET
               goal = excluded.goal,
               required_skills = excluded.required_skills,
               stages = excluded.stages,
               success_criteria = excluded.success_criteria,
               status = excluded.status,
               updated_at_ms = excluded.updated_at_ms",
            rusqlite::params![
                quest_id,
                goal,
                json(required_skills)?,
                json(stages)?,
                json(success_criteria)?,
                status,
                now_millis()
            ],
        )?;
        Ok(())
    }

    /// Загрузить квест (массивы возвращаются как JSON-строки).
    pub fn quest(&self, quest_id: &str) -> Result<Option<QuestRow>, DbError> {
        let conn = self.lock();
        let found = conn
            .query_row(
                "SELECT goal, required_skills, stages, success_criteria, status, created_at_ms
                 FROM evolution_quests WHERE quest_id = ?1",
                [quest_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)? as u64,
                    ))
                },
            )
            .optional()?;
        Ok(found)
    }

    /// Выполнить произвольную функцию над соединением под блокировкой
    /// (для модулей памяти — предпочтения, заметки, статистика и т.д.).
    ///
    /// # Errors
    /// Ошибка, возвращённая замыканием.
    pub fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let conn = self.lock();
        f(&conn)
    }

    /// Есть ли уже применённые миграции (база не пустая).
    fn is_initialized(&self) -> Result<bool, DbError> {
        let conn = self.lock();
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_migrations'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }

    /// Версия схемы, применённая в базе (0 — миграций не было).
    pub fn schema_version(&self) -> Result<i64, DbError> {
        let conn = self.lock();
        let table: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_migrations'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if table.is_none() {
            return Ok(0);
        }
        // COALESCE обязателен: на пустой таблице `MAX(version)` даёт NULL,
        // а читать его как `i64` нельзя — SQLite вернёт ошибку типа.
        let v: Option<i64> = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(v.unwrap_or(0))
    }

    /// Миграции, которые ещё не применены.
    fn pending_migrations(&self) -> Result<Vec<i64>, DbError> {
        let current = self.schema_version()?;
        Ok(migrations()
            .into_iter()
            .filter(|m| m.version > current)
            .map(|m| m.version)
            .collect())
    }

    /// Применить все непринятые миграции в транзакции.
    ///
    /// # Errors
    /// Ошибки SQLite (транзакция откатывается целиком).
    pub fn migrate(&self) -> Result<i64, DbError> {
        let mut conn = self.lock();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (\
                 version INTEGER PRIMARY KEY, applied_at_ms INTEGER NOT NULL);",
        )?;
        for migration in migrations() {
            let applied: Option<i64> = conn
                .query_row(
                    "SELECT version FROM schema_migrations WHERE version = ?1",
                    [migration.version],
                    |row| row.get(0),
                )
                .optional()?;
            if applied.is_some() {
                continue;
            }
            let tx = conn.transaction()?;
            tx.execute_batch(migration.sql)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at_ms) VALUES (?1, ?2)",
                rusqlite::params![migration.version, now_millis()],
            )?;
            tx.commit()?;
            tracing::info!(
                version = migration.version,
                "применена миграция схемы памяти"
            );
        }
        self.schema_version_locked(&conn)
    }

    fn schema_version_locked(&self, conn: &Connection) -> Result<i64, DbError> {
        let v: Option<i64> = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(v.unwrap_or(0))
    }

    /// `PRAGMA integrity_check` (Шаг 8.1): база должна быть неповреждённой.
    ///
    /// # Errors
    /// `DbError::Integrity`, если проверка не вернула `ok`.
    pub fn integrity_check(&self) -> Result<(), DbError> {
        let conn = self.lock();
        let answer: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        if answer.eq_ignore_ascii_case("ok") {
            Ok(())
        } else {
            Err(DbError::Integrity(answer))
        }
    }

    /// Каталог резервных копий рядом с базой (`<файл>.backups`).
    pub fn backup_dir(&self) -> Option<PathBuf> {
        self.path.as_ref().map(|p| {
            let mut name = p.file_name().unwrap_or_default().to_os_string();
            name.push(".backups");
            p.with_file_name(name)
        })
    }

    /// Сделать резервную копию сейчас (согласованный снимок:
    /// `sqlcipher_export` для зашифрованной базы, `VACUUM INTO` — для открытой).
    /// Хранится не более [`MAX_BACKUPS`] копий, старые вытесняются.
    ///
    /// # Errors
    /// Ошибки файловой системы/SQLite.
    pub fn backup_now(&self) -> Result<PathBuf, DbError> {
        let dir = self.backup_dir().ok_or_else(|| {
            DbError::Logic("резервные копии недоступны для in-memory базы".into())
        })?;
        std::fs::create_dir_all(&dir)?;
        let target = dir.join(format!("memory-{}.sqlite", now_millis()));
        // Путь формируется с экранированием кавычек: `ATTACH`/`VACUUM INTO`
        // не принимают параметры-биндинги одинаково во всех сборках.
        let escaped = target.display().to_string().replace('\'', "''");
        let conn = self.lock();
        if let Some(key) = &self.key {
            // `VACUUM INTO` у SQLCipher не спрашивает ключ для цели, поэтому
            // копия делается экспортом в присоединённую зашифрованную базу.
            conn.execute_batch(&format!(
                "ATTACH DATABASE '{escaped}' AS backup KEY \"x'{}'\";\n\
                 SELECT sqlcipher_export('backup');\n\
                 DETACH DATABASE backup;",
                hex_bytes(key)
            ))?;
        } else {
            conn.execute_batch(&format!("VACUUM INTO '{escaped}'"))?;
        }
        drop(conn);
        self.prune_backups(&dir)?;
        Ok(target)
    }

    /// Список резервных копий (по возрастанию времени).
    pub fn list_backups(&self) -> Result<Vec<PathBuf>, DbError> {
        let Some(dir) = self.backup_dir() else {
            return Ok(Vec::new());
        };
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut list: Vec<PathBuf> = std::fs::read_dir(&dir)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().map(|e| e == "sqlite").unwrap_or(false))
            .collect();
        list.sort();
        Ok(list)
    }

    fn prune_backups(&self, dir: &Path) -> Result<(), DbError> {
        let mut list: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().map(|e| e == "sqlite").unwrap_or(false))
            .collect();
        list.sort();
        while list.len() > MAX_BACKUPS {
            let oldest = list.remove(0);
            std::fs::remove_file(oldest)?;
        }
        Ok(())
    }

    /// Восстановить базу из копии: копия проверяется `integrity_check`
    /// ДО подмены, старая база сохраняется рядом.
    ///
    /// # Errors
    /// Копия отсутствует/повреждена; ошибки файловой системы.
    pub fn restore_from(&mut self, backup: impl AsRef<Path>) -> Result<(), DbError> {
        let backup = backup.as_ref().to_path_buf();
        if !backup.exists() {
            return Err(DbError::Logic(format!(
                "резервная копия не найдена: {}",
                backup.display()
            )));
        }
        // 1. Проверяем копию отдельным соединением — с тем же ключом, если
        // база зашифрована: иначе проверка читала бы шифротекст как мусор.
        {
            let check = match &self.key {
                Some(key) => open_with_key(&backup, key)?,
                None => Connection::open(&backup)?,
            };
            let answer: String = check.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
            if !answer.eq_ignore_ascii_case("ok") {
                return Err(DbError::Integrity(format!("копия повреждена: {answer}")));
            }
        }
        let target = self
            .path
            .clone()
            .ok_or_else(|| DbError::Logic("восстановление недоступно для in-memory базы".into()))?;

        // 2. Закрываем текущее соединение (заменяем на временное),
        //    чтобы файл не был занят.
        let old = std::mem::replace(&mut *self.lock(), Connection::open_in_memory()?);
        drop(old);
        // 3. Копируем снимок на место основной базы, чистим WAL-файлы.
        std::fs::copy(&backup, &target)?;
        let _ = std::fs::remove_file(target.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(target.with_extension("sqlite-shm"));
        // 4. Открываем заново и проверяем.
        let conn = match &self.key {
            Some(key) => open_with_key(&target, key)?,
            None => Connection::open(&target)?,
        };
        conn.pragma_update(None, "journal_mode", "WAL").ok();
        *self.lock() = conn;
        self.integrity_check()?;
        Ok(())
    }
}

/// Каталог резервных копий рядом с базой (`<файл>.backups`).
fn backup_dir_for(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".backups");
    path.with_file_name(name)
}

/// Hex без внешних зависимостей: ключ уходит в `PRAGMA key` как blob-литерал.
fn hex_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // `write!` в `String` не падает; ошибка записи в строку невозможна.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Открыть соединение и применить ключ.
///
/// `PRAGMA key` обязан быть первой командой соединения, иначе SQLCipher
/// прочитает заголовок как данные. Проверочный запрос отделяет «ключ не
/// подошёл» от «база повреждена»: обе ошибки приходят от SQLite, но
/// означают разное.
fn open_with_key(path: &Path, key: &[u8]) -> Result<Connection, DbError> {
    let conn = Connection::open(path)?;
    conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", hex_bytes(key)))?;
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
        row.get::<_, i64>(0)
    })?;
    Ok(conn)
}

/// Файл начинается с заголовка обычного SQLite?
///
/// Это единственный надёжный способ отличить открытую базу от зашифрованной:
/// у SQLCipher заголовка `SQLite format 3` нет, а попытка открыть открытую
/// базу с ключом отвечает той же ошибкой, что и повреждённая.
fn is_plaintext_sqlite(path: &Path) -> Result<bool, DbError> {
    let mut file = std::fs::File::open(path)?;
    let mut header = [0u8; 16];
    let read = file.read(&mut header)?;
    Ok(read == header.len() && &header == b"SQLite format 3\0")
}

/// Экспортировать базу в зашифрованный файл `target`.
///
/// `sqlcipher_export` создаёт полноценную копию схемы и данных; цель
/// присоединяется со своим ключом, поэтому копия сразу зашифрована.
fn export_encrypted(source: &Path, target: &Path, key: &[u8]) -> Result<(), DbError> {
    let _ = std::fs::remove_file(target);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let escaped = target.display().to_string().replace('\'', "''");
    let conn = Connection::open(source)?;
    conn.execute_batch(&format!(
        "ATTACH DATABASE '{escaped}' AS encrypted KEY \"x'{}'\";\n\
         SELECT sqlcipher_export('encrypted');\n\
         DETACH DATABASE encrypted;",
        hex_bytes(key)
    ))?;
    drop(conn);

    let check = open_with_key(target, key)?;
    let answer: String = check.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if !answer.eq_ignore_ascii_case("ok") {
        let _ = std::fs::remove_file(target);
        return Err(DbError::Integrity(format!(
            "зашифрованная копия повреждена: {answer}"
        )));
    }
    Ok(())
}

/// Перенести открытую базу в зашифрованную, сохранив копию.
///
/// Копия делается **до** подмены и сразу зашифрованной: иначе рядом с
/// защищённой базой осталась бы открытая копия всех личных данных. Подмена —
/// переименование готового файла, а не запись поверх: сбой посреди переноса
/// не должен оставить половину базы.
fn migrate_to_encrypted(path: &Path, key: &[u8]) -> Result<(), DbError> {
    let dir = backup_dir_for(path);
    std::fs::create_dir_all(&dir)?;
    let backup = dir.join(format!("memory-{}.sqlite", now_millis()));
    let temp = path.with_file_name(format!(
        "{}.encrypting",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _ = std::fs::remove_file(&temp);

    if let Err(error) = export_encrypted(path, &temp, key) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = std::fs::copy(&temp, &backup) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.into());
    }

    // WAL прежней базы больше не относится к новому файлу: оставленный, он
    // выглядел бы как незавершённая запись.
    let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.into());
    }
    tracing::info!(
        path = %path.display(),
        backup = %backup.display(),
        "база памяти перенесена в зашифрованную"
    );
    Ok(())
}

/// Текущее время в мс Unix.
pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn opens_migrates_and_checks_integrity() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        db.integrity_check().unwrap();
        // Домены представлены таблицами.
        let conn = db.lock();
        for domain in Domain::all() {
            let name = match domain {
                Domain::Preferences | Domain::Rules => "memory_entries",
                other => other.as_str(),
            };
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
                    [name],
                    |r| r.get(0),
                )
                .optional()
                .unwrap();
            assert_eq!(exists, Some(1), "таблица домена {name} существует");
        }
    }

    #[test]
    fn an_empty_migration_table_is_not_an_error() {
        // База, у которой таблица миграций создана, но ни одна миграция не
        // применена: `MAX(version)` на такой таблице даёт NULL. Читать его
        // как число нельзя — SQLite вернёт ошибку типа, и база не откроется.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("memory.sqlite");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE schema_migrations (\
                     version INTEGER PRIMARY KEY, applied_at_ms INTEGER NOT NULL);",
            )
            .unwrap();
        }
        let db = MemoryDb::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
    }

    #[test]
    fn file_db_supports_backup_prune_and_restore() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("memory.sqlite");
        let mut db = MemoryDb::open(&path).unwrap();
        db.set_setting("k", "v0").unwrap();

        // Делаем больше копий, чем разрешено к хранению.
        for i in 0..(MAX_BACKUPS + 3) {
            std::thread::sleep(std::time::Duration::from_millis(2));
            db.backup_now().unwrap();
            db.set_setting("k", &format!("v{i}")).unwrap();
        }
        let backups = db.list_backups().unwrap();
        assert_eq!(backups.len(), MAX_BACKUPS, "старые копии вытесняются");

        // Восстановление: значение возвращается к моменту копии, целостность ok.
        let oldest = backups.first().unwrap().clone();
        let before = db.get_setting("k").unwrap();
        db.restore_from(&oldest).unwrap();
        db.integrity_check().unwrap();
        let after = db.get_setting("k").unwrap();
        assert_ne!(
            before, after,
            "после восстановления состояние отличается от последнего"
        );
    }

    #[test]
    fn restore_rejects_corrupted_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("memory.sqlite");
        let mut db = MemoryDb::open(&path).unwrap();
        let bogus = tmp.path().join("bogus.sqlite");
        std::fs::write(&bogus, b"not a database at all").unwrap();
        assert!(db.restore_from(&bogus).is_err());
        assert!(matches!(
            db.restore_from(tmp.path().join("missing.sqlite")),
            Err(DbError::Logic(_))
        ));
        // База после отказов работоспособна.
        db.set_setting("ok", "1").unwrap();
        assert_eq!(db.get_setting("ok").unwrap().as_deref(), Some("1"));
    }

    #[test]
    fn domain_names_roundtrip() {
        for d in Domain::all() {
            assert_eq!(Domain::parse(d.as_str()).unwrap(), d);
        }
        assert!(Domain::parse("unknown").is_err());
    }

    #[test]
    fn open_rejects_garbage_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("broken.sqlite");
        std::fs::write(&path, b"this is not a sqlite database").unwrap();
        assert!(
            MemoryDb::open(&path).is_err(),
            "повреждённый файл — ошибка, а не паника"
        );
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn encrypted_database_opens_only_with_its_key() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("memory.sqlite");
        let key = [9u8; 32];
        {
            let db = MemoryDb::open_with_key(&path, &key).unwrap();
            db.set_setting("secret", "value").unwrap();
            db.integrity_check().unwrap();
        }
        assert!(
            !is_plaintext_sqlite(&path).unwrap(),
            "на диске не должно быть заголовка открытого SQLite"
        );
        let db = MemoryDb::open_with_key(&path, &key).unwrap();
        assert_eq!(db.get_setting("secret").unwrap().as_deref(), Some("value"));
        assert!(
            MemoryDb::open_with_key(&path, &[8u8; 32]).is_err(),
            "чужой ключ не открывает базу"
        );
        assert!(
            MemoryDb::open(&path).is_err(),
            "без ключа зашифрованная база не читается"
        );
    }

    #[test]
    fn plaintext_database_is_migrated_and_backup_is_encrypted() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("memory.sqlite");
        {
            let db = MemoryDb::open(&path).unwrap();
            db.set_setting("legacy", "kept").unwrap();
        }
        assert!(is_plaintext_sqlite(&path).unwrap());
        let key = [3u8; 32];
        migrate_to_encrypted(&path, &key).unwrap();

        assert!(!is_plaintext_sqlite(&path).unwrap());
        let db = MemoryDb::open_with_key(&path, &key).unwrap();
        assert_eq!(db.get_setting("legacy").unwrap().as_deref(), Some("kept"));

        let backups: Vec<PathBuf> = std::fs::read_dir(backup_dir_for(&path))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|entry| {
                entry
                    .extension()
                    .map(|ext| ext == "sqlite")
                    .unwrap_or(false)
            })
            .collect();
        assert!(!backups.is_empty(), "копия перед переносом должна остаться");
        for backup in backups {
            assert!(
                !is_plaintext_sqlite(&backup).unwrap(),
                "копия личных данных не должна остаться открытой: {}",
                backup.display()
            );
            let check = MemoryDb::open_with_key(&backup, &key).unwrap();
            check.integrity_check().unwrap();
        }
    }

    #[test]
    fn encrypted_backup_is_encrypted_and_restorable() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("memory.sqlite");
        let key = [5u8; 32];
        let mut db = MemoryDb::open_with_key(&path, &key).unwrap();
        db.set_setting("state", "before").unwrap();
        let backup = db.backup_now().unwrap();
        assert!(!is_plaintext_sqlite(&backup).unwrap());

        db.set_setting("state", "after").unwrap();
        db.restore_from(&backup).unwrap();
        assert_eq!(db.get_setting("state").unwrap().as_deref(), Some("before"));
        db.integrity_check().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn secure_open_creates_dpapi_key_and_encrypts_legacy_database() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("memory.sqlite");
        {
            let db = MemoryDb::open(&path).unwrap();
            db.set_setting("legacy", "kept").unwrap();
        }
        assert!(is_plaintext_sqlite(&path).unwrap());

        {
            let db = MemoryDb::open_secure(&path).unwrap();
            assert_eq!(db.get_setting("legacy").unwrap().as_deref(), Some("kept"));
        }
        assert!(
            ixi_platform::db_key::key_path(tmp.path()).is_file(),
            "ключ лежит рядом с базой"
        );
        assert!(!is_plaintext_sqlite(&path).unwrap());
        assert!(MemoryDb::open(&path).is_err());
        let reopened = MemoryDb::open_secure(&path).unwrap();
        assert_eq!(
            reopened.get_setting("legacy").unwrap().as_deref(),
            Some("kept")
        );
    }

    #[cfg(windows)]
    #[test]
    fn concurrent_secure_opens_migrate_the_database_once() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("memory.sqlite");
        {
            let db = MemoryDb::open(&path).unwrap();
            db.set_setting("legacy", "kept").unwrap();
        }

        let handles: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    MemoryDb::open_secure(&path).map(|db| db.get_setting("legacy").unwrap())
                })
            })
            .collect();
        for handle in handles {
            let value = handle.join().unwrap().unwrap();
            assert_eq!(value.as_deref(), Some("kept"));
        }
        assert!(!is_plaintext_sqlite(&path).unwrap());
    }

    #[test]
    fn repeated_open_close_releases_file_handles() {
        let tmp = tempfile::tempdir().unwrap();
        for index in 0..30 {
            let path = tmp.path().join(format!("memory-{index}.sqlite"));
            {
                let db = MemoryDb::open(&path).unwrap();
                db.set_setting("k", "v").unwrap();
                assert_eq!(db.get_setting("k").unwrap().as_deref(), Some("v"));
            }
            // На Windows открытый файл удалить нельзя: успешное удаление
            // доказывает, что соединение и хендлы освобождены.
            std::fs::remove_file(&path)
                .unwrap_or_else(|error| panic!("файл {index} не освобождён: {error}"));
        }
    }

    #[test]
    fn evolution_persistence_roundtrips() {
        let db = MemoryDb::open_in_memory().unwrap();

        db.record_profile_sample("reliability", 0.8, "тест", 3, 0.1)
            .unwrap();
        let samples = db.profile_samples().unwrap();
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].0, "reliability");
        assert!((samples[0].1 - 0.8).abs() < 1e-9);

        db.upsert_skill_node("diag", &["bash".to_string(), "git".to_string()], 7, 10)
            .unwrap();
        let node = db.skill_node("diag").unwrap().unwrap();
        assert_eq!(node.0, vec!["bash".to_string(), "git".to_string()]);
        assert_eq!(node.1, 7);
        assert_eq!(node.2, 10);

        db.save_quest(
            "q1",
            "цель",
            &["diag".to_string()],
            &[],
            &["не регрессия".to_string()],
            "active",
        )
        .unwrap();
        let quest = db.quest("q1").unwrap().unwrap();
        assert_eq!(quest.0, "цель");
        assert_eq!(quest.4, "active");
        assert!(db.quest("нет").unwrap().is_none());
    }
}
