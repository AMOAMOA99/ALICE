//! Вызовы Win32 API (единственный модуль с `unsafe` в проекте, см. ADR-0008).
//!
//! Здесь нет логики предметной области: только тонкие безопасные обёртки над
//! системными вызовами. Каждая обёртка проверяет результат и возвращает
//! типизированную ошибку, поэтому `unsafe` не покидает этот файл.
#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{Interface, BOOL, PCWSTR, PSTR};
use windows::Media::SpeechSynthesis::{SpeechSynthesizer, VoiceGender};
use windows::Storage::Streams::{DataReader, IInputStream};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GetDC, GetMonitorInfoW, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    CAPTUREBLT, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFOEXW, SRCCOPY,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eConsole, eRender, waveInAddBuffer, waveInClose, waveInGetDevCapsW, waveInGetNumDevs,
    waveInOpen, waveInPrepareHeader, waveInReset, waveInStart, waveInStop, waveInUnprepareHeader,
    waveOutGetDevCapsW, waveOutGetNumDevs, IMMDeviceEnumerator, MMDeviceEnumerator, PlaySoundW,
    CALLBACK_EVENT, HWAVEIN, SND_ALIAS, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_PURGE,
    WAVEFORMATEX, WAVEHDR, WAVEINCAPSW, WAVEOUTCAPSW, WAVE_FORMAT_PCM, WAVE_MAPPER, WHDR_DONE,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, REG_VALUE_TYPE, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ,
    RRF_RT_REG_SZ,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    AttachThreadInput, CreateEventW, GetCurrentThreadId, WaitForSingleObject,
};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{
    GetAwarenessFromDpiAwarenessContext, GetDpiForMonitor, GetThreadDpiAwarenessContext,
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    DPI_AWARENESS_PER_MONITOR_AWARE, DPI_AWARENESS_SYSTEM_AWARE, DPI_AWARENESS_UNAWARE,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, PeekMessageW, PostThreadMessageW, SetForegroundWindow,
    ShowWindow, MONITORINFOF_PRIMARY, MSG, PM_NOREMOVE, PW_RENDERFULLCONTENT, SHOW_WINDOW_CMD,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_MAXIMIZE,
    SW_RESTORE, WM_HOTKEY, WM_QUIT,
};

use crate::error::{PlatformError, Result};
use crate::traits::{
    AudioCapture, AudioChunk, HotkeyModifiers, HotkeyRegistration, HotkeySpec, InputDevice,
    MonitorInfo, OutputDevice, PcmFormat, SpeechVoice, WindowState,
};

/// Сколько окон просматривать не больше (защита от бесконечного перебора).
const MAX_WINDOWS: usize = 4096;

/// Сколько попыток и с каким шагом ждать, что окно стало передним.
///
/// Тяжёлое приложение (браузер) может выходить на передний план больше
/// полусекунды, и слишком короткое ожидание давало ложный отказ: окно
/// поднималось уже после проверки.
const FOCUS_ATTEMPTS: u32 = 30;
const FOCUS_STEP: Duration = Duration::from_millis(60);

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
    ensure_dpi_awareness();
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

/// Границы окна в координатах рабочего стола.
pub fn window_rect(id: u64) -> Result<(i32, i32, u32, u32)> {
    ensure_dpi_awareness();
    if !window_exists(id) {
        return Err(PlatformError::not_found(format!("окно {id}")));
    }
    let window = HWND(id as usize as *mut core::ffi::c_void);
    let mut rect = windows::Win32::Foundation::RECT::default();
    unsafe {
        GetWindowRect(window, &mut rect).map_err(|error| win32_error("GetWindowRect", error))?;
    }
    let width = rect.right.saturating_sub(rect.left).max(0) as u32;
    let height = rect.bottom.saturating_sub(rect.top).max(0) as u32;
    Ok((rect.left, rect.top, width, height))
}

/// Идентификатор процесса-владельца окна.
pub fn window_process_id(id: u64) -> Result<u32> {
    if !window_exists(id) {
        return Err(PlatformError::not_found(format!("окно {id}")));
    }
    let window = HWND(id as usize as *mut core::ffi::c_void);
    let mut process_id = 0u32;
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut process_id));
    }
    if process_id == 0 {
        return Err(PlatformError::failed(format!(
            "не удалось определить процесс окна {id}"
        )));
    }
    Ok(process_id)
}

/// Состояние окна.
pub fn window_state(id: u64) -> WindowState {
    let window = HWND(id as usize as *mut core::ffi::c_void);
    if !unsafe { IsWindowVisible(window) }.as_bool() {
        return WindowState::Hidden;
    }
    if unsafe { IsIconic(window) }.as_bool() {
        return WindowState::Minimized;
    }
    if unsafe { IsZoomed(window) }.as_bool() {
        return WindowState::Maximized;
    }
    WindowState::Normal
}

/// Вывести окно на передний план и дождаться, что оно действительно стало передним.
///
/// `SetForegroundWindow` может вернуть успех, пока система ещё переводит фокус:
/// окно в этот момент ещё позади. Возвращать успех сразу нельзя — следующий шаг
/// это нажатия и текст, и они ушли бы в прежнее окно (живой случай: IXI
/// «ввела» адрес в чужое окно и отрапортовала, что ютуб открыт). Поэтому фокус
/// проверяется, а вызов ждёт подтверждения.
pub fn focus_window(id: u64) -> Result<()> {
    bring_forward(id, SW_MAXIMIZE)
}

/// Вернуть окно в обычный размер и вывести на передний план.
///
/// В отличие от [`focus_window`], окно не разворачивается на весь экран:
/// `SW_RESTORE` снимает и «свёрнуто», и «развёрнуто», возвращая прежний размер.
/// Это нужно там, где нажатие считается от размера окна: после разворота доли
/// окна означали бы другое место. Свёрнутое окно к тому же нельзя снять на
/// снимок — оно всё ещё «видимо», но лежит за пределами экрана.
pub fn restore_window(id: u64) -> Result<()> {
    bring_forward(id, SW_RESTORE)
}

