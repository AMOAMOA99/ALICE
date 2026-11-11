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
    /// Идентификатор процесса (запущенного или уже работавшего).
    pub pid: u32,
    /// Код возврата, если запрошено ожидание.
    pub exit_code: Option<i32>,
    /// Программа уже работала: второе окно не открывалось, а поднято старое.
    ///
    /// `false` — процесс действительно запущен этим вызовом.
    pub reused: bool,
}

/// Сведения о процессе.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    /// Текущая загрузка CPU, 0..100.
    pub cpu_usage_pct: u32,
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

/// Температура от реального датчика устройства.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemperatureReading {
    /// Имя устройства/датчика, сообщённое ОС или драйвером.
    pub sensor: String,
    /// Температура в градусах Цельсия.
    pub celsius: f32,
    /// Источник измерения (`nvidia-smi` или sysfs thermal zone).
    pub source: String,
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
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

    /// Запустить службу (административное действие). Уже запущенная служба — не ошибка.
    fn start(&self, _unit: &str) -> Result<()> {
        Err(crate::error::PlatformError::unsupported(
            "запуск службы не поддерживается этим адаптером",
        ))
    }

    /// Остановить службу (административное действие). Уже остановленная — не ошибка.
    fn stop(&self, _unit: &str) -> Result<()> {
        Err(crate::error::PlatformError::unsupported(
            "остановка службы не поддерживается этим адаптером",
        ))
    }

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

// ---------------------------------------------------------------------------
// Шаг 12.4: микрофон и горячие клавиши.
//
// Это не контракты Шага 11.1 (их список остаётся из восьми пунктов), а
// дополнительные возможности, нужные голосовому вводу. Они описаны здесь,
// рядом с остальными контрактами, но не подменяют их.
// ---------------------------------------------------------------------------

/// Формат несжатого звука (PCM).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcmFormat {
    /// Частота дискретизации, Гц.
    pub sample_rate: u32,
    /// Число каналов.
    pub channels: u16,
    /// Разрядность одного отсчёта, бит.
    pub bits_per_sample: u16,
}

impl PcmFormat {
    /// Формат речи по умолчанию: 16 кГц, моно, 16 бит.
    pub const SPEECH: Self = Self {
        sample_rate: 16_000,
        channels: 1,
        bits_per_sample: 16,
    };

    /// Проверить формат (поддерживается только 16-битный PCM).
    pub fn validate(&self) -> Result<()> {
        if !(8_000..=192_000).contains(&self.sample_rate) {
            return Err(PlatformError::invalid(format!(
                "частота дискретизации вне диапазона 8000…192000: {}",
                self.sample_rate
            )));
        }
        if !(1..=2).contains(&self.channels) {
            return Err(PlatformError::invalid(format!(
                "число каналов вне диапазона 1…2: {}",
                self.channels
            )));
        }
        if self.bits_per_sample != 16 {
            return Err(PlatformError::invalid(format!(
                "поддерживается только 16-битный PCM, получено {} бит",
                self.bits_per_sample
            )));
        }
        Ok(())
    }

    /// Размер одного кадра в байтах.
    pub fn frame_bytes(&self) -> usize {
        usize::from(self.channels) * usize::from(self.bits_per_sample / 8)
    }

    /// Длительность порции звука.
    pub fn duration(&self, samples: usize) -> Duration {
        let frames = samples / usize::from(self.channels.max(1));
        Duration::from_secs_f64(frames as f64 / f64::from(self.sample_rate.max(1)))
    }
}

/// Входное аудиоустройство.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputDevice {
    /// Идентификатор для [`MicrophoneService::start`].
    pub id: String,
    /// Человекочитаемое имя устройства.
    pub name: String,
    /// Это устройство используется по умолчанию?
    pub is_default: bool,
}

/// Выходное аудиоустройство (для воспроизведения речи).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDevice {
    /// Идентификатор для [`SpeechRequest::output_device`].
    pub id: String,
    /// Человекочитаемое имя устройства.
    pub name: String,
    /// Это устройство используется по умолчанию?
    pub is_default: bool,
}

/// Порция захваченного звука.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioChunk {
    /// Отсчёты PCM (чередование каналов).
    pub samples: Vec<i16>,
    /// Формат, в котором снят звук.
    pub format: PcmFormat,
}

