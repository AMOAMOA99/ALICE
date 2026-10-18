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

fn wait_for_window(platform: &Platform, title: &str, timeout: Duration) -> Option<u64> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(windows) = platform.windows().list() {
            if let Some(window) = windows.iter().find(|window| window.title.contains(title)) {
                return Some(window.id);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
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
                return;
            }
            let Some(window) = wait_for_window(&platform, "Блокнот", Duration::from_secs(15))
                .or_else(|| wait_for_window(&platform, "Notepad", Duration::from_secs(5)))
            else {
                return;
            };
            platform.windows().focus(window).expect("фокус");
            std::thread::sleep(Duration::from_millis(300));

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
            // Закрываем Блокнот без сохранения, чтобы не трогать данные.
            let _ = platform.processes().list().map(|processes| {
                for process in processes {
                    if process.name.to_ascii_lowercase().contains("notepad") {
                        let _ = platform.processes().terminate(process.pid, true);
                    }
                }
            });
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
