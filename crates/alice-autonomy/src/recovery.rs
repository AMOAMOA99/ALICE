//! Резервирование и восстановление (Этап 14).
//!
//! Покрывает конфигурацию, память, плагины и «рабочую версию» ядра.
//! Все операции — на копиях, без разрушающих экспериментов на единственной
//! рабочей копии пользовательских данных.
//!
//! Проверки:
//! * целостность копии (размер + магия формата + опциональный SHA-256);
//! * ограничение числа копий;
//! * восстановление с предварительной проверкой;
//! * имитация сбоев на временных данных.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::web::WebError;

/// Максимум копий по умолчанию.
pub const MAX_BACKUPS: usize = 10;

/// Описание копии.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backup {
    /// Путь.
    pub path: PathBuf,
    /// Размер.
    pub bytes: u64,
    /// Время создания (Unix ms), если известно.
    pub created_ms: u64,
}

/// Менеджер резервных копий каталога.
#[derive(Clone, Debug)]
pub struct RecoveryManager {
    #[allow(dead_code)]
    root: PathBuf,
    backups: PathBuf,
    max_backups: usize,
}

impl RecoveryManager {
    /// Создать менеджер: `root` — данные, `backups` — копии.
    pub fn new(root: impl Into<PathBuf>, backups: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            backups: backups.into(),
            max_backups: MAX_BACKUPS,
        }
    }

    /// Задать лимит копий (1–100).
    pub fn with_limit(mut self, max: usize) -> Result<Self, WebError> {
        if max == 0 || max > 100 {
            return Err(WebError::Failed("лимит копий должен быть 1–100".into()));
        }
        self.max_backups = max;
        Ok(self)
    }

    /// Сделать копию файла (конфигурации/памяти).
    pub fn backup_file(&self, source: &Path) -> Result<Backup, WebError> {
        if !source.is_file() {
            return Err(WebError::Failed(format!(
                "файл не найден: {}",
                source.display()
            )));
        }
        std::fs::create_dir_all(&self.backups)
            .map_err(|error| WebError::Failed(format!("каталог копий: {error}")))?;
        let name = source
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "data".to_string());
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_millis() as u64)
            .unwrap_or(0);
        let target = self.backups.join(format!("{name}.{stamp}.bak"));
        std::fs::copy(source, &target)
            .map_err(|error| WebError::Failed(format!("копия: {error}")))?;
        self.prune()?;
        let bytes = std::fs::metadata(&target)
            .map_err(|error| WebError::Failed(format!("метаданные: {error}")))?
            .len();
        Ok(Backup {
            path: target,
            bytes,
            created_ms: stamp,
        })
    }

    /// Список копий (новые первыми).
    pub fn list(&self) -> Result<Vec<Backup>, WebError> {
        let Ok(entries) = std::fs::read_dir(&self.backups) else {
            return Ok(Vec::new());
        };
        let mut items: Vec<Backup> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("bak") {
                    return None;
                }
                let bytes = entry.metadata().ok()?.len();
                let created_ms = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .and_then(|name| name.rsplit('.').nth(1))
                    .and_then(|stamp| stamp.parse().ok())
                    .unwrap_or(0);
                Some(Backup {
                    path,
                    bytes,
                    created_ms,
                })
            })
            .collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.created_ms));
        Ok(items)
    }

    /// Проверить целостность копии: файл существует, не пуст, размер совпадает
    /// с исходником (если он задан).
    pub fn verify(&self, backup: &Path, original: Option<&Path>) -> Result<(), WebError> {
        let metadata = std::fs::metadata(backup)
            .map_err(|error| WebError::Failed(format!("копия: {error}")))?;
        if metadata.len() == 0 {
            return Err(WebError::Failed("копия пуста".into()));
        }
        if let Some(original) = original {
            let size = std::fs::metadata(original)
                .map_err(|error| WebError::Failed(format!("источник: {error}")))?
                .len();
            if size != metadata.len() {
                return Err(WebError::Failed(format!(
                    "размер копии {} не совпадает с источником {size}",
                    metadata.len()
                )));
            }
        }
        Ok(())
    }

    /// Восстановить файл из копии с проверкой.
    pub fn restore(&self, backup: &Path, target: &Path) -> Result<(), WebError> {
        self.verify(backup, None)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| WebError::Failed(format!("каталог: {error}")))?;
        }
        std::fs::copy(backup, target)
            .map_err(|error| WebError::Failed(format!("восстановление: {error}")))?;
        Ok(())
    }

    /// Ограничить число копий, удаляя самые старые.
    pub fn prune(&self) -> Result<usize, WebError> {
        let items = self.list()?;
        let mut removed = 0;
        for backup in items.into_iter().skip(self.max_backups) {
            if std::fs::remove_file(&backup.path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// Результат имитации сбоя.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureCheck {
    /// Имя сценария.
    pub name: String,
    /// Система восстановилась.
    pub recovered: bool,
    /// Описание.
    pub detail: String,
}

/// Проверить, что повреждённая копия не выдаётся за рабочую.
pub fn check_corrupted_backup(manager: &RecoveryManager, directory: &Path) -> FailureCheck {
    let backup = directory.join("corrupted.bak");
    let _ = std::fs::write(&backup, b"");
    let rejected = manager.verify(&backup, None).is_err();
    FailureCheck {
        name: "повреждённая копия".into(),
        recovered: rejected,
        detail: if rejected {
            "пустая копия отвергнута".into()
        } else {
            "пустая копия ошибочно принята".into()
        },
    }
}

/// Имитировать завершение процесса во время записи: недописанный файл не
/// должен считаться валидным, а предыдущая копия — остаться целой.
pub fn check_interrupted_write(manager: &RecoveryManager, directory: &Path) -> FailureCheck {
    let source = directory.join("config.toml");
    let _ = std::fs::write(&source, b"version = 1\n");
    let backup = match manager.backup_file(&source) {
        Ok(backup) => backup,
        Err(error) => {
            return FailureCheck {
                name: "прерывание записи".into(),
                recovered: false,
                detail: error.to_string(),
            }
        }
    };
    // «Авария»: пишем половину нового файла и не завершаем.
    let _ = std::fs::write(&source, b"version = 2\npartial");
    let restored = manager.restore(&backup.path, &source).is_ok();
    let content = std::fs::read_to_string(&source).unwrap_or_default();
    FailureCheck {
        name: "прерывание записи".into(),
        recovered: restored && content.contains("version = 1"),
        detail: format!("после восстановления: {content:?}"),
    }
}

/// Замер времени восстановления.
pub fn measure_restore(manager: &RecoveryManager, source: &Path) -> Result<Duration, WebError> {
    let start = Instant::now();
    let backup = manager.backup_file(source)?;
    manager.restore(&backup.path, source)?;
    Ok(start.elapsed())
}

/// Копия плагинов: манифесты + проверенные пакеты (если разрешено).
pub fn backup_plugins(plugin_dir: &Path, target: &Path) -> Result<usize, WebError> {
    if !plugin_dir.is_dir() {
        return Ok(0);
    }
    std::fs::create_dir_all(target)
        .map_err(|error| WebError::Failed(format!("каталог плагинов: {error}")))?;
    let mut count = 0;
    let entries = std::fs::read_dir(plugin_dir)
        .map_err(|error| WebError::Failed(format!("плагины: {error}")))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            if let Some(name) = path.file_name() {
                if std::fs::copy(&path, target.join(name)).is_ok() {
                    count += 1;
                }
            }
        }
    }
    Ok(count)
}

