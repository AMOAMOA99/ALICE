//! Интеграционный тест CLI (Уровень 3, начало — Шаг 1.5 спеки).
//!
//! Проверяется режим --self-check: полный цикл
//! запуск → конфигурация → READY/DEGRADED → штатное завершение.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Read;
use std::process::{Command, Stdio};

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_alice-cli"))
}

fn normalize(s: &str) -> String {
    // Фильтр динамических частей вывода (тайм-ауты, пути) для стабильности.
    s.lines()
        .filter(|l| l.contains("Состояние ядра") || l.contains("ALICE") || l.contains("Режим"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn self_check_clean_start_without_config() {
    // Чистый запуск: конфигурационного файла нет — норма (шаг 1.5).
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("empty/alice.toml"); // каталог не существует

    let mut child = binary()
        .arg("--config")
        .arg(config.to_str().unwrap())
        .arg("--self-check")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    let status = child.wait().unwrap();

    assert!(status.success(), "код выхода не 0: {status:?}");
    let out = normalize(&stdout);
    assert!(out.contains("ALICE"), "нет приветствия: {out}");
    assert!(out.contains("состояние=READY"), "нет READY: {out}");
}

#[test]
fn self_check_corrupted_config_degrades() {
    // Повреждённая конфигурация НЕ применяется (шаг 3.2, F-05):
    // запуск проходит, но в режиме DEGRADED, код выхода — 0.
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("alice.toml");
    std::fs::write(&config, "broken [[[ not toml").unwrap();

    let mut child = binary()
        .arg("--config")
        .arg(config.to_str().unwrap())
        .arg("--self-check")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    let status = child.wait().unwrap();

    assert!(status.success());
    let out = normalize(&stdout);
    assert!(out.contains("DEGRADED"), "нет DEGRADED: {out}");
}

#[test]
fn unknown_arg_is_fatal_error() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("empty/alice.toml");
    let output = binary()
        .arg("--wrong-arg")
        .arg("--config")
        .arg(config.to_str().unwrap())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("неизвестный аргумент"));
}
