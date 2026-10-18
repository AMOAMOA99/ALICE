//! Файловый сервис с жёсткой песочницей.
//!
//! Общий для обеих платформ: работа с файлами не должна отличаться между
//! Windows и Linux в части правил безопасности. Все пути приводятся к
//! каноническому виду и обязаны лежать внутри корня песочницы; переход вверх по
//! дереву (`..`) запрещён outright, а не «после нормализации». Чтение
//! ограничено сверху.

use std::path::{Component, Path, PathBuf};

use crate::error::{path_error, PlatformError, Result};
use crate::traits::{FileEntry, FileService};

/// Файловый сервис, ограниченный каталогом-корнем.
#[derive(Clone, Debug)]
pub struct SandboxFileService {
    root: PathBuf,
    max_read: u64,
}

impl SandboxFileService {
    /// Создать сервис: корень создаётся, если его нет, и канонизируется.
    ///
    /// `max_read` — верхний предел размера читаемого файла в байтах.
    pub fn new(root: impl Into<PathBuf>, max_read: u64) -> Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(&root).map_err(|error| path_error(&root, error))?;
        let root = root
            .canonicalize()
            .map_err(|error| path_error(&root, error))?;
        Ok(Self { root, max_read })
    }

    /// Корень песочницы в каноническом виде.
    pub fn canonical_root(&self) -> &Path {
        &self.root
    }

    /// Присоединить относительный путь к корню, отвергнув переход вверх.
    fn join(&self, path: &Path) -> Result<PathBuf> {
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        };
        for component in candidate.components() {
            // Важно: у verbatim-путей Windows (`\\?\…`) `..` приходит как
            // обычный компонент, а не как `Component::ParentDir`, поэтому
            // проверяются оба варианта.
            if matches!(component, Component::ParentDir) || component.as_os_str() == ".." {
                return Err(PlatformError::denied(format!(
                    "путь выходит за пределы песочницы: {}",
                    crate::error::display_path(path)
                )));
            }
        }
        Ok(candidate)
    }

    /// Проверить, что путь (или его ближайший существующий предок) внутри корня.
    ///
    /// Проверка идёт по ближайшему существующему предку намеренно: на Windows
    /// пути с префиксом `\\?\` лексически схлопывают `..` ещё на этапе
    /// `join`, поэтому компонент `ParentDir` может отсутствовать, а цель — уже
    /// за пределами песочницы. Кроме того, для записи это позволяет отказать
    /// **до** создания каталогов.
    fn check_inside(&self, candidate: &Path, original: &Path) -> Result<()> {
        let mut current = candidate.to_path_buf();
        loop {
            if current.exists() {
                let resolved = current
                    .canonicalize()
                    .map_err(|error| path_error(&current, error))?;
                if resolved.starts_with(&self.root) {
                    return Ok(());
                }
                return Err(PlatformError::denied(format!(
                    "путь вне песочницы: {}",
                    crate::error::display_path(original)
                )));
            }
            match current.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => current = parent.to_path_buf(),
                _ => {
                    return Err(PlatformError::not_found(crate::error::display_path(
                        original,
                    )))
                }
            }
        }
    }

    /// Разрешить путь, который уже существует.
    fn resolve_existing(&self, path: &Path) -> Result<PathBuf> {
        let candidate = self.join(path)?;
        self.check_inside(&candidate, path)?;
        let resolved = candidate
            .canonicalize()
            .map_err(|error| path_error(&candidate, error))?;
        if !resolved.starts_with(&self.root) {
            return Err(PlatformError::denied(format!(
                "путь вне песочницы: {}",
                crate::error::display_path(&resolved)
            )));
        }
        Ok(resolved)
    }

    /// Разрешить путь для записи (каталоги создаются внутри песочницы).
    fn resolve_for_write(&self, path: &Path) -> Result<PathBuf> {
        let candidate = self.join(path)?;
        // Отказ до любых изменений на диске.
        self.check_inside(&candidate, path)?;
        let parent = candidate
            .parent()
            .ok_or_else(|| PlatformError::invalid("у пути нет каталога назначения"))?;
        std::fs::create_dir_all(parent).map_err(|error| path_error(parent, error))?;
        let parent = parent
            .canonicalize()
            .map_err(|error| path_error(parent, error))?;
        if !parent.starts_with(&self.root) {
            return Err(PlatformError::denied(format!(
                "путь вне песочницы: {}",
                crate::error::display_path(&parent)
            )));
        }
        let name = candidate
            .file_name()
            .ok_or_else(|| PlatformError::invalid("у пути нет имени файла"))?;
        Ok(parent.join(name))
    }
}

