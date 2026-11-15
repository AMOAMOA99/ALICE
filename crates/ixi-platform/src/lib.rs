//! IXI: платформенный слой (Этап 11).
//!
//! Крейт разделяет две вещи, которые легко перепутать:
//!
//! * **Общие контракты** ([`traits`]) — приложения, процессы, окна, файлы,
//!   аудио, системная информация, сеть и удалённые хосты (Шаг 11.1). Они
//!   одинаковы на Windows и Linux, и это проверяется сборкой
//!   ([`Platform::available_contracts`]).
//! * **Платформенные адаптеры** ([`windows`], [`linux`]) — то, что физически
//!   выполняется на конкретной ОС. Различия Linux (systemd, дисплейные серверы,
//!   аудиосистемы, пакетные менеджеры, пути) не угадываются, а обнаруживаются
//!   ([`capabilities`], Шаг 11.4); при отсутствии возможности контракт отвечает
//!   `Unavailable` с причиной.
//!
//! Три правила, которые соблюдаются без исключений:
//!
//! 1. Нет фиктивных реализаций. Если возможности нет — это [`PlatformError::Unavailable`]
//!    или [`PlatformError::Unsupported`], а не «успех вообще».
//! 2. Нет произвольного текста в оболочке. Приложения запускаются из реестра
//!    без оболочки ([`apps`]), удалённые операции предопределены и проверяются
//!    ([`remote`], Шаг 11.6).
//! 3. Нет секретов открытым текстом. Удалённый хост хранит только ссылку на
//!    секрет ([`SecretRef`]), а не значение (Шаг 11.5).
//!
//! Кроссплатформенность не объявляется по факту компиляции: см.
//! [`verification_report`] и `tests/platform_criteria.rs` (Шаг 11.7).
//!
//! # Пример
//!
//! ```no_run
//! use ixi_platform::Platform;
//! use ixi_platform::traits::{NetworkService, ProcessService};
//! use std::time::Duration;
//!
//! # fn main() -> ixi_platform::Result<()> {
//! let platform = Platform::current()?;
//! let processes = platform.processes().list()?;
//! println!("процессов: {}", processes.len());
//! let outcome = platform
//!     .network()
//!     .probe("127.0.0.1", 1, Duration::from_millis(500))?;
//! println!("проверка порта: {outcome:?}");
//! # Ok(())
//! # }
//! ```
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod apps;
pub mod blake2b;
pub mod capabilities;
pub mod data_dir;
pub mod db_key;
pub mod env;
pub mod error;
pub mod exec;
pub mod files;
pub mod input;
pub mod job;
pub mod media;
pub mod minisign;
pub mod model_manifest;
pub mod network;
pub mod neural_voice;
pub mod ocr;
pub mod platform;
pub mod process;
pub mod remote;
pub mod screen;
mod service_parse;
pub mod shell_open;
pub mod speech;
pub mod sysinfo_adapters;
pub mod traits;
pub mod uia;
pub mod update_source;
pub mod updater;

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(windows)]
pub mod windows;

pub use apps::{AppEntry, CommandAppService};
pub use capabilities::{current_os, OsKind, PlatformCapabilities};
pub use error::{PlatformError, Result};
pub use files::SandboxFileService;
pub use input::{UnavailableClipboardService, UnavailableInputService};
pub use media::{now_playing, NowPlaying};
pub use network::{normalize_proxy, system_proxy, TcpNetworkService};
pub use neural_voice::{
    neural_voice_available, neural_voice_model, open_neural_voice, NeuralVoice, VoiceMetrics,
};
pub use platform::{
    alarm_sound, encode_png, local_date_label, local_time_label, local_utc_offset_min,
    ContractStatus, Platform, DEFAULT_MAX_READ,
};
pub use process::hide_console;
pub use remote::{
    ConnectionMethod, ConnectionState, HostRecord, RemoteHostRegistry, RemoteHostService,
    RemoteOperation, RemoteOperationKind, RemoteOutput, SecretRef, ServiceName, Transport,
};
pub use screen::UnavailableScreenService;
pub use shell_open::open_url;
pub use speech::UnavailableSpeechService;
pub use sysinfo_adapters::{SysinfoProcessService, SysinfoSystemService};
pub use uia::UnavailableUiAutomation;

pub use traits::{
    validate_percent, ActiveWindow, AppInfo, AppService, AudioCapture, AudioChunk, AudioService,
    CaptureTarget, ClipboardService, Contract, DiskInfo, FileEntry, FileService, HotkeyModifiers,
    HotkeyRegistration, HotkeyService, HotkeySpec, InputAction, InputDevice, InputService,
    LaunchOutcome, LaunchRequest, LogService, MicrophoneService, MonitorInfo, MouseButton,
    NetworkService, OcrMode, OcrService, OcrText, OcrWord, OutputDevice, PcmFormat, ProbeOutcome,
    ProcessInfo, ProcessService, ScreenCapture, ScreenService, ServiceControl, SpeechRequest,
    SpeechService, SpeechVoice, SystemInfo, SystemInfoService, TemperatureReading,
    UiAutomationService, UiNode, UiQuery, UiRect, UiTree, UnitStatus, VoiceReference, VolumeState,
    WindowInfo, WindowService, WindowState, CONTRACTS,
};

