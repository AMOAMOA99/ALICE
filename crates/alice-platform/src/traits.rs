//! Общие контракты системных адаптеров (Шаг 11.1).
//!
//! Здесь нет ни одной платформенной подробности: контракты описывают *что*
//! система умеет, а *как* это делается — дело адаптера (`windows`, `linux`).
//! Именно это требование формулирует критерий Этапа 11: «основные контракты
//! ядра одинаковы на Windows и Linux, а специфичные возможности предоставляются
//! через платформенные адаптеры».
//!
//! Возможности, существующие только в одной ОС (системные службы, журналы),
//! описаны отдельными трейтами [`ServiceControl`] и [`LogService`]: вторая
//! платформа реализует их как `Unsupported`, что честно и видно вызывающему.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::capabilities::{OsKind, PlatformCapabilities};
use crate::error::{PlatformError, Result};

/// Описание одного контракта из списка Шага 11.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contract {
    /// Имя трейта в коде (стабильный идентификатор).
    pub id: &'static str,
    /// Формулировка спецификации.
    pub spec_name: &'static str,
    /// Что контракт покрывает.
    pub description: &'static str,
}

/// Контракты Шага 11.1 — в порядке спецификации.
pub const CONTRACTS: [Contract; 8] = [
    Contract {
        id: "AppService",
        spec_name: "приложения",
        description: "запуск приложений и перечень зарегистрированных приложений",
    },
    Contract {
        id: "ProcessService",
        spec_name: "процессы",
        description: "перечисление процессов, сведения о процессе, завершение",
    },
    Contract {
        id: "WindowService",
        spec_name: "окна",
        description: "перечисление окон, активное окно, вывод окна на передний план",
    },
    Contract {
        id: "FileService",
        spec_name: "файлы",
        description: "чтение, запись, перечень, удаление — в границах песочницы",
    },
    Contract {
        id: "AudioService",
        spec_name: "аудио",
        description: "громкость и режим «без звука»",
    },
    Contract {
        id: "SystemInfoService",
        spec_name: "системная информация",
        description: "ОС, узел, процессоры, память, накопители, время работы",
    },
    Contract {
        id: "NetworkService",
        spec_name: "сеть",
        description: "проверка доступности TCP-порта, имя узла",
    },
    Contract {
        id: "RemoteHostService",
        spec_name: "удалённые хосты",
        description: "реестр хостов, состояние соединения, предопределённые операции",
    },
];

/// Перечень контрактов Шага 11.1 (для машинной проверки чек-листа).
pub fn contract_surface() -> &'static [Contract] {
    &CONTRACTS
}

/// Зарегистрированное приложение.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInfo {
    /// Идентификатор в реестре приложений.
    pub id: String,
    /// Читаемое имя.
    pub name: String,
    /// Программа, которая будет запущена.
    pub program: PathBuf,
}

/// Запрос на запуск приложения.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchRequest {
    /// Идентификатор из реестра приложений.
    pub app: String,
    /// Дополнительные аргументы (передаются программе напрямую, без оболочки).
    pub args: Vec<String>,
    /// Рабочий каталог.
    pub working_dir: Option<PathBuf>,
    /// Дождаться завершения и вернуть код возврата.
    pub wait: bool,
}

impl LaunchRequest {
    /// Запрос на запуск приложения по идентификатору.
    pub fn new(app: impl Into<String>) -> Self {
        Self {
            app: app.into(),
            ..Self::default()
        }
    }

    /// Добавить аргумент.
    pub fn with_arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Дождаться завершения процесса.
    pub fn waiting(mut self) -> Self {
        self.wait = true;
        self
    }
}

/// Результат запуска приложения.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchOutcome {
    /// Идентификатор запущенного процесса.
    pub pid: u32,
    /// Код возврата, если запрошено ожидание.
    pub exit_code: Option<i32>,
}

