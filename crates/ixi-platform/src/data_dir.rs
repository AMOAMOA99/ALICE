//! Каталог данных пользователя.
//!
//! # Зачем он один
//!
//! `%LOCALAPPDATA%\IXI` — это пользовательская память (`memory.sqlite`),
//! модели (`runtime\`), состояние интерфейса (`ui-state.txt`), настройки
//! (`config\ixi.toml`) и обновления (`updates\`). Путь к нему собирали
//! одиннадцать подсистем, и каждая — по-своему: одна искала
//! `%LOCALAPPDATA%\IXI`, другая `%LOCALAPPDATA%\IXI\runtime`, третья и вовсе
//! собирала строку руками. Разночтение стоило данных: каталог переехал
//! вместе с названием проекта, а `memory.sqlite` и полтора десятка гигабайт
//! моделей остались позади — приложение начинало с нуля, не спрашивая.
//!
//! Теперь путь считается здесь, единственный раз, и переезд прежнего
//! каталога выполняется здесь же.
//!
//! # Переезд
//!
//! Прежний каталог (`ALICE`) переносится в новый (`IXI`) целиком, переименованием
//! каталога, а не копированием: файлов там десятки гигабайт, и копия заняла бы
//! место вдвое. Переименование атомарно и мгновенно, пока каталог не открыт
//! другим процессом.
//!
//! Если переименование не вышло (модель синтеза держит файлы), приложение
//! продолжает работать с прежним каталогом: потеря данных недопустима,
//! неудобный путь — допустим. Следующая попытка будет при следующем запуске.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Имя каталога данных.
pub const DATA_DIR_NAME: &str = "IXI";

/// Переменная, переопределяющая каталог данных.
///
/// Пустая или не заданная — обычное поведение (`%LOCALAPPDATA%\IXI`).
/// Заданная — данные лежат там, где сказано, и переезд прежнего каталога не
/// выполняется.
pub const DATA_DIR_ENV: &str = "IXI_DATA_DIR";

/// Прежнее имя каталога — до переименования проекта.
pub const LEGACY_DATA_DIR_NAME: &str = "ALICE";

/// Что сделано с прежним каталогом.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Migration {
    /// Переносить нечего: прежнего каталога нет.
    Nothing,
    /// Прежний каталог перенесён в новый.
    Moved {
        /// Откуда перенесли.
        from: PathBuf,
        /// Куда перенесли.
        to: PathBuf,
    },
    /// Новый каталог уже был — данные в нём, прежний остался как есть.
    BothExist {
        /// Прежний каталог, который остался на месте.
        legacy: PathBuf,
    },
    /// Перенос не удался; работаем с прежним каталогом.
    Failed {
        /// Прежний каталог.
        from: PathBuf,
        /// Куда пытались перенести.
        to: PathBuf,
        /// Причина, как её вернул операционная система.
        reason: String,
    },
}

impl Migration {
    /// Перенесён ли прежний каталог.
    pub fn moved(&self) -> bool {
        matches!(self, Self::Moved { .. })
    }

    /// Есть ли проблема, о которой стоит сказать пользователю.
    pub fn is_problem(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }
}

/// Базовый каталог профиля пользователя.
///
/// Тот же, что и у системы: `%LOCALAPPDATA%` на Windows, `$XDG_DATA_HOME`
/// (или `~/.local/share`) на Linux.
fn base() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
            .unwrap_or_else(std::env::temp_dir)
    }
}

/// Каталог данных: `%LOCALAPPDATA%\IXI`.
///
/// Если прежний каталог ещё не переехал, а нового нет, вернётся прежний —
/// чтобы данные не пропали, даже если перенос не удался.
pub fn data_dir() -> PathBuf {
    // Явное переопределение — для разработки и для машин, где данные должны
    // лежать рядом с проектом, а не в профиле пользователя. Переменная важнее
    // всего остального: она говорит «здесь», и никакой переезд тут не
    // срабатывает — данные уже там, где человек их положил.
    if let Some(custom) = std::env::var_os(DATA_DIR_ENV) {
        let path = PathBuf::from(custom);
        if !path.as_os_str().is_empty() {
            return path;
        }
    }
    let current = base().join(DATA_DIR_NAME);
    if current.exists() {
        return current;
    }
    let legacy = legacy_data_dir();
    if !legacy.is_dir() {
        return current;
    }
    match migration() {
        // Перенос не вышел — продолжаем на прежнем каталоге.
        Migration::Failed { .. } => legacy,
        _ => current,
    }
}

/// Прежний каталог данных: `%LOCALAPPDATA%\ALICE`.
pub fn legacy_data_dir() -> PathBuf {
    base().join(LEGACY_DATA_DIR_NAME)
}

