//! Платформенно-нейтральный контракт захвата экрана (Шаг 12.6.1.1).
//!
//! На Windows реализация — [`crate::windows::Win32ScreenService`]. На Linux
//! захват пока не реализован: заглушка возвращает `Unavailable`, а не пустое
//! изображение.

use crate::error::{PlatformError, Result};
use crate::traits::{CaptureTarget, MonitorInfo, ScreenCapture, ScreenService};

/// Захват экрана, недоступный на этой платформе.
#[derive(Clone, Copy, Debug)]
pub struct UnavailableScreenService {
    what: &'static str,
}

impl UnavailableScreenService {
    /// Заглушка с описанием отсутствующей возможности.
    pub fn new(what: &'static str) -> Self {
        Self { what }
    }
}

impl ScreenService for UnavailableScreenService {
    fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        Err(PlatformError::unavailable(
            self.what,
            "захват экрана для этой ОС не реализован",
        ))
    }

    fn active_window(&self) -> Result<Option<crate::traits::ActiveWindow>> {
        Err(PlatformError::unavailable(
            self.what,
            "определение активного окна для этой ОС не реализовано",
        ))
    }

    fn capture(&self, target: &CaptureTarget) -> Result<ScreenCapture> {
        target.validate()?;
        Err(PlatformError::unavailable(
            self.what,
            "захват экрана для этой ОС не реализован",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_screen_is_not_an_empty_image() {
        let service = UnavailableScreenService::new("захват экрана");
        assert!(service.monitors().is_err());
        assert!(service.capture(&CaptureTarget::Primary).is_err());
        // Некорректная цель отвергается до «недоступно».
        assert!(matches!(
            service.capture(&CaptureTarget::Region {
                x: 0,
                y: 0,
                width: 0,
                height: 10
            }),
            Err(PlatformError::InvalidArgument(_))
        ));
    }
}