impl FileService for SandboxFileService {
    fn root(&self) -> &Path {
        &self.root
    }

    fn read_text(&self, path: &Path, max_bytes: u64) -> Result<String> {
        let resolved = self.resolve_existing(path)?;
        let metadata =
            std::fs::metadata(&resolved).map_err(|error| path_error(&resolved, error))?;
        if metadata.is_dir() {
            return Err(PlatformError::invalid(format!(
                "это каталог, а не файл: {}",
                crate::error::display_path(&resolved)
            )));
        }
        let limit = max_bytes.min(self.max_read);
        if metadata.len() > limit {
            return Err(PlatformError::denied(format!(
                "файл больше предела чтения: {} > {} байт",
                metadata.len(),
                limit
            )));
        }
        let bytes = std::fs::read(&resolved).map_err(|error| path_error(&resolved, error))?;
        if bytes.len() as u64 > limit {
            return Err(PlatformError::denied(format!(
                "файл больше предела чтения: {} > {} байт",
                bytes.len(),
                limit
            )));
        }
        String::from_utf8(bytes).map_err(|error| {
            PlatformError::failed(format!(
                "файл не является текстом UTF-8: {} ({error})",
                crate::error::display_path(&resolved)
            ))
        })
    }

    fn write_text(&self, path: &Path, text: &str) -> Result<PathBuf> {
        let resolved = self.resolve_for_write(path)?;
        std::fs::write(&resolved, text).map_err(|error| path_error(&resolved, error))?;
        Ok(resolved)
    }

