//! Вызовы Win32 API (единственный модуль с `unsafe` в проекте, см. ADR-0008).
//!
//! Здесь нет логики предметной области: только тонкие безопасные обёртки над
//! системными вызовами. Каждая обёртка проверяет результат и возвращает
//! типизированную ошибку, поэтому `unsafe` не покидает этот файл.
#![allow(unsafe_code)]

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, SetForegroundWindow, ShowWindow,
    SW_RESTORE,
};

use crate::error::{PlatformError, Result};

/// Сколько окон просматривать не больше (защита от бесконечного перебора).
const MAX_WINDOWS: usize = 4096;

/// Окно верхнего уровня в терминах Win32.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawWindow {
    /// Дескриптор окна как число.
    pub id: u64,
    /// Заголовок.
    pub title: String,
    /// Идентификатор процесса-владельца.
    pub process_id: u32,
    /// Окно видимо.
    pub visible: bool,
}

/// Сводка о неудачном вызове Win32.
fn win32_error(what: &str, code: windows::core::Error) -> PlatformError {
    PlatformError::failed(format!("{what}: {code}"))
}

/// Перечислить окна верхнего уровня.
pub fn enumerate_windows() -> Result<Vec<RawWindow>> {
    let mut sink: Vec<RawWindow> = Vec::new();
    let pointer = &mut sink as *mut Vec<RawWindow>;
    // SAFETY: указатель указывает на локальный `sink`, который живёт дольше
    // вызова `EnumWindows`. Обратный вызов только добавляет элементы.
    let result = unsafe { EnumWindows(Some(collect_window), LPARAM(pointer as isize)) };
    result.map_err(|error| win32_error("перечисление окон", error))?;
    Ok(sink)
}

/// Обратный вызов `EnumWindows`.
///
/// SAFETY: `lparam` обязан быть указателем на `Vec<RawWindow>`, переданным из
/// [`enumerate_windows`]; `hwnd` предоставляется системой и проверяется
/// функциями Win32.
unsafe extern "system" fn collect_window(window: HWND, lparam: LPARAM) -> BOOL {
    let sink = &mut *(lparam.0 as *mut Vec<RawWindow>);
    if sink.len() >= MAX_WINDOWS {
        return BOOL(0);
    }
    let mut process_id = 0u32;
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut process_id));
    }
    let visible = unsafe { IsWindowVisible(window) }.as_bool();
    let title = unsafe { window_title(window) };
    if !title.is_empty() {
        sink.push(RawWindow {
            id: window.0 as usize as u64,
            title,
            process_id,
            visible,
        });
    }
    BOOL(1)
}

/// Заголовок окна (пустая строка, если его нет).
///
/// SAFETY: `window` должен быть корректным дескриптором окна.
unsafe fn window_title(window: HWND) -> String {
    let length = unsafe { GetWindowTextLengthW(window) };
    if length <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let written = unsafe { GetWindowTextW(window, &mut buffer) };
    if written <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..written as usize])
}

/// Дескриптор активного окна, если оно есть.
pub fn foreground_window() -> Option<u64> {
    let window = unsafe { GetForegroundWindow() };
    if window.0.is_null() {
        None
    } else {
        Some(window.0 as usize as u64)
    }
}

/// Окно с таким дескриптором существует?
pub fn window_exists(id: u64) -> bool {
    let window = HWND(id as usize as *mut core::ffi::c_void);
    unsafe { IsWindow(Some(window)) }.as_bool()
}

/// Заголовок окна по дескриптору.
pub fn window_title_by_id(id: u64) -> Result<String> {
    if !window_exists(id) {
        return Err(PlatformError::not_found(format!("окно {id}")));
    }
    let window = HWND(id as usize as *mut core::ffi::c_void);
    Ok(unsafe { window_title(window) })
}

/// Вывести окно на передний план.
pub fn focus_window(id: u64) -> Result<()> {
    if !window_exists(id) {
        return Err(PlatformError::not_found(format!("окно {id}")));
    }
    let window = HWND(id as usize as *mut core::ffi::c_void);
    unsafe {
        let _ = ShowWindow(window, SW_RESTORE);
        if !SetForegroundWindow(window).as_bool() {
            return Err(PlatformError::denied(format!(
                "система не разрешила вывести окно {id} на передний план"
            )));
        }
    }
    Ok(())
}

/// Инициализация COM с автоматической отменой при выходе из области видимости.
struct ComGuard {
    initialized: bool,
}

impl ComGuard {
    fn new() -> Self {
        // HRESULT `S_FALSE` (уже инициализировано) тоже считается успехом.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            initialized: result.is_ok(),
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

/// Выполнить действие над регулятором громкости устройства по умолчанию.
fn with_default_endpoint<T>(action: impl FnOnce(&IAudioEndpointVolume) -> Result<T>) -> Result<T> {
    let _guard = ComGuard::new();
    // SAFETY: COM инициализирован выше; объекты создаются системой и живут до
    // конца области видимости.
    let enumerator: IMMDeviceEnumerator = unsafe {
        CoCreateInstance(
            &MMDeviceEnumerator,
            None::<&windows::core::IUnknown>,
            CLSCTX_ALL,
        )
    }
    .map_err(|error| win32_error("создание MMDeviceEnumerator", error))?;
    let device =
        unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(|error| {
            PlatformError::unavailable(
                "устройство воспроизведения по умолчанию",
                format!("система не предоставила устройство: {error}"),
            )
        })?;
    let volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|error| win32_error("получение IAudioEndpointVolume", error))?;
    action(&volume)
}

/// Текущая громкость: доля 0…1 и признак «без звука».
pub fn volume_state() -> Result<(f32, bool)> {
    with_default_endpoint(|volume| {
        let level = unsafe { volume.GetMasterVolumeLevelScalar() }
            .map_err(|error| win32_error("чтение громкости", error))?;
        let muted = unsafe { volume.GetMute() }
            .map_err(|error| win32_error("чтение режима «без звука»", error))?;
        Ok((level, muted.as_bool()))
    })
}

/// Установить громкость долей 0…1.
pub fn set_volume_scalar(level: f32) -> Result<()> {
    with_default_endpoint(|volume| {
        unsafe { volume.SetMasterVolumeLevelScalar(level, std::ptr::null()) }
            .map_err(|error| win32_error("установка громкости", error))
    })
}

/// Включить или выключить режим «без звука».
pub fn set_volume_muted(muted: bool) -> Result<()> {
    with_default_endpoint(|volume| {
        unsafe { volume.SetMute(muted, std::ptr::null()) }
            .map_err(|error| win32_error("переключение режима «без звука»", error))
    })
}
