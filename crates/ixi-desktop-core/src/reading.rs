//! Фоновое пополнение графа из сети — с выключателем.
//!
//! Ручное пополнение (`knowledge_feed`) ходит в сеть только по просьбе. Фон —
//! другое дело: программа, читающая интернет без спроса, ведёт себя как
//! программа, которой доверять нельзя. Поэтому здесь три правила, и все три
//! видны человеку:
//!
//! - **По умолчанию выключено.** Отсутствие настройки — это «нет», а не «да»:
//!   согласие на походы в сеть даётся явно и один раз.
//! - **Выключатель действует сразу.** Цикл перечитывает настройку на каждом
//!   шаге, поэтому выключение не ждёт перезапуска и не требует «применить».
//! - **Редко и по одной теме.** Раз в шесть часов одна тема и одна страница:
//!   фоновое чтение не должно быть заметным ни по трафику, ни по нагрузке.
//!
//! Тема берётся из графа, а не из памяти человека: узлы-темы — это то, о чём
//! IXI уже знает (из диалога и из прошлых чтений), а не личные записи. Правило
//! приватности — в поисковый запрос уходит только формулировка темы.

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use ixi_learning::knowledge::{Entity, EntityKind};

use crate::Desktop;

/// Ключ настройки: `on` или `off`. Всё остальное — `off`.
pub const SWITCH_KEY: &str = "background_reading";

/// Когда фон читал в последний раз (мс с эпохи).
pub const LAST_KEY: &str = "background_reading_last";

/// Что из этого вышло — короткая строка для человека.
pub const NOTE_KEY: &str = "background_reading_note";

/// Как часто можно читать фоном.
pub const INTERVAL_MS: i64 = 6 * 60 * 60 * 1000;

/// Как часто цикл просыпается проверить настройку.
///
/// Пять минут — компромисс: выключение замечается быстро, а процессор и диск
/// не дёргаются каждую секунду.
pub const TICK: Duration = Duration::from_secs(5 * 60);

/// Сколько тем поднимаем из графа, чтобы выбрать одну.
const TOPICS_LIMIT: usize = 50;

/// Состояние фонового чтения — то, что видит человек.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingState {
    /// Включено ли.
    pub enabled: bool,
    /// Когда читали в последний раз (мс с эпохи), если читали.
    pub last_ms: Option<i64>,
    /// Через сколько будет следующая попытка (мс), если включено.
    pub next_in_ms: Option<i64>,
    /// Чем закончилась прошлая попытка.
    pub note: String,
}

/// Прочитать состояние фонового чтения.
///
/// # Errors
/// Ошибка открытия или чтения хранилища.
pub fn reading_state(desktop: &Arc<Desktop>) -> Result<ReadingState, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    let enabled = parse_switch(
        db.get_setting(SWITCH_KEY)
            .map_err(|e| e.to_string())?
            .as_deref(),
    );
    let last_ms = db
        .get_setting(LAST_KEY)
        .map_err(|e| e.to_string())?
        .and_then(|value| value.parse::<i64>().ok());
    let note = db
        .get_setting(NOTE_KEY)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    Ok(ReadingState {
        enabled,
        last_ms,
        next_in_ms: if enabled {
            Some(next_in(ixi_memory::now_millis(), last_ms))
        } else {
            None
        },
        note,
    })
}

/// Включить или выключить фоновое чтение.
///
/// # Errors
/// Ошибка записи настройки.
pub fn set_reading(desktop: &Arc<Desktop>, enabled: bool) -> Result<ReadingState, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    db.set_setting(SWITCH_KEY, if enabled { "on" } else { "off" })
        .map_err(|error| error.to_string())?;
    reading_state(desktop)
}

/// Запустить фоновый цикл.
///
/// Поток живёт до конца процесса: приложение — это демон, и «фоновое чтение»
/// без живого цикла было бы настройкой, которая ничего не делает.
pub fn spawn_loop(desktop: Arc<Desktop>) {
    let worker = Arc::clone(&desktop);
    let spawned = std::thread::Builder::new()
        .name("ixi-reading".to_string())
        .spawn(move || loop {
            std::thread::sleep(TICK);
            if let Err(error) = tick(&worker) {
                worker.event(
                    "knowledge_feed",
                    "reading",
                    format!("Фоновое чтение не удалось: {error}"),
                    "warn",
                );
            }
        });
    if let Err(error) = spawned {
        desktop.event(
            "knowledge_feed",
            "reading",
            format!("Фоновый цикл не создан: {error}"),
            "warn",
        );
    }
}