impl AudioChunk {
    /// Длительность порции.
    pub fn duration(&self) -> Duration {
        self.format.duration(self.samples.len())
    }
}

/// Захват звука с микрофона.
pub trait MicrophoneService: Send + Sync {
    /// Перечислить входные устройства.
    fn devices(&self) -> Result<Vec<InputDevice>>;

    /// Начать захват. `device = None` — устройство по умолчанию.
    fn start(&self, device: Option<&str>, format: PcmFormat) -> Result<Box<dyn AudioCapture>>;
}

/// Открытый поток захвата звука.
pub trait AudioCapture: Send {
    /// Прочитать до `max_samples` отсчётов.
    ///
    /// `Err(Timeout)` означает «за это время звука не пришло», а не сбой:
    /// вызывающий продолжает слушать. Остальные ошибки — состояние устройства.
    fn read(&mut self, max_samples: usize, timeout: Duration) -> Result<AudioChunk>;

    /// Остановить захват (идемпотентно).
    fn stop(&mut self);

    /// Захват ещё идёт?
    fn is_running(&self) -> bool;
}

/// Модификаторы горячей клавиши.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HotkeyModifiers {
    /// Alt.
    pub alt: bool,
    /// Ctrl.
    pub control: bool,
    /// Shift.
    pub shift: bool,
    /// Win (Windows) / Super (Linux).
    pub win: bool,
}

impl HotkeyModifiers {
    /// Ctrl+Alt — сочетание по умолчанию для голосового ввода.
    pub const CONTROL_ALT: Self = Self {
        alt: true,
        control: true,
        shift: false,
        win: false,
    };

    /// Есть ли хотя бы один модификатор (голая клавиша не регистрируется).
    pub fn any(&self) -> bool {
        self.alt || self.control || self.shift || self.win
    }
}

/// Описание горячей клавиши.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeySpec {
    /// Идентификатор регистрации (уникален в процессе).
    pub id: u32,
    /// Модификаторы.
    pub modifiers: HotkeyModifiers,
    /// Код клавиши: виртуальный код Windows или код клавиши Linux.
    pub key: u16,
}

impl HotkeySpec {
    /// Новая горячая клавиша.
    pub fn new(id: u32, modifiers: HotkeyModifiers, key: u16) -> Self {
        Self { id, modifiers, key }
    }

    /// Проверить описание до обращения к системе.
    pub fn validate(&self) -> Result<()> {
        if self.id == 0 {
            return Err(PlatformError::invalid(
                "идентификатор горячей клавиши не может быть 0",
            ));
        }
        if !self.modifiers.any() {
            return Err(PlatformError::invalid(
                "горячая клавиша требует хотя бы одного модификатора",
            ));
        }
        if self.key == 0 {
            return Err(PlatformError::invalid("код клавиши не может быть 0"));
        }
        Ok(())
    }
}

/// Зарегистрированная горячая клавиша.
///
/// Пока объект жив, сочетание перехватывается системой. При уничтожении
/// регистрация снимается — вызывающему не нужно помнить о ручной очистке.
pub struct HotkeyRegistration {
    id: u32,
    events: std::sync::mpsc::Receiver<()>,
    closer: Option<Box<dyn FnOnce() + Send>>,
}

impl HotkeyRegistration {
    /// Создать регистрацию из частей (используется адаптером платформы).
    pub fn new(
        id: u32,
        events: std::sync::mpsc::Receiver<()>,
        closer: Box<dyn FnOnce() + Send>,
    ) -> Self {
        Self {
            id,
            events,
            closer: Some(closer),
        }
    }

    /// Идентификатор регистрации.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Проверить нажатие без ожидания.
    pub fn try_recv(&self) -> Option<()> {
        self.events.try_recv().ok()
    }

    /// Дождаться нажатия не дольше `timeout`.
    pub fn wait(&self, timeout: Duration) -> Result<()> {
        self.events
            .recv_timeout(timeout)
            .map_err(|error| match error {
                std::sync::mpsc::RecvTimeoutError::Timeout => {
                    PlatformError::timeout(format!("горячая клавиша #{}", self.id))
                }
                std::sync::mpsc::RecvTimeoutError::Disconnected => {
                    PlatformError::failed(format!("поток горячей клавиши #{} завершился", self.id))
                }
            })
    }
}