/// Что сделано с прежним каталогом.
///
/// Проверка выполняется один раз за процесс: переименование каталога на
/// Windows падает, если файлы открыты другим процессом, и повторять попытку
/// на каждом обращении — значит сыпать предупреждениями.
pub fn migration() -> &'static Migration {
    static MIGRATION: OnceLock<Migration> = OnceLock::new();
    MIGRATION.get_or_init(move_legacy)
}

/// Перенести прежний каталог в новый.
fn move_legacy() -> Migration {
    move_legacy_into(&legacy_data_dir(), &base().join(DATA_DIR_NAME))
}

/// Перенести прежний каталог в новый.
///
/// Если новый каталог уже есть — ничего не трогаем: данные в нём, а прежний
/// пользователь удалит сам. Если переименование не вышло (файлы открыты другим
/// процессом) — остаёмся на прежнем каталоге: потеря данных недопустима,
/// неудобный путь допустим.
fn move_legacy_into(legacy: &Path, current: &Path) -> Migration {
    if !legacy.is_dir() {
        return Migration::Nothing;
    }
    if current.exists() {
        tracing::warn!(
            legacy = %legacy.display(),
            "прежний каталог данных остался на месте: новый уже существует"
        );
        return Migration::BothExist {
            legacy: legacy.to_path_buf(),
        };
    }
    match std::fs::rename(legacy, current) {
        Ok(()) => {
            tracing::info!(
                from = %legacy.display(),
                to = %current.display(),
                "каталог данных перенесён под новым именем"
            );
            Migration::Moved {
                from: legacy.to_path_buf(),
                to: current.to_path_buf(),
            }
        }
        Err(error) => {
            tracing::warn!(
                from = %legacy.display(),
                to = %current.display(),
                %error,
                "перенос каталога данных не удался: работаем с прежним"
            );
            Migration::Failed {
                from: legacy.to_path_buf(),
                to: current.to_path_buf(),
                reason: error.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_dir_is_named_after_the_project() {
        assert_eq!(DATA_DIR_NAME, "IXI");
        assert_eq!(LEGACY_DATA_DIR_NAME, "ALICE");
    }

    #[test]
    fn the_data_dir_sits_in_the_user_profile() {
        let dir = data_dir();
        assert!(
            dir.ends_with(DATA_DIR_NAME),
            "каталог данных должен называться {DATA_DIR_NAME}: {}",
            dir.display()
        );
    }

    /// Прежний каталог переносится переименованием: копия пятнадцати гигабайт
    /// моделей заняла бы место вдвое и заняла бы минуты.
    #[test]
    fn the_legacy_directory_is_renamed_and_its_data_survives() {
        let root = tempfile::tempdir().expect("каталог");
        let legacy = root.path().join("ALICE");
        let current = root.path().join("IXI");
        std::fs::create_dir_all(legacy.join("runtime")).expect("каталог");
        std::fs::write(legacy.join("memory.sqlite"), b"db").expect("файл");

        let outcome = move_legacy_into(&legacy, &current);
        assert!(outcome.moved(), "{outcome:?}");
        assert!(!legacy.exists(), "прежний каталог должен исчезнуть");
        assert!(
            current.join("memory.sqlite").is_file(),
            "данные должны уцелеть"
        );
        assert!(current.join("runtime").is_dir(), "модели должны уцелеть");
    }

    /// Новый каталог не перезаписывается: данные в нём уже пользовательские.
    #[test]
    fn an_existing_data_directory_is_never_overwritten() {
        let root = tempfile::tempdir().expect("каталог");
        let legacy = root.path().join("ALICE");
        let current = root.path().join("IXI");
        std::fs::create_dir_all(&legacy).expect("каталог");
        std::fs::create_dir_all(&current).expect("каталог");
        std::fs::write(legacy.join("memory.sqlite"), b"old").expect("файл");
        std::fs::write(current.join("memory.sqlite"), b"new").expect("файл");

        let outcome = move_legacy_into(&legacy, &current);
        assert!(
            matches!(outcome, Migration::BothExist { .. }),
            "{outcome:?}"
        );
        assert!(
            legacy.join("memory.sqlite").is_file(),
            "прежние данные не тронуты"
        );
        assert_eq!(
            std::fs::read(current.join("memory.sqlite")).expect("чтение"),
            b"new",
            "текущие данные не тронуты"
        );
    }

    /// Переносить нечего — обычное состояние свежей установки.
    #[test]
    fn nothing_to_migrate_is_not_a_problem() {
        let root = tempfile::tempdir().expect("каталог");
        let outcome = move_legacy_into(&root.path().join("ALICE"), &root.path().join("IXI"));
        assert_eq!(outcome, Migration::Nothing);
        assert!(!outcome.is_problem());
    }
}
