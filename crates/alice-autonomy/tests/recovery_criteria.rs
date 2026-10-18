//! Критерий Этапа 14 — резервирование и восстановление.
//!
//! Реальные сценарии на временных данных:
//! * копия конфигурации и восстановление;
//! * целостность и ограничение числа копий;
//! * восстановление памяти SQLite;
//! * имитация прерывания записи и повреждения копии;
//! * недоступная модель/плагин не роняют восстановление;
//! * время восстановления ограничено.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_autonomy::{
    check_corrupted_backup, check_interrupted_write, measure_restore, RecoveryManager,
};

fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
    let start = Instant::now();
    body();
    let elapsed = start.elapsed();
    assert!(
        elapsed < limit,
        "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
    );
}

fn setup() -> (tempfile::TempDir, RecoveryManager) {
    let temporary = tempfile::tempdir().expect("каталог");
    std::fs::create_dir_all(temporary.path().join("data")).expect("данные");
    let manager = RecoveryManager::new(
        temporary.path().join("data"),
        temporary.path().join("backups"),
    );
    (temporary, manager)
}

#[test]
fn config_backup_and_restore() {
    bounded("конфигурация", Duration::from_secs(10), || {
        let (temporary, manager) = setup();
        let config = temporary.path().join("data/alice.toml");
        std::fs::write(&config, "profile = \"eco\"").expect("конфиг");
        let backup = manager.backup_file(&config).expect("копия");
        std::fs::write(&config, "profile = \"broken\"").expect("порча");
        manager
            .restore(&backup.path, &config)
            .expect("восстановление");
        assert_eq!(
            std::fs::read_to_string(&config).expect("чтение"),
            "profile = \"eco\""
        );
    });
}

#[test]
fn memory_database_backup_and_restore() {
    bounded("память", Duration::from_secs(20), || {
        let temporary = tempfile::tempdir().expect("каталог");
        let path = temporary.path().join("memory.sqlite");
        let mut db = alice_memory::MemoryDb::open(&path).expect("база");
        db.remember("preferences", "язык", "русский", "test")
            .expect("запись");
        let backup = db.backup_now().expect("бэкап");
        db.remember("preferences", "язык", "испорчено", "test")
            .expect("запись");
        db.restore_from(&backup).expect("восстановление");
        let entry = db
            .recall("preferences", "язык")
            .expect("чтение")
            .expect("запись есть");
        assert_eq!(entry.value, "русский");
        db.integrity_check().expect("целостность");
    });
}

#[test]
fn backup_count_is_limited() {
    bounded("лимит копий", Duration::from_secs(20), || {
        let (temporary, manager) = setup();
        let manager = manager.with_limit(3).expect("лимит");
        let source = temporary.path().join("data/config.toml");
        std::fs::write(&source, "v").expect("файл");
        for _ in 0..8 {
            manager.backup_file(&source).expect("копия");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(manager.list().expect("список").len() <= 3);
    });
}

#[test]
fn interrupted_write_is_recovered() {
    bounded(
        "прерывание записи",
        Duration::from_secs(20),
        || {
            let (temporary, manager) = setup();
            let check = check_interrupted_write(&manager, &temporary.path().join("data"));
            assert!(check.recovered, "{check:?}");
        },
    );
}

#[test]
fn corrupted_backup_is_rejected() {
    bounded(
        "повреждённая копия",
        Duration::from_secs(10),
        || {
            let (temporary, manager) = setup();
            let check = check_corrupted_backup(&manager, temporary.path());
            assert!(check.recovered, "{check:?}");
        },
    );
}

#[test]
fn restore_time_is_bounded() {
    bounded(
        "время восстановления",
        Duration::from_secs(20),
        || {
            let (temporary, manager) = setup();
            let source = temporary.path().join("data/big.bin");
            std::fs::write(&source, vec![1u8; 2 * 1024 * 1024]).expect("файл");
            let elapsed = measure_restore(&manager, &source).expect("замер");
            assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
        },
    );
}

#[test]
fn missing_optional_components_do_not_block_recovery() {
    bounded(
        "необязательные компоненты",
        Duration::from_secs(10),
        || {
            let (temporary, manager) = setup();
            // Нет плагинов, нет модели — восстановление конфигурации всё равно работает.
            let source = temporary.path().join("data/config.toml");
            std::fs::write(&source, "ok").expect("файл");
            let backup = manager.backup_file(&source).expect("копия");
            manager
                .restore(&backup.path, &source)
                .expect("восстановление");
            assert_eq!(std::fs::read_to_string(&source).expect("чтение"), "ok");
        },
    );
}
