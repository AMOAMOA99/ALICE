//! Сборка платформы: набор контрактов, одинаковый на Windows и Linux.
//!
//! Ядро работает только через [`Platform`], а не через адаптеры напрямую.
//! Благодаря этому критерий Этапа 11 («основные контракты одинаковы») — не
//! декларация, а свойство сборки: функция [`contracts_present`] требует, чтобы
//! каждая платформа передала все восемь контрактов Шага 11.1, поэтому пропуск
//! любого из них ломает компиляцию, а не обнаруживается в работе.

use std::path::PathBuf;
use std::sync::Arc;

use crate::apps::CommandAppService;
use crate::capabilities::{current_os, OsKind, PlatformCapabilities};
use crate::error::Result;
use crate::files::SandboxFileService;
use crate::network::TcpNetworkService;
use crate::remote::{RemoteHostRegistry, RemoteHostService};
#[cfg(target_os = "linux")]
use crate::speech::UnavailableSpeechService;
use crate::sysinfo_adapters::{SysinfoProcessService, SysinfoSystemService};
use crate::traits::{
    AppService, AudioService, Contract, FileService, HotkeyService, LogService, MicrophoneService,
    NetworkService, ProcessService, ServiceControl, SpeechService, SystemInfoService,
    WindowService, CONTRACTS,
};

#[cfg(windows)]
use crate::windows::PiperSpeechService;
#[cfg(windows)]
#[cfg(windows)]
use crate::windows::{
    SapiSpeechService, Win32AudioService, Win32HotkeyService, Win32MicrophoneService,
    Win32WindowService, WinRtSpeechService, WindowsLogService, WindowsServiceControl,
};

#[cfg(windows)]
type WindowAdapter = Win32WindowService;
#[cfg(windows)]
type AudioAdapter = Win32AudioService;
#[cfg(windows)]
type MicrophoneAdapter = Win32MicrophoneService;
#[cfg(windows)]
type HotkeyAdapter = Win32HotkeyService;
#[cfg(windows)]
type ServiceAdapter = WindowsServiceControl;
#[cfg(windows)]
type LogAdapter = WindowsLogService;
#[cfg(windows)]
type SpeechAdapter = WinRtSpeechService;
#[cfg(windows)]
type SpeechFallbackAdapter = SapiSpeechService;

#[cfg(target_os = "linux")]
use crate::linux::{
    CliAudioService, CliMicrophoneService, CliWindowService, JournaldLogService,
    SystemdServiceControl, X11HotkeyService,
};

#[cfg(target_os = "linux")]
type WindowAdapter = CliWindowService;
#[cfg(target_os = "linux")]
type AudioAdapter = CliAudioService;
#[cfg(target_os = "linux")]
type MicrophoneAdapter = CliMicrophoneService;
#[cfg(target_os = "linux")]
type HotkeyAdapter = X11HotkeyService;
#[cfg(target_os = "linux")]
type ServiceAdapter = SystemdServiceControl;
#[cfg(target_os = "linux")]
type LogAdapter = JournaldLogService;
#[cfg(target_os = "linux")]
type SpeechAdapter = crate::speech::UnavailableSpeechService;
#[cfg(target_os = "linux")]
type SpeechFallbackAdapter = crate::speech::UnavailableSpeechService;
#[cfg(windows)]
type ScreenAdapter = crate::windows::Win32ScreenService;
#[cfg(target_os = "linux")]
type ScreenAdapter = crate::screen::UnavailableScreenService;
#[cfg(windows)]
type UiaAdapter = crate::windows::PythonUiAutomation;
#[cfg(target_os = "linux")]
type UiaAdapter = crate::uia::UnavailableUiAutomation;
#[cfg(windows)]
type OcrAdapter = crate::windows::OcrChain;
#[cfg(target_os = "linux")]
type OcrAdapter = crate::ocr::UnavailableOcrService;
#[cfg(windows)]
type InputAdapter = crate::windows::Win32InputService;
#[cfg(target_os = "linux")]
type InputAdapter = crate::input::UnavailableInputService;
#[cfg(windows)]
type ClipboardAdapter = crate::windows::Win32ClipboardService;
#[cfg(target_os = "linux")]
type ClipboardAdapter = crate::input::UnavailableClipboardService;
#[cfg(windows)]
type WindowControlAdapter = crate::windows::Win32WindowControl;
#[cfg(target_os = "linux")]
type WindowControlAdapter = crate::input::UnavailableWindowControl;

