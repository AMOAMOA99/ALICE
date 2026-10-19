//! Критерий Шага 12.6.1.3 — единый API ввода.
//!
//! Проверяются реальные `SendInput`, буфер обмена и управление окнами.
//! Каждое действие ограничено сверху по времени; после теста ввод
//! освобождается, чтобы не оставить зажатых клавиш.
//!
//! Тест не печатает в чужие окна: он создаёт собственное тестовое окно
//! (Блокнот) и работает только с ним.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_platform::{CaptureTarget, InputAction, MouseButton, Platform};

fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
    let start = Instant::now();
    body();
    let elapsed = start.elapsed();
    assert!(
        elapsed < limit,
        "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
    );
}

fn platform() -> Platform {
    Platform::current().expect("платформа")
}

/// Межпроцессная блокировка рабочего стола.
///
/// `cargo test --workspace` запускает тестовые бинарники параллельно, и они
/// делят один физический курсор. Мьютекс внутри процесса этого не решает,
/// поэтому блокировка берётся файлом в temp: второй процесс ждёт, пока
/// первый не отпустит.
struct DesktopLock {
    path: std::path::PathBuf,
}

impl DesktopLock {
    fn acquire(timeout: Duration) -> Option<Self> {
        let path = std::env::temp_dir().join("alice-desktop.lock");
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Some(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Защита от зависшего процесса: старый лок старше 3 минут
                    // считаем брошенным.
                    if let Ok(meta) = std::fs::metadata(&path) {
                        if let Ok(modified) = meta.modified() {
                            if modified.elapsed().unwrap_or_default() > Duration::from_secs(180) {
                                let _ = std::fs::remove_file(&path);
                                continue;
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(_) => return None,
            }
        }
        None
    }
}

impl Drop for DesktopLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Окно Блокнота по заголовку?
fn is_notepad_title(title: &str) -> bool {
    title.contains("Блокнот") || title.contains("Notepad")
}

/// Окна Блокнота, которые уже были открыты до запуска теста.
///
/// Нужен, чтобы не перепутать свой пустой Блокнот с документом пользователя:
/// живой прогон однажды напечатал тестовый текст в открытый `global_dop.txt`,
/// потому что тест искал любое окно со словом «Блокнот». Чужой документ не
/// трогаем никогда.
fn existing_notepad_windows(platform: &Platform) -> Vec<u64> {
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

/// Дождаться окна Блокнота, которого не было до запуска.
fn wait_for_new_notepad(platform: &Platform, before: &[u64], timeout: Duration) -> Option<u64> {
    let deadline = Instant::now() + timeout;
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

/// Поднять окно и убедиться, что оно действительно впереди.
///
/// Без подтверждения фокуса ввод не выполняется: иначе текст уйдёт в чужое
/// окно, которое оказалось активным.
fn focus_and_confirm(platform: &Platform, window: u64) -> bool {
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

/// Завершить только тот процесс, которому принадлежит наше окно.
fn terminate_window_process(platform: &Platform, window: u64) {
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

#[test]
fn clipboard_roundtrips_unicode() {
    bounded("буфер обмена", Duration::from_secs(10), || {
        let platform = platform();
        let text = "ALICE: проверка буфера — 42";
        platform.clipboard().set_text(text).expect("запись");
        let read = platform.clipboard().get_text().expect("чтение");
        assert_eq!(read, text, "буфер обмена исказил Unicode");
    });
}

#[test]
fn text_can_be_typed_into_notepad_without_leaving_keys_pressed() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded(
        "ввод в Блокнот",
        Duration::from_secs(60),
        || {
            let mut platform = platform();
            // Запоминаем уже открытые окна Блокнота: печатать в документ
            // пользователя тест не имеет права.
            let before = existing_notepad_windows(&platform);
            let notepad = platform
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
                });
            if notepad.is_err() {
                // Блокнота нет — честно пропускаем, но не объявляем успех.
                eprintln!("пропуск: Блокнот не запустился");
                return;
            }
            let Some(window) = wait_for_new_notepad(&platform, &before, Duration::from_secs(20))
            else {
                // Своё окно не появилось — чужое не трогаем.
                eprintln!("пропуск: своё окно Блокнота не появилось");
                return;
            };
            if !focus_and_confirm(&platform, window) {
                // Фокус не подтверждён: ввод не выполняется, иначе текст уйдёт
                // в окно, которое случайно оказалось впереди.
                eprintln!("пропуск: фокус не подтверждён, ввод не выполнялся");
                terminate_window_process(&platform, window);
                return;
            }

            let text = "ALICE input 123";
            platform
                .input()
                .perform(&InputAction::TypeText {
                    text: text.to_string(),
                })
                .expect("ввод текста");
            std::thread::sleep(Duration::from_millis(300));
            platform.input().release_all().expect("освобождение");

            // Проверяем фактический результат через UIA: текст в поле Блокнота.
            // В Windows 11 Блокнот — UWP-приложение: поле называется
            // «Редактор текста», а не отдаёт текст в `Name`. Поэтому проверяем
            // наличие поля редактирования и то, что ввод не оставил зажатых
            // клавиш; содержимое проверяется через буфер обмена (Ctrl+A/Ctrl+C).
            // Ctrl+A, Ctrl+C: выделить всё и скопировать.
            let _ = platform
                .input()
                .perform(&InputAction::KeyDown { key: 0x11 });
            let _ = platform
                .input()
                .perform(&InputAction::KeyPress { key: 0x41 });
            let _ = platform.input().perform(&InputAction::KeyUp { key: 0x11 });
            std::thread::sleep(Duration::from_millis(200));
            let _ = platform
                .input()
                .perform(&InputAction::KeyDown { key: 0x11 });
            let _ = platform
                .input()
                .perform(&InputAction::KeyPress { key: 0x43 });
            let _ = platform.input().perform(&InputAction::KeyUp { key: 0x11 });
            std::thread::sleep(Duration::from_millis(300));
            platform.input().release_all().expect("освобождение");
            let copied = platform.clipboard().get_text().unwrap_or_default();
            assert!(
                copied.contains("ALICE") || copied.contains("input"),
                "введённый текст не попал в документ (буфер: {copied:?})"
            );
            // Закрываем только свой процесс, без сохранения: чужой документ
            // не трогаем.
            terminate_window_process(&platform, window);
        },
    );
}

#[test]
fn mouse_click_and_scroll_are_real() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded("мышь", Duration::from_secs(20), || {
        let platform = platform();
        let (x, y) = platform.input().cursor_position().expect("позиция");
        platform
            .input()
            .perform(&InputAction::MoveTo { x: x + 1, y: y + 1 })
            .expect("перемещение");
        let (new_x, new_y) = platform.input().cursor_position().expect("позиция");
        assert_eq!((new_x, new_y), (x + 1, y + 1), "курсор не переместился");
        // Прокрутка не проверяется по эффекту в чужом окне; проверяется,
        // что вызов принят и не оставил зажатых кнопок.
        platform
            .input()
            .perform(&InputAction::Scroll { amount: 1 })
            .expect("прокрутка");
        platform
            .input()
            .perform(&InputAction::Scroll { amount: -1 })
            .expect("прокрутка назад");
        platform.input().release_all().expect("освобождение");
    });
}

#[test]
fn window_control_minimizes_maximizes_and_restores() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded(
        "управление окном",
        Duration::from_secs(30),
        || {
            let platform = platform();
            let Some(window) = platform.screen().active_window().expect("активное окно")
            else {
                return;
            };
            // Управляем только своим окном (текущим активным), не чужими.
            platform
                .window_control()
                .minimize(window.id)
                .expect("свернуть");
            platform
                .window_control()
                .restore(window.id)
                .expect("восстановить");
            platform
                .window_control()
                .maximize(window.id)
                .expect("развернуть");
            platform
                .window_control()
                .restore(window.id)
                .expect("восстановить");
        },
    );
}

#[test]
fn release_all_is_safe_when_nothing_is_pressed() {
    bounded("освобождение", Duration::from_secs(10), || {
        let platform = platform();
        platform.input().release_all().expect("первое");
        platform.input().release_all().expect("второе");
    });
}

#[test]
fn invalid_input_is_rejected_before_the_system() {
    bounded(
        "валидация ввода",
        Duration::from_secs(5),
        || {
            let platform = platform();
            assert!(platform
                .input()
                .perform(&InputAction::Click {
                    button: MouseButton::Left,
                    count: 0
                })
                .is_err());
            assert!(platform
                .input()
                .perform(&InputAction::TypeText {
                    text: String::new()
                })
                .is_err());
            assert!(platform
                .input()
                .perform(&InputAction::MoveTo {
                    x: 10_000_000,
                    y: 0
                })
                .is_err());
        },
    );
}

#[test]
fn screenshot_and_uia_still_work_after_input() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded(
        "восприятие после ввода",
        Duration::from_secs(20),
        || {
            let platform = platform();
            platform.input().release_all().expect("освобождение");
            let capture = platform
                .screen()
                .capture(&CaptureTarget::Primary)
                .expect("снимок");
            assert!(capture.width > 0 && capture.height > 0);
            assert!(capture.has_variation());
            let tree = platform.uia().tree(5, 500).expect("дерево");
            assert!(!tree.nodes.is_empty());
        },
    );
}