impl Drop for HotkeyRegistration {
    fn drop(&mut self) {
        if let Some(closer) = self.closer.take() {
            closer();
        }
    }
}

impl std::fmt::Debug for HotkeyRegistration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HotkeyRegistration")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Регистрация глобальных горячих клавиш.
pub trait HotkeyService: Send + Sync {
    /// Зарегистрировать сочетание.
    fn register(&self, spec: HotkeySpec) -> Result<HotkeyRegistration>;
}

/// Установленный голос синтеза речи (Шаг 12.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpeechVoice {
    /// Идентификатор для [`SpeechRequest::voice`].
    pub id: String,
    /// Человекочитаемое имя (например, «Microsoft Irina Desktop»).
    pub name: String,
    /// Язык/культура (`ru-RU`).
    pub language: String,
    /// Пол (`Female`/`Male`/`Unknown`).
    pub gender: String,
    /// Голос выбран по умолчанию?
    pub is_default: bool,
}

/// Референс для клонирования голоса (Qwen3-TTS Base, zero-shot).
///
/// Клонировать можно только голос, на который у пользователя есть права:
/// собственный голос, письменное согласие диктора или свободная лицензия.
/// Движок права не проверяет — это ответственность вызывающего кода.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceReference {
    /// Путь к записи голоса (WAV/FLAC/MP3, 5–20 с чистой речи).
    pub audio: String,
    /// Точный транскрипт записи для ICL-режима. Пусто — только тембр
    /// (x-vector), без интонаций и манеры референса.
    pub text: Option<String>,
    /// Использовать только эмбеддинг говорящего, без текста референса.
    pub x_vector_only: bool,
}

impl VoiceReference {
    /// Референс с транскриптом: клон перенимает и тембр, и манеру речи.
    pub fn new(audio: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            audio: audio.into(),
            text: Some(text.into()),
            x_vector_only: false,
        }
    }
}

/// Запрос синтеза речи (Шаг 12.5).
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechRequest {
    /// Текст для произнесения.
    pub text: String,
    /// Предпочтительный голос; `None` — голос по умолчанию.
    pub voice: Option<String>,
    /// Скорость: 1.0 — обычная, допустимо 0.5–2.0.
    pub rate: f32,
    /// Громкость: 0.0–1.0.
    pub volume: f32,
    /// `text` содержит SSML (паузы, темп, тон); поддерживает Silero v5_5.
    pub ssml: bool,
    /// Язык для движков, которые просят его явно (`Russian`, `English`,
    /// `Auto`). `None` — определить автоматически.
    pub language: Option<String>,
    /// Клонирование голоса (Qwen3-TTS Base). `Some` — движок говорит голосом
    /// из референса; `None` — синтез без референса запрещён политикой desktop.
    /// Движки без клонирования игнорируют поле.
    pub clone: Option<VoiceReference>,
}