/// Верхний предел чтения файла по умолчанию — 1 МиБ.
pub const DEFAULT_MAX_READ: u64 = 1024 * 1024;

/// Локальные дата и время этой машины.
///
/// Нужно голосовому режиму: ответ о времени должен опираться на реальные часы,
/// а не на догадку модели. На Linux локальное время без часового пояса не
/// читается, поэтому там возвращается `None` — вызывающий код честно скажет,
/// что точное время неизвестно, вместо подстановки UTC под видом локального.
#[cfg(windows)]
pub fn local_time_label() -> Option<String> {
    Some(crate::windows::local_time_label())
}

/// Локальная дата этой машины: «суббота, 24 октября 2026».
#[cfg(windows)]
pub fn local_date_label() -> Option<String> {
    Some(crate::windows::local_date_label())
}

/// Локальные дата и время этой машины.
#[cfg(not(windows))]
pub fn local_time_label() -> Option<String> {
    None
}

/// Локальная дата этой машины.
#[cfg(not(windows))]
pub fn local_date_label() -> Option<String> {
    None
}

/// Смещение местного времени от UTC в минутах.
///
/// Нужно расписаниям `daily`/`weekly`: они хранят местное время плюс
/// смещение. На Linux смещение без часового пояса не читается, поэтому
/// возвращается `None`, и расписание честно откажет, а не подставит UTC под
/// видом местного времени.
#[cfg(windows)]
pub fn local_utc_offset_min() -> Option<i64> {
    crate::windows::local_utc_offset_min()
}

/// Смещение местного времени от UTC в минутах (на Linux неизвестно).
#[cfg(not(windows))]
pub fn local_utc_offset_min() -> Option<i64> {
    None
}

/// Короткий системный сигнал — так звенит таймер.
///
/// Один звук схемы Windows, без файла и без своего аудиопотока: сигнал должен
/// работать и тогда, когда модель и синтез речи молчат. На Linux — звонок
/// терминала: другой звук там обещать нельзя.
///
/// # Errors
/// [`PlatformError`], если система звук не приняла.
#[cfg(windows)]
pub fn alarm_sound() -> Result<()> {
    crate::windows::alarm()
}

/// Короткий системный сигнал.
#[cfg(not(windows))]
pub fn alarm_sound() -> Result<()> {
    use std::io::Write;
    let mut out = std::io::stdout();
    out.write_all(b"\x07")
        .and_then(|()| out.flush())
        .map_err(|error| PlatformError::unavailable("сигнал терминала", error.to_string()))
}

/// Кодировать снимок экрана в PNG.
///
/// # Errors
/// [`PlatformError`], если система не смогла закодировать изображение или
/// платформа не Windows.
#[cfg(windows)]
pub fn encode_png(capture: &crate::traits::ScreenCapture) -> Result<Vec<u8>> {
    crate::windows::encode_png(capture)
}

/// Кодирование снимка экрана в PNG.
#[cfg(not(windows))]
pub fn encode_png(_capture: &crate::traits::ScreenCapture) -> Result<Vec<u8>> {
    Err(PlatformError::unavailable(
        "кодирование PNG",
        "кодирование изображений для этой ОС не реализовано",
    ))
}

/// Состояние одного контракта на текущей платформе.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContractStatus {
    /// Имя трейта.
    pub id: &'static str,
    /// Формулировка спецификации.
    pub spec_name: &'static str,
    /// Адаптер предоставляет контракт (доказывается сборкой).
    pub adapter_present: bool,
    /// Чем контракт реализован на этой платформе.
    pub implementation: &'static str,
}