/// Показать окно заданным способом и дождаться, что оно стало передним.
fn bring_forward(id: u64, show: SHOW_WINDOW_CMD) -> Result<()> {
    ensure_dpi_awareness();
    if !window_exists(id) {
        return Err(PlatformError::not_found(format!("окно {id}")));
    }
    let window = HWND(id as usize as *mut core::ffi::c_void);
    unsafe {
        // `SW_MAXIMIZE` нужен для работы и для зрения: на весь экран влезает
        // больше, а распознавание мелкого текста работает точнее.
        // `SW_RESTORE` — наоборот, возвращает прежний размер.
        let _ = ShowWindow(window, show);
    }
    raise(window);
    for attempt in 0..FOCUS_ATTEMPTS {
        if foreground_window() == Some(id) {
            return Ok(());
        }
        // Повтор помогает, если первый вызов пришёлся на момент, когда система
        // ещё завершала предыдущий перевод фокуса.
        if attempt % 2 == 1 {
            raise(window);
        }
        thread::sleep(FOCUS_STEP);
    }
    Err(PlatformError::denied(format!(
        "окно {id} не вышло на передний план: система оставила впереди другое окно"
    )))
}

/// Поднять окно на передний план, обходя блокировку фокуса.
///
/// Windows не даёт фоновому процессу увести фокус у переднего окна:
/// `SetForegroundWindow` в этом случае возвращает успех, но окно остаётся
/// позади (и нажатия ушли бы в чужое окно). Разрешение выдаёт только передний
/// процесс, поэтому на время перевода фокуса очередь ввода присоединяется к
/// его потоку — стандартный приём автоматизации, а не обход защиты: окно
/// по-прежнему принадлежит своему процессу.
fn raise(window: HWND) {
    // SAFETY: `window` получен из проверенного дескриптора; вызовы Win32 не
    // хранят указателей дольше самого вызова.
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground == window {
            return;
        }
        let foreground_thread = GetWindowThreadProcessId(foreground, None);
        let current_thread = GetCurrentThreadId();
        let attached = AttachThreadInput(current_thread, foreground_thread, true).as_bool();
        let _ = SetForegroundWindow(window);
        let _ = BringWindowToTop(window);
        if attached {
            let _ = AttachThreadInput(current_thread, foreground_thread, false);
        }
    }
}

/// Осведомлённость процесса о масштабировании экрана.
///
/// Это не украшение отчёта, а причина расхождения координат: пока процесс
/// не знает о DPI, система отдаёт ему виртуализированные координаты (в
/// «логических» пикселях), а захват экрана работает в физических. Мышь тогда
/// попадает не в тот пиксель, по которому клик планировался.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DpiAwareness {
    /// Процесс не знает о DPI: координаты виртуализируются системой.
    Unaware,
    /// Знает только о масштабе основного монитора.
    SystemAware,
    /// Знает о каждом мониторе отдельно — то, что нужно IXI.
    PerMonitorAware,
    /// Система не назвала контекст: состояние неизвестно.
    Unknown,
}

impl DpiAwareness {
    /// Человекочитаемое имя для журнала и отчёта.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unaware => "не осведомлён (координаты виртуализируются)",
            Self::SystemAware => "осведомлён о системе (один масштаб)",
            Self::PerMonitorAware => "осведомлён о каждом мониторе",
            Self::Unknown => "неизвестно",
        }
    }

    /// Совпадают ли координаты процесса с физическими пикселями.
    pub fn coordinates_are_physical(self) -> bool {
        matches!(self, Self::SystemAware | Self::PerMonitorAware)
    }
}

/// Какая осведомлённость о DPI действует у текущего потока **фактически**.
///
/// Вызов только читает состояние: он не меняет процесс и безопасен в любом
/// месте программы.
pub fn dpi_awareness() -> DpiAwareness {
    // SAFETY: оба вызова не требуют указателей и не меняют состояние.
    let context = unsafe { GetThreadDpiAwarenessContext() };
    if context.0.is_null() {
        return DpiAwareness::Unknown;
    }
    let awareness = unsafe { GetAwarenessFromDpiAwarenessContext(context) };
    if awareness == DPI_AWARENESS_PER_MONITOR_AWARE {
        DpiAwareness::PerMonitorAware
    } else if awareness == DPI_AWARENESS_SYSTEM_AWARE {
        DpiAwareness::SystemAware
    } else if awareness == DPI_AWARENESS_UNAWARE {
        DpiAwareness::Unaware
    } else {
        DpiAwareness::Unknown
    }
}

/// Включить DPI-aware режим для процесса (идемпотентно).
///
/// Без этого координаты захвата и будущего ввода расходятся с физическими
/// пикселями на мониторах с масштабированием.
pub fn enable_per_monitor_dpi() -> Result<()> {
    // SAFETY: вызов не требует указателей; процесс может уже иметь контекст.
    match unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } {
        Ok(()) => Ok(()),
        Err(error) => {
            // `ERROR_ACCESS_DENIED` означает, что контекст уже задан (например,
            // манифестом или оболочкой окна); это не повод отказывать в захвате.
            if error.code() == windows::Win32::Foundation::E_ACCESSDENIED {
                Ok(())
            } else {
                Err(win32_error("DPI-awareness", error))
            }
        }
    }
}

/// Включить осведомлённость о DPI один раз за процесс и вернуть её фактическое
/// значение.
///
/// Вызывать нужно как можно раньше: `SetProcessDpiAwarenessContext` действует
/// на процесс и на вызвавший поток, и **позже создания окна система уже
/// отвечает отказом** — тогда все координаты остаются виртуализированными.
/// Поэтому функция вызывается в начале каждого координатного и захватного
/// действия, а не только там, где «удобно»: результат читается из системы, а
/// не предполагается.
pub fn ensure_dpi_awareness() -> DpiAwareness {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = enable_per_monitor_dpi();
    });
    dpi_awareness()
}

/// Виртуальный рабочий стол целиком: левый край, верхний край, ширина, высота.
///
/// Нужен, чтобы не угадывать размер «всего экрана»: у второго монитора слева
/// координата отрицательная, и область `(0, 0, ширина, высота)` его обрезает.
pub fn virtual_screen() -> (i32, i32, u32, u32) {
    // SAFETY: `GetSystemMetrics` только читает значения системы.
    let x = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let y = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let width = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(0) as u32;
    let height = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(0) as u32;
    (x, y, width, height)
}

