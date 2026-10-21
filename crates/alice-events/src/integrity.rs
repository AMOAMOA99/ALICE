//! Контроль целостности критических файлов (Этап 7, §5.5 ТЗ).
//!
//! Отслеживает изменения выбранных файлов/конфигураций по эталонным
//! контрольным суммам. Обнаружение изменения — это факт, а не угроза:
//! вывод (`IntegrityFinding`) отделяет «изменилось» от «плохо».
//!
//! Требование ТЗ: эталоны не должны меняться самим наблюдаемым процессом.
//! Манифест задаётся извне (отдельный файл/конфиг), а не из проверяемого
//! файла. Используется FNV-1a (64-бит) — этого достаточно для обнаружения
//! случайных/неожиданных изменений; это не криптографическая подпись и не
//! защита от умышленной подмены противника.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Отдельная запись манифеста.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    /// Путь к файлу.
    pub path: PathBuf,
    /// Ожидаемая контрольная сумма (FNV-1a 64-бит, hex).
    pub expected_hash: String,
}

/// Манифест эталонов.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IntegrityManifest {
    entries: BTreeMap<PathBuf, String>,
}

impl IntegrityManifest {
    /// Пустой манифест.
    pub fn new() -> Self {
        Self::default()
    }

    /// Добавить эталон.
    pub fn add(&mut self, path: impl Into<PathBuf>, expected_hash: impl Into<String>) -> &mut Self {
        self.entries.insert(path.into(), expected_hash.into());
        self
    }

    /// Записи.
    pub fn entries(&self) -> impl Iterator<Item = (&Path, &str)> {
        self.entries
            .iter()
            .map(|(path, hash)| (path.as_path(), hash.as_str()))
    }

    /// Число записей.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Пуст ли манифест.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Состояние файла.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    /// Контрольная сумма совпала.
    Ok,
    /// Содержимое изменилось.
    Changed,
    /// Файл отсутствует.
    Missing,
}

/// Результат проверки одного файла.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrityFinding {
    /// Путь.
    pub path: PathBuf,
    /// Состояние.
    pub state: FileState,
    /// Фактическая контрольная сумма (для Changed — новая, для Missing — пустая).
    pub actual_hash: String,
}

impl IntegrityFinding {
    /// Краткое описание для журнала.
    pub fn describe(&self) -> String {
        match self.state {
            FileState::Ok => format!("целостность в порядке: {}", self.path.display()),
            FileState::Changed => format!(
                "изменён файл: {} (ожидалось {}, фактически {})",
                self.path.display(),
                "…",
                self.actual_hash
            ),
            FileState::Missing => format!("отсутствует файл: {}", self.path.display()),
        }
    }
}

/// Монитор целостности.
pub struct IntegrityMonitor {
    manifest: IntegrityManifest,
}

impl IntegrityMonitor {
    /// Новый монитор по манифесту.
    pub fn new(manifest: IntegrityManifest) -> Self {
        Self { manifest }
    }

    /// Проверить все записи манифеста.
    pub fn check(&self) -> Vec<IntegrityFinding> {
        self.manifest
            .entries()
            .map(|(path, expected)| {
                let actual = if let Ok(bytes) = std::fs::read(path) {
                    format!("{:016x}", fnv1a(&bytes))
                } else {
                    String::new()
                };
                let state = if actual.is_empty() {
                    FileState::Missing
                } else if actual == expected {
                    FileState::Ok
                } else {
                    FileState::Changed
                };
                IntegrityFinding {
                    path: path.to_path_buf(),
                    state,
                    actual_hash: actual,
                }
            })
            .collect()
    }

    /// Только нарушенные записи.
    pub fn violations(&self) -> Vec<IntegrityFinding> {
        self.check()
            .into_iter()
            .filter(|finding| finding.state != FileState::Ok)
            .collect()
    }

    /// Число контролируемых файлов.
    pub fn len(&self) -> usize {
        self.manifest.len()
    }

    /// Пуст ли монитор.
    pub fn is_empty(&self) -> bool {
        self.manifest.is_empty()
    }
}

/// FNV-1a 64-бит.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use std::io::Write;

    fn hash_of(bytes: &[u8]) -> String {
        format!("{:016x}", fnv1a(bytes))
    }

    struct TempFile {
        path: PathBuf,
    }

    impl TempFile {
        fn new(name: &str, contents: &[u8]) -> Self {
            let dir = std::env::temp_dir().join("alice-integrity-test");
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(name);
            let mut file = std::fs::File::create(&path).expect("create");
            file.write_all(contents).expect("write");
            Self { path }
        }

        fn write(&self, contents: &[u8]) {
            let mut file = std::fs::File::create(&self.path).expect("open");
            file.write_all(contents).expect("write");
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[test]
    fn unchanged_file_passes() {
        let file = TempFile::new("a.conf", b"one");
        let mut manifest = IntegrityManifest::new();
        manifest.add(&file.path, hash_of(b"one"));
        let monitor = IntegrityMonitor::new(manifest);
        assert!(monitor.violations().is_empty());
    }

    #[test]
    fn changed_file_detected() {
        let file = TempFile::new("b.conf", b"one");
        let mut manifest = IntegrityManifest::new();
        manifest.add(&file.path, hash_of(b"one"));
        let monitor = IntegrityMonitor::new(manifest);
        file.write(b"two");
        let violations = monitor.violations();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].state, FileState::Changed);
        assert_eq!(violations[0].actual_hash, hash_of(b"two"));
    }

    #[test]
    fn missing_file_detected() {
        let missing = std::env::temp_dir()
            .join("alice-integrity-test")
            .join("never-exists.conf");
        let mut manifest = IntegrityManifest::new();
        manifest.add(&missing, hash_of(b"x"));
        let monitor = IntegrityMonitor::new(manifest);
        let violations = monitor.violations();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].state, FileState::Missing);
    }

    #[test]
    fn finding_describe_is_human_readable() {
        let file = TempFile::new("c.conf", b"one");
        let mut manifest = IntegrityManifest::new();
        manifest.add(&file.path, hash_of(b"one"));
        let monitor = IntegrityMonitor::new(manifest);
        assert!(monitor.check()[0].describe().contains("в порядке"));
        file.write(b"two");
        assert!(monitor.violations()[0].describe().contains("изменён"));
    }
}