/// Один шаг цикла: проверить настройку, при необходимости прочитать одну тему.
fn tick(desktop: &Arc<Desktop>) -> Result<(), String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let enabled = parse_switch(
        db.get_setting(SWITCH_KEY)
            .map_err(|e| e.to_string())?
            .as_deref(),
    );
    if !enabled {
        return Ok(());
    }
    let last_ms = db
        .get_setting(LAST_KEY)
        .map_err(|e| e.to_string())?
        .and_then(|value| value.parse::<i64>().ok());
    let now = ixi_memory::now_millis();
    if !is_due(last_ms, now, INTERVAL_MS) {
        return Ok(());
    }

    let entities = db
        .knowledge_entities(TOPICS_LIMIT)
        .map_err(|error| error.to_string())?;
    let Some(topic) = pick_topic(&entities) else {
        // Граф пуст: читать не о чем. Это не ошибка — нечего и сообщать.
        return Ok(());
    };

    let outcome = crate::knowledge_feed(desktop, topic.clone(), Some(1));
    let note = match &outcome {
        Ok(report) => report.note.clone(),
        Err(error) => format!("ошибка: {error}"),
    };
    db.set_setting(LAST_KEY, &now.to_string())
        .map_err(|error| error.to_string())?;
    db.set_setting(NOTE_KEY, &note)
        .map_err(|error| error.to_string())?;
    desktop.event(
        "knowledge_feed",
        "reading",
        format!("Фоновое чтение «{topic}»: {note}"),
        if outcome.is_ok() { "info" } else { "warn" },
    );
    outcome.map(|_| ())
}

/// Значение настройки → включено ли.
///
/// Всё, кроме явного `on`, считается выключенным: опечатка в настройке не
/// должна включать походы в интернет.
fn parse_switch(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("on" | "вкл" | "true" | "1"))
}

/// Пора ли читать: никогда не читали — пора, иначе — по прошествии интервала.
///
/// Время из будущего (часы перевели назад) считается «давно пора», а не
/// «ждать вечность»: иначе одно движение часов выключило бы фон навсегда.
fn is_due(last_ms: Option<i64>, now_ms: i64, interval_ms: i64) -> bool {
    match last_ms {
        None => true,
        Some(last) => now_ms.saturating_sub(last) >= interval_ms || now_ms < last,
    }
}

/// Через сколько будет следующая попытка.
fn next_in(now_ms: i64, last_ms: Option<i64>) -> i64 {
    match last_ms {
        None => 0,
        Some(last) => {
            if now_ms < last {
                0
            } else {
                (last + INTERVAL_MS - now_ms).max(0)
            }
        }
    }
}

/// Какую тему читать: самую упоминаемую, при равенстве — самую свежую.
///
/// Это темы, о которых IXI уже знает, а не личные записи: в запрос уходит
/// формулировка темы, и ничего больше.
fn pick_topic(entities: &[Entity]) -> Option<String> {
    entities
        .iter()
        .filter(|entity| entity.kind == EntityKind::Topic)
        .max_by(|a, b| {
            a.mentions
                .cmp(&b.mentions)
                .then_with(|| a.last_seen_ms.cmp(&b.last_seen_ms))
        })
        .map(|entity| entity.name.clone())
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    const HOUR: i64 = 60 * 60 * 1000;

    /// Отсутствие настройки — это «нет»: согласие даётся явно.
    #[test]
    fn silence_means_off() {
        assert!(!parse_switch(None));
        assert!(!parse_switch(Some("")));
        assert!(!parse_switch(Some("off")));
        assert!(!parse_switch(Some("оn"))); // кириллическая «о» — опечатка
        assert!(parse_switch(Some("on")));
        assert!(parse_switch(Some(" on ")));
    }

    /// Первый запуск читает сразу, дальше — по интервалу.
    #[test]
    fn the_first_run_is_due_and_the_next_waits() {
        assert!(is_due(None, 1_000, INTERVAL_MS));
        assert!(!is_due(Some(1_000), 1_000 + HOUR, INTERVAL_MS));
        assert!(is_due(Some(1_000), 1_000 + INTERVAL_MS, INTERVAL_MS));
    }

    /// Часы перевели назад — это «давно пора», а не «ждать вечность».
    #[test]
    fn a_clock_moved_back_does_not_stop_the_reading() {
        assert!(is_due(Some(10 * HOUR), HOUR, INTERVAL_MS));
    }

    /// Самая упоминаемая тема — первая; при равенстве побеждает свежая.
    #[test]
    fn the_most_mentioned_topic_wins() {
        let mut rare = Entity::new(EntityKind::Topic, "редкая", 1_000);
        rare.mentions = 1;
        let mut often = Entity::new(EntityKind::Topic, "частая", 1_000);
        often.mentions = 9;
        let mut fresh = Entity::new(EntityKind::Topic, "свежая", 5_000);
        fresh.mentions = 9;
        // Не тема — не кандидат, даже если упомянута чаще всех.
        let mut tool = Entity::new(EntityKind::Tool, "ui.click", 9_000);
        tool.mentions = 99;

        assert_eq!(
            pick_topic(&[rare, often, fresh, tool]).unwrap(),
            "свежая",
            "при равных упоминаниях побеждает свежая тема"
        );
    }

    /// Пустой граф — не ошибка: читать не о чем.
    #[test]
    fn an_empty_graph_has_no_topic() {
        assert!(pick_topic(&[]).is_none());
        let tool = Entity::new(EntityKind::Tool, "ui.type", 1_000);
        assert!(pick_topic(&[tool]).is_none(), "инструмент — не тема");
    }
}