/// Операционная система и обнаруженные возможности.
pub struct Platform {
    /// Операционная система.
    pub os: OsKind,
    /// Обнаруженные возможности.
    pub capabilities: PlatformCapabilities,
    /// Что означает каждый контракт на этой платформе.
    pub implementations: [&'static str; 8],
    apps: CommandAppService,
    processes: SysinfoProcessService,
    windows: WindowAdapter,
    files: SandboxFileService,
    audio: AudioAdapter,
    microphone: MicrophoneAdapter,
    hotkeys: HotkeyAdapter,
    system: SysinfoSystemService,
    network: TcpNetworkService,
    remote: RemoteHostRegistry,
    services: ServiceAdapter,
    logs: LogAdapter,
    speech: SpeechAdapter,
    speech_fallback: SpeechFallbackAdapter,
    screen: ScreenAdapter,
    uia: UiaAdapter,
    ocr: OcrAdapter,
    input: InputAdapter,
    clipboard: ClipboardAdapter,
    windows_control: WindowControlAdapter,
    #[cfg(windows)]
    speech_natural: Option<PiperSpeechService>,
    /// Silero — голос Kira (xenia/kseniya/baya), если модель есть.
    silero: Option<std::sync::Arc<dyn SpeechService>>,
}

/// Проверка на этапе компиляции: платформа обязана предоставить все контракты.
///
/// Функция используется в [`Platform::available_contracts`], поэтому её нельзя
/// удалить как «мёртвый код»: пропущенный контракт немедленно ломает сборку.
///
/// Восемь параметров — это ровно восемь контрактов Шага 11.1; группировать их
/// в структуру нельзя (поля перестают читаться и линт `dead_code` справедливо
/// ругается), поэтому число аргументов здесь осознанное.
#[allow(clippy::too_many_arguments)]
fn contracts_present(
    _apps: &dyn AppService,
    _processes: &dyn ProcessService,
    _windows: &dyn WindowService,
    _files: &dyn FileService,
    _audio: &dyn AudioService,
    _system: &dyn SystemInfoService,
    _network: &dyn NetworkService,
    _remote: &dyn RemoteHostService,
) -> [&'static str; 8] {
    CONTRACTS.map(|contract| contract.id)
}

/// Создать платформенные адаптеры (окна, аудио, микрофон, горячие клавиши,
/// службы, журналы).
#[cfg(windows)]
fn adapters(
    _capabilities: &PlatformCapabilities,
) -> (
    WindowAdapter,
    AudioAdapter,
    MicrophoneAdapter,
    HotkeyAdapter,
    ServiceAdapter,
    LogAdapter,
    SpeechAdapter,
    SpeechFallbackAdapter,
) {
    (
        Win32WindowService,
        Win32AudioService,
        Win32MicrophoneService,
        Win32HotkeyService,
        WindowsServiceControl,
        WindowsLogService,
        WinRtSpeechService::default(),
        SapiSpeechService::default(),
    )
}

/// Создать платформенные адаптеры (окна, аудио, микрофон, горячие клавиши,
/// службы, журналы).
#[cfg(target_os = "linux")]
fn adapters(
    capabilities: &PlatformCapabilities,
) -> (
    WindowAdapter,
    AudioAdapter,
    MicrophoneAdapter,
    HotkeyAdapter,
    ServiceAdapter,
    LogAdapter,
    SpeechAdapter,
    SpeechFallbackAdapter,
) {
    (
        CliWindowService::new(capabilities),
        CliAudioService::new(capabilities),
        CliMicrophoneService,
        X11HotkeyService,
        SystemdServiceControl::new(capabilities),
        JournaldLogService::new(capabilities),
        UnavailableSpeechService::new("синтез речи"),
        UnavailableSpeechService::new("резервный синтез речи"),
    )
}

/// Чем реализован каждый контракт на этой платформе.
#[cfg(windows)]
const IMPLEMENTATIONS: [&str; 8] = [
    "прямой запуск процесса без оболочки (реестр приложений)",
    "sysinfo: Win32-снимок процессов",
    "Win32: EnumWindows/SetForegroundWindow",
    "песочница поверх файловой системы Windows",
    "Windows Core Audio (IAudioEndpointVolume)",
    "sysinfo: сведения об ОС, памяти и накопителях",
    "TCP-соединение с верхней границей времени",
    "ssh/winrs с фиксированными шаблонами операций",
];

/// Чем реализован каждый контракт на этой платформе.
#[cfg(target_os = "linux")]
const IMPLEMENTATIONS: [&str; 8] = [
    "прямой запуск процесса без оболочки (реестр приложений)",
    "sysinfo: снимок процессов из /proc",
    "wmctrl/xdotool при обнаруженном X11",
    "песочница поверх файловой системы Linux",
    "wpctl/pactl/amixer по обнаруженной аудиосистеме",
    "sysinfo: сведения об ОС, памяти и накопителях",
    "TCP-соединение с верхней границей времени",
    "ssh с фиксированными шаблонами операций",
];

impl Platform {
    /// Платформа с каталогом по умолчанию (во временном каталоге системы).
    pub fn current() -> Result<Self> {
        Self::current_with(std::env::temp_dir().join("ixi-platform"), DEFAULT_MAX_READ)
    }