/// Перечислить мониторы с физическими координатами и масштабом.
pub fn monitors() -> Result<Vec<MonitorInfo>> {
    ensure_dpi_awareness();
    let mut sink: Vec<MonitorInfo> = Vec::new();
    let pointer = &mut sink as *mut Vec<MonitorInfo>;
    // SAFETY: указатель живёт дольше вызова; callback только добавляет данные.
    let result =
        unsafe { EnumDisplayMonitors(None, None, Some(collect_monitor), LPARAM(pointer as isize)) };
    if !result.as_bool() {
        return Err(PlatformError::failed("EnumDisplayMonitors"));
    }
    if sink.is_empty() {
        return Err(PlatformError::unavailable(
            "мониторы",
            "EnumDisplayMonitors не вернул ни одного монитора",
        ));
    }
    Ok(sink)
}

/// Обратный вызов `EnumDisplayMonitors`.
///
/// SAFETY: `lparam` — указатель на `Vec<MonitorInfo>` из [`monitors`].
unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut windows::Win32::Foundation::RECT,
    lparam: LPARAM,
) -> BOOL {
    let sink = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let ok = unsafe {
        GetMonitorInfoW(
            monitor,
            &mut info as *mut MONITORINFOEXW as *mut windows::Win32::Graphics::Gdi::MONITORINFO,
        )
    };
    if !ok.as_bool() {
        return BOOL(1);
    }
    let device = String::from_utf16_lossy(
        &info.szDevice[..info
            .szDevice
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(info.szDevice.len())],
    );
    let rect = info.monitorInfo.rcMonitor;
    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    let scale = if dpi_x == 0 {
        100
    } else {
        (dpi_x * 100 + 48) / 96
    };
    sink.push(MonitorInfo {
        name: if info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0 {
            format!("{device} (основной)")
        } else {
            device.clone()
        },
        id: device,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        x: rect.left,
        y: rect.top,
        width: rect.right.saturating_sub(rect.left).max(0) as u32,
        height: rect.bottom.saturating_sub(rect.top).max(0) as u32,
        scale_percent: scale,
    });
    BOOL(1)
}

/// Захватить область виртуального рабочего стола в BGRA.
pub fn capture_region(x: i32, y: i32, width: u32, height: u32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        return Err(PlatformError::invalid("область захвата пуста"));
    }
    if width > 16_384 || height > 16_384 {
        return Err(PlatformError::invalid(
            "область захвата больше 16384 пикселей",
        ));
    }
    ensure_dpi_awareness();
    let screen = unsafe { GetDC(None) };
    if screen.0.is_null() {
        return Err(PlatformError::failed(
            "GetDC(NULL) не вернул контекст экрана",
        ));
    }
    let result = (|| {
        // SAFETY: контексты создаются и освобождаются в этой функции.
        let memory = unsafe { CreateCompatibleDC(Some(screen)) };
        if memory.0.is_null() {
            return Err(PlatformError::failed("CreateCompatibleDC"));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap =
            unsafe { CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0) };
        let outcome = match bitmap {
            Ok(bitmap) if !bitmap.0.is_null() && !bits.is_null() => {
                let previous = unsafe { SelectObject(memory, bitmap.into()) };
                let copied = unsafe {
                    BitBlt(
                        memory,
                        0,
                        0,
                        width as i32,
                        height as i32,
                        Some(screen),
                        x,
                        y,
                        SRCCOPY | CAPTUREBLT,
                    )
                };
                let pixels = if copied.is_ok() {
                    let length = width as usize * height as usize * 4;
                    let slice = unsafe { std::slice::from_raw_parts(bits.cast::<u8>(), length) };
                    Some(slice.to_vec())
                } else {
                    None
                };
                unsafe {
                    SelectObject(memory, previous);
                    let _ = DeleteObject(bitmap.into());
                }
                match pixels {
                    Some(pixels) => Ok(pixels),
                    None => Err(PlatformError::failed("BitBlt не скопировал изображение")),
                }
            }
            _ => Err(PlatformError::failed("CreateDIBSection")),
        };
        unsafe {
            let _ = DeleteDC(memory);
        }
        outcome
    })();
    unsafe {
        ReleaseDC(None, screen);
    }
    result
}

