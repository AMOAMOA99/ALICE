//! Живая проба: панель эмодзи Windows 11 и ввод текста.
//!
//! Панель эмодзи открывается сочетанием Win+точка (или Win+;). Пользователь
//! сообщил, что вместо результатов поиска в браузере появлялась панель
//! эмодзи. Механизм — залипшая клавиша Windows: пока Win нажата, точка в
//! адресе превращается в Win+точка.
//!
//! Проба отвечает на вопрос фактом, а не умозрительно:
//! 1. снимает ЭТАЛОН — как выглядит панель эмодзи в списке окон;
//! 2. проверяет, открывает ли её Unicode-ввод при зажатом Win;
//! 3. проверяет, открывает ли её старое `release_all` (KEYUP по всем кодам).
//!
//! ```text
//! cargo run -p alice-platform --example emoji_probe
//! ```
//!
//! Проба ничего не меняет в системе: только нажимает клавиши и смотрит окна.

#![allow(clippy::expect_used)]
// Проба напрямую зовёт Win32 `EnumWindows`: обойтись публичным API платформы
// нельзя — перечисление классов окон нужно только этой проверке.
#![allow(unsafe_code)]

use std::collections::HashSet;
use std::time::Duration;

use alice_platform::windows::{key_event, release_all, type_text};

/// Окно верхнего уровня: класс + заголовок + процесс.
type Signature = (String, String, u32);

fn windows_now() -> Vec<Signature> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible,
    };

    extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        // SAFETY: указатель передан самим EnumWindows и живёт до конца вызова.
        let sink = unsafe { &mut *(lparam.0 as *mut Vec<Signature>) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return windows::core::BOOL(1);
        }
        let mut class = [0u16; 256];
        let class_len = unsafe { GetClassNameW(hwnd, &mut class) };
        let mut title = [0u16; 256];
        let title_len = unsafe { GetWindowTextW(hwnd, &mut title) };
        let mut process = 0u32;
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                hwnd,
                Some(&mut process),
            )
        };
        sink.push((
            String::from_utf16_lossy(&class[..class_len as usize]),
            String::from_utf16_lossy(&title[..title_len as usize]),
            process,
        ));
        windows::core::BOOL(1)
    }

    let mut sink: Vec<Signature> = Vec::new();
    let pointer = &mut sink as *mut Vec<Signature>;
    // SAFETY: `sink` живёт до конца вызова, обратный вызов только пишет в него.
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(pointer as isize));
    }
    sink
}

fn fresh(before: &[Signature], after: &[Signature]) -> Vec<Signature> {
    let known: HashSet<&Signature> = before.iter().collect();
    after
        .iter()
        .filter(|signature| !known.contains(signature))
        .cloned()
        .collect()
}

fn describe(label: &str, new_windows: &[Signature]) {
    if new_windows.is_empty() {
        println!("  {label}: новых окон нет");
        return;
    }
    for (class, title, process) in new_windows {
        println!("  {label}: класс={class:?} заголовок={title:?} pid={process}");
    }
}

/// Старое поведение: KEYUP сразу для всех 255 кодов.
fn legacy_release_all() {
    for code in 1u16..=0xFF {
        let _ = key_event(code, true);
    }
}

/// Эталон: открываем панель эмодзи настоящим Win+точкой.
fn reference_emoji_panel() {
    println!("\n=== ЭТАЛОН: Win + точка (настоящий KEYDOWN) ===");
    let before = windows_now();
    key_event(0x5B, false).expect("Win вниз");
    std::thread::sleep(Duration::from_millis(80));
    key_event(0xBE, false).expect("точка вниз");
    std::thread::sleep(Duration::from_millis(80));
    key_event(0xBE, true).expect("точка вверх");
    std::thread::sleep(Duration::from_millis(600));
    let after = windows_now();
    let new_windows = fresh(&before, &after);
    describe("панель эмодзи", &new_windows);
    // Закрываем панель, чтобы следующие сценарии начинали с чистого состояния.
    key_event(0x1B, false).expect("Esc вниз");
    key_event(0x1B, true).expect("Esc вверх");
    key_event(0x5B, true).expect("Win вверх");
    std::thread::sleep(Duration::from_millis(500));
}

fn scenario(label: &str, legacy: bool) {
    println!("\n=== {label} ===");
    let before = windows_now();
    key_event(0x5B, false).expect("Win вниз");
    std::thread::sleep(Duration::from_millis(150));
    type_text("yandex.ru").expect("ввод текста");
    std::thread::sleep(Duration::from_millis(400));
    if legacy {
        legacy_release_all();
    } else {
        let _ = release_all();
    }
    std::thread::sleep(Duration::from_millis(700));
    let after = windows_now();
    describe("после ввода", &fresh(&before, &after));
}

fn main() {
    reference_emoji_panel();
    scenario("Unicode-ввод при зажатом Win + новое release_all", false);
    scenario("Unicode-ввод при зажатом Win + старое release_all", true);
}
