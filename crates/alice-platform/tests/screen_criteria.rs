//! Критерий Шага 12.6.1.1 — захват экрана и активное окно.
//!
//! Проверяются реальные мониторы, снимок основного экрана, активное окно,
//! захват окна/области и честные ошибки. Каждый сценарий ограничен сверху
//! по времени; отсутствие рабочего стола не превращается в фиктивный снимок.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_platform::{CaptureTarget, Platform, WindowState};

fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
    let start = Instant::now();
    body();
    let elapsed = start.elapsed();
    assert!(
        elapsed < limit,
        "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
    );
}

fn screen() -> Platform {
    Platform::current().expect("платформа")
}

#[test]
fn monitors_are_real_and_consistent() {
    bounded("мониторы", Duration::from_secs(10), || {
        let platform = screen();
        let monitors = platform.screen().monitors().expect("мониторы");
        assert!(!monitors.is_empty(), "нет ни одного монитора");
        let primary = monitors
            .iter()
            .find(|monitor| monitor.primary)
            .expect("основной монитор");
        assert!(primary.width > 0 && primary.height > 0);
        assert!(primary.scale_percent >= 96);
        assert!(!primary.id.is_empty());
        for monitor in &monitors {
            assert!(monitor.width > 0 && monitor.height > 0);
            assert!(monitor.scale_percent >= 96);
        }
        // Мониторы не обязаны быть в положительных координатах: левый
        // монитор может иметь отрицательный x. Проверяем только
        // согласованность размеров.
        assert!(monitors
            .iter()
            .all(|monitor| monitor.width as u64 * monitor.height as u64 > 0));
    });
}

#[test]
fn active_window_reports_bounds_state_and_process() {
    bounded("активное окно", Duration::from_secs(10), || {
        let platform = screen();
        let window = platform.screen().active_window().expect("активное окно");
        let Some(window) = window else {
            // Сеанс без интерактивного рабочего стола — честный результат.
            return;
        };
        assert_ne!(window.id, 0);
        assert!(window.width > 0 && window.height > 0);
        assert!(window.process_id > 0);
        assert!(matches!(
            window.state,
            WindowState::Normal
                | WindowState::Maximized
                | WindowState::Minimized
                | WindowState::Hidden
        ));
        // Заголовок может быть пустым у служебных окон — это не ошибка.
    });
}

#[test]
fn primary_capture_is_a_real_image() {
    bounded(
        "снимок основного экрана",
        Duration::from_secs(20),
        || {
            let platform = screen();
            let monitors = platform.screen().monitors().expect("мониторы");
            let primary = monitors
                .iter()
                .find(|monitor| monitor.primary)
                .expect("основной монитор");
            let capture = platform
                .screen()
                .capture(&CaptureTarget::Primary)
                .expect("снимок");
            println!(
                "снимок: {}×{}, {} байт, монитор {}, масштаб {}%",
                capture.width,
                capture.height,
                capture.pixels.len(),
                primary.id,
                primary.scale_percent
            );
            assert_eq!(capture.width, primary.width);
            assert_eq!(capture.height, primary.height);
            assert_eq!(capture.stride, capture.width as usize * 4);
            assert_eq!(
                capture.pixels.len(),
                capture.width as usize * capture.height as usize * 4
            );
            assert!(
                capture.has_variation(),
                "снимок однотонный: захват не дал изображения"
            );
            assert!(capture
                .pixel(capture.width / 2, capture.height / 2)
                .is_some());
            assert!(capture.pixel(capture.width, capture.height).is_none());
        },
    );
}

#[test]
fn monitor_capture_is_available_by_id() {
    bounded(
        "снимок монитора",
        Duration::from_secs(20),
        || {
            let platform = screen();
            let monitors = platform.screen().monitors().expect("мониторы");
            let monitor = monitors.first().expect("монитор");
            let capture = platform
                .screen()
                .capture(&CaptureTarget::Monitor(monitor.id.clone()))
                .expect("снимок монитора");
            assert_eq!(capture.width, monitor.width);
            assert_eq!(capture.height, monitor.height);
            assert_eq!(capture.monitor.as_deref(), Some(monitor.id.as_str()));
            assert_eq!(
                capture.pixels.len(),
                capture.width as usize * capture.height as usize * 4
            );
        },
    );
}

#[test]
fn window_capture_matches_window_bounds() {
    bounded("снимок окна", Duration::from_secs(20), || {
        let platform = screen();
        let Some(window) = platform.screen().active_window().expect("активное окно")
        else {
            return;
        };
        if window.state == WindowState::Minimized {
            // Свёрнутое окно не обязано отдавать содержимое.
            return;
        }
        let capture = platform
            .screen()
            .capture(&CaptureTarget::Window(window.id))
            .expect("снимок окна");
        assert_eq!(capture.width, window.width);
        assert_eq!(capture.height, window.height);
        assert_eq!(
            capture.pixels.len(),
            capture.width as usize * capture.height as usize * 4
        );
        assert!(capture.has_variation(), "снимок окна однотонный");
    });
}

#[test]
fn region_capture_matches_requested_size() {
    bounded(
        "снимок области",
        Duration::from_secs(20),
        || {
            let platform = screen();
            let capture = platform
                .screen()
                .capture(&CaptureTarget::Region {
                    x: 0,
                    y: 0,
                    width: 160,
                    height: 90,
                })
                .expect("область");
            assert_eq!(capture.width, 160);
            assert_eq!(capture.height, 90);
            assert_eq!(capture.stride, 160 * 4);
            assert_eq!(capture.pixels.len(), 160 * 90 * 4);
        },
    );
}

#[test]
fn invalid_and_unknown_targets_are_reported_honestly() {
    bounded(
        "ошибки захвата",
        Duration::from_secs(10),
        || {
            let platform = screen();
            let empty = platform
                .screen()
                .capture(&CaptureTarget::Region {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 10,
                })
                .expect_err("пустая область");
            assert!(matches!(
                empty,
                alice_platform::PlatformError::InvalidArgument(_)
            ));

            let unknown = platform
                .screen()
                .capture(&CaptureTarget::Monitor("\\\\.\\DISPLAY999".into()))
                .expect_err("неизвестный монитор");
            assert!(matches!(
                unknown,
                alice_platform::PlatformError::NotFound(_)
            ));
        },
    );
}

#[test]
fn repeated_captures_do_not_accumulate_state() {
    bounded(
        "повторные снимки",
        Duration::from_secs(30),
        || {
            let platform = screen();
            let first = platform
                .screen()
                .capture(&CaptureTarget::Primary)
                .expect("первый снимок");
            let second = platform
                .screen()
                .capture(&CaptureTarget::Primary)
                .expect("второй снимок");
            assert_eq!(first.width, second.width);
            assert_eq!(first.height, second.height);
            assert_eq!(first.pixels.len(), second.pixels.len());
            // Захват не должен требовать накопления буферов: оба изображения
            // живут независимо и освобождаются вместе с переменными.
            assert!(first.validate().is_ok());
            assert!(second.validate().is_ok());
        },
    );
}