impl SpeechRequest {
    /// Запрос с обычной скоростью и громкостью.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            voice: None,
            rate: 1.0,
            volume: 1.0,
            ssml: false,
            language: None,
            clone: None,
        }
    }

    /// Проверить параметры до передачи движку.
    pub fn validate(&self) -> Result<()> {
        if self.text.trim().is_empty() {
            return Err(PlatformError::invalid("текст для синтеза пуст"));
        }
        if self.text.chars().count() > 8_000 {
            return Err(PlatformError::invalid(
                "текст для синтеза длиннее 8000 символов",
            ));
        }
        if !(0.5..=2.0).contains(&self.rate) || !self.rate.is_finite() {
            return Err(PlatformError::invalid(format!(
                "скорость речи должна быть в диапазоне 0.5–2.0, получено {}",
                self.rate
            )));
        }
        if !(0.0..=1.0).contains(&self.volume) || !self.volume.is_finite() {
            return Err(PlatformError::invalid(format!(
                "громкость должна быть в диапазоне 0.0–1.0, получена {}",
                self.volume
            )));
        }
        if let Some(clone) = &self.clone {
            if clone.audio.trim().is_empty() {
                return Err(PlatformError::invalid(
                    "клонирование голоса: не задан путь к записи-референсу",
                ));
            }
            if let Some(text) = &clone.text {
                if text.chars().count() > 2_000 {
                    return Err(PlatformError::invalid(
                        "клонирование голоса: транскрипт референса длиннее 2000 символов",
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Синтез речи с локальным движком (Шаг 12.5).///
/// Контракт намеренно разделяет синтез и воспроизведение: это позволяет
/// проверять реальный WAV-поток в тестах без зависимости от наличия
/// аудиоустройства, а очередь и остановку держать в `ixi-voice`.
pub trait SpeechService: Send + Sync {
    /// Имя движка (`winrt`, `sapi`, …).
    fn name(&self) -> &'static str;

    /// Доступные голоса. Пустой список допустим только вместе с ошибкой
    /// в [`SpeechService::synthesize`]; «успешно, но без голосов» не бывает.
    fn voices(&self) -> Result<Vec<SpeechVoice>>;

    /// Доступные выходные аудиоустройства.
    ///
    /// Пустой список означает «выбор устройства не поддерживается», а не
    /// ошибку: движок воспроизводит на устройстве по умолчанию.
    fn output_devices(&self) -> Result<Vec<OutputDevice>> {
        Ok(Vec::new())
    }

    /// Синтезировать текст в WAV (PCM). Ошибка — не пустой звук.
    fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>>;

    /// Синтезировать текст с инкрементальной выдачей готовых фрагментов.
    ///
    /// Вызывает `on_fragment` для каждого готового фрагмента по мере синтеза,
    /// что позволяет начать воспроизведение первого звука раньше, не дожидаясь
    /// всего ответа. Порядок фрагментов сохраняется.
    ///
    /// Базовая реализация: синтезирует полный WAV и вызывает `on_fragment`
    /// один раз. Движок, поддерживающий настоящий потоковый синтез (например,
    /// Qwen3-TTS с `stream_chunks`), переопределяет этот метод.
    fn synthesize_streaming(
        &self,
        request: &SpeechRequest,
        on_fragment: &mut dyn FnMut(&[u8]),
    ) -> Result<()> {
        let wav = self.synthesize(request)?;
        on_fragment(&wav);
        Ok(())
    }

    /// Воспроизвести WAV; блокирует до окончания или остановки.
    fn play(&self, wav: &[u8]) -> Result<()>;

    /// Остановить текущее воспроизведение (идемпотентно).
    fn stop(&self) -> Result<()>;
}

/// Монитор в координатах виртуального рабочего стола (Шаг 12.6.1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    /// Идентификатор (`\\.\DISPLAY1`), принимается [`CaptureTarget::Monitor`].
    pub id: String,
    /// Человекочитаемое имя.
    pub name: String,
    /// Основной монитор?
    pub primary: bool,
    /// Левый край в виртуальных координатах (может быть отрицательным).
    pub x: i32,
    /// Верхний край.
    pub y: i32,
    /// Ширина в физических пикселях.
    pub width: u32,
    /// Высота в физических пикселях.
    pub height: u32,
    /// Масштаб в процентах (96 DPI = 100).
    pub scale_percent: u32,
}

/// Что захватывать.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureTarget {
    /// Основной монитор.
    Primary,
    /// Монитор по идентификатору из [`MonitorInfo::id`].
    Monitor(String),
    /// Окно по дескриптору из [`WindowInfo::id`].
    Window(u64),
    /// Область виртуального рабочего стола в физических пикселях.
    Region {
        /// Левый край.
        x: i32,
        /// Верхний край.
        y: i32,
        /// Ширина.
        width: u32,
        /// Высота.
        height: u32,
    },
}

impl CaptureTarget {
    /// Проверить цель до системного вызова.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Primary => Ok(()),
            Self::Monitor(id) if id.trim().is_empty() => {
                Err(PlatformError::invalid("идентификатор монитора пуст"))
            }
            Self::Monitor(_) => Ok(()),
            Self::Window(id) if *id == 0 => Err(PlatformError::invalid("дескриптор окна равен 0")),
            Self::Window(_) => Ok(()),
            Self::Region { width, height, .. } => {
                if *width == 0 || *height == 0 {
                    return Err(PlatformError::invalid("область захвата пуста"));
                }
                if *width > 16_384 || *height > 16_384 {
                    return Err(PlatformError::invalid(
                        "область захвата больше 16384 пикселей по стороне",
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Захваченное изображение: BGRA, построчно сверху вниз.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenCapture {
    /// Что захвачено.
    pub target: CaptureTarget,
    /// Ширина в пикселях.
    pub width: u32,
    /// Высота в пикселях.
    pub height: u32,
    /// Байт в строке (`width * 4`).
    pub stride: usize,
    /// Пиксели BGRA.
    pub pixels: Vec<u8>,
    /// Монитор, с которого снято (если известен).
    pub monitor: Option<String>,
}

impl ScreenCapture {
    /// Проверить согласованность размеров.
    pub fn validate(&self) -> Result<()> {
        let expected = self.width as usize * self.height as usize * 4;
        if self.stride != self.width as usize * 4 {
            return Err(PlatformError::invalid(format!(
                "шаг строки {} не равен ширине {} × 4",
                self.stride, self.width
            )));
        }
        if self.pixels.len() != expected {
            return Err(PlatformError::invalid(format!(
                "пикселей {} байт, ожидалось {expected}",
                self.pixels.len()
            )));
        }
        Ok(())
    }

    /// Пиксель BGRA по координатам (без паники).
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = y as usize * self.stride + x as usize * 4;
        self.pixels
            .get(offset..offset + 4)
            .map(|slice| [slice[0], slice[1], slice[2], slice[3]])
    }

    /// Есть ли в изображении различия (не однотонное).
    pub fn has_variation(&self) -> bool {
        let Some(first) = self.pixels.get(0..4) else {
            return false;
        };
        self.pixels.chunks_exact(4).any(|pixel| pixel != first)
    }
}

/// Состояние окна.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowState {
    /// Обычное видимое окно.
    Normal,
    /// Свёрнуто.
    Minimized,
    /// Развёрнуто.
    Maximized,
    /// Скрыто.
    Hidden,
}

/// Снимок активного окна (Шаг 12.6.1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveWindow {
    /// Дескриптор окна.
    pub id: u64,
    /// Заголовок.
    pub title: String,
    /// Идентификатор процесса.
    pub process_id: u32,
    /// Левый край окна.
    pub x: i32,
    /// Верхний край.
    pub y: i32,
    /// Ширина.
    pub width: u32,
    /// Высота.
    pub height: u32,
    /// Состояние.
    pub state: WindowState,
    /// Монитор, на котором находится окно.
    pub monitor: Option<String>,
}

/// Захват экрана и мониторов (Шаг 12.6.1.1).
pub trait ScreenService: Send + Sync {
    /// Перечислить мониторы.
    fn monitors(&self) -> Result<Vec<MonitorInfo>>;

    /// Активное окно и его состояние (если оно есть).
    fn active_window(&self) -> Result<Option<ActiveWindow>>;

    /// Снять экран/окно/область. Изображение — BGRA, без сохранения на диск.
    fn capture(&self, target: &CaptureTarget) -> Result<ScreenCapture>;
}

/// Ограничивающий прямоугольник элемента интерфейса.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiRect {
    /// Левый край.
    pub x: i32,
    /// Верхний край.
    pub y: i32,
    /// Ширина.
    pub width: i32,
    /// Высота.
    pub height: i32,
}

/// Узел дерева UI Automation (Шаг 12.6.1.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiNode {
    /// Путь от корня в виде индексов детей (для повторного поиска).
    pub path: Vec<u32>,
    /// Глубина от корня.
    pub depth: u32,
    /// Роль (`Button`, `Edit`, `Window`, …).
    pub role: String,
    /// Имя/подпись.
    pub name: String,
    /// AutomationId.
    pub automation_id: String,
    /// Класс окна/элемента.
    pub class_name: String,
    /// Границы в координатах рабочего стола.
    pub bounds: UiRect,
    /// Элемент включён.
    pub enabled: bool,
    /// Элемент вне видимой области.
    pub offscreen: bool,
    /// Это поле пароля: значение не читается.
    pub is_password: bool,
    /// Доступные паттерны (`invoke`, `value`, `text`, …).
    pub patterns: Vec<String>,
    /// Число детей (может быть больше показанных).
    pub child_count: u32,
}

/// Дерево интерфейса активного (или заданного) окна.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiTree {
    /// Заголовок окна.
    pub window_title: String,
    /// Идентификатор процесса.
    pub process_id: u32,
    /// Корневой узел (окно), затем потомки.
    pub nodes: Vec<UiNode>,
    /// Дерево обрезано по глубине/числу узлов.
    pub truncated: bool,
}

/// Запрос поиска элемента.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UiQuery {
    /// Подстрока имени (без учёта регистра).
    pub name: Option<String>,
    /// Точная роль.
    pub role: Option<String>,
    /// AutomationId.
    pub automation_id: Option<String>,
    /// Максимум результатов.
    pub max_results: usize,
}

impl UiQuery {
    /// Пустой запрос недопустим: поиск «всего» бесполезен и опасен.
    pub fn validate(&self) -> Result<()> {
        if self.name.as_deref().unwrap_or("").trim().is_empty()
            && self.role.as_deref().unwrap_or("").trim().is_empty()
            && self
                .automation_id
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            return Err(PlatformError::invalid(
                "поиск UI без имени, роли и AutomationId запрещён",
            ));
        }
        if self.max_results == 0 || self.max_results > 200 {
            return Err(PlatformError::invalid(
                "max_results должен быть в диапазоне 1–200",
            ));
        }
        Ok(())
    }
}

/// Доступ к структуре интерфейса через Windows UI Automation.
pub trait UiAutomationService: Send + Sync {
    /// Проверить доступность движка (Python + `uiautomation`).
    fn probe(&self) -> Result<String>;

    /// Дерево активного окна.
    fn tree(&self, max_depth: u32, max_nodes: usize) -> Result<UiTree>;

    /// Найти элементы в активном окне.
    fn find(&self, query: &UiQuery) -> Result<Vec<UiNode>>;
}

/// Слово, распознанное OCR, с координатами.
#[derive(Clone, Debug, PartialEq)]
pub struct OcrWord {
    /// Текст слова.
    pub text: String,
    /// Левый край.
    pub x: f32,
    /// Верхний край.
    pub y: f32,
    /// Ширина.
    pub width: f32,
    /// Высота.
    pub height: f32,
    /// Уверенность распознавания движком, 0…100.
    ///
    /// Нужна, чтобы не кликать по слову, которое распознано «на грани»:
    /// `0` означает «движок уверенность не сообщил».
    pub confidence_percent: f32,
}

/// Как именно был прочитан кадр.
///
/// Полный проход на настоящем столе стоит секунды, инкрементальный — доли
/// секунды. Разница видна только в времени, поэтому воркер сообщает режим
/// явно: иначе «быстро» и «прочитано по частям» нельзя отличить, и замер
/// превращается в догадку.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OcrMode {
    /// Кадр прочитан целиком.
    Full,
    /// Перечитана только изменившаяся область; остальные строки взяты из
    /// прошлого кадра.
    Incremental,
    /// Кадр совпал с предыдущим побайтно — результат переиспользован.
    Unchanged,
}

