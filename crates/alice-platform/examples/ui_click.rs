//! Диагностика: реальный клик мышью по координатам (для проверки UI).

#![allow(clippy::expect_used)]

use alice_platform::{InputAction, MouseButton, Platform};

fn main() {
    let x: i32 = std::env::args().nth(1).expect("x").parse().expect("x");
    let y: i32 = std::env::args().nth(2).expect("y").parse().expect("y");
    let platform = Platform::current().expect("платформа");
    platform
        .input()
        .perform(&InputAction::MoveTo { x, y })
        .expect("move");
    platform
        .input()
        .perform(&InputAction::Click {
            button: MouseButton::Left,
            count: 1,
        })
        .expect("click");
    platform.input().release_all().expect("release");
    println!("clicked {x},{y}");
}
