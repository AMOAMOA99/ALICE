//! Диагностика: клик по координатам и ввод текста в окно (Unicode).
//!
//! Нужен, чтобы проверять живьём команды с русским текстом: `SendKeys` из
//! PowerShell кириллицу не печатает, а `InputAction::TypeText` вводит символы
//! как Unicode и не зависит от раскладки.
//!
//! Запуск:
//! `cargo run -p alice-platform --example ui_type -- <x> <y> <файл|текст>`
//!
//! Если третий аргумент - путь к существующему файлу, текст читается из него
//! (UTF-8, BOM отбрасывается): так PowerShell не портит кириллицу в аргументах.
//! Без текста выполняется только клик.

#![allow(clippy::expect_used)]

use alice_platform::{InputAction, MouseButton, Platform};

fn main() {
    let mut args = std::env::args().skip(1);
    let x: i32 = args.next().expect("x").parse().expect("x");
    let y: i32 = args.next().expect("y").parse().expect("y");
    let raw = args.next().unwrap_or_default();
    let text = std::fs::read_to_string(&raw)
        .ok()
        .map(|value| value.trim_start_matches('\u{feff}').trim().to_string())
        .unwrap_or(raw);

    let platform = Platform::current().expect("платформа");
    let input = platform.input();
    input
        .perform(&InputAction::MoveTo { x, y })
        .expect("курсор");
    input
        .perform(&InputAction::Click {
            button: MouseButton::Left,
            count: 1,
        })
        .expect("клик");
    if !text.is_empty() {
        input
            .perform(&InputAction::TypeText { text: text.clone() })
            .expect("ввод текста");
        input
            .perform(&InputAction::KeyPress { key: 0x0D })
            .expect("Enter");
        println!("введено: {text}");
    } else {
        println!("клик {x},{y}");
    }
    input.release_all().expect("release");
}
