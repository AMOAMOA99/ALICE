//! Ввод мышью/клавиатурой и буфер обмена (Шаг 12.6.1.3).
//!
//! Все действия проходят через `SendInput`; текст вводится как Unicode и не
//! зависит от раскладки. При отмене/ошибке `release_all` отпускает всё, что
//! могло остаться зажатым, — это обязательное свойство безопасности.
#![allow(unsafe_code)]

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_VIRTUALDESK};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, SetCursorPos, ShowWindow,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE,
};

use crate::error::{PlatformError, Result};
use crate::traits::{ClipboardService, InputAction, InputService, MouseButton};

/// Ввод через Win32 `SendInput`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32InputService;

impl InputService for Win32InputService {
    fn perform(&self, action: &InputAction) -> Result<()> {
        action.validate()?;
        match action {
            InputAction::MoveTo { x, y } => move_mouse(*x, *y),
            InputAction::Click { button, count } => click(*button, *count),
            InputAction::ButtonDown { button } => mouse_button(*button, true),
            InputAction::ButtonUp { button } => mouse_button(*button, false),
            InputAction::Scroll { amount } => scroll(*amount),
            InputAction::KeyDown { key } => key_event(*key, false),
            InputAction::KeyUp { key } => key_event(*key, true),
            InputAction::KeyPress { key } => {
                key_event(*key, false)?;
                key_event(*key, true)
            }
            InputAction::TypeText { text } => type_text(text),
            InputAction::Drag { to_x, to_y, button } => {
                mouse_button(*button, true)?;
                if let Err(error) = move_mouse(*to_x, *to_y) {
                    let _ = mouse_button(*button, false);
                    return Err(error);
                }
                mouse_button(*button, false)
            }
        }
    }

    fn release_all(&self) -> Result<()> {
        release_all()
    }

    fn cursor_position(&self) -> Result<(i32, i32)> {
        let mut point = windows::Win32::Foundation::POINT::default();
        unsafe {
            GetCursorPos(&mut point)
                .map_err(|error| PlatformError::failed(format!("GetCursorPos: {error}")))?;
        }
        Ok((point.x, point.y))
    }
}

/// Отпустить всё, что могло остаться зажатым.
///
/// Отправляются KEYUP для всех виртуальных клавиш и UP для трёх кнопок мыши.
/// Лишние KEYUP безопасны для системы; это лучше, чем оставить зажатую
/// клавишу после отмены.
pub fn release_all() -> Result<()> {
    let mut inputs = Vec::new();
    for code in 1u16..=0xFF {
        inputs.push(keyboard_input(code, true));
    }
    for flag in [
        MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_RIGHTUP,
        MOUSEEVENTF_MIDDLEUP,
    ] {
        inputs.push(mouse_input(flag, 0, 0, 0));
    }
    send(&inputs)
}

/// Нажатие/отпускание клавиши.
pub fn key_event(code: u16, up: bool) -> Result<()> {
    if code == 0 || code > 0xFF {
        return Err(PlatformError::invalid("виртуальный код клавиши 1–255"));
    }
    send(&[keyboard_input(code, up)])
}

/// Ввод Unicode-текста.
pub fn type_text(text: &str) -> Result<()> {
    if text.is_empty() {
        return Err(PlatformError::invalid("текст ввода пуст"));
    }
    let mut inputs = Vec::new();
    for unit in text.encode_utf16() {
        inputs.push(unicode_input(unit, false));
        inputs.push(unicode_input(unit, true));
    }
    send(&inputs)
}

