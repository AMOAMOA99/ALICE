//! Общие помощники живых тестов автономии.
//!
//! Главное правило: тест работает только со **своим** окном. Раньше тесты
//! искали «любое окно Блокнота» — и на живом прогоне напечатали текст в
//! открытый документ пользователя (`global_dop.txt`), а в конце завершали
//! все процессы `notepad`. Чужой документ не трогаем и чужой процесс не
//! закрываем: это правило сильнее удобства теста.

#![allow(dead_code)]

use std::time::{Duration, Instant};

use alice_platform::Platform;

/// Сколько ждать появления окна после запуска.
const WINDOW_WAIT: Duration = Duration::from_secs(20);

/// Окно Блокнота по заголовку?
pub fn is_notepad_title(title: &str) -> bool {
    title.contains("Блокнот") || title.contains("Notepad")
}

/// Окна Блокнота, открытые до запуска теста (их не трогаем).
pub fn existing_notepad_windows(platform: &Platform) -> Vec<u64> {
    platform
        .windows()
        .list()
        .map(|windows| {
            windows
                .into_iter()
                .filter(|window| is_notepad_title(&window.title))
                .map(|window| window.id)
                .collect()
        })
        .unwrap_or_default()
}

/// Запустить свой Блокнот и дождаться именно его окна.
///
/// `None` — Блокнота нет или своё окно не появилось: тест честно пропускается,
/// чужое окно не используется.
pub fn launch_notepad(platform: &mut Platform) -> Option<u64> {
    let before = existing_notepad_windows(platform);
    platform
        .apps_mut()
        .register(alice_platform::AppEntry::new(
            "selftest.notepad",
            "Блокнот",
            "notepad.exe",
        ))
        .and_then(|()| {
            platform
                .apps()
                .launch(&alice_platform::LaunchRequest::new("selftest.notepad"))
        })
        .ok()?;
    wait_for_new_window(platform, &before)
}

/// Дождаться окна Блокнота, которого не было до запуска.
pub fn wait_for_new_window(platform: &Platform, before: &[u64]) -> Option<u64> {
    let deadline = Instant::now() + WINDOW_WAIT;
    while Instant::now() < deadline {
        if let Ok(windows) = platform.windows().list() {
            if let Some(window) = windows
                .into_iter()
                .find(|window| is_notepad_title(&window.title) && !before.contains(&window.id))
            {
                return Some(window.id);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

/// Поднять окно и подтвердить, что оно действительно впереди.
///
/// Без подтверждения фокуса ввод не выполняется: иначе текст уйдёт в окно,
/// которое оказалось активным.
pub fn focus_and_confirm(platform: &Platform, window: u64) -> bool {
    for _ in 0..5 {
        if platform.windows().focus(window).is_ok() {
            if let Ok(Some(active)) = platform.screen().active_window() {
                if active.id == window {
                    return true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

/// Завершить процесс своего окна, не задевая чужие.
pub fn close_window_process(platform: &Platform, window: u64) {
    let pid = platform.windows().list().ok().and_then(|windows| {
        windows
            .into_iter()
            .find(|candidate| candidate.id == window)
            .and_then(|candidate| candidate.process_id)
    });
    if let Some(pid) = pid {
        let _ = platform.processes().terminate(pid, true);
    }
}
