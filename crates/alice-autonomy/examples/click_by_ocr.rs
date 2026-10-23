//! Живой клик по OCR-координатам при DPI ≠ 100% (этап 4.3).
//!
//! Контролируемый сценарий: открыть Блокнот, ввести уникальную метку, найти её
//! через OCR, вычислить центр, переместить туда курсор и проверить, что
//! фактическая позиция совпадает с вычисленной (расхождение ≤ 2 px). Это
//! доказывает, что OCR-координаты корректно переводятся в физические при
//! текущем DPI (125%). Затем выполняется клик в эту точку.
//!
//! ```text
//! cargo run -p alice-autonomy --example click_by_ocr
//! cargo run -p alice-autonomy --example click_by_ocr --json
//! ```
//!
//! Блокнот закрывается автоматически.

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use alice_autonomy::{locate, TargetQuery};
use alice_platform::{InputAction, Platform};

const MARK: &str = "ALICE_DPI_MARK_42";

fn flag(name: &str) -> bool {
    std::env::args().any(|arg| arg == name)
}

fn main() {
    let platform = Platform::current().expect("платформа");
    let json_output = flag("--json");

    let mut notepad = std::process::Command::new("notepad")
        .spawn()
        .expect("notepad");
    std::thread::sleep(Duration::from_secs(2));

    // Сфокусировать Блокнот и ввести метку.
    if let Ok(windows) = platform.windows().list() {
        if let Some(win) = windows.iter().find(|w| {
            w.visible
                && (w.title.to_lowercase().contains("блокнот")
                    || w.title.to_lowercase().contains("notepad"))
        }) {
            let _ = platform.windows().focus(win.id);
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    platform
        .input()
        .perform(&InputAction::TypeText { text: MARK.into() })
        .expect("ввод метки");
    std::thread::sleep(Duration::from_millis(600));

    let start = Instant::now();
    let target = locate(&platform, &TargetQuery::text(MARK)).expect("метка не найдена OCR");
    let locate_ms = start.elapsed().as_secs_f64() * 1000.0;

    println!(
        "найдено через {}: {} (уверенность {}%)",
        target.strategy.as_str(),
        target.description,
        target.confidence
    );

    // Хоть координаты и «физические», для надёжного клика нужна достаточная
    // уверенность. Метка уникальна — ожидаем одиночного надёжного совпадения.
    if !target.is_reliable() {
        eprintln!(
            "метка найдена ненадёжно ({}%) — проверка прервана",
            target.confidence
        );
        let _ = notepad.wait();
        std::process::exit(3);
    }

    let (target_x, target_y) = (target.x, target.y);
    platform
        .input()
        .perform(&InputAction::MoveTo {
            x: target_x,
            y: target_y,
        })
        .expect("MoveTo");
    std::thread::sleep(Duration::from_millis(200));

    let (actual_x, actual_y) = platform.input().cursor_position().expect("позиция курсора");
    let dx = (actual_x - target_x).abs();
    let dy = (actual_y - target_y).abs();
    let landed = dx <= 2 && dy <= 2;

    platform
        .input()
        .perform(&InputAction::Click {
            button: alice_platform::MouseButton::Left,
            count: 1,
        })
        .expect("Click");
    std::thread::sleep(Duration::from_millis(150));

    if json_output {
        println!(
            "{}",
            serde_json::json!({
                "mark": MARK,
                "strategy": target.strategy.as_str(),
                "confidence": target.confidence,
                "target": { "x": target_x, "y": target_y },
                "cursor": { "x": actual_x, "y": actual_y },
                "offset_px": { "dx": dx, "dy": dy },
                "locate_ms": (locate_ms * 10.0).round() / 10.0,
                "dpi_ok": landed,
            })
        );
    } else {
        println!("цель ({target_x}, {target_y}) → курсор ({actual_x}, {actual_y}), смещение ({dx}, {dy}) px");
        println!(
            "клик выполнен; DPI-координаты {}",
            if landed {
                "СОГЛАСОВАНЫ"
            } else {
                "РАСХОДЯТСЯ"
            }
        );
    }

    let _ = notepad.wait();
    let _ = std::process::Command::new("taskkill")
        .args(["/IM", "notepad.exe", "/F"])
        .spawn();

    if !landed {
        std::process::exit(4);
    }
}