    fn list(&self, dir: &Path) -> Result<Vec<FileEntry>> {
        let resolved = self.resolve_existing(dir)?;
        let mut entries = Vec::new();
        let reader = std::fs::read_dir(&resolved).map_err(|error| path_error(&resolved, error))?;
        for entry in reader {
            let entry = entry.map_err(|error| path_error(&resolved, error))?;
            let path = entry.path();
            let metadata = entry.metadata().map_err(|error| path_error(&path, error))?;
            entries.push(FileEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                path,
                is_dir: metadata.is_dir(),
                size: if metadata.is_dir() { 0 } else { metadata.len() },
            });
        }
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(entries)
    }

    fn exists(&self, path: &Path) -> bool {
        self.resolve_existing(path).is_ok()
    }

    fn remove(&self, path: &Path) -> Result<()> {
        let resolved = self.resolve_existing(path)?;
        let metadata =
            std::fs::metadata(&resolved).map_err(|error| path_error(&resolved, error))?;
        if metadata.is_dir() {
            return Err(PlatformError::denied(format!(
                "удаление каталогов не поддерживается: {}",
                crate::error::display_path(&resolved)
            )));
        }
        std::fs::remove_file(&resolved).map_err(|error| path_error(&resolved, error))
    }

    fn metadata(&self, path: &Path) -> Result<FileEntry> {
        let resolved = self.resolve_existing(path)?;
        let metadata =
            std::fs::metadata(&resolved).map_err(|error| path_error(&resolved, error))?;
        let name = resolved
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(FileEntry {
            name,
            path: resolved,
            is_dir: metadata.is_dir(),
            size: if metadata.is_dir() { 0 } else { metadata.len() },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(max_read: u64) -> (tempfile::TempDir, SandboxFileService) {
        let temporary = tempfile::tempdir().expect("каталог");
        let service = SandboxFileService::new(temporary.path(), max_read).expect("сервис");
        (temporary, service)
    }

    #[test]
    fn write_read_list_metadata_and_remove_roundtrip() {
        let (_temporary, files) = service(1024);
        let written = files
            .write_text(Path::new("notes/one.txt"), "привет")
            .expect("запись");
        assert_eq!(
            files.read_text(Path::new("notes/one.txt"), 64).unwrap(),
            "привет"
        );
        assert!(files.exists(Path::new("notes/one.txt")));

        let entries = files.list(Path::new("notes")).expect("перечень");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "one.txt");
        assert_eq!(entries[0].size, "привет".len() as u64);

        let metadata = files
            .metadata(Path::new("notes/one.txt"))
            .expect("сведения");
        assert!(!metadata.is_dir);
        assert_eq!(metadata.path, written);

        files.remove(Path::new("notes/one.txt")).expect("удаление");
        assert!(!files.exists(Path::new("notes/one.txt")));
    }

    #[test]
    fn parent_directory_traversal_is_denied() {
        let (_temporary, files) = service(1024);
        let error = files
            .read_text(Path::new("../secret.txt"), 64)
            .expect_err("переход вверх запрещён");
        assert!(matches!(error, PlatformError::Denied(_)), "{error}");

        let error = files
            .write_text(Path::new("../../escape.txt"), "нет")
            .expect_err("запись вверх запрещена");
        assert!(matches!(error, PlatformError::Denied(_)), "{error}");
    }

    #[test]
    fn absolute_path_outside_sandbox_is_denied() {
        let (temporary, files) = service(1024);
        let outside = temporary
            .path()
            .parent()
            .expect("родитель")
            .join("outside.txt");
        std::fs::write(&outside, "внешний").expect("подготовка");
        let error = files
            .read_text(&outside, 64)
            .expect_err("внешний путь запрещён");
        assert!(matches!(error, PlatformError::Denied(_)), "{error}");
        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn read_limit_is_enforced_before_and_after_reading() {
        let (_temporary, files) = service(8);
        files
            .write_text(Path::new("big.txt"), "0123456789")
            .expect("запись");
        let error = files
            .read_text(Path::new("big.txt"), 64)
            .expect_err("сервисный предел 8 байт");
        assert!(matches!(error, PlatformError::Denied(_)), "{error}");
    }

    #[test]
    fn caller_can_lower_the_read_limit() {
        let (_temporary, files) = service(1024);
        files
            .write_text(Path::new("a.txt"), "0123456789")
            .expect("запись");
        let error = files
            .read_text(Path::new("a.txt"), 4)
            .expect_err("предел вызывающего");
        assert!(matches!(error, PlatformError::Denied(_)), "{error}");
    }

    #[test]
    fn reading_a_directory_is_rejected() {
        let (_temporary, files) = service(1024);
        files
            .write_text(Path::new("dir/inner.txt"), "x")
            .expect("запись");
        let error = files
            .read_text(Path::new("dir"), 64)
            .expect_err("каталог не читается как файл");
        assert!(
            matches!(error, PlatformError::InvalidArgument(_)),
            "{error}"
        );
    }

    #[test]
    fn removing_a_directory_is_rejected() {
        let (_temporary, files) = service(1024);
        files
            .write_text(Path::new("dir/inner.txt"), "x")
            .expect("запись");
        let error = files
            .remove(Path::new("dir"))
            .expect_err("каталог не удаляем");
        assert!(matches!(error, PlatformError::Denied(_)), "{error}");
    }

    #[test]
    fn missing_file_is_reported_as_not_found() {
        let (_temporary, files) = service(1024);
        let error = files
            .read_text(Path::new("none.txt"), 64)
            .expect_err("файла нет");
        assert!(matches!(error, PlatformError::NotFound(_)), "{error}");
    }

    #[test]
    fn listing_is_sorted_for_determinism() {
        let (_temporary, files) = service(1024);
        for name in ["c.txt", "a.txt", "b.txt"] {
            files.write_text(Path::new(name), "x").expect("запись");
        }
        let names: Vec<String> = files
            .list(Path::new("."))
            .expect("перечень")
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, vec!["a.txt", "b.txt", "c.txt"]);
    }
}
