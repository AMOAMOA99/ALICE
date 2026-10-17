//! Интеграционный критерий Этапа 8 (раздел XI спецификации).
//!
//! «Элис умеет сохранять предпочтения, учитывать исправления и улучшать
//! выбор инструментов без обязательного переобучения большой модели».
//!
//! Каждый сценарий имеет верхнюю границу времени: регрессия должна
//! валиться тестом, а не висеть.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::Duration;

use alice_memory::corrections::CLARIFY_MARKER;
use alice_memory::evaluation::ControlCase;
use alice_memory::long_term::CATEGORY_PREFERENCES;
use alice_memory::management::ImportMode;
use alice_memory::stats::SCOPE_TOOL;
use alice_memory::{Domain, Memory, MemoryDb, ShortTermMemory, TurnRole};

/// Верхняя граница времени одного сценария.
const LIMIT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn criterion_preferences_persist_across_sessions() {
    let work = async {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("alice-memory.sqlite");

        // Сессия 1: пользователь сообщает предпочтение.
        {
            let db = MemoryDb::open(&path).unwrap();
            db.remember(
                CATEGORY_PREFERENCES,
                "предпочитаемый браузер",
                "firefox",
                "user:voice",
            )
            .unwrap();
            db.set_setting("профиль", "eco").unwrap();
            db.integrity_check().unwrap();
        }

        // Сессия 2: предпочтение сохранилось и доступно.
        let db = MemoryDb::open(&path).unwrap();
        let entry = db
            .recall(CATEGORY_PREFERENCES, "предпочитаемый браузер")
            .unwrap()
            .expect("предпочтение сохранено между сессиями");
        assert_eq!(entry.value, "firefox");
        assert_eq!(entry.source, "user:voice");
        assert_eq!(db.get_setting("профиль").unwrap().as_deref(), Some("eco"));

        // Управление памятью: экспорт/импорт без потери предпочтения.
        let json = db.export_json().unwrap();
        let restored = MemoryDb::open_in_memory().unwrap();
        let report = restored.import_json(&json, ImportMode::Merge).unwrap();
        assert_eq!(report.entries, 1);
        assert_eq!(
            restored
                .recall(CATEGORY_PREFERENCES, "предпочитаемый браузер")
                .unwrap()
                .unwrap()
                .value,
            "firefox"
        );
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_correction_changes_behaviour_and_can_be_undone() {
    let work = async {
        let db = MemoryDb::open_in_memory().unwrap();

        // Пользователь поправляет: «браузер» означает firefox, а не chrome.
        let correction = db
            .record_correction(
                Some("task-77"),
                "открыть браузер",
                "открыть firefox",
                "tools.start_app",
            )
            .unwrap();
        assert_eq!(correction.status, "proposed");

        // Правило предлагается, но ещё не действует.
        let (rule, conflicts) = db
            .propose_rule("браузер->firefox", "tools.start_app", "браузер", "firefox")
            .unwrap();
        assert!(conflicts.is_empty());
        assert!(!rule.active);
        assert_eq!(
            db.apply_rules("tools.start_app", "открыть браузер")
                .unwrap(),
            "открыть браузер",
            "предложенное правило не влияет до активации"
        );

        // Активация после разрешения конфликтов (их нет) — поведение меняется.
        db.activate_rule(&rule.name, rule.version).unwrap();
        assert_eq!(
            db.apply_rules("tools.start_app", "открыть браузер")
                .unwrap(),
            "открыть firefox"
        );

        // Проверка поведения на примерах (Шаг 8.4.6).
        let outcome = db
            .test_rule(&rule.name, &["открой браузер", "закрой окно"])
            .unwrap();
        assert_eq!(outcome.matched, 1);

        // Отмена возвращает прежнее поведение.
        db.undo_rule(&rule.name, rule.version).unwrap();
        assert_eq!(
            db.apply_rules("tools.start_app", "открыть браузер")
                .unwrap(),
            "открыть браузер"
        );
        assert!(db.active_rule(&rule.name).unwrap().is_none());
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_conflicting_correction_requires_resolution() {
    let work = async {
        let db = MemoryDb::open_in_memory().unwrap();
        let (first, _) = db
            .propose_rule("браузер", "tools.start_app", "браузер", "firefox")
            .unwrap();
        db.activate_rule(&first.name, first.version).unwrap();

        // Новое исправление противоречит действующему правилу.
        let (second, conflicts) = db
            .propose_rule("браузер-иной", "tools.start_app", "браузер", "chrome")
            .unwrap();
        assert_eq!(conflicts.len(), 1, "конфликт обнаружен");
        assert!(
            db.activate_rule(&second.name, second.version).is_err(),
            "активация без разрешения конфликта запрещена"
        );

        // Разрешение: пользователь отключает старое правило, затем активирует новое.
        db.deactivate_rule(&first.name).unwrap();
        db.activate_rule(&second.name, second.version).unwrap();
        assert_eq!(
            db.apply_rules("tools.start_app", "открыть браузер")
                .unwrap(),
            "открыть chrome"
        );
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_tool_choice_improves_without_retraining() {
    let work = async {
        let db = MemoryDb::open_in_memory().unwrap();

        // История: инструмент A надёжен, B часто падает.
        for _ in 0..3 {
            db.record_tool_result(None, "метод-A", "ok", 20, true)
                .unwrap();
        }
        db.record_tool_result(None, "метод-B", "ok", 20, true)
            .unwrap();
        for _ in 0..3 {
            db.record_tool_result(None, "метод-B", "fail", 20, false)
                .unwrap();
        }

        let candidates = vec!["метод-B".to_string(), "метод-A".to_string()];
        let chosen = db.choose_tool(&candidates).unwrap().unwrap();
        assert_eq!(chosen.name, "метод-A", "выбор улучшился по статистике");
        assert!(chosen.score > 0.5);

        // Статистика сохраняется и переживает экспорт/импорт.
        let json = db.export_json().unwrap();
        let other = MemoryDb::open_in_memory().unwrap();
        other.import_json(&json, ImportMode::Merge).unwrap();
        let stat = other.stat(SCOPE_TOOL, "метод-A").unwrap().unwrap();
        assert_eq!(stat.successes, 3);
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_bad_rule_version_is_rolled_back_without_retraining() {
    let work = async {
        let db = MemoryDb::open_in_memory().unwrap();
        let cases = vec![
            ControlCase::new("открой браузер", "открой firefox"),
            ControlCase::new("закрой окно", "закрой окно"),
        ];

        // Рабочая версия.
        let (v1, _) = db
            .propose_rule("браузер", "tools.start_app", "браузер", "firefox")
            .unwrap();
        db.activate_rule(&v1.name, v1.version).unwrap();

        // Пользователь пробует версию, которая ломает поведение.
        let (v2, _) = db
            .propose_rule("браузер", "tools.start_app", "браузер", "chrome")
            .unwrap();
        db.deactivate_rule(&v1.name).unwrap();
        db.activate_rule(&v2.name, v2.version).unwrap();

        // Контрольные примеры выявляют ухудшение — откат автоматически.
        let outcome = db.evaluate_and_maybe_rollback("браузер", &cases).unwrap();
        assert!(outcome.rolled_back, "плохая версия откатывается");
        assert_eq!(outcome.active_version, 1);
        assert_eq!(
            db.apply_rules("tools.start_app", "открой браузер").unwrap(),
            "открой firefox"
        );
        assert!(!db.evaluations("браузер").unwrap().is_empty());
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_short_term_context_stays_bounded() {
    let work = async {
        let mut memory = ShortTermMemory::new(8, 200);
        memory.set_active_task(Some("task-9"));
        for i in 0..50 {
            memory.push(TurnRole::User, format!("реплика номер {i}"), Some("task-9"));
        }
        assert!(memory.len() <= 8, "число реплик ограничено");
        assert!(memory.char_count() <= 200, "объём ограничен");
        assert!(memory.active_task().is_some());

        let ctx = memory.context_for("реплика номер 49", 120);
        assert!(ctx.chars().count() <= 120, "контекст ограничен бюджетом");
        assert!(ctx.contains("реплика номер 49"));
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_user_can_manage_memory_categories() {
    let work = async {
        let memory = Memory::new(MemoryDb::open_in_memory().unwrap());
        memory
            .db()
            .remember(CATEGORY_PREFERENCES, "тон", "кратко", "user")
            .unwrap();
        memory
            .db()
            .add_note("Проект", "описание проекта", "user")
            .unwrap();

        // Просмотр: сводка по доменам.
        let overview = memory.db().overview().unwrap();
        let with_data = overview.iter().filter(|d| d.count > 0).count();
        assert!(with_data >= 1);

        // Отключение категории запрещает запись, но не мешает чтению.
        memory.db().disable_domain(Domain::Preferences).unwrap();
        assert!(memory
            .db()
            .remember(CATEGORY_PREFERENCES, "цвет", "неон", "user")
            .is_err());
        assert!(memory
            .db()
            .recall(CATEGORY_PREFERENCES, "тон")
            .unwrap()
            .is_some());

        // Удаление и правка заметки.
        let notes = memory.db().notes(false).unwrap();
        memory
            .db()
            .update_note(notes[0].id, "Проект", "обновлено")
            .unwrap();
        assert!(memory.db().delete_note(notes[0].id).unwrap());

        // Экспорт отключённой категории сохраняется и переносится.
        let json = memory.db().export_json().unwrap();
        let other = MemoryDb::open_in_memory().unwrap();
        other.import_json(&json, ImportMode::Merge).unwrap();
        assert!(other.is_domain_disabled(Domain::Preferences).unwrap());
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_clarification_marker_is_measurable() {
    let work = async {
        let db = MemoryDb::open_in_memory().unwrap();
        let (rule, _) = db
            .propose_rule("уточнение", "intent", "что-то", CLARIFY_MARKER)
            .unwrap();
        let evaluation = db
            .evaluate_rule_version(
                "уточнение",
                rule.version,
                &[ControlCase::new("что-то", "конкретный ответ")],
            )
            .unwrap();
        assert_eq!(evaluation.needless_clarifications, 1);
        assert_eq!(evaluation.correct, 0);
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}
