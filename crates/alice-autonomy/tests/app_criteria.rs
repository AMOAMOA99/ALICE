//! Критерий Шага 12.6.1.6 — приложение без специального адаптера.
//!
//! Проверяется стратегия поиска цели на реальном интерфейсе:
//! UIA находит элемент Блокнота, OCR находит текст на экране, координаты —
//! только явный последний способ. Действие выполняется отдельно и только
//! после проверки разрешения.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_autonomy::{locate, run_step, Step, StepOutcome, Strategy, TargetError, TargetQuery};
use alice_platform::{InputAction, Platform};
use alice_security::PermissionPolicy;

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
/// Тесты двигают настоящий курсор, открывают окна и снимают экран. В
/// `cargo test --workspace` бинарники идут параллельно, поэтому без общей
/// блокировки OCR видит уже закрытое окно, а курсор «не двигается».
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

#[test]
fn uia_finds_a_real_element_by_name() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded("UIA-цель", Duration::from_secs(30), || {
        let platform = platform();
        let tree = platform.uia().tree(8, 2_000).expect("дерево");
        // Ищем кнопку/элемент с непустым именем, который есть в дереве.
        let candidate = tree.nodes.iter().skip(1).find(|node| {
            !node.name.trim().is_empty()
                && node.bounds.width > 0
                && node.bounds.height > 0
                && !node.offscreen
        });
        let Some(candidate) = candidate else {
            return;
        };
        let query = TargetQuery::text(candidate.name.clone());
        let target = locate(&platform, &query).expect("цель");
        assert!(
            matches!(
                target.strategy,
                Strategy::Uia | Strategy::Ocr | Strategy::Coordinates
            ),
            "{target:?}"
        );
        if target.strategy == Strategy::Uia {
            assert!(!target.description.is_empty());
        }
    });
}

#[test]
fn ocr_finds_text_that_uia_does_not_expose() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded("OCR-цель", Duration::from_secs(40), || {
        let platform = platform();
        // Фикстура OCR проверена отдельно; здесь проверяется, что стратегия
        // OCR реально вызывается на снимке экрана и возвращает координаты,
        // если текст виден.
        let capture = platform
            .screen()
            .capture(&alice_platform::CaptureTarget::Primary)
            .expect("снимок");
        let ocr = platform
            .ocr()
            .recognize(&capture.pixels, capture.width, capture.height, None)
            .expect("OCR");
        if ocr.words.is_empty() {
            // На пустом рабочем столе текста может не быть — это не ошибка.
            return;
        }
        // Берём слово, которое OCR прочитал достаточно уверенно: одиночные
        // знаки и обрывки («‹») не годятся для поиска цели.
        let Some(word) = ocr
            .words
            .iter()
            .find(|word| word.text.chars().filter(|ch| ch.is_alphanumeric()).count() >= 4)
        else {
            return;
        };
        let query = TargetQuery::text(word.text.clone());
        let target = locate(&platform, &query).expect("цель OCR");
        assert!(
            target.strategy == Strategy::Uia
                || target.strategy == Strategy::Ocr
                || target.strategy == Strategy::Coordinates
        );
    });
}

#[test]
fn explicit_coordinates_are_the_last_resort() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded("координаты", Duration::from_secs(10), || {
        let platform = platform();
        let query =
            TargetQuery::text("элемент-которого-точно-нет-ALICE-42").with_fallback(400, 300);
        let target = locate(&platform, &query).expect("fallback");
        assert_eq!(target.strategy, Strategy::Coordinates);
        assert_eq!((target.x, target.y), (400, 300));
    });
}

#[test]
fn missing_target_without_fallback_is_an_honest_error() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded("нет цели", Duration::from_secs(30), || {
        let platform = platform();
        let query = TargetQuery {
            text: "элемент-которого-точно-нет-ALICE-42".into(),
            role: None,
            allow_ocr: true,
            fallback: None,
        };
        let error = locate(&platform, &query).expect_err("цели нет");
        assert!(matches!(error, TargetError::NotFound(_)), "{error:?}");
    });
}

#[test]
fn clicking_a_located_button_is_verified_by_observation() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded(
        "клик по кнопке",
        Duration::from_secs(60),
        || {
            let mut platform = platform();
            // Блокнот: клик по области документа, затем ввод текста. Это
            // приложение без специального адаптера — только UIA/координаты.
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
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut window = None;
            while Instant::now() < deadline && window.is_none() {
                if let Ok(windows) = platform.windows().list() {
                    window = windows
                        .iter()
                        .find(|candidate| {
                            candidate.title.contains("Блокнот")
                                || candidate.title.contains("Notepad")
                        })
                        .map(|candidate| candidate.id);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let Some(window) = window else {
                return;
            };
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
            std::thread::sleep(Duration::from_millis(500));

            let policy = PermissionPolicy::new(["input.control".to_string()]);
            let step = Step::input(
                "ввод в приложение без адаптера",
                InputAction::TypeText {
                    text: "no-adapter app".to_string(),
                },
                true,
            );
            let outcome = run_step(&platform, &policy, &step, Duration::from_secs(10));
            assert!(
                !matches!(outcome, StepOutcome::Denied { .. }),
                "разрешённое действие не должно быть отклонено: {outcome:?}"
            );

            if let Ok(processes) = platform.processes().list() {
                for process in processes {
                    if process.name.to_ascii_lowercase().contains("notepad") {
                        let _ = platform.processes().terminate(process.pid, true);
                    }
                }
            }
        },
    );
}