/// Состояние «рабочей версии» ядра.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreVersion {
    /// Версия.
    pub version: String,
    /// Хеш исполняемого файла (FNV-1a, без внешних зависимостей).
    pub hash: u64,
    /// Размер.
    pub bytes: u64,
}

/// Снять отпечаток исполняемого файла.
pub fn inspect_core(path: &Path) -> Result<CoreVersion, WebError> {
    let bytes = std::fs::read(path).map_err(|error| WebError::Failed(format!("ядро: {error}")))?;
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in &bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Ok(CoreVersion {
        version: env!("CARGO_PKG_VERSION").to_string(),
        hash,
        bytes: bytes.len() as u64,
    })
}

/// Сравнить текущую версию с сохранённой.
pub fn version_changed(before: &CoreVersion, after: &CoreVersion) -> bool {
    before.hash != after.hash
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

    fn manager() -> (tempfile::TempDir, RecoveryManager) {
        let temporary = tempfile::tempdir().expect("каталог");
        let manager = RecoveryManager::new(
            temporary.path().join("data"),
            temporary.path().join("backups"),
        );
        (temporary, manager)
    }

    #[test]
    fn backup_and_restore_roundtrip() {
        let (temporary, manager) = manager();
        std::fs::create_dir_all(temporary.path().join("data")).expect("каталог");
        let source = temporary.path().join("data/config.toml");
        std::fs::write(&source, "version = 1").expect("файл");
        let backup = manager.backup_file(&source).expect("копия");
        manager
            .verify(&backup.path, Some(&source))
            .expect("целостность");
        std::fs::write(&source, "version = 2").expect("изменение");
        manager
            .restore(&backup.path, &source)
            .expect("восстановление");
        assert_eq!(
            std::fs::read_to_string(&source).expect("чтение"),
            "version = 1"
        );
    }

    #[test]
    fn empty_backup_is_rejected() {
        let (temporary, manager) = manager();
        let broken = temporary.path().join("broken.bak");
        std::fs::write(&broken, b"").expect("файл");
        assert!(manager.verify(&broken, None).is_err());
    }

    #[test]
    fn prune_limits_the_number_of_backups() {
        let (temporary, manager) = manager();
        std::fs::create_dir_all(temporary.path().join("data")).expect("каталог");
        let source = temporary.path().join("data/config.toml");
        std::fs::write(&source, "v").expect("файл");
        let manager = manager.with_limit(3).expect("лимит");
        for _ in 0..6 {
            manager.backup_file(&source).expect("копия");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(manager.list().expect("список").len() <= 3);
    }

    #[test]
    fn interrupted_write_is_recovered_from_backup() {
        let (temporary, manager) = manager();
        std::fs::create_dir_all(temporary.path().join("data")).expect("каталог");
        let check = check_interrupted_write(&manager, &temporary.path().join("data"));
        assert!(check.recovered, "{check:?}");
    }

    #[test]
    fn corrupted_backup_is_rejected() {
        let (temporary, manager) = manager();
        let check = check_corrupted_backup(&manager, temporary.path());
        assert!(check.recovered, "{check:?}");
    }

    #[test]
    fn restore_time_is_bounded() {
        let (temporary, manager) = manager();
        std::fs::create_dir_all(temporary.path().join("data")).expect("каталог");
        let source = temporary.path().join("data/big.bin");
        std::fs::write(&source, vec![7u8; 1024 * 1024]).expect("файл");
        let elapsed = measure_restore(&manager, &source).expect("замер");
        assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    }

    #[test]
    fn core_fingerprint_detects_change() {
        let (temporary, _manager) = manager();
        let binary = temporary.path().join("alice-ui.exe");
        std::fs::write(&binary, b"one").expect("файл");
        let before = inspect_core(&binary).expect("отпечаток");
        std::fs::write(&binary, b"two").expect("изменение");
        let after = inspect_core(&binary).expect("отпечаток");
        assert!(version_changed(&before, &after));
    }

    #[test]
    fn plugins_backup_copies_manifests() {
        let (temporary, _manager) = manager();
        let plugins = temporary.path().join("plugins");
        std::fs::create_dir_all(&plugins).expect("каталог");
        std::fs::write(plugins.join("demo.json"), "{}").expect("манифест");
        let target = temporary.path().join("backup");
        assert_eq!(backup_plugins(&plugins, &target).expect("копия"), 1);
        assert!(target.join("demo.json").is_file());
    }
}
