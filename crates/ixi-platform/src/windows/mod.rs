//! Windows-адаптер (Шаг 11.2).
//!
//! Реализованы ровно те возможности, которые требует спецификация: запуск
//! приложений (общий [`crate::apps`]), перечисление процессов и системная
//! информация (общий [`crate::sysinfo_adapters`]), файлы (общий
//! [`crate::files`]), окна и изменение громкости — через Win32
//! ([`win32`], единственный модуль с FFI, см. ADR-0008).
//!
//! Службы Windows управляются через штатный `sc.exe` ([`WindowsServiceControl`]).
//! Журналы Windows в список Шага 11.2 не входят, поэтому их контракт честно
//! отвечает `Unsupported`, а не имитирует работу.

mod input;
pub mod job;
pub mod now_playing;
mod ocr_chain;
pub mod png;
pub mod qwen_tts;
mod rapid_ocr;
mod screen;
pub mod silero;
mod speech;
mod tesseract;
mod uia;
mod win32;

pub use input::{
    key_event, pressed_keys, release_all, type_text, Win32ClipboardService, Win32InputService,
    Win32WindowControl,
};
pub use job::ModelJob;
pub use ocr_chain::OcrChain;
pub use png::encode_png;
pub use qwen_tts::QwenSpeechService;
pub use rapid_ocr::RapidOcrService;
pub use screen::Win32ScreenService;
pub use silero::SileroSpeechService;
pub use speech::{PiperSpeechService, SapiSpeechService, WinRtSpeechService};
pub use tesseract::TesseractOcrService;
pub use uia::PythonUiAutomation;
pub use win32::{
    dpi_awareness, ensure_dpi_awareness, enumerate_windows, internet_proxy, local_date_label,
    local_time_label, local_utc_offset_min, restore_window, virtual_screen, window_rect,
    window_state, DpiAwareness, RawWindow,
};

use std::path::Path;

/// Поднять окно уже запущенной программы.
///
/// Возвращает `pid` работающего процесса, если нашлось его видимое окно.
/// Нужно, чтобы второй `app.open` не открывал второе окно, а показывал
/// существующее. Окно поднимается по возможности: если система не отдала
/// фокус (foreground lock), процесс всё равно считается работающим.
pub fn focus_running_app(program: &Path) -> Option<u32> {
    let name = program.file_name()?.to_string_lossy().to_lowercase();
    let system = sysinfo::System::new_all();
    let pids: Vec<u32> = system
        .processes()
        .iter()
        .filter(|(_, process)| process.name().to_string_lossy().to_lowercase() == name)
        .map(|(pid, _)| pid.as_u32())
        .collect();
    if pids.is_empty() {
        return None;
    }
    let windows = win32::enumerate_windows().ok()?;
    let found = windows
        .iter()
        .find(|window| window.visible && pids.contains(&window.process_id))?;
    let _ = win32::focus_window(found.id);
    Some(found.process_id)
}

use crate::error::{PlatformError, Result};
use crate::traits::{
    validate_percent, AudioCapture, AudioService, HotkeyRegistration, HotkeyService, HotkeySpec,
    InputDevice, LogService, MicrophoneService, PcmFormat, ServiceControl, UnitStatus, VolumeState,
    WindowInfo, WindowService,
};

/// Окна верхнего уровня через Win32 API.
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32WindowService;

/// Преобразовать оконную запись Win32 в общий контракт.
fn convert_window(window: RawWindow, active: Option<u64>) -> WindowInfo {
    WindowInfo {
        id: window.id,
        title: window.title,
        process_id: Some(window.process_id),
        visible: window.visible,
        active: active == Some(window.id),
    }
}

impl WindowService for Win32WindowService {
    fn list(&self) -> Result<Vec<WindowInfo>> {
        let active = win32::foreground_window();
        let windows = win32::enumerate_windows()?;
        Ok(windows
            .into_iter()
            .filter(|window| window.visible && !window.title.is_empty())
            .map(|window| convert_window(window, active))
            .collect())
    }

    fn active(&self) -> Result<Option<WindowInfo>> {
        let Some(id) = win32::foreground_window() else {
            return Ok(None);
        };
        let windows = win32::enumerate_windows()?;
        if let Some(window) = windows.into_iter().find(|window| window.id == id) {
            return Ok(Some(convert_window(window, Some(id))));
        }
        // Окно могло не попасть в перечень (например, без заголовка).
        let title = win32::window_title_by_id(id)?;
        Ok(Some(WindowInfo {
            id,
            title,
            process_id: None,
            visible: true,
            active: true,
        }))
    }

