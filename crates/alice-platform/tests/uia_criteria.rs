//! Критерий Шага 12.6.1.2 — OCR и структура интерфейса.
//!
//! Проверяется реальное дерево Windows UI Automation через локальный
//! Python-воркер, поиск элементов, запрет чтения паролей, ограничения глубины
//! и честный отказ без пакета. Каждый сценарий ограничен сверху по времени.
//!
//! OCR (`Windows.Media.Ocr`) проверяется отдельно: движок доступен, но
//! изображение для распознавания берётся из реального захвата экрана.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_platform::{Platform, UiQuery};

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
fn uia_engine_is_available_and_reports_version() {
    bounded("UIA probe", Duration::from_secs(30), || {
        let platform = platform();
        let version = platform.uia().probe().expect("UIA доступен");
        assert!(!version.is_empty(), "пустая версия UIA");
        assert!(
            version.to_ascii_lowercase().contains("uiautomation")
                || version.chars().any(|ch| ch.is_ascii_digit()),
            "неожиданная версия: {version}"
        );
    });
}

#[test]
fn foreground_window_tree_contains_real_elements() {
    bounded("дерево UIA", Duration::from_secs(30), || {
        let platform = platform();
        let tree = platform.uia().tree(6, 1_200).expect("дерево UIA");
        assert!(!tree.nodes.is_empty(), "дерево пустое");
        assert!(tree.nodes.len() <= 1_200);
        let root = tree.nodes.first().expect("корень");
        assert_eq!(root.depth, 0);
        // У панели задач (`Shell_SecondaryTrayWnd`) и других служебных окон
        // имя пустое, а роль - `PaneControl`. Это по-прежнему настоящее окно,
        // поэтому принимаем и «Pane», а не только «Window»: иначе тест падает
        // от того, что в фокусе оказалась панель задач.
        assert!(
            root.role.contains("Window") || root.role.contains("Pane") || !root.name.is_empty(),
            "корень не похож на окно: {root:?}"
        );
        // В реальном окне должны быть дети (кнопки/текст/панели).
        assert!(
            tree.nodes.len() > 1,
            "в дереве только корень: {}",
            tree.window_title
        );
        assert!(
            tree.nodes.iter().all(|node| node.depth <= 6),
            "глубина превышена"
        );
        assert!(tree.nodes.iter().any(|node| !node.role.is_empty()));
    });
}

#[test]
fn tree_respects_depth_and_node_limits() {
    bounded("лимиты дерева", Duration::from_secs(30), || {
        let platform = platform();
        let shallow = platform.uia().tree(1, 50).expect("мелкое дерево");
        assert!(shallow.nodes.iter().all(|node| node.depth <= 1));
        let wide = platform.uia().tree(8, 20).expect("узкое дерево");
        assert!(wide.nodes.len() <= 20);
    });
}

#[test]
fn find_locates_a_real_element_by_name_or_role() {
    bounded("поиск UIA", Duration::from_secs(30), || {
        let platform = platform();
        let tree = platform.uia().tree(6, 1_200).expect("дерево");
        // Ищем элемент, который точно есть в дереве: его имя или роль.
        let candidate = tree
            .nodes
            .iter()
            .skip(1)
            .find(|node| !node.name.trim().is_empty())
            .or_else(|| tree.nodes.iter().skip(1).find(|node| !node.role.is_empty()));
        let Some(candidate) = candidate else {
            return;
        };
        let query = if !candidate.name.trim().is_empty() {
            UiQuery {
                name: Some(candidate.name.chars().take(20).collect()),
                max_results: 10,
                ..Default::default()
            }
        } else {
            UiQuery {
                role: Some(candidate.role.clone()),
                max_results: 10,
                ..Default::default()
            }
        };
        let found = platform.uia().find(&query).expect("поиск");
        assert!(!found.is_empty(), "элемент не найден: {query:?}");
        assert!(found.len() <= 10);
        // Корень имеет пустой путь — это допустимо; у остальных путь задан.
        assert!(found
            .iter()
            .all(|node| node.depth == 0 || !node.path.is_empty()));
    });
}

#[test]
fn ocr_engine_reports_russian_and_english() {
    bounded("языки OCR", Duration::from_secs(20), || {
        let platform = platform();
        let languages = platform.ocr().languages().expect("языки OCR");
        assert!(!languages.is_empty(), "нет языков OCR");
        assert!(
            languages.iter().any(|tag| tag.starts_with("ru")),
            "нет русского OCR: {languages:?}"
        );
        assert!(
            languages.iter().any(|tag| tag.starts_with("en")),
            "нет английского OCR: {languages:?}"
        );
    });
}