/// Захватить окно (PrintWindow, затем область экрана как резерв).
pub fn capture_window(id: u64) -> Result<(u32, u32, Vec<u8>)> {
    if !window_exists(id) {
        return Err(PlatformError::not_found(format!("окно {id}")));
    }
    ensure_dpi_awareness();
    let window = HWND(id as usize as *mut core::ffi::c_void);
    let mut rect = windows::Win32::Foundation::RECT::default();
    unsafe {
        GetWindowRect(window, &mut rect).map_err(|error| win32_error("GetWindowRect", error))?;
    }
    let width = rect.right.saturating_sub(rect.left).max(0) as u32;
    let height = rect.bottom.saturating_sub(rect.top).max(0) as u32;
    if width == 0 || height == 0 {
        return Err(PlatformError::unavailable(
            "захват окна",
            format!("окно {id} имеет нулевой размер"),
        ));
    }

    let screen = unsafe { GetDC(None) };
    if screen.0.is_null() {
        return Err(PlatformError::failed("GetDC(NULL)"));
    }
    let result = (|| {
        let memory = unsafe { CreateCompatibleDC(Some(screen)) };
        if memory.0.is_null() {
            return Err(PlatformError::failed("CreateCompatibleDC"));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap =
            unsafe { CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0) };
        let outcome = match bitmap {
            Ok(bitmap) if !bitmap.0.is_null() && !bits.is_null() => {
                let previous = unsafe { SelectObject(memory, bitmap.into()) };
                let printed = unsafe {
                    PrintWindow(window, memory, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool()
                };
                let pixels = if printed {
                    let length = width as usize * height as usize * 4;
                    let slice = unsafe { std::slice::from_raw_parts(bits.cast::<u8>(), length) };
                    Some(slice.to_vec())
                } else {
                    None
                };
                unsafe {
                    SelectObject(memory, previous);
                    let _ = DeleteObject(bitmap.into());
                }
                match pixels {
                    Some(pixels) if pixels.iter().any(|byte| *byte != 0) => {
                        Ok((width, height, pixels))
                    }
                    _ => {
                        // Некоторые GPU-окна не отдают содержимое через
                        // PrintWindow: честно снимаем область экрана.
                        let pixels = capture_region(rect.left, rect.top, width, height)?;
                        Ok((width, height, pixels))
                    }
                }
            }
            _ => Err(PlatformError::failed("CreateDIBSection")),
        };
        unsafe {
            let _ = DeleteDC(memory);
        }
        outcome
    })();
    unsafe {
        ReleaseDC(None, screen);
    }
    result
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

/// Короткий системный сигнал — так звенит таймер.
///
/// Звук берётся из схемы Windows по имени (`SND_ALIAS`), а не из файла:
/// приложению нечего распространять, а человек слышит тот сигнал, который
/// выбрал в системе. Асинхронно — таймер не должен ждать конца звука.
/// Возвращает ошибку, если система звук не приняла: «прозвенело» без звука
/// было бы ложью.
pub fn alarm_sound() -> Result<()> {
    // SAFETY: SND_ASYNC не удерживает указатель после возврата; строка-имя
    // статическая и живёт весь процесс.
    let played = unsafe {
        PlaySoundW(
            windows::core::w!("SystemAsterisk"),
            None,
            SND_ALIAS | SND_ASYNC,
        )
    };
    if played.as_bool() {
        Ok(())
    } else {
        Err(PlatformError::unavailable(
            "системный сигнал",
            "PlaySound не нашёл звук схемы: звуковое устройство недоступно",
        ))
    }
}

// ---------------------------------------------------------------------------
// Захват звука с микрофона (winmm) — Шаг 12.4.
// ---------------------------------------------------------------------------

/// Длительность одного буфера захвата.
const CAPTURE_BUFFER_MS: u32 = 50;
/// Сколько буферов держать в обороте.
const CAPTURE_BUFFERS: usize = 8;

/// Сырой буфер захвата: заголовок и память под отсчёты.
///
/// Заголовок лежит в `Box`, а `samples` не перераспределяется после `open`,
/// поэтому указатель в заголовке остаётся действительным.
struct CaptureBuffer {
    header: Box<WAVEHDR>,
    samples: Vec<i16>,
}

/// Открытый поток захвата.
pub struct WaveInCapture {
    handle: HWAVEIN,
    event: HANDLE,
    buffers: Vec<CaptureBuffer>,
    pending: VecDeque<i16>,
    format: PcmFormat,
    running: bool,
}

// Поток захвата используется одним потоком; дескрипторы Win32 не `Send`
// сами по себе, но передача владения между потоками безопасна.
unsafe impl Send for WaveInCapture {}

impl WaveInCapture {
    /// Открыть устройство и начать захват.
    pub fn open(device: Option<&str>, format: PcmFormat) -> Result<Self> {
        format.validate()?;
        let device_id = device_id(device)?;
        let wave_format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: format.channels,
            nSamplesPerSec: format.sample_rate,
            nAvgBytesPerSec: format.sample_rate * u32::from(format.channels) * 2,
            nBlockAlign: format.frame_bytes() as u16,
            wBitsPerSample: 16,
            cbSize: 0,
        };

        let event = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|error| win32_error("создание события захвата", error))?;

        let mut handle = HWAVEIN::default();
        let code = unsafe {
            waveInOpen(
                Some(&mut handle),
                device_id,
                &wave_format,
                Some(event.0 as usize),
                None,
                CALLBACK_EVENT,
            )
        };
        if code != 0 {
            let _ = unsafe { CloseHandle(event) };
            return Err(wave_error("открытие микрофона", code));
        }

        let frames = (u64::from(format.sample_rate) * u64::from(CAPTURE_BUFFER_MS) / 1000) as usize;
        let samples_per_buffer = frames * usize::from(format.channels);
        let mut buffers = Vec::with_capacity(CAPTURE_BUFFERS);
        for _ in 0..CAPTURE_BUFFERS {
            let samples = vec![0i16; samples_per_buffer];
            let mut header = Box::new(WAVEHDR {
                lpData: PSTR(samples.as_ptr() as *mut u8),
                dwBufferLength: (samples.len() * 2) as u32,
                dwBytesRecorded: 0,
                dwUser: 0,
                dwFlags: 0,
                dwLoops: 0,
                lpNext: std::ptr::null_mut(),
                reserved: 0,
            });
            let pointer = header.as_mut() as *mut WAVEHDR;
            let code = unsafe {
                waveInPrepareHeader(handle, pointer, std::mem::size_of::<WAVEHDR>() as u32)
            };
            if code != 0 {
                let _ = unsafe { waveInClose(handle) };
                let _ = unsafe { CloseHandle(event) };
                return Err(wave_error("подготовка буфера захвата", code));
            }
            let code =
                unsafe { waveInAddBuffer(handle, pointer, std::mem::size_of::<WAVEHDR>() as u32) };
            if code != 0 {
                let _ = unsafe { waveInClose(handle) };
                let _ = unsafe { CloseHandle(event) };
                return Err(wave_error("постановка буфера захвата", code));
            }
            buffers.push(CaptureBuffer { header, samples });
        }

        let code = unsafe { waveInStart(handle) };
        if code != 0 {
            let _ = unsafe { waveInClose(handle) };
            let _ = unsafe { CloseHandle(event) };
            return Err(wave_error("запуск захвата", code));
        }

        Ok(Self {
            handle,
            event,
            buffers,
            pending: VecDeque::new(),
            format,
            running: true,
        })
    }

    /// Перенести завершённые буферы в очередь и вернуть их драйверу.
    fn collect(&mut self) -> Result<()> {
        for buffer in &mut self.buffers {
            let pointer = buffer.header.as_mut() as *mut WAVEHDR;
            if buffer.header.dwFlags & WHDR_DONE == 0 {
                continue;
            }
            let recorded = (buffer.header.dwBytesRecorded as usize) / 2;
            let recorded = recorded.min(buffer.samples.len());
            self.pending
                .extend(buffer.samples[..recorded].iter().copied());

            let code = unsafe {
                waveInUnprepareHeader(self.handle, pointer, std::mem::size_of::<WAVEHDR>() as u32)
            };
            if code != 0 {
                self.running = false;
                return Err(wave_error("освобождение буфера захвата", code));
            }
            buffer.header.dwFlags = 0;
            buffer.header.dwBytesRecorded = 0;
            let code = unsafe {
                waveInPrepareHeader(self.handle, pointer, std::mem::size_of::<WAVEHDR>() as u32)
            };
            if code != 0 {
                self.running = false;
                return Err(wave_error("повторная подготовка буфера", code));
            }
            let code = unsafe {
                waveInAddBuffer(self.handle, pointer, std::mem::size_of::<WAVEHDR>() as u32)
            };
            if code != 0 {
                self.running = false;
                return Err(wave_error("возврат буфера драйверу", code));
            }
        }
        Ok(())
    }
}

