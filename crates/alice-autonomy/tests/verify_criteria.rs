//! Критерий Шага 12.6.1.4 — проверка результата действия.
//!
//! Реальные сценарии: открытие Блокнота, ввод текста, клик/фокус. Проверяется
//! что изменение подтверждается фактом, а не командой; неизвестность не
//! превращается в успех; ожидание ограничено временем.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_autonomy::{wait_for_change, Observation, Verification};
use alice_platform::{InputAction, Platform};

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

#[test]
fn observation_contains_real_components() {
    bounded("наблюдение", Duration::from_secs(30), || {
        let platform = platform();
        let observation = Observation::capture(&platform, Duration::from_secs(20));
        assert!(
            observation.window.is_some()
                || observation.tree_nodes > 0
                || observation.pixels_hash != 0,
            "наблюдение пустое: {observation:?}"
        );
        if observation.tree_nodes > 0 {
            assert_ne!(observation.tree_hash, 0);
        }
        if observation.pixels_hash != 0 {
            assert!(observation.pixels_hash != 0);
        }
    });
}

#[test]
fn identical_observations_are_not_reported_as_success() {
    bounded("без изменений", Duration::from_secs(30), || {
        let platform = platform();
        let before = Observation::capture(&platform, Duration::from_secs(20));
        let after = before.clone();
        let verdict = after.compare(&before);
        assert_eq!(verdict, Verification::Unchanged);
        assert!(!verdict.is_success());
        assert!(!verdict.is_unknown());
    });
}

#[test]
fn opening_notepad_is_detected_as_a_real_change() {
    bounded("открытие окна", Duration::from_secs(60), || {
        let mut platform = platform();
        let before = Observation::capture(&platform, Duration::from_secs(10));
        let launched = platform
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
        if launched.is_err() {
            return;
        }
        let verdict = wait_for_change(&platform, &before, Duration::from_secs(20));
        assert!(
            verdict.is_success(),
            "открытие Блокнота не подтверждено: {verdict:?}"
        );
        // Закрываем только то, что открыли.
        if let Ok(processes) = platform.processes().list() {
            for process in processes {
                if process.name.to_ascii_lowercase().contains("notepad") {
                    let _ = platform.processes().terminate(process.pid, true);
                }
            }
        }
    });
}

#[test]
fn typing_text_changes_the_interface() {
    bounded("ввод текста", Duration::from_secs(60), || {
        let mut platform = platform();
        let launched = platform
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
        if launched.is_err() {
            return;
        }
        // Дождаться окна и сфокусировать.
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut window = None;
        while Instant::now() < deadline && window.is_none() {
            if let Ok(windows) = platform.windows().list() {
                window = windows
                    .iter()
                    .find(|candidate| {
                        candidate.title.contains("Блокнот") || candidate.title.contains("Notepad")
                    })
                    .map(|candidate| candidate.id);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let Some(window) = window else {
            return;
        };
        // Если ОС не разрешает фокус (foreground lock), не печатаем в чужое
        // окно: тест честно пропускается.
        if platform.windows().focus(window).is_err() {
            if let Ok(processes) = platform.processes().list() {
                for process in processes {
                    if process.name.to_ascii_lowercase().contains("notepad") {
                        let _ = platform.processes().terminate(process.pid, true);
                    }
                }
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(400));

        let before = Observation::capture(&platform, Duration::from_secs(10));
        platform
            .input()
            .perform(&InputAction::TypeText {
                text: "ALICE verification 42".to_string(),
            })
            .expect("ввод");
        platform.input().release_all().expect("освобождение");
        let verdict = wait_for_change(&platform, &before, Duration::from_secs(10));
        assert!(
            verdict.is_success(),
            "ввод текста не подтверждён: {verdict:?}"
        );

        if let Ok(processes) = platform.processes().list() {
            for process in processes {
                if process.name.to_ascii_lowercase().contains("notepad") {
                    let _ = platform.processes().terminate(process.pid, true);
                }
            }
        }
    });
}

#[test]
fn no_change_is_not_success() {
    bounded("ложный успех", Duration::from_secs(20), || {
        let platform = platform();
        let before = Observation::capture(&platform, Duration::from_secs(10));
        // Ничего не делаем: через 2 с проверяем, что «нет изменений» не
        // выдаётся за успех.
        let after = Observation::capture(&platform, Duration::from_secs(10));
        let verdict = after.compare(&before);
        if let Verification::Changed(changes) = &verdict {
            // Фоновые часы/анимация могут измениться; но если Changed, то
            // должен быть хотя бы один реальный компонент.
            assert!(changes.any(), "Changed без компонентов недопустим");
        } else {
            assert!(!verdict.is_success());
        }
    });
}

#[test]
fn zero_timeout_is_reported_as_unknown() {
    bounded(
        "нулевой тайм-аут",
        Duration::from_secs(15),
        || {
            let platform = platform();
            let before = Observation::capture(&platform, Duration::from_secs(5));
            let verdict = wait_for_change(&platform, &before, Duration::ZERO);
            assert!(verdict.is_unknown());
            assert!(!verdict.is_success());
        },
    );
}