/// Результат OCR.
#[derive(Clone, Debug, PartialEq)]
pub struct OcrText {
    /// Полный текст (строки через `\n`).
    pub text: String,
    /// Слова с координатами.
    pub words: Vec<OcrWord>,
    /// Язык движка.
    pub language: String,
    /// Угол поворота текста, если движок сообщил.
    pub angle: Option<f64>,
    /// Как читался кадр. `None` — движок режим не сообщает.
    pub mode: Option<OcrMode>,
}

/// Локальное распознавание текста на изображении (Шаг 12.6.1.2).
pub trait OcrService: Send + Sync {
    /// Языки, доступные локальному OCR.
    fn languages(&self) -> Result<Vec<String>>;

    /// Распознать BGRA-изображение (сверху вниз, `stride = width * 4`).
    fn recognize(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        language: Option<&str>,
    ) -> Result<OcrText>;
}

/// Кнопка мыши.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    /// Левая.
    Left,
    /// Правая.
    Right,
    /// Средняя.
    Middle,
}

/// Действие ввода (Шаг 12.6.1.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputAction {
    /// Переместить курсор в физические координаты экрана.
    MoveTo {
        /// X.
        x: i32,
        /// Y.
        y: i32,
    },
    /// Клик в текущей позиции.
    Click {
        /// Кнопка.
        button: MouseButton,
        /// Сколько раз.
        count: u8,
    },
    /// Нажать кнопку и не отпускать (обязательно завершать `ButtonUp`).
    ButtonDown {
        /// Кнопка.
        button: MouseButton,
    },
    /// Отпустить кнопку.
    ButtonUp {
        /// Кнопка.
        button: MouseButton,
    },
    /// Прокрутить колесо (положительное — вверх).
    Scroll {
        /// Величина в «щелчках».
        amount: i32,
    },
    /// Нажать клавишу по виртуальному коду (без отпускания).
    KeyDown {
        /// Виртуальный код Windows.
        key: u16,
    },
    /// Отпустить клавишу.
    KeyUp {
        /// Виртуальный код.
        key: u16,
    },
    /// Нажать и отпустить клавишу.
    KeyPress {
        /// Виртуальный код.
        key: u16,
    },
    /// Ввести текст как Unicode (не зависит от раскладки).
    TypeText {
        /// Текст.
        text: String,
    },
    /// Перетащить: от текущей позиции к целевой.
    Drag {
        /// Куда.
        to_x: i32,
        /// Куда.
        to_y: i32,
        /// Кнопка.
        button: MouseButton,
    },
}

