//! Отказоустойчивость базы памяти: параллельная запись не должна падать
//! с `database is locked` мгновенно (этап 12, «БД заблокирована»).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use alice_memory::{MemoryDb, CATEGORY_PREFERENCES};
use rusqlite::Connection;

#[test]
fn concurrent_write_waits_for_lock_and_succeeds() {
    let directory = tempfile::tempdir().expect("временный каталог");
    let path = directory.path().join("contended.sqlite");
    let db = MemoryDb::open(&path).expect("база открывается");
    db.set_setting("before", "1").expect("начальная запись");

    let timeout: i64 = db
        .with_conn(|conn| Ok(conn.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?))
        .expect("busy_timeout читается");
    assert_eq!(timeout, 5_000, "ожидается ожидание блокировки 5 с");

    // Второе соединение удерживает блокировку записи, пока первый поток
    // пытается писать через MemoryDb. Без busy_timeout он получил бы
    // SQLITE_BUSY сразу.
    let blocker = Connection::open(&path).expect("блокирующее соединение");
    blocker
        .busy_timeout(Duration::from_secs(5))
        .expect("тайм-аут блокировки");
    blocker
        .execute_batch("BEGIN IMMEDIATE")
        .expect("блокировка записи");

    let writer_path = path.clone();
    let writer = std::thread::spawn(move || {
        let db = MemoryDb::open(&writer_path).expect("второе подключение");
        db.set_setting("after", "2")
    });

    std::thread::sleep(Duration::from_millis(500));
    blocker.execute_batch("COMMIT").expect("снятие блокировки");

    let result = writer.join().expect("поток записи");
    assert!(
        result.is_ok(),
        "запись должна дождаться блокировки: {result:?}"
    );
    assert_eq!(
        db.get_setting("after")
            .expect("чтение после записи")
            .as_deref(),
        Some("2")
    );
    db.integrity_check().expect("база остаётся целой");
}

#[test]
fn full_database_returns_error_and_stays_readable() {
    let directory = tempfile::tempdir().expect("временный каталог");
    let path = directory.path().join("full.sqlite");
    let db = MemoryDb::open(&path).expect("база открывается");
    db.set_setting("keep", "yes").expect("начальная запись");

    // Имитация заполненного диска без реального заполнения тома: SQLite
    // возвращает SQLITE_FULL, когда достигнут max_page_count.
    db.with_conn(|conn| {
        let pages: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
        conn.pragma_update(None, "max_page_count", pages)?;
        Ok(())
    })
    .expect("лимит страниц устанавливается");

    let mut failed = false;
    for index in 0..8 {
        let payload = "x".repeat(128 * 1024);
        if db
            .remember(
                CATEGORY_PREFERENCES,
                &format!("full-{index}"),
                &payload,
                "test",
            )
            .is_err()
        {
            failed = true;
            break;
        }
    }
    assert!(failed, "запись должна упереться в лимит страниц");

    assert_eq!(
        db.get_setting("keep").expect("чтение настроек").as_deref(),
        Some("yes"),
        "существующие данные не должны пропасть"
    );
    db.integrity_check()
        .expect("база остаётся целой после SQLITE_FULL");
}
