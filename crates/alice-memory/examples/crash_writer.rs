//! Аварийный писатель для проверки восстановления после внезапного завершения
//! (этап 12). Открывает базу, пишет в цикле и убивает процесс без закрытия
//! соединения; WAL должен восстановиться, а `integrity_check` — пройти.
//!
//! ```text
//! cargo run -p alice-memory --example crash_writer -- <путь к БД>
//! ```
//!
//! Процесс завершается с ненулевым кодом — это ожидаемо. Проверять базу
//! нужно отдельным процессом (например, `sqlite3`/Python) или повторным
//! `MemoryDb::open`.

#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use alice_memory::{MemoryDb, CATEGORY_PREFERENCES};

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("укажите путь к базе: crash_writer <path>");
    let db = Arc::new(MemoryDb::open(&path).expect("база открывается"));

    let writer = {
        let db = Arc::clone(&db);
        std::thread::spawn(move || {
            let mut index = 0_u64;
            loop {
                let key = format!("crash-{index}");
                let value = "x".repeat(1024);
                if db
                    .remember(CATEGORY_PREFERENCES, &key, &value, "crash")
                    .is_err()
                {
                    break;
                }
                index += 1;
            }
        })
    };

    // Даём писателю войти в активную запись и завершаем процесс без Drop,
    // закрытия соединения и checkpoint.
    std::thread::sleep(Duration::from_millis(100));
    let _ = writer;
    std::process::abort();
}