/// Переменная окружения, которой отмечаются подтверждённые прогоны на других ОС.
///
/// Значение — список ОС через запятую, например `windows,linux`. Переменная
/// ставится вручную после настоящего прогона на соответствующей машине: система
/// не делает вид, что проверила то, чего не проверяла.
pub const EVIDENCE_ENV: &str = "IXI_PLATFORM_EVIDENCE";

/// Подготовить процесс к работе с координатами, окнами и захватом экрана.
///
/// Вызывать **как можно раньше** — до создания окон и до любых координатных
/// запросов: осведомлённость о DPI задаётся один раз за процесс, и позже
/// система отказывает. На Linux делать нечего: там координатами управляет
/// компоновщик окон, а API отдают пиксели уже в физической системе.
pub fn prepare_process() {
    #[cfg(windows)]
    {
        // Значение читается из системы и остаётся доступным через
        // `windows::dpi_awareness()` — вызывающий не обязан верить на слово.
        let _ = windows::ensure_dpi_awareness();
    }
}

/// Осведомлённость процесса о DPI как строка для журнала и интерфейса.
///
/// `None` вне Windows: там понятие DPI-awareness процесса не применяется.
pub fn dpi_awareness() -> Option<&'static str> {
    #[cfg(windows)]
    {
        Some(windows::dpi_awareness().as_str())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Отчёт о проверке на реальных системах (Шаг 11.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerificationReport {
    /// Операционная система текущего прогона.
    pub running_on: OsKind,
    /// ОС, для которых есть подтверждение реальным прогоном.
    pub verified: Vec<OsKind>,
    /// ОС, которых для полной кроссплатформенной проверки не хватает.
    pub missing: Vec<OsKind>,
}

impl VerificationReport {
    /// Кроссплатформенная проверка подтверждена целиком?
    pub fn complete(&self) -> bool {
        self.missing.is_empty()
    }

    /// Человекочитаемое заключение.
    pub fn summary(&self) -> String {
        if self.complete() {
            format!(
                "кроссплатформенная проверка подтверждена прогонами: {}",
                self.verified
                    .iter()
                    .map(|kind| kind.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            format!(
                "кроссплатформенная проверка не завершена: прогон на {} подтверждён, ожидается {}",
                self.running_on.as_str(),
                self.missing
                    .iter()
                    .map(|kind| kind.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }
}

/// Построить отчёт по явно заданным данным.
pub fn verification_report_for(running_on: OsKind, evidence: &str) -> VerificationReport {
    let mut verified = vec![running_on];
    for part in
        evidence.split(|symbol: char| symbol == ',' || symbol == ';' || symbol.is_whitespace())
    {
        let kind = match part.trim().to_ascii_lowercase().as_str() {
            "windows" => Some(OsKind::Windows),
            "linux" => Some(OsKind::Linux),
            _ => None,
        };
        if let Some(kind) = kind {
            if !verified.contains(&kind) {
                verified.push(kind);
            }
        }
    }
    let mut missing = Vec::new();
    for kind in [OsKind::Windows, OsKind::Linux] {
        if !verified.contains(&kind) {
            missing.push(kind);
        }
    }
    VerificationReport {
        running_on,
        verified,
        missing,
    }
}

/// Отчёт о проверке для текущего прогона.
pub fn verification_report() -> VerificationReport {
    let evidence = std::env::var(EVIDENCE_ENV).unwrap_or_default();
    verification_report_for(current_os(), &evidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_host_run_never_claims_complete_cross_platform_verification() {
        let report = verification_report_for(OsKind::Windows, "");
        assert!(!report.complete());
        assert_eq!(report.running_on, OsKind::Windows);
        assert_eq!(report.verified, vec![OsKind::Windows]);
        assert_eq!(report.missing, vec![OsKind::Linux]);
        assert!(report.summary().contains("не завершена"));
    }

    #[test]
    fn cross_platform_verification_requires_explicit_evidence() {
        let report = verification_report_for(OsKind::Windows, "linux");
        assert!(report.complete());
        assert_eq!(report.verified, vec![OsKind::Windows, OsKind::Linux]);
        assert!(report.missing.is_empty());
        assert!(report.summary().contains("подтверждена"));
    }

    #[test]
    fn evidence_parsing_ignores_noise_and_duplicates() {
        let report = verification_report_for(OsKind::Linux, " WINDOWS, linux ; windows, андроид ");
        assert_eq!(report.verified, vec![OsKind::Linux, OsKind::Windows]);
        assert!(report.complete());
    }

    #[test]
    fn current_run_evidence_is_consistent_with_this_host() {
        let report = verification_report();
        assert_eq!(report.running_on, current_os());
        assert!(report.verified.contains(&current_os()));
    }
}