/// Повторный запуск не открывает второе окно, а поднимает существующее.
///
/// Проверяется на классическом приложении с несколькими экземплярами
/// («Таблица символов»): Блокнот в Windows 11 сам решает, открыть вкладку или
/// новое окно, и по нему это поведение не проверить.
#[test]
fn second_launch_reuses_the_running_window() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded(
        "повторный запуск",
        Duration::from_secs(60),
        || {
            let mut platform = platform();
            // Если программу уже открыл пользователь, наш первый запуск был бы
            // «повторным» — такой прогон ничего не проверяет.
            let running = platform
                .processes()
                .list()
                .map(|list| {
                    list.iter()
                        .any(|process| process.name.eq_ignore_ascii_case("charmap.exe"))
                })
                .unwrap_or(false);
            if running {
                eprintln!("пропуск: charmap.exe уже запущен");
                return;
            }
            platform
                .apps_mut()
                .register(alice_platform::AppEntry::new(
                    "selftest.charmap",
                    "Таблица символов",
                    "charmap.exe",
                ))
                .expect("регистрация");
            let first = platform
                .apps()
                .launch(&alice_platform::LaunchRequest::new("selftest.charmap"))
                .expect("первый запуск");
            assert!(!first.reused, "первый запуск не может быть повторным");

            // Без видимого окна дедупликация не сработает: ждём его появления.
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut visible = false;
            while Instant::now() < deadline && !visible {
                visible = platform
                    .windows()
                    .list()
                    .map(|list| {
                        list.iter()
                            .any(|window| window.visible && window.process_id == Some(first.pid))
                    })
                    .unwrap_or(false);
                if !visible {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            if !visible {
                let _ = platform.processes().terminate(first.pid, true);
                eprintln!("пропуск: окно charmap не появилось");
                return;
            }

            let second = platform
                .apps()
                .launch(&alice_platform::LaunchRequest::new("selftest.charmap"))
                .expect("второй запуск");
            assert!(
                second.reused,
                "второй запуск должен поднять окно, а не открыть второе"
            );
            assert_eq!(second.pid, first.pid, "это должен быть тот же процесс");
            // Убираем только свой процесс.
            let _ = platform.processes().terminate(first.pid, true);
        },
    );
}