/// Сведения о процессе.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessInfo {
    /// Идентификатор процесса.
    pub pid: u32,
    /// Имя процесса.
    pub name: String,
    /// Исполняемый файл, если доступен.
    pub executable: Option<PathBuf>,
    /// Занятая память, байт.
    pub memory_bytes: u64,
    /// Родительский процесс.
    pub parent: Option<u32>,
}

/// Сведения об окне.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    /// Идентификатор окна в терминах платформы.
    pub id: u64,
    /// Заголовок.
    pub title: String,
    /// Процесс-владелец, если известен.
    pub process_id: Option<u32>,
    /// Окно видимо?
    pub visible: bool,
    /// Окно активно?
    pub active: bool,
}

/// Запись файловой системы.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    /// Имя (последний компонент пути).
    pub name: String,
    /// Полный путь.
    pub path: PathBuf,
    /// Это каталог?
    pub is_dir: bool,
    /// Размер в байтах (для каталога — 0).
    pub size: u64,
}

/// Состояние звука.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VolumeState {
    /// Громкость, проценты 0…100.
    pub percent: f32,
    /// Режим «без звука».
    pub muted: bool,
}

/// Сведения о накопителе.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskInfo {
    /// Точка подключения.
    pub mount: String,
    /// Всего байт.
    pub total: u64,
    /// Свободно байт.
    pub available: u64,
    /// Файловая система.
    pub file_system: String,
}

/// Системная информация.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemInfo {
    /// Операционная система.
    pub os: OsKind,
    /// Имя ОС.
    pub os_name: String,
    /// Версия ОС.
    pub os_version: String,
    /// Имя узла.
    pub hostname: String,
    /// Число логических процессоров.
    pub cpu_count: usize,
    /// Всего памяти, байт.
    pub total_memory: u64,
    /// Доступно памяти, байт.
    pub available_memory: u64,
    /// Время работы системы, секунды.
    pub uptime_secs: u64,
    /// Накопители.
    pub disks: Vec<DiskInfo>,
    /// Обнаруженные возможности платформы.
    pub capabilities: PlatformCapabilities,
}

/// Итог проверки доступности TCP-порта.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// Соединение установлено.
    Connected,
    /// Узел ответил отказом.
    Refused,
    /// Узел не ответил в отведённое время.
    TimedOut,
    /// Имя узла не разрешилось.
    Unresolved,
}

/// Состояние системной службы.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitStatus {
    /// Имя службы.
    pub unit: String,
    /// Служба работает?
    pub active: bool,
    /// Состояние словами (как сообщила система).
    pub state: String,
}

/// Запуск приложений.
pub trait AppService: Send + Sync {
    /// Зарегистрированные приложения.
    fn list(&self) -> Vec<AppInfo>;

    /// Запустить приложение.
    fn launch(&self, request: &LaunchRequest) -> Result<LaunchOutcome>;
}

/// Работа с процессами.
pub trait ProcessService: Send + Sync {
    /// Все процессы системы.
    fn list(&self) -> Result<Vec<ProcessInfo>>;

    /// Сведения о процессе.
    fn get(&self, pid: u32) -> Result<ProcessInfo>;

    /// Процесс существует?
    fn exists(&self, pid: u32) -> Result<bool>;

    /// Завершить процесс (`force` — без возможности штатного завершения).
    fn terminate(&self, pid: u32, force: bool) -> Result<()>;
}

/// Работа с окнами.
pub trait WindowService: Send + Sync {
    /// Все окна верхнего уровня.
    fn list(&self) -> Result<Vec<WindowInfo>>;

    /// Активное окно.
    fn active(&self) -> Result<Option<WindowInfo>>;

    /// Вывести окно на передний план.
    fn focus(&self, id: u64) -> Result<()>;
}

/// Работа с файлами в границах песочницы.
pub trait FileService: Send + Sync {
    /// Корень песочницы: за его пределы операции не выходят.
    fn root(&self) -> &Path;