impl InputAction {
    /// Проверить действие до системного вызова.
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::MoveTo { x, y }
            | Self::Drag {
                to_x: x, to_y: y, ..
            } => {
                if x.abs() > 100_000 || y.abs() > 100_000 {
                    return Err(PlatformError::invalid(
                        "координаты ввода выходят за разумные пределы",
                    ));
                }
            }
            Self::Click { count, .. } => {
                if *count == 0 || *count > 3 {
                    return Err(PlatformError::invalid("число кликов должно быть 1–3"));
                }
            }
            Self::Scroll { amount } => {
                if amount.abs() > 1_000 {
                    return Err(PlatformError::invalid("прокрутка больше 1000 щелчков"));
                }
            }
            Self::KeyDown { key } | Self::KeyUp { key } | Self::KeyPress { key } => {
                if *key == 0 || *key > 0xFF {
                    return Err(PlatformError::invalid(
                        "виртуальный код клавиши должен быть 1–255",
                    ));
                }
            }
            Self::TypeText { text } => {
                if text.is_empty() {
                    return Err(PlatformError::invalid("текст ввода пуст"));
                }
                if text.chars().count() > 4_000 {
                    return Err(PlatformError::invalid("текст ввода длиннее 4000 символов"));
                }
            }
            Self::ButtonDown { .. } | Self::ButtonUp { .. } => {}
        }
        Ok(())
    }

    /// Обратное действие — компенсация, если она точно известна (verify-контракт,
    /// Фаза 3: `Action::inverse`).
    ///
    /// Обратимость объявляется только там, где она точная, а не «примерно
    /// похожая»: прокрутка отменяется противоположной прокруткой, набор текста —
    /// удалением набранных символов (Backspace по числу символов, фокус должен
    /// остаться на том же поле). Клики, перетаскивания и одиночные клавиши
    /// необратимы честно: от «открытого меню» или «снятой галочки» нет
    /// декларативного отката — компенсацию для таких шагов объявляет тот, кто
    /// шаг собирает, зная контекст.
    pub fn inverse(&self) -> Option<Vec<Self>> {
        match self {
            Self::Scroll { amount } => Some(vec![Self::Scroll { amount: -amount }]),
            Self::TypeText { text } => {
                let deletes = text.chars().count();
                Some(vec![Self::KeyPress { key: 0x08 }; deletes]) // VK_BACK
            }
            Self::MoveTo { .. }
            | Self::Click { .. }
            | Self::ButtonDown { .. }
            | Self::ButtonUp { .. }
            | Self::KeyDown { .. }
            | Self::KeyUp { .. }
            | Self::KeyPress { .. }
            | Self::Drag { .. } => None,
        }
    }
}

