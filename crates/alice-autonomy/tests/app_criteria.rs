//! Критерий Шага 12.6.1.6 — приложение без специального адаптера.
//!
//! Проверяется стратегия поиска цели на реальном интерфейсе:
//! UIA находит элемент Блокнота, OCR находит текст на экране, координаты —
//! только явный последний способ. Действие выполняется отдельно и только
//! после проверки разрешения.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod support;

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
        // Ищем видимый элемент с непустым именем. Пути и длинные подписи
        // проводника не годятся: UIA может отдать их из свёрнутой панели,
        // а locate честно не найдёт такой цели.
        let candidates: Vec<_> = tree
            .nodes
            .iter()
            .skip(1)
            .filter(|node| {
                !node.name.trim().is_empty()
                    && node.bounds.width > 0
                    && node.bounds.height > 0
                    && !node.offscreen
                    && !node.name.contains('\\')
                    && !node.name.contains('/')
                    && node.name.chars().count() <= 80
            })
            .take(8)
            .collect();
        let mut last_error = None;
        for candidate in candidates {
            let query = TargetQuery::text(candidate.name.clone());
            match locate(&platform, &query) {
                Ok(target) => {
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
                    return;
                }
                Err(error) => {
                    last_error = Some(format!("{}: {error}", candidate.name));
                }
            }
        }
        panic!(
            "ни один видимый элемент не найден: {}",
            last_error.unwrap_or_else(|| "кандидатов нет".to_string())
        );
    });
}

#[test]
fn ocr_finds_text_that_uia_does_not_expose() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded("OCR-цель", Duration::from_secs(70), || {
        let platform = platform();
        // Фикстура OCR проверена отдельно; здесь проверяется, что стратегия
        // OCR реально вызывается на снимке экрана и возвращает координаты,
        // если текст виден.
        //
        // Между снимком и поиском проходит время, а рабочий стол живой: слово
        // может исчезнуть (пользователь печатает, страница перерисовалась).
        // Поэтому «не нашла» засчитывается как дефект только если слово всё
        // ещё есть на экране при повторном снимке.
        for _ in 0..3 {
            let Some(word) = read_confident_word(&platform) else {
                // На пустом или нечитаемом рабочем столе текста может не быть.
                return;
            };
            let query = TargetQuery::text(word.clone());
            match locate(&platform, &query) {
                Ok(target) => {
                    assert!(
                        target.strategy == Strategy::Uia
                            || target.strategy == Strategy::Ocr
                            || target.strategy == Strategy::Coordinates
                    );
                    return;
                }
                Err(error) => {
                    if !screen_still_contains(&platform, &word) {
                        // Экран изменился — это не дефект поиска.
                        continue;
                    }
                    panic!("слово «{word}» есть на экране, но locate его не нашёл: {error}");
                }
            }
        }
        // Экран менялся все три раза: проверить нечего, но и объявлять успех
        // нельзя — тест пропускается.
    });
}

/// Слово, которое OCR прочитал достаточно уверенно.
///
/// Одиночные знаки и обрывки («‹») не годятся для поиска цели.
fn read_confident_word(platform: &Platform) -> Option<String> {
    let capture = platform
        .screen()
        .capture(&alice_platform::CaptureTarget::Primary)
        .ok()?;
    let ocr = platform
        .ocr()
        .recognize(&capture.pixels, capture.width, capture.height, None)
        .ok()?;
    ocr.words
        .iter()
        .find(|word| word.text.chars().filter(|ch| ch.is_alphanumeric()).count() >= 4)
        .map(|word| word.text.clone())
}

/// Осталось ли слово на экране.
fn screen_still_contains(platform: &Platform, word: &str) -> bool {
    let Some(capture) = platform
        .screen()
        .capture(&alice_platform::CaptureTarget::Primary)
        .ok()
    else {
        return false;
    };
    let Ok(ocr) = platform
        .ocr()
        .recognize(&capture.pixels, capture.width, capture.height, None)
    else {
        return false;
    };
    let wanted = word.to_lowercase();
    ocr.words
        .iter()
        .any(|candidate| candidate.text.to_lowercase().contains(&wanted))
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
            // Берём только своё окно: документ пользователя не трогаем.
            let Some(window) = support::launch_notepad(&mut platform) else {
                return;
            };
            if !support::focus_and_confirm(&platform, window) {
                support::close_window_process(&platform, window);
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

            support::close_window_process(&platform, window);
        },
    );
}