impl AudioCapture for WaveInCapture {
    fn read(&mut self, max_samples: usize, timeout: Duration) -> Result<AudioChunk> {
        if !self.running {
            return Err(PlatformError::unavailable(
                "чтение с микрофона",
                "захват уже остановлен",
            ));
        }
        if max_samples == 0 {
            return Err(PlatformError::invalid(
                "размер порции должен быть больше нуля",
            ));
        }
        let deadline = Instant::now() + timeout;
        loop {
            if self.pending.len() >= max_samples {
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                if self.pending.is_empty() {
                    return Err(PlatformError::timeout(format!(
                        "звук с микрофона не пришёл за {timeout:?}"
                    )));
                }
                break;
            }
            let milliseconds = remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32;
            let waited = unsafe { WaitForSingleObject(self.event, milliseconds) };
            if waited == WAIT_TIMEOUT {
                continue;
            }
            if waited != WAIT_OBJECT_0 {
                self.running = false;
                return Err(PlatformError::failed(
                    "ожидание звука с микрофона завершилось сбоем",
                ));
            }
            self.collect()?;
            if !self.pending.is_empty() {
                break;
            }
        }

        let take = max_samples.min(self.pending.len());
        let samples: Vec<i16> = self.pending.drain(..take).collect();
        Ok(AudioChunk {
            samples,
            format: self.format,
        })
    }

    fn stop(&mut self) {
        if !self.running {
            return;
        }
        self.running = false;
        unsafe {
            let _ = waveInStop(self.handle);
            let _ = waveInReset(self.handle);
        }
        for buffer in &mut self.buffers {
            let pointer = buffer.header.as_mut() as *mut WAVEHDR;
            unsafe {
                let _ = waveInUnprepareHeader(
                    self.handle,
                    pointer,
                    std::mem::size_of::<WAVEHDR>() as u32,
                );
            }
        }
        unsafe {
            let _ = waveInClose(self.handle);
            let _ = CloseHandle(self.event);
        }
        self.pending.clear();
    }

    fn is_running(&self) -> bool {
        self.running
    }
}

impl Drop for WaveInCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Перечислить выходные аудиоустройства (для воспроизведения речи).
pub fn output_devices() -> Result<Vec<OutputDevice>> {
    let count = unsafe { waveOutGetNumDevs() };
    let mut devices = Vec::new();
    for id in 0..count {
        let mut caps = WAVEOUTCAPSW::default();
        let code = unsafe {
            waveOutGetDevCapsW(
                id as usize,
                &mut caps,
                std::mem::size_of::<WAVEOUTCAPSW>() as u32,
            )
        };
        if code != 0 {
            continue;
        }
        let name = unsafe { std::ptr::read_unaligned(std::ptr::addr_of!(caps.szPname)) };
        let name = utf16_to_string(&name);
        devices.push(OutputDevice {
            id: id.to_string(),
            name: if name.is_empty() {
                format!("выходное устройство #{id}")
            } else {
                name
            },
            is_default: id == 0,
        });
    }
    Ok(devices)
}

/// Перечислить входные аудиоустройства.
pub fn input_devices() -> Result<Vec<InputDevice>> {
    let count = unsafe { waveInGetNumDevs() };
    let mut devices = Vec::new();
    for id in 0..count {
        let mut caps = WAVEINCAPSW::default();
        let code = unsafe {
            waveInGetDevCapsW(
                id as usize,
                &mut caps,
                std::mem::size_of::<WAVEINCAPSW>() as u32,
            )
        };
        if code != 0 {
            continue;
        }
        let name = unsafe { std::ptr::read_unaligned(std::ptr::addr_of!(caps.szPname)) };
        let name = utf16_to_string(&name);
        devices.push(InputDevice {
            id: id.to_string(),
            name: if name.is_empty() {
                format!("входное устройство #{id}")
            } else {
                name
            },
            is_default: id == 0,
        });
    }
    Ok(devices)
}

fn device_id(device: Option<&str>) -> Result<u32> {
    match device {
        None => Ok(WAVE_MAPPER),
        Some(value) if value.trim().is_empty() => Ok(WAVE_MAPPER),
        Some(value) => {
            let id: u32 = value.trim().parse().map_err(|_| {
                PlatformError::invalid(format!("идентификатор устройства: {value}"))
            })?;
            let count = unsafe { waveInGetNumDevs() };
            if id >= count {
                return Err(PlatformError::not_found(format!(
                    "входное устройство #{id} (всего устройств: {count})"
                )));
            }
            Ok(id)
        }
    }
}

fn wave_error(what: &str, code: u32) -> PlatformError {
    let reason = match code {
        2 => "устройство не найдено".to_string(),
        4 => "устройство занято другим приложением".to_string(),
        5 => "некорректный дескриптор устройства".to_string(),
        6 => "драйвер устройства не установлен".to_string(),
        11 => "некорректный параметр вызова".to_string(),
        32 => "устройство не поддерживает запрошенный формат".to_string(),
        other => format!("код winmm {other}"),
    };
    PlatformError::unavailable(what.to_string(), reason)
}

fn utf16_to_string(value: &[u16]) -> String {
    let length = value
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(value.len());
    String::from_utf16_lossy(&value[..length])
        .trim()
        .to_string()
}

// ---------------------------------------------------------------------------
// Глобальные горячие клавиши — Шаг 12.4.
// ---------------------------------------------------------------------------