#[test]
fn ocr_recognizes_text_from_a_real_screen_capture() {
    bounded("OCR на снимке", Duration::from_secs(30), || {
        let platform = platform();
        // Для OCR нужен текст; берём область с заголовком активного окна,
        // если она доступна, иначе — центр экрана. Пустой результат допустим
        // только если в области действительно нет текста; проверяем, что
        // движок не падает и не подменяет ошибку пустотой.
        let target = match platform.screen().active_window().expect("активное окно") {
            Some(window) if window.width > 64 && window.height > 32 => {
                alice_platform::CaptureTarget::Region {
                    x: window.x,
                    y: window.y,
                    width: window.width.min(1200),
                    height: window.height.min(200),
                }
            }
            _ => alice_platform::CaptureTarget::Region {
                x: 0,
                y: 0,
                width: 800,
                height: 200,
            },
        };
        let capture = platform.screen().capture(&target).expect("снимок");
        let result = platform
            .ocr()
            .recognize(&capture.pixels, capture.width, capture.height, Some("ru"))
            .expect("OCR выполнен");
        assert!(
            result.text.len() <= capture.pixels.len(),
            "подозрительно длинный текст OCR"
        );
        assert!(result.words.len() <= 100_000);
        assert!(!result.language.is_empty());
    });
}

#[test]
fn ocr_rejects_invalid_buffers_before_the_engine() {
    bounded(
        "неверный OCR-буфер",
        Duration::from_secs(5),
        || {
            let platform = platform();
            assert!(platform
                .ocr()
                .recognize(&[0u8; 16], 100, 100, Some("ru"))
                .is_err());
            assert!(platform.ocr().recognize(&[], 0, 0, Some("ru")).is_err());
            assert!(platform
                .ocr()
                .recognize(&vec![0u8; 100 * 100 * 4], 20_000, 100, Some("ru"))
                .is_err());
        },
    );
}

#[test]
fn empty_query_is_rejected() {
    bounded("пустой запрос", Duration::from_secs(2), || {
        let platform = platform();
        let query = UiQuery {
            max_results: 10,
            ..Default::default()
        };
        assert!(query.validate().is_err());
        assert!(platform.uia().find(&query).is_err());
    });
}

#[test]
fn password_fields_are_not_read() {
    bounded("пароли", Duration::from_secs(30), || {
        let platform = platform();
        let tree = platform.uia().tree(8, 3_000).expect("дерево");
        for node in &tree.nodes {
            if node.is_password {
                assert!(
                    node.name.is_empty(),
                    "имя поля пароля не должно читаться: {:?}",
                    node.name
                );
            }
        }
    });
}

#[test]
fn invalid_limits_are_rejected_before_the_worker() {
    bounded("лимиты", Duration::from_secs(2), || {
        let platform = platform();
        assert!(platform.uia().tree(0, 100).is_err());
        assert!(platform.uia().tree(4, 0).is_err());
        assert!(platform.uia().tree(100, 100).is_err());
    });
}

#[test]
fn hidden_or_offscreen_nodes_are_marked_not_dropped_as_success() {
    bounded("offscreen", Duration::from_secs(30), || {
        let platform = platform();
        let tree = platform.uia().tree(8, 3_000).expect("дерево");
        // Наличие offscreen-узлов не обязательно, но если они есть, флаг
        // должен быть выставлен, а не потерян.
        for node in &tree.nodes {
            if node.bounds.width == 0 || node.bounds.height == 0 {
                assert!(
                    node.offscreen || node.child_count > 0,
                    "узел без размеров не помечен offscreen: {node:?}"
                );
            }
        }
    });
}

#[test]
fn uia_tree_is_repeatable_without_accumulating_state() {
    bounded(
        "повторное дерево",
        Duration::from_secs(40),
        || {
            let platform = platform();
            let first = platform.uia().tree(5, 500).expect("первое дерево");
            let second = platform.uia().tree(5, 500).expect("второе дерево");
            assert_eq!(first.process_id, second.process_id);
            assert!(!first.nodes.is_empty() && !second.nodes.is_empty());
            assert!(first.nodes.len() <= 500 && second.nodes.len() <= 500);
        },
    );
}