    /// Платформа с заданным рабочим каталогом песочницы.
    pub fn current_with(workdir: impl Into<PathBuf>, max_read: u64) -> Result<Self> {
        // Осведомлённость о DPI нужна раньше координатных вызовов. Здесь она
        // ставится как страховка: тот, кто создаёт окно (UI), обязан вызвать
        // `prepare_process()` ещё раньше — до первого окна.
        crate::prepare_process();
        let workdir = workdir.into();
        let capabilities = PlatformCapabilities::detect();
        let os = current_os();
        let files = SandboxFileService::new(&workdir, max_read)?;
        let remote = RemoteHostRegistry::open(workdir.join("remote-hosts.json"))?;
        let (windows, audio, microphone, hotkeys, services, logs, speech, speech_fallback) =
            adapters(&capabilities);
        #[cfg(windows)]
        let speech_natural = PiperSpeechService::discover().ok();
        #[cfg(windows)]
        let silero = crate::windows::silero::available().then(|| {
            std::sync::Arc::new(crate::windows::SileroSpeechService::new())
                as std::sync::Arc<dyn SpeechService>
        });
        #[cfg(windows)]
        let screen = crate::windows::Win32ScreenService;
        #[cfg(target_os = "linux")]
        let screen = crate::screen::UnavailableScreenService::new("захват экрана");
        #[cfg(windows)]
        let uia = crate::windows::PythonUiAutomation::new();
        #[cfg(target_os = "linux")]
        let uia = crate::uia::UnavailableUiAutomation::new("UI Automation");
        // Цепочка движков: RapidOCR первым, Tesseract резервом. Отсутствие
        // одного не отменяет другой, а если нет ни одного — отказ назовёт обе
        // причины (см. `windows::ocr_chain`).
        #[cfg(windows)]
        let ocr = crate::windows::OcrChain::discover();
        #[cfg(target_os = "linux")]
        let ocr = crate::ocr::UnavailableOcrService::new("OCR");
        #[cfg(windows)]
        let input = crate::windows::Win32InputService;
        #[cfg(target_os = "linux")]
        let input = crate::input::UnavailableInputService::new("ввод");
        #[cfg(windows)]
        let clipboard = crate::windows::Win32ClipboardService;
        #[cfg(target_os = "linux")]
        let clipboard = crate::input::UnavailableClipboardService::new("буфер обмена");
        #[cfg(windows)]
        let windows_control = crate::windows::Win32WindowControl;
        #[cfg(target_os = "linux")]
        let windows_control = crate::input::UnavailableWindowControl::new("управление окнами");
        Ok(Self {
            os,
            capabilities,
            implementations: IMPLEMENTATIONS,
            apps: CommandAppService::new(),
            processes: SysinfoProcessService,
            windows,
            files,
            audio,
            microphone,
            hotkeys,
            system: SysinfoSystemService,
            network: TcpNetworkService,
            remote,
            services,
            logs,
            speech,
            speech_fallback,
            screen,
            uia,
            ocr,
            input,
            clipboard,
            windows_control,
            #[cfg(windows)]
            speech_natural,
            #[cfg(windows)]
            silero,
        })
    }

    /// Контракты Шага 11.1, предоставленные этой платформой.
    pub fn available_contracts(&self) -> [&'static str; 8] {
        contracts_present(
            &self.apps,
            &self.processes,
            &self.windows,
            &self.files,
            &self.audio,
            &self.system,
            &self.network,
            &self.remote,
        )
    }

    /// Отчёт о контрактах: что и чем реализовано.
    pub fn contract_status(&self) -> Vec<ContractStatus> {
        CONTRACTS
            .iter()
            .zip(self.implementations)
            .map(|(contract, implementation)| ContractStatus {
                id: contract.id,
                spec_name: contract.spec_name,
                adapter_present: true,
                implementation,
            })
            .collect()
    }