/// Зарегистрировать глобальную горячую клавишу.
///
/// Сочетание живёт в отдельном потоке с очередью сообщений: `RegisterHotKey`
/// без окна привязывает клавишу к потоку, а `WM_HOTKEY` приходит в его очередь.
pub fn register_hotkey(spec: HotkeySpec) -> Result<HotkeyRegistration> {
    spec.validate()?;
    let (init_sender, init_receiver) = mpsc::sync_channel::<std::result::Result<u32, String>>(1);
    let (event_sender, event_receiver) = mpsc::channel::<()>();
    let id = spec.id;
    let modifiers = hotkey_modifiers(spec.modifiers);
    let key = u32::from(spec.key);

    let handle: JoinHandle<()> = thread::Builder::new()
        .name(format!("ixi-hotkey-{id}"))
        .spawn(move || {
            let thread_id = unsafe { GetCurrentThreadId() };
            // Создать очередь сообщений потока до регистрации: иначе первое
            // нажатие может потеряться.
            let mut message = MSG::default();
            unsafe {
                let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
            }
            let registered = unsafe { RegisterHotKey(None, id as i32, modifiers, key) };
            if let Err(error) = registered {
                let _ = init_sender.send(Err(format!("{error}")));
                return;
            }
            let _ = init_sender.send(Ok(thread_id));

            loop {
                let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
                if result.0 == 0 || result.0 == -1 {
                    break;
                }
                if message.message == WM_HOTKEY
                    && message.wParam.0 == id as usize
                    && event_sender.send(()).is_err()
                {
                    break;
                }
            }
            unsafe {
                let _ = UnregisterHotKey(None, id as i32);
            }
        })
        .map_err(|error| PlatformError::failed(format!("поток горячей клавиши: {error}")))?;

    match init_receiver.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(thread_id)) => Ok(HotkeyRegistration::new(
            id,
            event_receiver,
            Box::new(move || {
                unsafe {
                    let _ = PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
                let _ = handle.join();
            }),
        )),
        Ok(Err(message)) => {
            let _ = handle.join();
            Err(PlatformError::denied(format!(
                "горячая клавиша #{id} не зарегистрирована: {message}"
            )))
        }
        Err(_) => {
            // Поток не ответил: не блокируем вызывающего его `join`; поток
            // завершится сам, когда системный вызов вернёт управление.
            drop(handle);
            Err(PlatformError::failed(format!(
                "поток горячей клавиши #{id} не ответил"
            )))
        }
    }
}

fn hotkey_modifiers(modifiers: HotkeyModifiers) -> HOT_KEY_MODIFIERS {
    let mut flags = HOT_KEY_MODIFIERS(0);
    if modifiers.alt {
        flags |= MOD_ALT;
    }
    if modifiers.control {
        flags |= MOD_CONTROL;
    }
    if modifiers.shift {
        flags |= MOD_SHIFT;
    }
    if modifiers.win {
        flags |= MOD_WIN;
    }
    flags |= MOD_NOREPEAT;
    flags
}

/// Инициализация WinRT на текущем потоке.
///
/// WinRT инициализируется один раз на поток и не деинициализируется между
/// вызовами: статические фабрики WinRT кэшируют COM-объекты, и парная
/// `RoUninitialize` делает кэш недействительным (падение при следующем
/// использовании). Это осознанное решение, а не утечка на каждый вызов.
struct WinRtGuard;

impl WinRtGuard {
    fn init() -> Result<Self> {
        winrt_start()?;
        Ok(Self)
    }
}

impl Drop for WinRtGuard {
    fn drop(&mut self) {
        // Инициализация остаётся на процесс; см. `winrt_start`.
    }
}

thread_local! {
    /// Инициализация WinRT на конкретном потоке. `RoInitialize` — это
    /// состояние потока, а не процесса; `OnceLock` здесь был бы ошибкой.
    static WINRT_THREAD: std::cell::RefCell<Option<std::result::Result<(), String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Инициализировать WinRT на текущем потоке (один раз на поток).
pub fn winrt_start() -> Result<()> {
    WINRT_THREAD.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            // SAFETY: вызов WinRT без указателей.
            let result =
                unsafe { RoInitialize(RO_INIT_MULTITHREADED).map_err(|error| error.to_string()) };
            *slot = Some(result);
        }
        match slot.as_ref() {
            Some(Ok(())) => Ok(()),
            Some(Err(message)) => Err(PlatformError::failed(format!(
                "инициализация WinRT: {message}"
            ))),
            None => Err(PlatformError::failed(
                "инициализация WinRT не была записана",
            )),
        }
    })
}

/// Деинициализация WinRT не выполняется (см. [`winrt_start`]).
/// Оставлена для симметрии API и тестов; намеренно ничего не делает.
#[cfg(test)]
pub fn winrt_stop() {}

fn winrt_error(what: &str, error: windows::core::Error) -> PlatformError {
    PlatformError::failed(format!("{what}: {error}"))
}

/// Доступные голоса Windows Media SpeechSynthesis.
pub fn speech_voices() -> Result<Vec<SpeechVoice>> {
    let _guard = WinRtGuard::init()?;
    let synthesizer =
        SpeechSynthesizer::new().map_err(|error| winrt_error("создание синтезатора", error))?;
    let default_id = synthesizer
        .Voice()
        .ok()
        .and_then(|voice| voice.Id().ok())
        .map(|id| id.to_string());

    let voices = SpeechSynthesizer::AllVoices()
        .map_err(|error| winrt_error("перечисление голосов", error))?;
    let count = voices
        .Size()
        .map_err(|error| winrt_error("число голосов", error))?;
    let mut result = Vec::with_capacity(count as usize);
    for index in 0..count {
        let voice = voices
            .GetAt(index)
            .map_err(|error| winrt_error("голос", error))?;
        let id = voice
            .Id()
            .map_err(|error| winrt_error("идентификатор голоса", error))?
            .to_string();
        let name = voice
            .DisplayName()
            .map_err(|error| winrt_error("имя голоса", error))?
            .to_string();
        let language = voice
            .Language()
            .map_err(|error| winrt_error("язык голоса", error))?
            .to_string();
        let gender = match voice.Gender() {
            Ok(VoiceGender::Female) => "Female",
            Ok(VoiceGender::Male) => "Male",
            Ok(_) => "Unknown",
            Err(_) => "Unknown",
        };
        result.push(SpeechVoice {
            is_default: default_id.as_deref() == Some(id.as_str()),
            id,
            name,
            language,
            gender: gender.to_string(),
        });
    }
    Ok(result)
}

