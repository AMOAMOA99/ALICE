//! Windows-адаптер (Шаг 11.2).
//!
//! Реализованы ровно те возможности, которые требует спецификация: запуск
//! приложений (общий [`crate::apps`]), перечисление процессов и системная
//! информация (общий [`crate::sysinfo_adapters`]), файлы (общий
//! [`crate::files`]), окна и изменение громкости — через Win32
//! ([`win32`], единственный модуль с FFI, см. ADR-0008).
//!
//! Управление службами и журналы Windows в список Шага 11.2 не входят, поэтому
//! их контракты честно отвечают `Unsupported`, а не имитируют работу.

mod win32;

pub use win32::RawWindow;

use crate::error::{PlatformError, Result};
use crate::traits::{
    validate_percent, AudioService, LogService, ServiceControl, UnitStatus, VolumeState,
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

/// Управление службами Windows.
///
/// В Шаге 11.2 службы не перечислены, поэтому контракт присутствует ради
/// единообразия и отвечает `Unsupported` с объяснением.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsServiceControl;

impl ServiceControl for WindowsServiceControl {
    fn backend(&self) -> &'static str {
        "windows-service-manager"
    }

    fn status(&self, _unit: &str) -> Result<UnitStatus> {
        Err(PlatformError::unsupported(
            "управление службами Windows не входит в перечень Шага 11.2; \
             доступно на Linux через systemd",
        ))
    }

    fn restart(&self, _unit: &str) -> Result<()> {
        Err(PlatformError::unsupported(
            "перезапуск служб Windows не входит в перечень Шага 11.2",
        ))
    }

    fn units(&self) -> Result<Vec<UnitStatus>> {
        Err(PlatformError::unsupported(
            "перечень служб Windows не входит в перечень Шага 11.2",
        ))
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

    #[test]
    fn windows_audio_and_windows_contracts_are_not_faked() {
        let services = WindowsServiceControl;
        assert!(services
            .status("Spooler")
            .expect_err("не поддерживается")
            .is_unsupported());
        let logs = WindowsLogService;
        assert!(logs
            .tail(None, 10)
            .expect_err("не поддерживается")
            .is_unsupported());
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
}