    /// Приложения.
    pub fn apps(&self) -> &dyn AppService {
        &self.apps
    }

    /// Зарегистрировать системные обработчики, которые есть только на этой ОС.
    ///
    /// На Windows это обработчик ссылок и медиафайлов (`rundll32
    /// url.dll,FileProtocolHandler`) под идентификатором
    /// `media.default-player`. На остальных системах ничего не добавляет:
    /// ссылки там открывает [`crate::open_url`].
    pub fn register_system_handlers(&mut self) {
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("WINDIR") {
            let player = PathBuf::from(system_root)
                .join("System32")
                .join("rundll32.exe");
            if player.is_file() {
                let _ = self.apps_mut().register(
                    crate::apps::AppEntry::new(
                        "media.default-player",
                        "Системный обработчик медиафайлов",
                        player,
                    )
                    .with_arg("url.dll,FileProtocolHandler"),
                );
            }
        }
    }

    /// Реестр приложений (для регистрации программ).
    pub fn apps_mut(&mut self) -> &mut CommandAppService {
        &mut self.apps
    }

    /// Процессы.
    pub fn processes(&self) -> &dyn ProcessService {
        &self.processes
    }

    /// Окна.
    pub fn windows(&self) -> &dyn WindowService {
        &self.windows
    }

    /// Файлы.
    pub fn files(&self) -> &dyn FileService {
        &self.files
    }

    /// Звук.
    pub fn audio(&self) -> &dyn AudioService {
        &self.audio
    }

    /// Микрофон (Шаг 12.4).
    pub fn microphone(&self) -> &dyn MicrophoneService {
        &self.microphone
    }

    /// Глобальные горячие клавиши (Шаг 12.4).
    pub fn hotkeys(&self) -> &dyn HotkeyService {
        &self.hotkeys
    }

    /// Системная информация.
    pub fn system(&self) -> &dyn SystemInfoService {
        &self.system
    }

    /// Прочитать температуры только из реальных доступных платформенных датчиков.
    /// Отсутствующие датчики дают пустой список, не синтезированные значения.
    pub fn temperatures(&self) -> Vec<crate::traits::TemperatureReading> {
        let mut readings = Vec::new();

        // Драйвер NVIDIA предоставляет температуру GPU одинаково на обеих ОС.
        let args = [
            "--query-gpu=name,temperature.gpu".to_string(),
            "--format=csv,noheader,nounits".to_string(),
        ];
        if let Ok(output) = crate::exec::run("nvidia-smi", &args, std::time::Duration::from_secs(3))
        {
            if output.success() {
                readings.extend(Self::parse_nvidia_temperatures(&output.stdout));
            }
        }

        #[cfg(target_os = "linux")]
        {
            let root = std::path::Path::new("/sys/class/thermal");
            if let Ok(entries) = std::fs::read_dir(root) {
                for entry in entries.flatten().take(64) {
                    let path = entry.path();
                    if !entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("thermal_zone")
                    {
                        continue;
                    }
                    let Ok(raw) = std::fs::read_to_string(path.join("temp")) else {
                        continue;
                    };
                    let Ok(milli_celsius) = raw.trim().parse::<i64>() else {
                        continue;
                    };
                    let celsius = milli_celsius as f32 / 1000.0;
                    if !celsius.is_finite() || !(-20.0..=150.0).contains(&celsius) {
                        continue;
                    }
                    let sensor = std::fs::read_to_string(path.join("type"))
                        .map(|value| value.trim().to_string())
                        .unwrap_or_else(|_| entry.file_name().to_string_lossy().to_string());
                    readings.push(crate::traits::TemperatureReading {
                        sensor,
                        celsius,
                        source: "sysfs thermal zone".to_string(),
                    });
                }
            }
        }

        readings
    }

