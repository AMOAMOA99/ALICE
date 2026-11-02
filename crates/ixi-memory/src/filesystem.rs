//! Разрешённые пользовательские корни и локальный индекс файлов.

// The IPC contract is the public user-facing API; this module is its persistence
// adapter and keeps detailed comments on security-sensitive operations.
#![allow(missing_docs)]

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::{now_millis, DbError, MemoryDb};

/// Запись локального индекса файлов.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedFile {
    /// Полный путь.
    pub path: String,
    /// Имя файла.
    pub name: String,
    /// Расширение без точки.
    pub extension: String,
    /// Размер в байтах.
    pub size_bytes: u64,
    /// Время изменения, Unix ms.
    pub modified_ms: i64,
}

/// Предпросмотр перемещения файлов до подтверждения.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMovePreview {
    /// Одноразовый токен подтверждения.
    pub token: String,
    /// Разрешённый исходный корень.
    pub source_root: String,
    /// Разрешённый целевой корень.
    pub target_root: String,
    /// Затронутые файлы.
    pub files: Vec<String>,
    /// Когда предпросмотр истекает, Unix ms.
    pub expires_ms: i64,
}

/// Очередной медиафайл: позиция и метаданные библиотеки.
pub type MediaQueueItem = (i64, String, String, String, String);

