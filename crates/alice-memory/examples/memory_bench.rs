//! Baseline памяти для этапа 11: вставка, FTS-поиск, hashing-поиск и повторное
//! открытие базы на заданном числе записей.
//!
//! ```text
//! cargo run --release -p alice-memory --example memory_bench -- 10000
//! ```
//!
//! Пример ничего не оптимизирует и не меняет: он нужен, чтобы подтвердить или
//! опровергнуть узкое место до правок. Печатает p50/p95 в миллисекундах.

#![allow(clippy::expect_used)]

use std::time::Instant;

use alice_memory::{MemoryDb, CATEGORY_PREFERENCES};

fn percentile(mut values: Vec<f64>, p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    let index = (((values.len() - 1) as f64) * p).round() as usize;
    values[index.min(values.len() - 1)]
}

fn measure(mut operation: impl FnMut(), iterations: usize) -> (f64, f64) {
    // Прогрев: первый вызов может построить кэш/подготовить statement.
    operation();
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let started = Instant::now();
        operation();
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    (percentile(samples.clone(), 0.5), percentile(samples, 0.95))
}

fn main() {
    let count: usize = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(10_000)
        .clamp(100, 200_000);
    let directory = tempfile::tempdir().expect("временный каталог");
    let path = directory.path().join("memory-bench.sqlite");
    let db = MemoryDb::open(&path).expect("открытие базы");

    let started = Instant::now();
    for index in 0..count {
        let value =
            format!("Запись номер {index}: память, поиск, заметка и проверка состояния системы.");
        db.remember(
            CATEGORY_PREFERENCES,
            &format!("bench-{index}"),
            &value,
            "bench",
        )
        .expect("вставка");
    }
    let insert_ms = started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "вставка: {count} записей за {insert_ms:.0} мс ({:.0} записей/с)",
        count as f64 / (insert_ms / 1000.0)
    );

    let (fts_p50, fts_p95) = measure(
        || {
            let found = db.search("память", 10).expect("FTS-поиск");
            assert!(!found.is_empty());
        },
        20,
    );
    println!("FTS-поиск: p50 {fts_p50:.2} мс, p95 {fts_p95:.2} мс");

    let (semantic_p50, semantic_p95) = measure(
        || {
            let found = db
                .semantic_search("поиск памяти", 5)
                .expect("hashing-поиск");
            assert!(!found.is_empty());
        },
        20,
    );
    println!("hashing-поиск: p50 {semantic_p50:.2} мс, p95 {semantic_p95:.2} мс");

    let (entries_p50, entries_p95) = measure(
        || {
            let entries = db
                .entries(Some(CATEGORY_PREFERENCES), false)
                .expect("чтение записей");
            assert_eq!(entries.len(), count);
        },
        20,
    );
    println!("чтение всех записей: p50 {entries_p50:.2} мс, p95 {entries_p95:.2} мс");

    drop(db);
    let started = Instant::now();
    let reopened = MemoryDb::open(&path).expect("повторное открытие");
    let open_ms = started.elapsed().as_secs_f64() * 1000.0;
    println!("повторное открытие с integrity_check: {open_ms:.0} мс");
    reopened.integrity_check().expect("целостность");
}