/// Переместить курсор (абсолютные координаты рабочего стола).
///
/// `SendInput` с `MOUSEEVENTF_MOVE` трактует `dx/dy` как относительное
/// смещение, а не абсолютные координаты. Для абсолютного перемещения нужны
/// `MOUSEEVENTF_ABSOLUTE` и нормализация в диапазон 0..65535 по виртуальному
/// экрану; иначе курсор уезжает в угол.
pub fn move_mouse(x: i32, y: i32) -> Result<()> {
    if x.abs() > 100_000 || y.abs() > 100_000 {
        return Err(PlatformError::invalid("координаты вне разумных пределов"));
    }
    let (left, top, width, height) = virtual_screen()?;
    let normalized_x = normalize(x, left, width)?;
    let normalized_y = normalize(y, top, height)?;
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: normalized_x,
                dy: normalized_y,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }])?;

    // `SendInput` с абсолютными координатами квантует позицию: на
    // multi-monitor рабочий стол шире 4096 px, и 16-битная шкала даёт
    // погрешность в несколько пикселей. Для кликов по мелким кнопкам это
    // критично, поэтому доводим позицию точно через `SetCursorPos`.
    let mut current = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut current);
    }
    if (current.x, current.y) != (x, y) {
        unsafe {
            let _ = SetCursorPos(x, y);
        }
    }
    Ok(())
}

fn virtual_screen() -> Result<(i32, i32, i32, i32)> {
    let left = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let top = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let width = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let height = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    if width <= 0 || height <= 0 {
        return Err(PlatformError::failed("не удалось получить размеры экрана"));
    }
    Ok((left, top, width, height))
}

fn normalize(value: i32, origin: i32, extent: i32) -> Result<i32> {
    let relative = i64::from(value) - i64::from(origin);
    let extent = i64::from(extent.max(1));
    if relative < 0 || relative >= extent {
        return Err(PlatformError::invalid(format!(
            "координата {value} вне виртуального экрана"
        )));
    }
    // 0..65535 по документированной формуле SendInput.
    Ok(((relative * 65_535) / (extent - 1).max(1)) as i32)
}

/// Клик кнопкой мыши.
pub fn click(button: MouseButton, count: u8) -> Result<()> {
    if count == 0 || count > 3 {
        return Err(PlatformError::invalid("число кликов 1–3"));
    }
    for _ in 0..count {
        mouse_button(button, true)?;
        mouse_button(button, false)?;
    }
    Ok(())
}