/// Управление мышью и клавиатурой (Шаг 12.6.1.3).
pub trait InputService: Send + Sync {
    /// Выполнить одно действие. `false` — действие не поддержано платформой.
    fn perform(&self, action: &InputAction) -> Result<()>;

    /// Отпустить всё, что могло остаться зажатым (идемпотентно).
    fn release_all(&self) -> Result<()>;

    /// Текущая позиция курсора.
    fn cursor_position(&self) -> Result<(i32, i32)>;
}

/// Буфер обмена (Шаг 12.6.1.3).
pub trait ClipboardService: Send + Sync {
    /// Прочитать текст.
    fn get_text(&self) -> Result<String>;

    /// Записать текст.
    fn set_text(&self, text: &str) -> Result<()>;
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

    /// Обратное действие объявляется только там, где оно точное: прокрутка и
    /// набор текста. Всё остальное — честное None.
    #[test]
    fn inverse_is_declared_only_where_it_is_exact() {
        let down = InputAction::Scroll { amount: -5 };
        assert_eq!(
            down.inverse(),
            Some(vec![InputAction::Scroll { amount: 5 }])
        );
        // Ноль прокрутки остаётся нулём — компенсация безопасна в любом случае.
        let zero = InputAction::Scroll { amount: 0 };
        assert_eq!(
            zero.inverse(),
            Some(vec![InputAction::Scroll { amount: 0 }])
        );

        // Набранный текст удаляется по числу символов (Backspace, VK_BACK).
        let typed = InputAction::TypeText {
            text: "привет".to_string(),
        };
        assert_eq!(
            typed.inverse(),
            Some(vec![InputAction::KeyPress { key: 0x08 }; 6])
        );

        assert_eq!(
            InputAction::Click {
                button: MouseButton::Left,
                count: 1
            }
            .inverse(),
            None
        );
        assert_eq!(InputAction::KeyPress { key: 0x41 }.inverse(), None);
        assert_eq!(InputAction::KeyDown { key: 0x41 }.inverse(), None);
        assert_eq!(
            InputAction::Drag {
                to_x: 1,
                to_y: 2,
                button: MouseButton::Left
            }
            .inverse(),
            None
        );
        assert_eq!(InputAction::MoveTo { x: 1, y: 2 }.inverse(), None);
    }

