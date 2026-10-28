//! Критерии быстрого пути: что матчер отвечает сам, а что отдаёт модели.
//!
//! Проверки герметичны: поднимается настоящий мост инструментов, но
//! выполняются только те, у которых нет побочных эффектов (`sys.info`), а
//! всё остальное проверяется отказом — то есть отсутствием действия.
//!
//! Главное, что здесь закреплено: **правило не может объявить опасный
//! инструмент безопасным**. Класс риска берётся у контракта инструмента, а не
//! из словаря, поэтому подложенная запись не открывает путь к действию.

// Тест — это и есть проверка: паника с внятным сообщением здесь допустима.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use ixi_core::journal::Chain;
use ixi_matcher::{Hit, RuleSet};
use ixi_runtime::fastpath;

/// Собрать правило из фрагментов JSON и найти по нему совпадение.
fn hit(rule: &str) -> Hit {
    let json = format!(r#"{{"version": 1, "rules": [{rule}]}}"#);
    let rules = RuleSet::parse(&json).expect("словарь собран");
    rules.matches("проверка").expect("правило совпало")
}

#[test]
fn a_safe_tool_rule_answers_without_a_model() {
    let hit = hit(
        r#"{"id": "probe", "patterns": ["проверка"], "tool": "sys.info",
                     "reply": "Система: {result}.", "risk": "safe", "reversible": true}"#,
    );
    let (text, actions) =
        fastpath::run_tool(&hit, None, &Chain::detached()).expect("безопасный инструмент выполнен");
    assert!(
        text.starts_with("Система: "),
        "ответ должен быть собран по шаблону: {text}"
    );
    assert!(
        text.contains("cpus="),
        "в ответ должен попасть вывод инструмента: {text}"
    );
    assert_eq!(
        actions.len(),
        1,
        "действие должно быть записано: {actions:?}"
    );
    assert!(
        actions[0].starts_with("sys.info: "),
        "запись действия должна называть инструмент: {}",
        actions[0]
    );
}

#[test]
fn a_significant_rule_is_left_to_the_model() {
    let hit = hit(
        r#"{"id": "probe", "patterns": ["проверка"], "tool": "app.open",
                     "reply": "Открыто.", "risk": "significant", "reversible": true}"#,
    );
    assert!(
        fastpath::run_tool(&hit, None, &Chain::detached()).is_none(),
        "значимое действие не выполняется без модели: объяснить его некому"
    );
}

#[test]
fn a_rule_cannot_declare_a_risky_tool_safe() {
    // `app.open` в контракте — средний риск. Правило называет его безопасным,
    // и именно поэтому проверка обязана смотреть на контракт.
    let hit = hit(
        r#"{"id": "probe", "patterns": ["проверка"], "tool": "app.open",
                     "reply": "Открыто.", "risk": "safe", "reversible": true}"#,
    );
    assert!(
        fastpath::run_tool(&hit, None, &Chain::detached()).is_none(),
        "ложь в словаре не должна открывать значимое действие"
    );
}

#[test]
fn an_unknown_tool_is_left_to_the_model() {
    let hit = hit(
        r#"{"id": "probe", "patterns": ["проверка"], "tool": "ghost.tool",
                     "reply": "Готово.", "risk": "safe", "reversible": true}"#,
    );
    assert!(
        fastpath::run_tool(&hit, None, &Chain::detached()).is_none(),
        "правило на несуществующий инструмент не выполняется"
    );
}

#[test]
fn a_rule_without_a_tool_has_no_action_to_run() {
    let hit = hit(r#"{"id": "probe", "patterns": ["проверка"], "reply": "Есть."}"#);
    assert!(
        fastpath::run_tool(&hit, None, &Chain::detached()).is_none(),
        "нечего выполнять — ответ собирается вызывающим"
    );
}

#[test]
fn the_builtin_dictionary_only_answers_what_it_knows() {
    let rules = RuleSet::builtin().expect("вшитый словарь разбирается");
    // Фраза, которой нет в словаре, не должна «примерно» совпасть: иначе
    // матчер начнёт отвечать не на тот вопрос, и заметить это будет трудно.
    assert!(rules.matches("сделай мне кофе").is_none());
    assert!(rules.matches("").is_none());
    // А частые вопросы — совпадают.
    assert_eq!(
        rules.matches("Который час?").map(|hit| hit.rule),
        Some("time.now".to_string())
    );
    assert_eq!(
        rules.matches("какое сегодня число").map(|hit| hit.rule),
        Some("date.today".to_string())
    );
}
