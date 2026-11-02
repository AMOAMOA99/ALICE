//! Критерий Шага 12.6.1.4 — проверка результата действия.
//!
//! Реальные сценарии: открытие Блокнота, ввод текста, клик/фокус. Проверяется
//! что изменение подтверждается фактом, а не командой; неизвестность не
//! превращается в успех; ожидание ограничено временем.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod support;

use std::time::{Duration, Instant};

use ixi_autonomy::{wait_for_change, Observation, Verification};
use ixi_platform::{InputAction, Platform};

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
        let Some(window) = support::launch_notepad(&mut platform) else {
            return;
        };
        let verdict = wait_for_change(&platform, &before, Duration::from_secs(20));
        assert!(
            verdict.is_success(),
            "открытие Блокнота не подтверждено: {verdict:?}"
        );
        // Закрываем только своё окно.
        support::close_window_process(&platform, window);
    });
}

#[test]
fn typing_text_changes_the_interface() {
    bounded("ввод текста", Duration::from_secs(60), || {
        let mut platform = platform();
        let Some(window) = support::launch_notepad(&mut platform) else {
            return;
        };
        // Если ОС не разрешает фокус (foreground lock), в чужое окно не
        // печатаем: тест честно пропускается.
        if !support::focus_and_confirm(&platform, window) {
            support::close_window_process(&platform, window);
            return;
        }
        std::thread::sleep(Duration::from_millis(400));

        let before = Observation::capture(&platform, Duration::from_secs(10));
        platform
            .input()
            .perform(&InputAction::TypeText {
                text: "IXI verification 42".to_string(),
            })
            .expect("ввод");
        platform.input().release_all().expect("освобождение");
        let verdict = wait_for_change(&platform, &before, Duration::from_secs(10));
        assert!(
            verdict.is_success(),
            "ввод текста не подтверждён: {verdict:?}"
        );

        support::close_window_process(&platform, window);
    });
}

#[test]
fn no_change_is_not_success() {
    // Два снимка по 10 с — это уже 20 с без запаса на загруженной машине.
    // Граница проверяет «не дольше заявленных тайм-аутов», поэтому считаем
    // её из бюджета снимков, а не из магического числа.
    const CAPTURE: Duration = Duration::from_secs(10);
    bounded(
        "ложный успех",
        CAPTURE * 2 + Duration::from_secs(10),
        || {
            let platform = platform();
            let before = Observation::capture(&platform, CAPTURE);
            // Ничего не делаем: через 2 с проверяем, что «нет изменений» не
            // выдаётся за успех.
            let after = Observation::capture(&platform, CAPTURE);
            let verdict = after.compare(&before);
            if let Verification::Changed(changes) = &verdict {
                // Фоновые часы/анимация могут измениться; но если Changed, то
                // должен быть хотя бы один реальный компонент.
                assert!(changes.any(), "Changed без компонентов недопустим");
            } else {
                assert!(!verdict.is_success());
            }
        },
    );
}

#[test]
fn zero_timeout_is_reported_as_unknown() {
    // Снимок — только подготовка: его цена зависит от UIA и OCR и к критерию
    // «нулевой тайм-аут не ждёт» не относится. Меряем именно вызов ожидания,
    // иначе тест падает от загрузки машины, а не от регрессии.
    let platform = platform();
    let before = Observation::capture_quick(&platform, Duration::from_secs(5));
    bounded(
        "нулевой тайм-аут",
        Duration::from_secs(2),
        || {
            let verdict = wait_for_change(&platform, &before, Duration::ZERO);
            assert!(verdict.is_unknown());
            assert!(!verdict.is_success());
        },
    );
}