impl MemoryDb {
    /// Включить или выключить корень файлового индекса.
    pub fn set_filesystem_root(&self, path: &str, enabled: bool) -> Result<(), DbError> {
        let path = path.trim();
        if path.is_empty() || path.len() > 4096 {
            return Err(DbError::Logic(
                "корень файлового индекса некорректен".to_string(),
            ));
        }
        if !std::path::Path::new(path).is_absolute() || path.contains(['\n', '\r', '\0']) {
            return Err(DbError::Logic(
                "корень должен быть абсолютным путём без управляющих символов".to_string(),
            ));
        }
        if enabled {
            let metadata = std::fs::symlink_metadata(path)
                .map_err(|error| DbError::Logic(format!("корень недоступен: {error}")))?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(DbError::Logic(
                    "корень должен быть существующим обычным каталогом без symlink".into(),
                ));
            }
        }
        self.with_conn(|conn| {
            if enabled {
                conn.execute(
                    "INSERT INTO filesystem_roots(path, enabled, added_ms) VALUES (?1, 1, ?2)
                     ON CONFLICT(path) DO UPDATE SET enabled = 1",
                    params![path, now_millis()],
                )?;
            } else {
                conn.execute("UPDATE filesystem_roots SET enabled = 0 WHERE path = ?1", [path])?;
                conn.execute("DELETE FROM filesystem_index WHERE path = ?1 OR substr(path, 1, length(?1) + 1) = ?1 || '\\' OR substr(path, 1, length(?1) + 1) = ?1 || '/'", [path])?;
                conn.execute("DELETE FROM filesystem_previews WHERE source_root = ?1 OR target_root = ?1", [path])?;
            }
            Ok(())
        })
    }

    /// Список включённых корней.
    pub fn filesystem_roots(&self) -> Result<Vec<String>, DbError> {
        self.with_conn(|conn| {
            let mut stmt =
                conn.prepare("SELECT path FROM filesystem_roots WHERE enabled = 1 ORDER BY path")?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Все корни с признаком включённости.
    pub fn filesystem_roots_including_disabled(&self) -> Result<Vec<(String, bool)>, DbError> {
        self.with_conn(|conn| {
            let mut statement =
                conn.prepare("SELECT path, enabled FROM filesystem_roots ORDER BY path")?;
            let rows =
                statement.query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? != 0)))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Удалить из индекса все пути под корнем.
    pub fn remove_filesystem_root_index(&self, root: &str) -> Result<usize, DbError> {
        self.with_conn(|conn| {
            let changed = conn.execute(
                "DELETE FROM filesystem_index WHERE path = ?1 OR substr(path, 1, length(?1) + 1) = ?1 || '\\' OR substr(path, 1, length(?1) + 1) = ?1 || '/'",
                [root],
            )?;
            Ok(changed)
        })
    }

    /// Добавить или обновить пакет файлов в индексе.
    pub fn index_filesystem_batch(&self, files: &[IndexedFile]) -> Result<usize, DbError> {
        if files.len() > 5000 {
            return Err(DbError::Logic(
                "пакет файлового индекса больше 5000 записей".to_string(),
            ));
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            for file in files {
                let path = std::path::Path::new(&file.path);
                if path.components().any(|component| matches!(component, std::path::Component::ParentDir)) {
                    return Err(DbError::Logic(format!("путь содержит '..': {}", file.path)));
                }
                let metadata = std::fs::symlink_metadata(path)
                    .map_err(|error| DbError::Logic(format!("путь индекса недоступен: {error}")))?;
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Err(DbError::Logic(format!("индекс допускает только обычные файлы без symlink: {}", file.path)));
                }
                let approved: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM filesystem_roots WHERE enabled = 1 AND
                     (?1 = path OR substr(?1, 1, length(path) + 1) = path || '\\' OR substr(?1, 1, length(path) + 1) = path || '/'))",
                    [&file.path],
                    |row| row.get(0),
                )?;
                if !approved {
                    return Err(DbError::Logic(format!("путь вне включённых корней: {}", file.path)));
                }
                tx.execute(
                    "INSERT INTO filesystem_index(path, name, extension, size_bytes, modified_ms, indexed_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(path) DO UPDATE SET name=excluded.name, extension=excluded.extension,
                       size_bytes=excluded.size_bytes, modified_ms=excluded.modified_ms, indexed_ms=excluded.indexed_ms",
                    params![file.path, file.name, file.extension,
                        i64::try_from(file.size_bytes).unwrap_or(i64::MAX),
                        file.modified_ms, now_millis()],
                )?;
            }
            tx.commit()?;
            Ok(files.len())
        })
    }

    /// Удалить из индекса строки, которые больше не существуют под корнем.
    pub fn prune_filesystem_index(
        &self,
        root: &str,
        current_paths: &[String],
    ) -> Result<usize, DbError> {
        if current_paths.len() > 100_000 {
            return Err(DbError::Logic(
                "список синхронизации индекса слишком велик".into(),
            ));
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let mut statement = tx.prepare(
                "SELECT path FROM filesystem_index
                 WHERE path = ?1 OR substr(path, 1, length(?1) + 1) = ?1 || '\\' OR substr(path, 1, length(?1) + 1) = ?1 || '/'",
            )?;
            let stored = statement.query_map([root], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(statement);
            let current = current_paths.iter().collect::<std::collections::HashSet<_>>();
            let mut removed = 0usize;
            for path in stored {
                if !current.contains(&path) {
                    removed += tx.execute("DELETE FROM filesystem_index WHERE path = ?1", [path])?;
                }
            }
            tx.commit()?;
            Ok(removed)
        })
    }

    /// Поиск по имени/пути с фильтрами расширения и времени изменения.
    pub fn search_filesystem(
        &self,
        query: &str,
        extension: Option<&str>,
        modified_after_ms: Option<i64>,
        limit: usize,
    ) -> Result<Vec<IndexedFile>, DbError> {
        let words = query
            .split_whitespace()
            .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
            .collect::<Vec<_>>();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let query = words.join(" ");
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT f.path, f.name, f.extension, f.size_bytes, f.modified_ms
                 FROM filesystem_index_fts x JOIN filesystem_index f ON f.rowid = x.rowid
                 WHERE filesystem_index_fts MATCH ?1
                   AND (?2 IS NULL OR lower(f.extension) = lower(?2))
                   AND (?3 IS NULL OR f.modified_ms >= ?3)
                 ORDER BY bm25(filesystem_index_fts), f.modified_ms DESC LIMIT ?4",
            )?;
            let rows = stmt.query_map(
                params![
                    query,
                    extension,
                    modified_after_ms,
                    limit.clamp(1, 500) as i64
                ],
                |row| {
                    Ok(IndexedFile {
                        path: row.get(0)?,
                        name: row.get(1)?,
                        extension: row.get(2)?,
                        size_bytes: u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                        modified_ms: row.get(4)?,
                    })
                },
            )?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Создать одноразовый предпросмотр перемещения.
    pub fn create_filesystem_preview(
        &self,
        token: &str,
        source_root: &str,
        target_root: &str,
        files: &[String],
    ) -> Result<FileMovePreview, DbError> {
        if token.trim().is_empty() || files.is_empty() || files.len() > 500 {
            return Err(DbError::Logic(
                "preview требует токен и 1–500 путей".to_string(),
            ));
        }
        if !std::path::Path::new(source_root).is_absolute()
            || !std::path::Path::new(target_root).is_absolute()
        {
            return Err(DbError::Logic(
                "корни preview должны быть абсолютными".to_string(),
            ));
        }
        let raw_source_root = std::path::Path::new(source_root);
        let raw_target_root = std::path::Path::new(target_root);
        let source_meta = std::fs::symlink_metadata(raw_source_root)
            .map_err(|error| DbError::Logic(format!("source root недоступен: {error}")))?;
        let target_meta = std::fs::symlink_metadata(raw_target_root)
            .map_err(|error| DbError::Logic(format!("target root недоступен: {error}")))?;
        if source_meta.file_type().is_symlink()
            || target_meta.file_type().is_symlink()
            || !source_meta.is_dir()
            || !target_meta.is_dir()
        {
            return Err(DbError::Logic(
                "корни preview должны быть существующими обычными каталогами без symlink".into(),
            ));
        }
        let canonical_source = raw_source_root
            .canonicalize()
            .map_err(|error| DbError::Logic(error.to_string()))?;
        let canonical_target = raw_target_root
            .canonicalize()
            .map_err(|error| DbError::Logic(error.to_string()))?;
        if canonical_target == canonical_source || !canonical_target.starts_with(&canonical_source)
        {
            return Err(DbError::Logic(
                "канонический target root должен быть потомком source root".into(),
            ));
        }
        if files
            .iter()
            .any(|path| !std::path::Path::new(path).is_absolute())
        {
            return Err(DbError::Logic(
                "в preview допустимы только абсолютные пути".to_string(),
            ));
        }
        let source = std::path::Path::new(source_root);
        let target = std::path::Path::new(target_root);
        if source == target || !canonical_target.starts_with(&canonical_source) {
            return Err(DbError::Logic(
                "целевой каталог должен находиться внутри исходного разрешённого корня".to_string(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        let mut file_names = std::collections::HashSet::new();
        for file in files {
            let path = std::path::Path::new(file);
            if !path.starts_with(source)
                || path == target
                || path.starts_with(target)
                || !seen.insert(file)
            {
                return Err(DbError::Logic(
                    "источник вне разрешённого корня, повторяется или указывает на каталог назначения".to_string(),
                ));
            }
            if !file_names.insert(path.file_name().map(std::ffi::OsStr::to_os_string)) {
                return Err(DbError::Logic(
                    "в preview есть одинаковые имена файлов".to_string(),
                ));
            }
            let metadata = std::fs::symlink_metadata(path)
                .map_err(|error| DbError::Logic(format!("путь preview недоступен: {error}")))?;
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(DbError::Logic(
                    "preview допускает только существующие обычные файлы".into(),
                ));
            }
            if !path
                .canonicalize()
                .map_err(|error| DbError::Logic(error.to_string()))?
                .starts_with(&canonical_source)
            {
                return Err(DbError::Logic(
                    "канонический путь источника выходит за разрешённый root".into(),
                ));
            }
        }
        let files_json =
            serde_json::to_string(files).map_err(|error| DbError::Logic(error.to_string()))?;
        let source_root = std::path::Path::new(source_root)
            .to_string_lossy()
            .to_string();
        let target_root = std::path::Path::new(target_root)
            .to_string_lossy()
            .to_string();
        if files
            .iter()
            .any(|path| path.len() > 4096 || path.chars().any(char::is_control))
        {
            return Err(DbError::Logic(
                "путь preview слишком длинный или содержит управляющие символы".to_string(),
            ));
        }
        let now = now_millis();
        let expires = now.saturating_add(5 * 60 * 1000);
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM filesystem_previews WHERE expires_ms < ?1 OR committed = 1",
                [now],
            )?;
            conn.execute(
                "INSERT INTO filesystem_previews(token, source_root, target_root, files_json, expires_ms, created_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![token, source_root, target_root, files_json, expires, now],
            )?;
            Ok(FileMovePreview { token: token.to_string(), source_root: source_root.to_string(), target_root: target_root.to_string(), files: files.to_vec(), expires_ms: expires })
        })
    }

    /// Прочитать действующий предпросмотр по токену.
    pub fn filesystem_preview(&self, token: &str) -> Result<Option<FileMovePreview>, DbError> {
        self.with_conn(|conn| {
            let row: Option<(String, String, String, i64)> = conn.query_row(
                "SELECT source_root, target_root, files_json, expires_ms FROM filesystem_previews
                 WHERE token = ?1 AND committed = 0 AND expires_ms > ?2",
                params![token, now_millis()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            ).optional()?;
            row.map(|(source_root, target_root, files_json, expires_ms)| {
                let files = serde_json::from_str(&files_json)
                    .map_err(|error| DbError::Logic(error.to_string()))?;
                Ok(FileMovePreview {
                    token: token.to_string(),
                    source_root,
                    target_root,
                    files,
                    expires_ms,
                })
            })
            .transpose()
        })
    }

    /// Атомарно получить предпросмотр и погасить токен до начала файловых операций.
    /// При ошибке перемещения caller создаёт новый preview вместо повторного
    /// использования токена, исключая параллельный commit одного списка.
    pub fn claim_filesystem_preview(
        &self,
        token: &str,
    ) -> Result<Option<FileMovePreview>, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let row: Option<(String, String, String, i64)> = tx
                .query_row(
                    "SELECT source_root, target_root, files_json, expires_ms
                     FROM filesystem_previews
                     WHERE token = ?1 AND committed = 0 AND expires_ms > ?2",
                    params![token, now_millis()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?;
            let Some((source_root, target_root, files_json, expires_ms)) = row else {
                tx.commit()?;
                return Ok(None);
            };
            let claimed = tx.execute(
                "UPDATE filesystem_previews SET committed = 1
                 WHERE token = ?1 AND committed = 0 AND expires_ms > ?2",
                params![token, now_millis()],
            )?;
            tx.commit()?;
            if claimed == 0 {
                return Ok(None);
            }
            let files = serde_json::from_str(&files_json)
                .map_err(|error| DbError::Logic(error.to_string()))?;
            Ok(Some(FileMovePreview {
                token: token.to_string(),
                source_root,
                target_root,
                files,
                expires_ms,
            }))
        })
    }

    /// Отменить неисполненный preview, например после ошибки валидации/IO.
    pub fn discard_filesystem_preview(&self, token: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM filesystem_previews WHERE token = ?1 AND committed = 0",
                [token],
            )
            .map(|changed| changed > 0)
            .map_err(DbError::from)
        })
    }

    /// Пометить предпросмотр исполненным, чтобы его нельзя было повторить.
    pub fn mark_filesystem_preview_committed(&self, token: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| conn.execute(
            "UPDATE filesystem_previews SET committed = 1 WHERE token = ?1 AND committed = 0 AND expires_ms > ?2",
            params![token, now_millis()],
        ).map(|changed| changed > 0).map_err(DbError::from))
    }

    /// Создать durable-журнал до выполнения первого filesystem syscall.
    pub fn begin_file_move(&self, token: &str) -> Result<(), DbError> {
        if token.trim().is_empty() {
            return Err(DbError::Logic("токен операции перемещения пуст".into()));
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "UPDATE file_operation_runs SET status = 'recovered', completed_ms = ?1
                 WHERE token = ?2 AND status = 'recovered'",
                params![now_millis(), token],
            )?;
            tx.execute(
                "INSERT INTO file_operation_runs(token, operations_json, status, created_ms, completed_ms)
                 VALUES (?1, '[]', 'running', ?2, NULL)
                 ON CONFLICT(token) DO UPDATE SET operations_json='[]', status='running',
                    created_ms=excluded.created_ms, completed_ms=NULL
                 WHERE file_operation_runs.status = 'recovered'",
                params![token, now_millis()],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Записать план операции до перемещения. При рестарте состояние пары
    /// путей показывает, был ли rename уже выполнен.
    pub fn append_file_move_intent(
        &self,
        token: &str,
        operation: &serde_json::Value,
    ) -> Result<(), DbError> {
        let from = operation
            .get("from")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| DbError::Logic("в intent отсутствует from".into()))?;
        let to = operation
            .get("to")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| DbError::Logic("в intent отсутствует to".into()))?;
        if !std::path::Path::new(from).is_absolute() || !std::path::Path::new(to).is_absolute() {
            return Err(DbError::Logic(
                "пути файлового журнала должны быть абсолютными".into(),
            ));
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let serialized: String = tx.query_row(
                "SELECT operations_json FROM file_operation_runs WHERE token = ?1 AND status = 'running'",
                [token],
                |row| row.get(0),
            )?;
            let mut operations: Vec<serde_json::Value> = serde_json::from_str(&serialized)
                .map_err(|error| DbError::Logic(format!("повреждён журнал перемещения: {error}")))?;
            if operations.len() >= 500 {
                return Err(DbError::Logic("журнал перемещения превысил лимит 500 файлов".into()));
            }
            if operations.iter().any(|existing| {
                existing.get("from").and_then(serde_json::Value::as_str) == Some(from)
                    || existing.get("to").and_then(serde_json::Value::as_str) == Some(to)
            }) {
                return Err(DbError::Logic("повторяющийся путь в журнале перемещения".into()));
            }
            operations.push(operation.clone());
            let serialized = serde_json::to_string(&operations)
                .map_err(|error| DbError::Logic(error.to_string()))?;
            tx.execute(
                "UPDATE file_operation_runs SET operations_json = ?1 WHERE token = ?2 AND status = 'running'",
                params![serialized, token],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Отметить полностью выполненное перемещение как готовое к undo.
    pub fn complete_file_move(&self, token: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE file_operation_runs SET status = 'committed', completed_ms = ?1
             WHERE token = ?2 AND status = 'running'",
                params![now_millis(), token],
            )
            .map(|changed| changed > 0)
            .map_err(DbError::from)
        })
    }

    /// Прочитать ещё не восстановленный журнал перемещения.
    pub fn file_move_operations(
        &self,
        token: &str,
    ) -> Result<Option<Vec<serde_json::Value>>, DbError> {
        self.with_conn(|conn| {
            let json: Option<String> = conn.query_row(
                "SELECT operations_json FROM file_operation_runs WHERE token = ?1 AND status IN ('running', 'committed')",
                [token],
                |row| row.get(0),
            ).optional()?;
            json.map(|value| serde_json::from_str(&value).map_err(|error| DbError::Logic(error.to_string())))
                .transpose()
        })
    }

    /// Состояние durable-журнала перемещения, если токен существует.
    pub fn file_move_status(&self, token: &str) -> Result<Option<String>, DbError> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT status FROM file_operation_runs WHERE token = ?1",
                [token],
                |row| row.get(0),
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// Пометить операцию откатанной после успешного возврата всех файлов.
    pub fn mark_file_move_recovered(&self, token: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE file_operation_runs SET status = 'recovered', completed_ms = ?1
             WHERE token = ?2 AND status IN ('running', 'committed')",
                params![now_millis(), token],
            )
            .map(|changed| changed > 0)
            .map_err(DbError::from)
        })
    }

    /// Удалить только уже откатанный журнал.
    pub fn forget_file_move_journal(&self, token: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM file_operation_runs WHERE token = ?1 AND status = 'recovered'",
                [token],
            )
            .map(|changed| changed > 0)
            .map_err(DbError::from)
        })
    }

    /// Сохранить раскладку окон по имени.
    pub fn save_window_layout(&self, name: &str, layout_json: &str) -> Result<(), DbError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(DbError::Logic(
                "имя раскладки должно быть длиной 1–80 символов".to_string(),
            ));
        }
        let value: serde_json::Value =
            serde_json::from_str(layout_json).map_err(|error| DbError::Logic(error.to_string()))?;
        if !value.is_array() || value.as_array().map_or(0, Vec::len) > 64 {
            return Err(DbError::Logic(
                "раскладка должна быть массивом максимум из 64 окон".to_string(),
            ));
        }
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO window_layouts(name, layout_json, updated_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT(name) DO UPDATE SET layout_json=excluded.layout_json, updated_ms=excluded.updated_ms",
                params![name, layout_json, now_millis()],
            )?;
            Ok(())
        })
    }

    /// Сохранённые раскладки окон.
    pub fn window_layouts(&self) -> Result<Vec<(String, String)>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT name, layout_json FROM window_layouts WHERE enabled = 1 ORDER BY name",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Добавить запланированное действие питания.
    pub fn add_power_schedule(&self, action: &str, at_ms: i64) -> Result<i64, DbError> {
        if !["sleep", "hibernate"].contains(&action) || at_ms <= now_millis() {
            return Err(DbError::Logic(
                "расписание должно быть sleep/hibernate и назначено на будущее".to_string(),
            ));
        }
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO power_schedule(action, at_ms, created_ms) VALUES (?1, ?2, ?3)",
                params![action, at_ms, now_millis()],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Активные расписания питания.
    pub fn power_schedule_list(&self) -> Result<Vec<(i64, String, i64)>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, action, at_ms FROM power_schedule WHERE enabled = 1 ORDER BY at_ms",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Выключить расписание питания.
    pub fn remove_power_schedule(&self, id: i64) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute("UPDATE power_schedule SET enabled = 0 WHERE id = ?1", [id])
                .map(|changed| changed > 0)
                .map_err(DbError::from)
        })
    }

    /// Добавить локальный медиафайл в библиотеку.
    pub fn add_media_item(
        &self,
        id: &str,
        title: &str,
        uri: &str,
        kind: &str,
    ) -> Result<(), DbError> {
        if id.trim().is_empty() || title.trim().is_empty() || !["audio", "video"].contains(&kind) {
            return Err(DbError::Logic(
                "медиа требует id/title и тип audio/video".to_string(),
            ));
        }
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO media_library(id, title, uri, kind, added_ms) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET title=excluded.title, uri=excluded.uri, kind=excluded.kind",
                params![id, title, uri, kind, now_millis()],
            )?;
            Ok(())
        })
    }

    /// Локальная медиабиблиотека.
    pub fn media_library(&self) -> Result<Vec<(String, String, String, String)>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, title, uri, kind FROM media_library ORDER BY title COLLATE NOCASE",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Поставить элемент библиотеки в очередь воспроизведения.
    pub fn enqueue_media(&self, media_id: &str) -> Result<i64, DbError> {
        self.with_conn(|conn| {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM media_library WHERE id = ?1)",
                [media_id],
                |row| row.get(0),
            )?;
            if !exists {
                return Err(DbError::Logic(
                    "медиа отсутствует в локальной библиотеке".to_string(),
                ));
            }
            conn.execute(
                "INSERT INTO media_queue(media_id, added_ms) VALUES (?1, ?2)",
                params![media_id, now_millis()],
            )?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Прочитать следующий элемент очереди и удалить его атомарно.
    pub fn take_next_media(&self) -> Result<Option<MediaQueueItem>, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let row: Option<MediaQueueItem> = tx
                .query_row(
                    "SELECT q.position, m.id, m.title, m.uri, m.kind
                 FROM media_queue q JOIN media_library m ON m.id = q.media_id
                 ORDER BY q.position LIMIT 1",
                    [],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((position, ..)) = row {
                tx.execute("DELETE FROM media_queue WHERE position = ?1", [position])?;
                tx.commit()?;
                Ok(row)
            } else {
                tx.commit()?;
                Ok(None)
            }
        })
    }

    /// Прочитать первый элемент очереди, не изменяя её.
    pub fn peek_next_media(&self) -> Result<Option<MediaQueueItem>, DbError> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT q.position, m.id, m.title, m.uri, m.kind
             FROM media_queue q JOIN media_library m ON m.id = q.media_id
             ORDER BY q.position LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// Удалить элемент из очереди воспроизведения.
    pub fn remove_media_queue_item(&self, position: i64) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM media_queue WHERE position = ?1", [position])
                .map(|changed| changed > 0)
                .map_err(DbError::from)
        })
    }

    /// Удалить все неисполненные предпросмотры под корнем.
    pub fn forget_filesystem_preview(&self, token: &str) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM filesystem_previews WHERE token = ?1", [token])
                .map(|changed| changed > 0)
                .map_err(DbError::from)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_rejects_files_under_destination_and_duplicate_basenames() {
        let db = MemoryDb::open_in_memory().unwrap();
        let base = std::path::PathBuf::from(if cfg!(windows) { r"C:\root" } else { "/root" });
        let target = base.join("archive");
        let token = "preview-test";
        let nested = target.join("already-there.txt");
        assert!(db
            .create_filesystem_preview(
                token,
                &base.to_string_lossy(),
                &target.to_string_lossy(),
                &[nested.to_string_lossy().to_string()],
            )
            .is_err());
        let left = base.join("a").join("same.txt");
        let right = base.join("b").join("same.txt");
        assert!(db
            .create_filesystem_preview(
                token,
                &base.to_string_lossy(),
                &target.to_string_lossy(),
                &[
                    left.to_string_lossy().to_string(),
                    right.to_string_lossy().to_string()
                ],
            )
            .is_err());
    }

    #[test]
    fn move_journal_persists_intent_before_filesystem_mutation_and_can_be_recovered() {
        let db = MemoryDb::open_in_memory().unwrap();
        let token = "move-journal-test";
        db.begin_file_move(token).unwrap();
        let intent = serde_json::json!({"from": if cfg!(windows) { r"C:\root\a.txt" } else { "/root/a.txt" },
            "to": if cfg!(windows) { r"C:\root\archive\a.txt" } else { "/root/archive/a.txt" }});
        db.append_file_move_intent(token, &intent).unwrap();
        assert_eq!(
            db.file_move_operations(token).unwrap().unwrap(),
            vec![intent]
        );
        assert!(db.mark_file_move_recovered(token).unwrap());
        assert!(db.file_move_operations(token).unwrap().is_none());
    }

    #[test]
    fn preview_is_one_shot_and_durable_intent_is_claimed_before_commit() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let source = root.join("source.txt");
        let target = root.join("archive");
        std::fs::write(&source, "move me").unwrap();
        std::fs::create_dir(&target).unwrap();
        let db = MemoryDb::open_in_memory().unwrap();
        db.set_filesystem_root(&root.to_string_lossy(), true)
            .unwrap();
        let preview = db
            .create_filesystem_preview(
                "preview-one-shot",
                &root.to_string_lossy(),
                &target.to_string_lossy(),
                &[source.to_string_lossy().to_string()],
            )
            .unwrap();
        assert!(db.filesystem_preview(&preview.token).unwrap().is_some());
        assert!(db
            .claim_filesystem_preview(&preview.token)
            .unwrap()
            .is_some());
        assert!(db
            .claim_filesystem_preview(&preview.token)
            .unwrap()
            .is_none());
    }

    #[test]
    fn media_queue_remove_and_peek_do_not_consume_unplayed_item() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.add_media_item("media-1", "Track", "/tmp/track.mp3", "audio")
            .unwrap();
        let position = db.enqueue_media("media-1").unwrap();
        assert_eq!(db.peek_next_media().unwrap().unwrap().0, position);
        assert_eq!(db.peek_next_media().unwrap().unwrap().0, position);
        assert!(db.remove_media_queue_item(position).unwrap());
        assert!(db.peek_next_media().unwrap().is_none());
    }
}
