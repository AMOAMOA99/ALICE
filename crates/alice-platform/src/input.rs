//! Заглушки ввода и буфера обмена для платформ без реализации.
//!
//! Не имитируют действия: каждый метод возвращает `Unavailable`. На Windows
//! используются [`crate::windows::Win32InputService`] и
//! [`crate::windows::Win32ClipboardService`].

use crate::error::{PlatformError, Result};
use crate::traits::{ClipboardService, InputAction, InputService};

/// Ввод, которого нет на этой платформе.
#[derive(Clone, Copy, Debug)]
pub struct UnavailableInputService {
    what: &'static str,
}

impl UnavailableInputService {
    /// Заглушка с описанием отсутствующей возможности.
    pub fn new(what: &'static str) -> Self {
        Self { what }
    }
}

impl InputService for UnavailableInputService {
    fn perform(&self, action: &InputAction) -> Result<()> {
        action.validate()?;
        Err(PlatformError::unavailable(
            self.what,
            "синтетический ввод для этой ОС не реализован",
        ))
    }

    fn release_all(&self) -> Result<()> {
        Ok(())
    }

    fn cursor_position(&self) -> Result<(i32, i32)> {
        Err(PlatformError::unavailable(
            self.what,
            "позиция курсора для этой ОС не реализована",
        ))
    }
}

/// Буфер обмена, которого нет на этой платформе.
#[derive(Clone, Copy, Debug)]
pub struct UnavailableClipboardService {
    what: &'static str,
}

impl UnavailableClipboardService {
    /// Заглушка с описанием отсутствующей возможности.
    pub fn new(what: &'static str) -> Self {
        Self { what }
    }
}

/// Управление окнами, которого нет на этой платформе.
#[derive(Clone, Copy, Debug)]
pub struct UnavailableWindowControl {
    what: &'static str,
}

impl UnavailableWindowControl {
    /// Заглушка с описанием отсутствующей возможности.
    pub fn new(what: &'static str) -> Self {
        Self { what }
    }

    fn unavailable(&self) -> PlatformError {
        PlatformError::unavailable(self.what, "управление окнами для этой ОС не реализовано")
    }

    /// Свернуть окно.
    pub fn minimize(&self, _id: u64) -> Result<()> {
        Err(self.unavailable())
    }

    /// Развернуть окно.
    pub fn maximize(&self, _id: u64) -> Result<()> {
        Err(self.unavailable())
    }

    /// Восстановить окно.
    pub fn restore(&self, _id: u64) -> Result<()> {
        Err(self.unavailable())
    }

    /// Окно на переднем плане?
    pub fn is_foreground(&self, _id: u64) -> bool {
        false
    }
}

impl ClipboardService for UnavailableClipboardService {
    fn get_text(&self) -> Result<String> {
        Err(PlatformError::unavailable(
            self.what,
            "буфер обмена для этой ОС не реализован",
        ))
    }

    fn set_text(&self, _text: &str) -> Result<()> {
        Err(PlatformError::unavailable(
            self.what,
            "буфер обмена для этой ОС не реализован",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_input_is_not_a_silent_action() {
        let input = UnavailableInputService::new("ввод");
        assert!(input.perform(&InputAction::KeyPress { key: 0x41 }).is_err());
        // Невалидное действие отвергается до «недоступно».
        assert!(input.perform(&InputAction::KeyPress { key: 0 }).is_err());
        assert!(input.cursor_position().is_err());
        assert!(input.release_all().is_ok());

        let clipboard = UnavailableClipboardService::new("буфер обмена");
        assert!(clipboard.get_text().is_err());
        assert!(clipboard.set_text("текст").is_err());
    }
}
