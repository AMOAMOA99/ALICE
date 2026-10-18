//! Вызовы Win32 API (единственный модуль с `unsafe` в проекте, см. ADR-0008).
//!
//! Здесь нет логики предметной области: только тонкие безопасные обёртки над
//! системными вызовами. Каждая обёртка проверяет результат и возвращает
//! типизированную ошибку, поэтому `unsafe` не покидает этот файл.
#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{BOOL, PSTR};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eConsole, eRender, waveInAddBuffer, waveInClose, waveInGetDevCapsW, waveInGetNumDevs,
    waveInOpen, waveInPrepareHeader, waveInReset, waveInStart, waveInStop, waveInUnprepareHeader,
    IMMDeviceEnumerator, MMDeviceEnumerator, CALLBACK_EVENT, HWAVEIN, WAVEFORMATEX, WAVEHDR,
    WAVEINCAPSW, WAVE_FORMAT_PCM, WAVE_MAPPER, WHDR_DONE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentThreadId, WaitForSingleObject};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetMessageW, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, PeekMessageW, PostThreadMessageW,
    SetForegroundWindow, ShowWindow, MSG, PM_NOREMOVE, SW_RESTORE, WM_HOTKEY, WM_QUIT,
};

use crate::error::{PlatformError, Result};
use crate::traits::{
    AudioCapture, AudioChunk, HotkeyModifiers, HotkeyRegistration, HotkeySpec, InputDevice,
    PcmFormat,
};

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
        .name(format!("alice-hotkey-{id}"))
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