/// Нажать/отпустить кнопку мыши.
pub fn mouse_button(button: MouseButton, down: bool) -> Result<()> {
    let flag = match (button, down) {
        (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    };
    send(&[mouse_input(flag, 0, 0, 0)])
}

/// Прокрутка колеса.
pub fn scroll(amount: i32) -> Result<()> {
    if amount.abs() > 1_000 {
        return Err(PlatformError::invalid("прокрутка больше 1000"));
    }
    send(&[mouse_input(MOUSEEVENTF_WHEEL, 0, 0, amount)])
}

fn keyboard_input(code: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(code),
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn unicode_input(unit: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse_input(flag: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flag,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(PlatformError::failed(format!(
            "SendInput отправил {} из {} событий",
            sent,
            inputs.len()
        )));
    }
    Ok(())
}

/// Управление окнами через Win32.
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32WindowControl;

impl Win32WindowControl {
    /// Свернуть окно.
    pub fn minimize(&self, id: u64) -> Result<()> {
        let window = HWND(id as usize as *mut core::ffi::c_void);
        unsafe {
            let _ = ShowWindow(window, SW_MINIMIZE);
        }
        Ok(())
    }

    /// Развернуть окно.
    pub fn maximize(&self, id: u64) -> Result<()> {
        let window = HWND(id as usize as *mut core::ffi::c_void);
        unsafe {
            let _ = ShowWindow(window, SW_MAXIMIZE);
        }
        Ok(())
    }

    /// Восстановить окно.
    pub fn restore(&self, id: u64) -> Result<()> {
        let window = HWND(id as usize as *mut core::ffi::c_void);
        unsafe {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        Ok(())
    }

    /// Окно на переднем плане?
    pub fn is_foreground(&self, id: u64) -> bool {
        let window = HWND(id as usize as *mut core::ffi::c_void);
        unsafe { GetForegroundWindow() == window }
    }
}

/// Буфер обмена Windows (CF_UNICODETEXT).
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32ClipboardService;

impl ClipboardService for Win32ClipboardService {
    fn get_text(&self) -> Result<String> {
        unsafe {
            OpenClipboard(None)
                .map_err(|error| PlatformError::failed(format!("OpenClipboard: {error}")))?;
        }
        let result = (|| {
            let handle = unsafe { GetClipboardData(13) } // CF_UNICODETEXT
                .map_err(|error| PlatformError::failed(format!("GetClipboardData: {error}")))?;
            if handle.is_invalid() {
                return Err(PlatformError::unavailable(
                    "буфер обмена",
                    "в буфере нет текста",
                ));
            }
            let pointer = unsafe { GlobalLock(HGLOBAL(handle.0)) };
            if pointer.is_null() {
                return Err(PlatformError::failed("GlobalLock буфера обмена"));
            }
            let text = unsafe {
                let mut length = 0usize;
                let units = pointer as *const u16;
                while *units.add(length) != 0 && length < 1_048_576 {
                    length += 1;
                }
                String::from_utf16_lossy(std::slice::from_raw_parts(units, length))
            };
            unsafe {
                let _ = GlobalUnlock(HGLOBAL(handle.0));
            }
            Ok(text)
        })();
        unsafe {
            let _ = CloseClipboard();
        }
        result
    }

    fn set_text(&self, text: &str) -> Result<()> {
        if text.chars().count() > 1_000_000 {
            return Err(PlatformError::invalid(
                "текст буфера длиннее 1 млн символов",
            ));
        }
        let mut units: Vec<u16> = text.encode_utf16().collect();
        units.push(0);
        let bytes = units.len() * 2;
        unsafe {
            OpenClipboard(None)
                .map_err(|error| PlatformError::failed(format!("OpenClipboard: {error}")))?;
        }
        let result = (|| {
            unsafe {
                EmptyClipboard()
                    .map_err(|error| PlatformError::failed(format!("EmptyClipboard: {error}")))?;
            }
            let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }
                .map_err(|error| PlatformError::failed(format!("GlobalAlloc: {error}")))?;
            let pointer = unsafe { GlobalLock(handle) };
            if pointer.is_null() {
                return Err(PlatformError::failed("GlobalLock буфера обмена"));
            }
            unsafe {
                std::ptr::copy_nonoverlapping(units.as_ptr(), pointer as *mut u16, units.len());
                let _ = GlobalUnlock(handle);
                SetClipboardData(13, Some(HANDLE(handle.0)))
                    .map_err(|error| PlatformError::failed(format!("SetClipboardData: {error}")))?;
            }
            Ok(())
        })();
        unsafe {
            let _ = CloseClipboard();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::{Duration, Instant};

    fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
        let start = Instant::now();
        body();
        let elapsed = start.elapsed();
        assert!(
            elapsed < limit,
            "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
        );
    }

    #[test]
    fn invalid_actions_are_rejected_before_send_input() {
        bounded(
            "валидация ввода",
            Duration::from_secs(2),
            || {
                assert!(InputAction::Click {
                    button: MouseButton::Left,
                    count: 0
                }
                .validate()
                .is_err());
                assert!(InputAction::KeyPress { key: 0 }.validate().is_err());
                assert!(InputAction::TypeText {
                    text: String::new()
                }
                .validate()
                .is_err());
                assert!(InputAction::Scroll { amount: 10_000 }.validate().is_err());
                assert!(InputAction::MoveTo { x: 1_000_000, y: 0 }
                    .validate()
                    .is_err());
            },
        );
    }

    #[test]
    fn clipboard_roundtrips_unicode_text() {
        bounded("буфер обмена", Duration::from_secs(5), || {
            let service = Win32ClipboardService;
            let original = service.get_text().unwrap_or_default();
            let text = "ALICE проверка буфера 42";
            service.set_text(text).expect("запись");
            assert_eq!(service.get_text().expect("чтение"), text);
            let _ = service.set_text(&original);
        });
    }

    #[test]
    fn release_all_is_idempotent() {
        bounded("освобождение", Duration::from_secs(5), || {
            let service = Win32InputService;
            service.release_all().expect("первое");
            service.release_all().expect("второе");
        });
    }

    #[test]
    fn cursor_position_is_real() {
        bounded(
            "позиция курсора",
            Duration::from_secs(2),
            || {
                let service = Win32InputService;
                let (x, y) = service.cursor_position().expect("позиция");
                assert!(x.abs() < 100_000 && y.abs() < 100_000);
            },
        );
    }
}
