//! Диагностика: перемещение курсора и фактическая позиция до/после.

#![allow(clippy::expect_used)]

use alice_platform::{InputAction, Platform};

fn main() {
    let platform = Platform::current().expect("платформа");
    for step in 0..3 {
        let (x, y) = platform.input().cursor_position().expect("позиция");
        let target = (x + 1, y + 1);
        platform
            .input()
            .perform(&InputAction::MoveTo {
                x: target.0,
                y: target.1,
            })
            .expect("move");
        std::thread::sleep(std::time::Duration::from_millis(60));
        let (nx, ny) = platform.input().cursor_position().expect("позиция");
        println!(
            "step={step} start={x},{y} target={},{} got={nx},{ny} ok={}",
            target.0,
            target.1,
            (nx, ny) == target
        );
    }
}
