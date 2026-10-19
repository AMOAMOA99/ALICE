//! Живая проба единого снимка: печатает ровно то, что увидит модель.
//!
//! ```text
//! cargo run -p alice-autonomy --example snapshot_probe
//! cargo run -p alice-autonomy --example snapshot_probe -- --elements
//! ```
//!
//! `--elements` добавляет дерево UIA (отдельный процесс, заметное время).
//! Проба ничего не меняет: только читает.

#![allow(clippy::expect_used)]

use alice_autonomy::{ScreenSnapshot, SnapshotLimits};
use alice_platform::Platform;

fn main() {
    let platform = Platform::current().expect("платформа");
    let elements = std::env::args().any(|argument| argument == "--elements");
    let limits = SnapshotLimits {
        elements,
        ..SnapshotLimits::default()
    };
    println!("{}", ScreenSnapshot::capture(&platform, &limits).describe());
}