    #[test]
    fn pcm_format_is_validated_and_measured() {
        PcmFormat::SPEECH.validate().expect("формат речи");
        assert_eq!(PcmFormat::SPEECH.frame_bytes(), 2);
        assert_eq!(
            PcmFormat::SPEECH.duration(8_000),
            Duration::from_millis(500)
        );

        let stereo = PcmFormat {
            channels: 2,
            ..PcmFormat::SPEECH
        };
        assert_eq!(stereo.frame_bytes(), 4);
        assert_eq!(stereo.duration(8_000), Duration::from_millis(250));

        assert!(PcmFormat {
            sample_rate: 100,
            ..PcmFormat::SPEECH
        }
        .validate()
        .is_err());
        assert!(PcmFormat {
            channels: 3,
            ..PcmFormat::SPEECH
        }
        .validate()
        .is_err());
        assert!(PcmFormat {
            bits_per_sample: 8,
            ..PcmFormat::SPEECH
        }
        .validate()
        .is_err());
    }

    #[test]
    fn hotkey_spec_requires_modifier_and_key() {
        let spec = HotkeySpec::new(1, HotkeyModifiers::CONTROL_ALT, 0x41);
        spec.validate().expect("корректное сочетание");
        assert!(HotkeyModifiers::CONTROL_ALT.any());

        assert!(HotkeySpec::new(0, HotkeyModifiers::CONTROL_ALT, 0x41)
            .validate()
            .is_err());
        assert!(HotkeySpec::new(1, HotkeyModifiers::default(), 0x41)
            .validate()
            .is_err());
        assert!(HotkeySpec::new(1, HotkeyModifiers::CONTROL_ALT, 0)
            .validate()
            .is_err());
    }

    #[test]
    fn hotkey_registration_releases_on_drop_exactly_once() {
        let (_sender, receiver) = std::sync::mpsc::channel();
        let releases = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = std::sync::Arc::clone(&releases);
        let registration = HotkeyRegistration::new(
            3,
            receiver,
            Box::new(move || {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        );
        assert_eq!(registration.id(), 3);
        assert_eq!(registration.try_recv(), None);
        drop(registration);
        assert_eq!(releases.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn speech_request_is_validated_before_the_engine() {
        let request = SpeechRequest::new("Привет");
        request.validate().expect("корректный запрос");

        assert!(SpeechRequest::new("   ").validate().is_err());
        let mut quiet = SpeechRequest::new("текст");
        quiet.volume = 1.5;
        assert!(quiet.validate().is_err());
        let mut slow = SpeechRequest::new("текст");
        slow.rate = 0.1;
        assert!(slow.validate().is_err());
        let mut fast = SpeechRequest::new("текст");
        fast.rate = f32::NAN;
        assert!(fast.validate().is_err());
        let long = SpeechRequest::new("а".repeat(8_001));
        assert!(long.validate().is_err());
    }
}