/// Синтезировать текст в WAV через Windows Media SpeechSynthesis.
pub fn synthesize_speech(
    text: &str,
    voice: Option<&str>,
    rate: f32,
    volume: f32,
) -> Result<Vec<u8>> {
    if text.trim().is_empty() {
        return Err(PlatformError::invalid("текст для синтеза пуст"));
    }
    if text.chars().count() > 8_000 {
        return Err(PlatformError::invalid("текст длиннее 8000 символов"));
    }
    if !(0.5..=2.0).contains(&rate) || !rate.is_finite() {
        return Err(PlatformError::invalid("скорость речи вне 0.5–2.0"));
    }
    if !(0.0..=1.0).contains(&volume) || !volume.is_finite() {
        return Err(PlatformError::invalid("громкость вне 0.0–1.0"));
    }

    let _guard = WinRtGuard::init()?;
    let synthesizer =
        SpeechSynthesizer::new().map_err(|error| winrt_error("создание синтезатора", error))?;

    if let Some(wanted) = voice {
        let voices = SpeechSynthesizer::AllVoices()
            .map_err(|error| winrt_error("перечисление голосов", error))?;
        let count = voices
            .Size()
            .map_err(|error| winrt_error("число голосов", error))?;
        let mut selected = None;
        for index in 0..count {
            let candidate = voices
                .GetAt(index)
                .map_err(|error| winrt_error("голос", error))?;
            let id = candidate.Id().map(|id| id.to_string()).unwrap_or_default();
            let name = candidate
                .DisplayName()
                .map(|name| name.to_string())
                .unwrap_or_default();
            if id == wanted || name == wanted {
                selected = Some(candidate);
                break;
            }
        }
        let selected = selected.ok_or_else(|| {
            PlatformError::not_found(format!("голос синтеза не найден: {wanted}"))
        })?;
        synthesizer
            .SetVoice(&selected)
            .map_err(|error| winrt_error("выбор голоса", error))?;
    }

    let options = synthesizer
        .Options()
        .map_err(|error| winrt_error("параметры синтеза", error))?;
    options
        .SetSpeakingRate(f64::from(rate))
        .map_err(|error| winrt_error("скорость речи", error))?;
    options
        .SetAudioVolume(f64::from(volume))
        .map_err(|error| winrt_error("громкость речи", error))?;

    let stream = synthesizer
        .SynthesizeTextToStreamAsync(&windows::core::HSTRING::from(text))
        .map_err(|error| winrt_error("запуск синтеза", error))?
        .join()
        .map_err(|error| winrt_error("ожидание синтеза", error))?;

    let content_type = stream
        .ContentType()
        .map_err(|error| winrt_error("тип синтезированного потока", error))?
        .to_string();
    if !content_type.to_ascii_lowercase().contains("wav") {
        return Err(PlatformError::failed(format!(
            "синтезатор вернул не WAV, а {content_type}"
        )));
    }

    let size = stream
        .Size()
        .map_err(|error| winrt_error("размер синтезированного потока", error))?;
    if size == 0 || size > 32 * 1024 * 1024 {
        return Err(PlatformError::failed(format!(
            "недопустимый размер синтезированного WAV: {size} байт"
        )));
    }

    let input: IInputStream = stream
        .cast()
        .map_err(|error| winrt_error("поток WAV как InputStream", error))?;
    let reader =
        DataReader::CreateDataReader(&input).map_err(|error| winrt_error("DataReader", error))?;
    let loaded = reader
        .LoadAsync(size as u32)
        .map_err(|error| winrt_error("чтение WAV", error))?
        .join()
        .map_err(|error| winrt_error("ожидание чтения WAV", error))?;
    let mut bytes = vec![0u8; loaded as usize];
    reader
        .ReadBytes(&mut bytes)
        .map_err(|error| winrt_error("копирование WAV", error))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(PlatformError::failed(
            "синтезированный поток не является корректным WAV",
        ));
    }
    Ok(bytes)
}

/// Воспроизвести WAV из памяти.
///
/// `PlaySound` с `SND_SYNC` не прерывается из другого потока, поэтому
/// воспроизведение запускается асинхронно, а ожидание завершения опирается на
/// длительность WAV из заголовка и опрашивает флаг остановки. Это нужно для
/// команды «замолчи» и отмены задачи, не дожидаясь конца длинной фразы.
pub fn play_wav(bytes: &[u8], stop: &AtomicBool) -> Result<()> {
    let duration = wav_duration(bytes)
        .ok_or_else(|| PlatformError::invalid("воспроизведение: не удалось прочитать WAV"))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(PlatformError::invalid("воспроизведение: не WAV"));
    }
    if stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    // SAFETY: SND_ASYNC не удерживает указатель после возврата; буфер остаётся
    // жив до конца ожидания в этой функции, а `stop_playback` вызывается до
    // освобождения буфера при отмене.
    let started = unsafe {
        PlaySoundW(
            PCWSTR(bytes.as_ptr().cast()),
            None,
            SND_MEMORY | SND_NODEFAULT | SND_ASYNC,
        )
    };
    if !started.as_bool() {
        return Err(PlatformError::failed(
            "не удалось запустить воспроизведение WAV",
        ));
    }
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if stop.load(Ordering::SeqCst) {
            let _ = stop_playback();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Длительность WAV по заголовку (fmt/data). `None` — файл не разобран.
fn wav_duration(bytes: &[u8]) -> Option<Duration> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut position = 12usize;
    let mut byte_rate: Option<u32> = None;
    let mut data_len: Option<u32> = None;
    while position.checked_add(8)? <= bytes.len() {
        let id = &bytes[position..position + 4];
        let size = u32::from_le_bytes([
            bytes[position + 4],
            bytes[position + 5],
            bytes[position + 6],
            bytes[position + 7],
        ]);
        let body = position + 8;
        let end = body.checked_add(size as usize)?;
        if end > bytes.len() {
            return None;
        }
        if id == b"fmt " && size >= 16 {
            let sample_rate = u32::from_le_bytes([
                bytes[body + 4],
                bytes[body + 5],
                bytes[body + 6],
                bytes[body + 7],
            ]);
            let channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            let bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
            let block_align = channels as u32 * (bits as u32 / 8);
            if block_align > 0 {
                byte_rate = Some(sample_rate.saturating_mul(block_align));
            }
        } else if id == b"data" {
            data_len = Some(size);
        }
        position = end + (size as usize % 2);
    }
    let rate = byte_rate?;
    let length = data_len?;
    if rate == 0 || length == 0 {
        return None;
    }
    Some(Duration::from_secs_f64(length as f64 / rate as f64))
}