    fn focus(&self, id: u64) -> Result<()> {
        win32::focus_window(id)
    }
}

/// Громкость через Windows Core Audio.
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32AudioService;
impl AudioService for Win32AudioService {
    fn state(&self) -> Result<VolumeState> {
        let (level, muted) = win32::volume_state()?;
        Ok(VolumeState {
            percent: (level * 100.0).clamp(0.0, 100.0),
            muted,
        })
    }

    fn set_percent(&self, percent: f32) -> Result<VolumeState> {
        validate_percent(percent)?;
        win32::set_volume_scalar(percent / 100.0)?;
        self.state()
    }

    fn set_muted(&self, muted: bool) -> Result<VolumeState> {
        win32::set_volume_muted(muted)?;
        self.state()
    }
}

/// Короткий системный сигнал (звонок таймера).
///
/// Тонкая обёртка над Win32: логики здесь нет, только перевод ошибки.
pub fn alarm() -> Result<()> {
    win32::alarm_sound()
}

/// Захват звука с микрофона через winmm (Шаг 12.4).
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32MicrophoneService;

impl MicrophoneService for Win32MicrophoneService {
    fn devices(&self) -> Result<Vec<InputDevice>> {
        win32::input_devices()
    }

    fn start(&self, device: Option<&str>, format: PcmFormat) -> Result<Box<dyn AudioCapture>> {
        Ok(Box::new(win32::WaveInCapture::open(device, format)?))
    }
}

/// Глобальные горячие клавиши Windows (Шаг 12.4).
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32HotkeyService;

impl HotkeyService for Win32HotkeyService {
    fn register(&self, spec: HotkeySpec) -> Result<HotkeyRegistration> {
        win32::register_hotkey(spec)
    }
}

/// Управление службами Windows через штатный `sc.exe`.
///
/// Без FFI и без оболочки: имя службы уходит отдельным аргументом после
/// проверки. Запуск, остановка и перезапуск требуют прав администратора;
/// без них операция честно отвечает об этом, UAC не обходится.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsServiceControl;

