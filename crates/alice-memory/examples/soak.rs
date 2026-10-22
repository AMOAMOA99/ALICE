//! Короткий соак памяти (Этап 12): циклические записи/поиск с замером RSS.
//!
//! ```text
//! cargo run -p alice-memory --example soak -- 20
//! ```
//!
//! Пример не является полноценным многочасовым соаком: он проверяет, что
//! повторяющиеся операции не приводят к неограниченному росту RSS, и что
//! база остаётся целой. Записи удаляются в том же цикле, поэтому размер БД
//! не растёт; рост RSS означал бы утечку в коде или кэшах.

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use alice_memory::{MemoryDb, CATEGORY_PREFERENCES};

fn process_rss_bytes() -> u64 {
    let mut system = sysinfo::System::new();
    let pid = sysinfo::Pid::from_u32(std::process::id());
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[pid]),
        true,
        sysinfo::ProcessRefreshKind::everything().without_cpu(),
    );
    system
        .process(pid)
        .map(|process| process.memory())
        .unwrap_or(0)
}

fn main() {
    // До 24 часов: многочасовой соак не должен упираться в 5-минутный лимит.
    let seconds: u64 = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(20)
        .clamp(5, 86_400);
    let directory = tempfile::tempdir().expect("временный каталог");
    let path = directory.path().join("soak.sqlite");
    let db = MemoryDb::open(&path).expect("открытие базы");

    let start_rss = process_rss_bytes();
    let started = Instant::now();
    let mut operations = 0u64;
    let mut peak_rss = start_rss;

    while started.elapsed() < Duration::from_secs(seconds) {
        let id = db
            .remember(
                CATEGORY_PREFERENCES,
                &format!("soak-{operations}"),
                "соак память поиск тест",
                "soak",
            )
            .expect("запись");
        let found = db.search("память", 10).expect("FTS-поиск");
        assert!(!found.is_empty(), "только что записанная запись найдена");
        let similar = db.semantic_search("соак тест", 5).expect("векторный поиск");
        assert!(!similar.is_empty());
        db.forget_entry(id).expect("удаление");
        db.set_setting("soak", &operations.to_string())
            .expect("настройка");
        operations += 4;

        if operations % 4_000 == 0 {
            let rss = process_rss_bytes();
            peak_rss = peak_rss.max(rss);
            println!(
                "t={:>4} с, операций {operations:>7}, RSS {:.1} МиБ",
                started.elapsed().as_secs(),
                rss as f64 / (1024.0 * 1024.0)
            );
        }
    }

    let end_rss = process_rss_bytes();
    peak_rss = peak_rss.max(end_rss);
    db.integrity_check().expect("целостность после соака");
    let elapsed = started.elapsed();
    println!(
        "=== соак: {operations} операций за {:.1} с ({:.0} оп/с) ===",
        elapsed.as_secs_f64(),
        operations as f64 / elapsed.as_secs_f64()
    );
    println!(
        "RSS: старт {:.1} МиБ, конец {:.1} МиБ, пик {:.1} МиБ, дельта {:+.1} МиБ",
        start_rss as f64 / (1024.0 * 1024.0),
        end_rss as f64 / (1024.0 * 1024.0),
        peak_rss as f64 / (1024.0 * 1024.0),
        (end_rss as f64 - start_rss as f64) / (1024.0 * 1024.0)
    );
}