/// Остановить воспроизведение (идемпотентно).
pub fn stop_playback() -> Result<()> {
    // SAFETY: NULL — документированный способ остановить PlaySound.
    unsafe {
        let _ = PlaySoundW(PCWSTR::null(), None, SND_PURGE);
    }
    Ok(())
}

/// Локальные часы и календарная дата этой машины.
///
/// Две отдельные строки, потому что модель-малыш повторяет подсказку: если
/// время и дата стоят рядом, она читает вслух и то, и другое, а каждая
/// произнесённая дата — это ~4 с звука и ~12 с синтеза.
pub fn local_labels() -> (String, String) {
    // SAFETY: вызов без аргументов возвращает локальное время процесса.
    let time = unsafe { GetLocalTime() };
    let weekday = match time.wDayOfWeek {
        0 => "воскресенье",
        1 => "понедельник",
        2 => "вторник",
        3 => "среда",
        4 => "четверг",
        5 => "пятница",
        _ => "суббота",
    };
    let months = [
        "января",
        "февраля",
        "марта",
        "апреля",
        "мая",
        "июня",
        "июля",
        "августа",
        "сентября",
        "октября",
        "ноября",
        "декабря",
    ];
    let month = months
        .get(time.wMonth.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("");
    (
        format!("{:02}:{:02}", time.wHour, time.wMinute),
        format!("{weekday}, {} {month} {}", time.wDay, time.wYear),
    )
}

/// Локальное время: «01:07».
pub fn local_time_label() -> String {
    local_labels().0
}

/// Локальная дата: «суббота, 24 октября 2026».
pub fn local_date_label() -> String {
    local_labels().1
}

/// Смещение местного времени от UTC в минутах.
///
/// Расписания `daily`/`weekly` хранят местное время и смещение, снятое в
/// момент создания: модуль расписаний не угадывает часовые пояса и переходы
/// на летнее время. Считаем из двух системных времён — локального и UTC, —
/// а не из строки «ЧЧ:ММ»: строка теряет дату, и у границы суток знак
/// смещения угадывался бы.
pub fn local_utc_offset_min() -> Option<i64> {
    // SAFETY: вызов без аргументов возвращает локальное время процесса.
    let local = unsafe { GetLocalTime() };
    let utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let local_seconds = days_from_civil(
        i64::from(local.wYear),
        i64::from(local.wMonth),
        i64::from(local.wDay),
    ) * 86_400
        + i64::from(local.wHour) * 3_600
        + i64::from(local.wMinute) * 60
        + i64::from(local.wSecond);
    let offset = (local_seconds - utc) / 60;
    // Реальные смещения лежат в UTC−12:00…+14:00. Всё вне этого — сбитые
    // часы, и подставлять такое смещение в расписание нельзя.
    (offset.abs() <= 840).then_some(offset)
}

/// Дни от 1970-01-01 по гражданской дате (алгоритм Хауарда Хиннанта).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = (month + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Прокси из настроек Windows (WinINET): `ProxyEnable=1` и `ProxyServer`.
///
/// Так систему настраивает клиент VPN в режиме «системный прокси» (Happ и
/// подобные). Браузер и всё, что уважает настройки Windows, идёт через этот
/// адрес; IXI обязана делать то же самое — иначе «включённый VPN» не
/// распространяется на её собственные запросы.
///
/// Значение возвращается как записано (`127.0.0.1:10809` или
/// `http=…;https=…`): разбор — в [`crate::network::normalize_proxy`].
pub fn internet_proxy() -> Option<String> {
    const SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    if reg_dword(SUBKEY, "ProxyEnable")? == 0 {
        return None;
    }
    let server = reg_string(SUBKEY, "ProxyServer")?;
    let server = server.trim();
    (!server.is_empty()).then(|| server.to_string())
}

/// Строковое значение из `HKCU` (REG_SZ или REG_EXPAND_SZ).
fn reg_string(subkey: &str, name: &str) -> Option<String> {
    let key = wide(subkey);
    let value = wide(name);
    let mut kind = REG_VALUE_TYPE::default();
    let mut size = 0u32;
    // SAFETY: `key` и `value` — обычные UTF-16 строки с нулём на конце, живут
    // до конца вызова. При `pvdata = NULL` система только сообщает размер.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            Some(&mut kind),
            None,
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS || size == 0 {
        return None;
    }
    let mut buffer = vec![0u16; size as usize / 2 + 1];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: буфер больше сообщённого размера на один символ — под
    // завершающий ноль.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            Some(&mut kind),
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let length = buffer
        .iter()
        .position(|symbol| *symbol == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..length]))
}

/// Числовое значение из `HKCU` (REG_DWORD).
fn reg_dword(subkey: &str, name: &str) -> Option<u32> {
    let key = wide(subkey);
    let value = wide(name);
    let mut kind = REG_VALUE_TYPE::default();
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: `data` — живой `u32`, размер передан честно.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            Some(&mut kind),
            Some(std::ptr::addr_of_mut!(data).cast()),
            Some(&mut size),
        )
    };
    (status == ERROR_SUCCESS).then_some(data)
}

/// UTF-16 строка с нулём на конце.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    #[test]
    fn civil_dates_are_counted_from_the_unix_epoch() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1970, 1, 2), 1);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        assert_eq!(days_from_civil(2000, 1, 1), 10_957);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(2026, 11, 15), 20_772);
    }

    #[test]
    fn local_offset_is_a_real_time_zone() {
        let offset = local_utc_offset_min().expect("локальное смещение на Windows");
        assert!(
            (-720..=840).contains(&offset),
            "смещение {offset} минут вне UTC−12:00…+14:00"
        );
    }
}
#[cfg(test)]
mod winrt_tests {
    use super::*;

    #[test]
    fn winrt_start_is_idempotent_on_thread() {
        winrt_start().expect("WinRT");
        winrt_start().expect("повторная инициализация");
        winrt_stop();
    }
}

#[cfg(test)]
mod proxy_tests {
    use super::*;

    #[test]
    fn internet_proxy_is_either_absent_or_an_address() {
        // На машине без клиента VPN настройка отсутствует или выключена; с
        // клиентом в режиме «системный прокси» — это адрес. Проверяем форму,
        // а не конкретную настройку машины.
        if let Some(raw) = internet_proxy() {
            assert!(!raw.trim().is_empty());
            assert!(
                raw.contains(':') || raw.contains('='),
                "запись прокси без адреса: {raw}"
            );
        }
    }
}