impl WindowsServiceControl {
    fn sc(args: &[&str], limit: std::time::Duration) -> Result<crate::exec::CommandOutput> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        crate::exec::run("sc.exe", &args, limit)
    }

    fn checked(unit: &str) -> Result<()> {
        if crate::service_parse::valid_service_name(unit) {
            Ok(())
        } else {
            Err(PlatformError::invalid(format!(
                "недопустимое имя службы «{unit}»"
            )))
        }
    }

    fn failure(unit: &str, action: &str, code: i32) -> PlatformError {
        use crate::service_parse::{classify_exit, ScOutcome};
        match classify_exit(code) {
            ScOutcome::NotFound => PlatformError::failed(format!("служба «{unit}» не найдена")),
            ScOutcome::AccessDenied => PlatformError::failed(format!(
                "{action} службы «{unit}»: нужны права администратора (запустите IXI от имени администратора)"
            )),
            _ => PlatformError::failed(format!("{action} службы «{unit}»: sc.exe вернул код {code}")),
        }
    }

    fn wait_for(&self, unit: &str, wanted: &str, limit: std::time::Duration) -> Result<()> {
        let started = std::time::Instant::now();
        loop {
            if self.status(unit)?.state == wanted {
                return Ok(());
            }
            if started.elapsed() >= limit {
                return Err(PlatformError::timeout(format!(
                    "служба «{unit}» не перешла в состояние {wanted} за {} с",
                    limit.as_secs()
                )));
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
}

impl ServiceControl for WindowsServiceControl {
    fn backend(&self) -> &'static str {
        "windows-service-manager"
    }

    fn status(&self, unit: &str) -> Result<UnitStatus> {
        Self::checked(unit)?;
        let output = Self::sc(&["query", unit], std::time::Duration::from_secs(15))?;
        if !output.success() {
            return Err(Self::failure(unit, "запрос состояния", output.exit_code));
        }
        crate::service_parse::parse_sc_query(&output.stdout)
            .into_iter()
            .next()
            .ok_or_else(|| PlatformError::failed(format!("состояние службы «{unit}» не разобрано")))
    }

    fn start(&self, unit: &str) -> Result<()> {
        use crate::service_parse::{classify_exit, ScOutcome};
        Self::checked(unit)?;
        let output = Self::sc(&["start", unit], std::time::Duration::from_secs(30))?;
        match classify_exit(output.exit_code) {
            ScOutcome::Done | ScOutcome::AlreadyRunning => Ok(()),
            _ => Err(Self::failure(unit, "запуск", output.exit_code)),
        }
    }

    fn stop(&self, unit: &str) -> Result<()> {
        use crate::service_parse::{classify_exit, ScOutcome};
        Self::checked(unit)?;
        let output = Self::sc(&["stop", unit], std::time::Duration::from_secs(30))?;
        match classify_exit(output.exit_code) {
            ScOutcome::Done | ScOutcome::NotRunning => Ok(()),
            _ => Err(Self::failure(unit, "остановка", output.exit_code)),
        }
    }

    fn restart(&self, unit: &str) -> Result<()> {
        self.stop(unit)?;
        self.wait_for(unit, "stopped", std::time::Duration::from_secs(30))?;
        self.start(unit)
    }

    fn units(&self) -> Result<Vec<UnitStatus>> {
        let output = Self::sc(
            &["query", "type=", "service", "state=", "all"],
            std::time::Duration::from_secs(30),
        )?;
        if !output.success() {
            return Err(PlatformError::failed(format!(
                "перечень служб не получен: sc.exe вернул код {}",
                output.exit_code
            )));
        }
        let mut units = crate::service_parse::parse_sc_query(&output.stdout);
        units.sort_by_key(|unit| unit.unit.to_lowercase());
        Ok(units)
    }
}

/// Журналы Windows.
///
/// В Шаге 11.2 журналы не перечислены: требуются Шагом 11.3 для Linux.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsLogService;

impl LogService for WindowsLogService {
    fn backend(&self) -> &'static str {
        "windows-event-log"
    }

    fn tail(&self, _unit: Option<&str>, _lines: u16) -> Result<Vec<String>> {
        Err(PlatformError::unsupported(
            "чтение журнала событий Windows не входит в перечень Шага 11.2",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::HotkeyModifiers;
    use std::time::Duration;

    #[test]
    fn windows_audio_and_windows_contracts_are_not_faked() {
        // Службы теперь реальные (sc.exe); подделкой остаётся только журнал.
        let services = WindowsServiceControl;
        assert_eq!(services.backend(), "windows-service-manager");
        assert!(
            services.status("bad/name").is_err(),
            "недопустимое имя отклоняется до запуска sc"
        );
        let logs = WindowsLogService;
        assert!(logs
            .tail(None, 10)
            .expect_err("не поддерживается")
            .is_unsupported());
    }

    #[test]
    fn dpi_awareness_is_reported_and_stable() {
        bounded(
            "осведомлённость о DPI",
            Duration::from_secs(5),
            || {
                let first = win32::ensure_dpi_awareness();
                let second = win32::dpi_awareness();
                assert_eq!(first, second, "осведомлённость меняется между вызовами");
                assert_ne!(first, win32::DpiAwareness::Unknown);
                eprintln!("DPI-awareness: {}", first.as_str());
            },
        );
    }

    #[test]
    fn monitors_fit_inside_the_virtual_screen() {
        bounded(
            "мониторы внутри виртуального экрана",
            Duration::from_secs(10),
            || {
                let (vx, vy, vw, vh) = win32::virtual_screen();
                assert!(vw > 0 && vh > 0, "виртуальный экран пуст: {vw}x{vh}");
                let monitors = win32::monitors().expect("перечисление мониторов");
                assert!(!monitors.is_empty(), "мониторов не найдено");
                let (right, bottom) = (vx + vw as i32, vy + vh as i32);
                for monitor in &monitors {
                    let monitor_right = monitor.x.saturating_add(monitor.width as i32);
                    let monitor_bottom = monitor.y.saturating_add(monitor.height as i32);
                    assert!(
                        monitor.x >= vx && monitor.y >= vy,
                        "монитор {} начинается вне виртуального экрана",
                        monitor.id
                    );
                    assert!(
                        monitor_right <= right && monitor_bottom <= bottom,
                        "монитор {} выходит за виртуальный экран",
                        monitor.id
                    );
                    assert!(monitor.width > 0 && monitor.height > 0);
                    eprintln!(
                        "монитор {} : ({}, {}) {}x{} масштаб {}%",
                        monitor.name,
                        monitor.x,
                        monitor.y,
                        monitor.width,
                        monitor.height,
                        monitor.scale_percent
                    );
                }
            },
        );
    }

    #[test]
    fn window_records_report_activity_marker() {
        let window = RawWindow {
            id: 42,
            title: "Заголовок".to_string(),
            process_id: 7,
            visible: true,
        };
        let active = convert_window(window.clone(), Some(42));
        assert!(active.active);
        assert_eq!(active.process_id, Some(7));
        let inactive = convert_window(window, Some(1));
        assert!(!inactive.active);
    }

    #[test]
    fn volume_percent_validation_is_shared_between_platforms() {
        let audio = Win32AudioService;
        assert!(matches!(
            audio.set_percent(150.0),
            Err(PlatformError::InvalidArgument(_))
        ));
        assert!(matches!(
            audio.set_percent(f32::NAN),
            Err(PlatformError::InvalidArgument(_))
        ));
    }

    fn bounded(name: &str, limit: Duration, body: impl FnOnce() + Send + 'static) {
        let (sender, receiver) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            body();
            let _ = sender.send(());
        });
        assert!(
            receiver.recv_timeout(limit).is_ok(),
            "тест '{name}' не уложился в {limit:?}"
        );
        handle.join().expect("поток теста");
    }

    #[test]
    fn microphone_reads_real_audio_or_reports_no_device() {
        bounded("микрофон", Duration::from_secs(15), || {
            let microphone = Win32MicrophoneService;
            let devices = microphone.devices().expect("перечисление устройств");
            eprintln!(
                "микрофоны: {:?}",
                devices
                    .iter()
                    .map(|device| device.name.as_str())
                    .collect::<Vec<_>>()
            );
            if devices.is_empty() {
                let error = match microphone.start(None, PcmFormat::SPEECH) {
                    Ok(_) => panic!("без устройства захват не должен открываться"),
                    Err(error) => error,
                };
                assert!(
                    error.is_unavailable() || matches!(error, PlatformError::NotFound(_)),
                    "{error:?}"
                );
                return;
            }
            let mut capture = microphone
                .start(None, PcmFormat::SPEECH)
                .expect("захват с устройства по умолчанию");
            assert!(capture.is_running());
            let mut total = 0usize;
            for _ in 0..20 {
                match capture.read(1600, Duration::from_millis(200)) {
                    Ok(chunk) => {
                        assert_eq!(chunk.format, PcmFormat::SPEECH);
                        total += chunk.samples.len();
                    }
                    Err(error) => assert!(matches!(error, PlatformError::Timeout(_)), "{error:?}"),
                }
                if total >= 4800 {
                    break;
                }
            }
            assert!(total > 0, "с микрофона не пришло ни одного отсчёта");
            capture.stop();
            assert!(!capture.is_running());
        });
    }

    #[test]
    fn unknown_microphone_id_is_not_a_silent_success() {
        bounded(
            "неизвестный микрофон",
            Duration::from_secs(10),
            || {
                let error = match Win32MicrophoneService.start(Some("9999"), PcmFormat::SPEECH) {
                    Ok(_) => panic!("устройства 9999 не существует"),
                    Err(error) => error,
                };
                assert!(matches!(error, PlatformError::NotFound(_)), "{error:?}");
            },
        );
    }

    #[test]
    fn output_devices_are_enumerated_honestly() {
        bounded(
            "выходные устройства",
            Duration::from_secs(10),
            || {
                // Честный прогон: либо устройства есть (список непуст), либо
                // машина без устройств вывода — пустой список, но не ошибка.
                let devices = win32::output_devices().expect("перечисление выходных устройств");
                // Первое устройство (id=0) — по умолчанию.
                for device in &devices {
                    assert!(!device.id.is_empty());
                    assert!(!device.name.is_empty());
                }
                if !devices.is_empty() {
                    assert!(devices.iter().any(|device| device.is_default));
                }
            },
        );
    }

    #[test]
    fn hotkey_registration_is_real_and_released_on_drop() {
        bounded(
            "горячая клавиша",
            Duration::from_secs(15),
            || {
                let service = Win32HotkeyService;
                let spec = HotkeySpec::new(17, HotkeyModifiers::CONTROL_ALT, 0x7A); // F11
                let registration = service.register(spec).expect("регистрация");
                assert_eq!(registration.id(), 17);

                let duplicate = service
                    .register(spec)
                    .expect_err("повторная регистрация того же сочетания");
                assert!(
                    matches!(duplicate, PlatformError::Denied(_)),
                    "{duplicate:?}"
                );

                drop(registration);
                let again = service
                    .register(spec)
                    .expect("после снятия регистрации сочетание свободно");
                drop(again);
            },
        );
    }
}
