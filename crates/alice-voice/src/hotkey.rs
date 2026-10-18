//! Горячая клавиша голосового ввода.
//!
//! Сама регистрация — платформенная (Win32 `RegisterHotKey`); здесь только
//! выбор сочетания по умолчанию и удобный вызов. Сочетание снимается при
//! уничтожении объекта, поэтому «залипших» перехватов не остаётся.

use std::time::Duration;

use alice_platform::{HotkeyModifiers, HotkeyRegistration, HotkeyService, HotkeySpec};

use crate::error::{Result, VoiceError};

/// Виртуальный код пробела (Windows VK_SPACE); на Linux — код клавиши пробела.
pub const DEFAULT_HOTKEY_KEY: u16 = 0x20;

/// Горячая клавиша «начать/закончить голосовой ввод».
#[derive(Debug)]
pub struct PushToTalkHotkey {
    registration: HotkeyRegistration,
    description: String,
}

impl PushToTalkHotkey {
    /// Зарегистрировать Ctrl+Alt+Space.
    pub fn register(service: &dyn HotkeyService, id: u32) -> Result<Self> {
        Self::register_with(service, id, DEFAULT_HOTKEY_KEY)
    }

    /// Зарегистрировать Ctrl+Alt с заданной клавишей.
    pub fn register_with(service: &dyn HotkeyService, id: u32, key: u16) -> Result<Self> {
        let spec = HotkeySpec::new(id, HotkeyModifiers::CONTROL_ALT, key);
        let registration = service.register(spec)?;
        Ok(Self {
            registration,
            description: format!("Ctrl+Alt+{key:#04x}"),
        })
    }

    /// Идентификатор регистрации.
    pub fn id(&self) -> u32 {
        self.registration.id()
    }

    /// Человекочитаемое сочетание.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Дождаться нажатия.
    pub fn wait(&self, timeout: Duration) -> Result<()> {
        self.registration.wait(timeout).map_err(VoiceError::from)
    }

    /// Нажатие уже было?
    pub fn poll(&self) -> bool {
        self.registration.try_recv().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    struct FakeHotkeys {
        result: std::sync::Mutex<Option<std::result::Result<(), String>>>,
    }

    impl HotkeyService for FakeHotkeys {
        fn register(&self, spec: HotkeySpec) -> alice_platform::Result<HotkeyRegistration> {
            spec.validate()?;
            let mut slot = self.result.lock().expect("замок");
            match slot.take().unwrap_or(Ok(())) {
                Ok(()) => {
                    let (sender, receiver) = mpsc::channel();
                    sender.send(()).expect("событие");
                    Ok(HotkeyRegistration::new(spec.id, receiver, Box::new(|| {})))
                }
                Err(message) => Err(alice_platform::PlatformError::denied(message)),
            }
        }
    }

    #[test]
    fn default_binding_is_control_alt_space_and_reports_press() {
        let service = FakeHotkeys {
            result: std::sync::Mutex::new(None),
        };
        let hotkey = PushToTalkHotkey::register(&service, 42).expect("регистрация");
        assert_eq!(hotkey.id(), 42);
        assert!(hotkey.description().contains("0x20"));
        hotkey.wait(Duration::from_millis(10)).expect("нажатие");
        assert!(!hotkey.poll());
    }

    #[test]
    fn registration_error_is_not_swallowed() {
        let service = FakeHotkeys {
            result: std::sync::Mutex::new(Some(Err("занято".into()))),
        };
        let error = PushToTalkHotkey::register(&service, 43);
        assert!(error.is_err());
    }
}