    /// Парсер вывода `nvidia-smi --format=csv,noheader,nounits`.
    pub fn parse_nvidia_temperatures(text: &str) -> Vec<crate::traits::TemperatureReading> {
        text.lines()
            .filter_map(|line| {
                let (name, raw) = line.rsplit_once(',')?;
                let celsius = raw.trim().parse::<f32>().ok()?;
                (celsius.is_finite() && (-20.0..=150.0).contains(&celsius)).then(|| {
                    crate::traits::TemperatureReading {
                        sensor: name.trim().to_string(),
                        celsius,
                        source: "nvidia-smi".to_string(),
                    }
                })
            })
            .collect()
    }

    /// Сеть.
    pub fn network(&self) -> &dyn NetworkService {
        &self.network
    }

    /// Удалённые хосты.
    pub fn remote(&self) -> &RemoteHostRegistry {
        &self.remote
    }

    /// Системные службы.
    pub fn services(&self) -> &dyn ServiceControl {
        &self.services
    }

    /// Системные журналы.
    pub fn logs(&self) -> &dyn LogService {
        &self.logs
    }

    /// Основной движок синтеза речи (Шаг 12.5).
    ///
    /// Если доступен естественный нейроголос Piper, он и является основным;
    /// иначе — штатный WinRT-движок Windows. Это не подмена: оба реально
    /// синтезируют звук, а выбор фиксируется в [`Platform::natural_voice_available`].
    pub fn speech(&self) -> &dyn SpeechService {
        #[cfg(windows)]
        {
            if let Some(silero) = &self.silero {
                return silero.as_ref();
            }
            if let Some(piper) = &self.speech_natural {
                return piper;
            }
        }
        &self.speech
    }

    /// Резервный движок синтеза речи (Шаг 12.5).
    ///
    /// При доступном Silero резерв — WinRT; иначе при Piper — WinRT; иначе SAPI.
    pub fn speech_fallback(&self) -> &dyn SpeechService {
        #[cfg(windows)]
        {
            if self.silero.is_some() || self.speech_natural.is_some() {
                return &self.speech;
            }
        }
        &self.speech_fallback
    }

    /// Владеемые движки синтеза для очереди `ixi-voice`.
    ///
    /// Порядок: Silero (голос Kira: xenia/kseniya/baya) → Piper → WinRT →
    /// SAPI. Каждый движок реально синтезирует WAV; отсутствующий честно
    /// пропускается.
    pub fn speech_owned(&self) -> (Arc<dyn SpeechService>, Arc<dyn SpeechService>) {
        #[cfg(windows)]
        {
            if let Some(silero) = &self.silero {
                return (Arc::clone(silero), Arc::new(WinRtSpeechService::default()));
            }
            match &self.speech_natural {
                Some(piper) => (
                    Arc::new(piper.clone()),
                    Arc::new(WinRtSpeechService::default()),
                ),
                None => (
                    Arc::new(WinRtSpeechService::default()),
                    Arc::new(SapiSpeechService::default()),
                ),
            }
        }
        #[cfg(target_os = "linux")]
        {
            (
                Arc::new(crate::speech::UnavailableSpeechService::new("синтез речи")),
                Arc::new(crate::speech::UnavailableSpeechService::new(
                    "резервный синтез речи",
                )),
            )
        }
    }

    /// Естественный нейроголос доступен?
    pub fn natural_voice_available(&self) -> bool {
        #[cfg(windows)]
        {
            self.silero.is_some() || self.speech_natural.is_some()
        }
        #[cfg(target_os = "linux")]
        {
            false
        }
    }

    /// Голос Kira (Silero) доступен?
    pub fn silero_available(&self) -> bool {
        #[cfg(windows)]
        {
            self.silero.is_some()
        }
        #[cfg(target_os = "linux")]
        {
            false
        }
    }

    /// Захват экрана и мониторов (Шаг 12.6.1.1).
    pub fn screen(&self) -> &dyn crate::traits::ScreenService {
        &self.screen
    }

    /// Структура интерфейса через Windows UI Automation (Шаг 12.6.1.2).
    pub fn uia(&self) -> &dyn crate::traits::UiAutomationService {
        &self.uia
    }

    /// Локальный OCR (Шаг 12.6.1.2).
    pub fn ocr(&self) -> &dyn crate::traits::OcrService {
        &self.ocr
    }

    /// Ввод мышью/клавиатурой (Шаг 12.6.1.3).
    pub fn input(&self) -> &dyn crate::traits::InputService {
        &self.input
    }

