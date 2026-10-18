//! Критерий Этапа 13 — Development Manager.
//!
//! Проверяется на реальном временном git-репозитории:
//! * предложение без обязательных полей отклоняется;
//! * грязное дерево не начинает изолированную разработку;
//! * ветка `alice/*` создаётся, проверки выполняются;
//! * развёртывание без подтверждения запрещено;
//! * откат возвращает рабочую копию к исходному коммиту;
//! * единичная ошибка не считается основанием для изменения архитектуры.
//!
//! Каждый сценарий с верхней границей времени.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use alice_autonomy::{DevelopmentManager, Proposal, Signal};

fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
    let start = Instant::now();
    body();
    let elapsed = start.elapsed();
    assert!(
        elapsed < limit,
        "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
    );
}

fn git(root: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(root)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?}");
}

fn repo() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("каталог");
    git(root.path(), &["init", "-b", "main"]);
    git(root.path(), &["config", "user.name", "ALICE Test"]);
    git(root.path(), &["config", "user.email", "alice@test.local"]);
    std::fs::write(root.path().join("README.md"), "test").expect("файл");
    git(root.path(), &["add", "."]);
    git(root.path(), &["commit", "-m", "init"]);
    root
}

fn proposal() -> Proposal {
    Proposal {
        problem: "повторяющийся сбой запуска".into(),
        cause: "не проверяется код возврата".into(),
        patch: "добавить проверку".into(),
        modules: vec!["alice-core".into()],
        risks: vec!["низкий".into()],
        success_criteria: vec!["тест зелёный".into()],
        rollback_plan: "git checkout main && git reset --hard HEAD~1".into(),
        branch: "alice/fix-launch".into(),
    }
}

#[test]
fn incomplete_proposal_is_rejected() {
    let root = repo();
    let manager = DevelopmentManager::new(root.path()).expect("менеджер");
    let mut value = proposal();
    value.rollback_plan.clear();
    assert!(manager.prepare(&value).is_err());
    let mut value = proposal();
    value.success_criteria.clear();
    assert!(manager.prepare(&value).is_err());
}

#[test]
fn dirty_tree_blocks_isolated_development() {
    let root = repo();
    std::fs::write(root.path().join("dirty.txt"), "uncommitted").expect("файл");
    let manager = DevelopmentManager::new(root.path()).expect("менеджер");
    let error = manager.prepare(&proposal()).expect_err("грязное дерево");
    assert!(error.to_string().contains("не чистое"), "{error:?}");
}

#[test]
fn branch_is_created_and_checks_run() {
    let root = repo();
    let manager = DevelopmentManager::new(root.path()).expect("менеджер");
    let prepared = manager.prepare(&proposal()).expect("ветка");
    assert_eq!(prepared.branch, "alice/fix-launch");
    let branch = Command::new("git")
        .args(["branch", "--show-current"])
        .current_dir(root.path())
        .output()
        .expect("git");
    assert_eq!(
        String::from_utf8_lossy(&branch.stdout).trim(),
        "alice/fix-launch"
    );
    // Проверки в пустом репозитории без Cargo не пройдут — это честный
    // результат, а не «успех».
    let checks = manager.verify().expect("проверки");
    assert!(!checks.is_empty());
    manager.rollback().expect("возврат");
}

#[test]
fn deployment_requires_explicit_confirmation() {
    let root = repo();
    let manager = DevelopmentManager::new(root.path()).expect("менеджер");
    manager.prepare(&proposal()).expect("ветка");
    let error = manager
        .deploy("alice/fix-launch", false)
        .expect_err("отказ");
    assert!(error.to_string().contains("подтверждение"), "{error:?}");
    assert!(manager.deploy("main", true).is_err());
    manager.rollback().expect("возврат");
}

#[test]
fn rollback_returns_to_original_commit() {
    let root = repo();
    let before = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root.path())
        .output()
        .expect("git");
    let before = String::from_utf8_lossy(&before.stdout).trim().to_string();
    let manager = DevelopmentManager::new(root.path()).expect("менеджер");
    manager.prepare(&proposal()).expect("ветка");
    manager.rollback().expect("возврат");
    let after = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root.path())
        .output()
        .expect("git");
    let after = String::from_utf8_lossy(&after.stdout).trim().to_string();
    assert_eq!(before, after);
    assert!(manager.rollback_to(&before).is_ok());
    assert!(manager.rollback_to("--help; rm").is_err());
}

#[test]
fn single_error_does_not_justify_architecture_change() {
    bounded("сигналы", Duration::from_secs(5), || {
        assert!(!Signal::Diagnostic("одна ошибка".into()).justifies_change());
        assert!(!Signal::Performance("медленно".into()).justifies_change());
        assert!(Signal::TestFailure("тест".into()).justifies_change());
        assert!(Signal::RepeatedFailure {
            what: "сбой".into(),
            count: 3
        }
        .justifies_change());
    });
}

#[test]
fn change_requires_namespaced_branch() {
    let root = repo();
    let manager = DevelopmentManager::new(root.path()).expect("менеджер");
    let mut value = proposal();
    value.branch = "feature/direct".into();
    assert!(manager.prepare(&value).is_err());
}