    /// Прочитать текстовый файл не длиннее `max_bytes`.
    fn read_text(&self, path: &Path, max_bytes: u64) -> Result<String>;

    /// Записать текстовый файл; вернуть фактический путь.
    fn write_text(&self, path: &Path, text: &str) -> Result<PathBuf>;

    /// Перечень каталога.
    fn list(&self, dir: &Path) -> Result<Vec<FileEntry>>;

    /// Путь существует?
    fn exists(&self, path: &Path) -> bool;

    /// Удалить файл.
    fn remove(&self, path: &Path) -> Result<()>;

    /// Сведения о файле.
    fn metadata(&self, path: &Path) -> Result<FileEntry>;
}

/// Управление звуком.
pub trait AudioService: Send + Sync {
    /// Текущее состояние.
    fn state(&self) -> Result<VolumeState>;

    /// Установить громкость (0…100 процентов).
    fn set_percent(&self, percent: f32) -> Result<VolumeState>;

    /// Включить или выключить режим «без звука».
    fn set_muted(&self, muted: bool) -> Result<VolumeState>;
}

/// Системная информация.
pub trait SystemInfoService: Send + Sync {
    /// Снимок системной информации.
    fn info(&self) -> Result<SystemInfo>;
}

/// Сетевые проверки.
pub trait NetworkService: Send + Sync {
    /// Проверить доступность TCP-порта.
    fn probe(&self, host: &str, port: u16, timeout: Duration) -> Result<ProbeOutcome>;

    /// Имя локального узла.
    fn local_hostname(&self) -> Result<String>;
}

/// Управление системными службами (наличие зависит от платформы).
pub trait ServiceControl: Send + Sync {
    /// Имя подсистемы служб, с которой работает адаптер.
    fn backend(&self) -> &'static str;

    /// Состояние службы.
    fn status(&self, unit: &str) -> Result<UnitStatus>;

    /// Перезапустить службу (административное действие).
    fn restart(&self, unit: &str) -> Result<()>;

    /// Перечень известных служб.
    fn units(&self) -> Result<Vec<UnitStatus>>;
}

/// Чтение системных журналов (наличие зависит от платформы).
pub trait LogService: Send + Sync {
    /// Имя подсистемы журналов.
    fn backend(&self) -> &'static str;

    /// Последние строки журнала (всего журнала или конкретной службы).
    fn tail(&self, unit: Option<&str>, lines: u16) -> Result<Vec<String>>;
}

/// Проверить значение громкости в процентах.
pub fn validate_percent(percent: f32) -> Result<()> {
    if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
        return Err(PlatformError::invalid(format!(
            "громкость вне диапазона 0…100: {percent}"
        )));
    }
    Ok(())
}

/// Ошибка «контракт недоступен» с указанием причины (не предположение).
pub fn unavailable_contract(what: &str, why: &str) -> PlatformError {
    PlatformError::unavailable(what, why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_surface_matches_step_11_1_checklist() {
        let names: Vec<&str> = contract_surface()
            .iter()
            .map(|item| item.spec_name)
            .collect();
        assert_eq!(
            names,
            vec![
                "приложения",
                "процессы",
                "окна",
                "файлы",
                "аудио",
                "системная информация",
                "сеть",
                "удалённые хосты",
            ]
        );
    }

    #[test]
    fn contract_ids_are_unique_and_named_like_rust_traits() {
        let mut ids: Vec<&str> = contract_surface().iter().map(|item| item.id).collect();
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count);
        for id in ids {
            assert!(id.ends_with("Service"), "идентификатор контракта: {id}");
        }
    }

    #[test]
    fn launch_request_builder_keeps_arguments_separate() {
        let request = LaunchRequest::new("demo").with_arg("--flag").waiting();
        assert_eq!(request.app, "demo");
        assert_eq!(request.args, vec!["--flag".to_string()]);
        assert!(request.wait);
    }
}