    /// Буфер обмена (Шаг 12.6.1.3).
    pub fn clipboard(&self) -> &dyn crate::traits::ClipboardService {
        &self.clipboard
    }

    /// Управление окнами (Шаг 12.6.1.3).
    pub fn window_control(&self) -> &WindowControlAdapter {
        &self.windows_control
    }
    /// Описание контракта по его имени.
    pub fn contract(&self, id: &str) -> Option<Contract> {
        CONTRACTS.iter().copied().find(|contract| contract.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn platform() -> (tempfile::TempDir, Platform) {
        let temporary = tempfile::tempdir().expect("каталог");
        let platform =
            Platform::current_with(temporary.path(), DEFAULT_MAX_READ).expect("платформа");
        (temporary, platform)
    }

    #[test]
    fn every_contract_of_step_11_1_is_available() {
        let (_temporary, platform) = platform();
        assert_eq!(
            platform.available_contracts(),
            CONTRACTS.map(|item| item.id)
        );
        let status = platform.contract_status();
        assert_eq!(status.len(), 8);
        assert!(status.iter().all(|item| item.adapter_present));
        assert!(status.iter().all(|item| !item.implementation.is_empty()));
    }

    #[test]
    fn platform_reports_its_own_operating_system() {
        let (_temporary, platform) = platform();
        assert_eq!(platform.os, current_os());
        assert_eq!(platform.capabilities.os, current_os());
        let info = platform.system().info().expect("системная информация");
        assert_eq!(info.os, platform.os);
    }

    #[test]
    fn nvidia_temperature_parser_rejects_headers_non_finite_and_implausible_values() {
        let readings = Platform::parse_nvidia_temperatures(
            "NVIDIA GeForce RTX, 61\nGPU, temperature\nAnother GPU, nan\nHot GPU, 999\n",
        );
        assert_eq!(readings.len(), 1);
        assert_eq!(readings[0].sensor, "NVIDIA GeForce RTX");
        assert_eq!(readings[0].celsius, 61.0);
        assert_eq!(readings[0].source, "nvidia-smi");
    }

    #[test]
    fn nvidia_temperature_parser_handles_multiple_gpus() {
        let readings = Platform::parse_nvidia_temperatures("GPU 0, 40\nGPU 1, 55\n");
        assert_eq!(readings.len(), 2);
        assert_eq!(readings[1].sensor, "GPU 1");
        assert_eq!(readings[1].celsius, 55.0);
    }

    #[test]
    fn application_registry_is_wired_into_the_platform() {
        let (_temporary, mut platform) = platform();
        assert!(platform.apps().list().is_empty());
        let (program, args) = crate::apps::immediate_exit_program();
        let mut entry = crate::apps::AppEntry::new("selftest.exit", "Самопроверка", program);
        for argument in args {
            entry = entry.with_arg(argument);
        }
        platform.apps_mut().register(entry).expect("регистрация");
        assert_eq!(platform.apps().list().len(), 1);
    }

    #[test]
    fn files_are_confined_to_the_platform_workdir() {
        let (temporary, platform) = platform();
        let expected = temporary.path().canonicalize().expect("канонический путь");
        assert_eq!(platform.files().root(), expected.as_path());
        let error = platform
            .files()
            .read_text(std::path::Path::new("../escape.txt"), 16)
            .expect_err("выход за песочницу");
        assert!(
            matches!(error, crate::error::PlatformError::Denied(_)),
            "{error}"
        );
    }

    #[test]
    fn service_contract_is_honest_on_each_platform() {
        let (_temporary, platform) = platform();
        assert!(!platform.services().backend().is_empty());
        let error = platform
            .services()
            .status("definitely-not-a-real-unit")
            .expect_err("службы нет");
        // Windows: службами управляет штатный `sc.exe`; несуществующее имя —
        // типизированный отказ, а не выдуманное состояние.
        // Linux: либо systemd отсутствует, либо службы действительно нет.
        #[cfg(windows)]
        assert!(
            matches!(error, crate::error::PlatformError::Failed(_)),
            "{error}"
        );
        #[cfg(target_os = "linux")]
        assert!(
            error.is_unsupported()
                || error.is_unavailable()
                || matches!(error, crate::error::PlatformError::Failed(_)),
            "{error}"
        );
    }
}
