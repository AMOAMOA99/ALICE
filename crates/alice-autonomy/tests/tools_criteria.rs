//! Критерии инструментов зрения: что можно проверить на живом экране,
//! не выполняя действий с последствиями.
//!
//! Здесь проверяются три свойства, которые нельзя проверить на заглушке:
//!
//! 1. `screen.see` и `window.list` дают один и тот же формат списка окон
//!    (иначе модель копирует «Заголовок [активно]» и не находит окно);
//! 2. `ui.click` отказывается до выполнения, если цель не найдена;
//! 3. `ui.type` и `ui.keys` отказываются до системного вызова при пустых или
//!    непонятных аргументах.
//!
//! Клики и ввод по рабочему столу пользователя здесь намеренно не делаются:
//! это действие с последствиями, для него есть отдельная проба OPAV.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_autonomy::tools::{ScreenSeeTool, UiClickTool, UiKeysTool, UiTypeTool, WindowListTool};
use alice_core::result::OperationResult;
use alice_core::result::OperationStatus;
use alice_tasks::executor::ToolExecutor;
use tokio_util::sync::CancellationToken;

/// Верхняя граница на одну проверку.
const LIMIT: Duration = Duration::from_secs(60);

fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
    let start = Instant::now();
    body();
    let elapsed = start.elapsed();
    assert!(
        elapsed < limit,
        "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
    );
}

/// Выполнить инструмент: у инструментов асинхронный контракт, а проверки —
/// обычные, поэтому runtime создаётся по месту.
fn run_tool(tool: &dyn ToolExecutor, args: &str) -> OperationResult<String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(tool.execute(args, &CancellationToken::new()))
}

/// Межпроцессная блокировка рабочего стола (как в остальных критериях):
/// бинарники `cargo test --workspace` идут параллельно и мешают друг другу.
struct DesktopLock {
    path: std::path::PathBuf,
}

impl DesktopLock {
    fn acquire(timeout: Duration) -> Option<Self> {
        let path = std::env::temp_dir().join("alice-desktop.lock");
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Some(Self { path }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Ok(meta) = std::fs::metadata(&path) {
                        if let Ok(modified) = meta.modified() {
                            if modified.elapsed().unwrap_or_default() > Duration::from_secs(180) {
                                let _ = std::fs::remove_file(&path);
                                continue;
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(_) => return None,
            }
        }
        None
    }
}

impl Drop for DesktopLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Строки перечня окон из ответа инструмента.
fn window_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("видимых окон") {
            return vec![line.to_string()];
        }
        if line == "окна:" {
            inside = true;
            continue;
        }
        if inside && line.contains(" | ") {
            // В блоке окон останавливаемся на первой строке другого вида.
            lines.push(line.to_string());
        }
    }
    lines
}

#[test]
fn screen_see_and_window_list_use_one_window_format() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded("единый формат окон", LIMIT, || {
        let see = run_tool(&ScreenSeeTool::default(), "{}");
        assert_eq!(
            see.status,
            OperationStatus::Ok,
            "{:?}",
            see.technical_reason
        );
        let see_text = see.data.unwrap_or_default();
        // Снимок сообщает, когда он снят, что видно и чем это получено.
        assert!(
            see_text.starts_with("Снимок "),
            "нет отметки времени:\n{see_text}"
        );
        assert!(
            see_text.contains("Мониторы ("),
            "нет мониторов:\n{see_text}"
        );
        assert!(
            see_text.contains("Источники:"),
            "нет отчёта об источниках:\n{see_text}"
        );
        assert!(
            !see_text.contains("[активно]"),
            "пометка активного окна дописана к заголовку:\n{see_text}"
        );

        let list = run_tool(&WindowListTool, "{}");
        assert_eq!(
            list.status,
            OperationStatus::Ok,
            "{:?}",
            list.technical_reason
        );
        let list_text = list.data.unwrap_or_default();

        let see_lines = window_lines(&see_text);
        let list_lines = window_lines(&list_text);
        // Списки снимаются в разное время, поэтому окно может успеть
        // открыться или закрыться. Требуем совпадения формата и того, что
        // пересечение не пусто, если окна вообще есть.
        if see_lines.is_empty() || list_lines.is_empty() {
            assert_eq!(
                see_lines.is_empty(),
                list_lines.is_empty(),
                "формат пустого списка разошёлся"
            );
            return;
        }
        let common = see_lines
            .iter()
            .filter(|line| list_lines.contains(line))
            .count();
        assert!(
            common > 0,
            "перечни окон не пересекаются:\nосмотр:\n{}\nсписок:\n{}",
            see_text,
            list_text
        );
    });
}

#[test]
fn ui_click_refuses_a_missing_target_before_clicking() {
    let _desktop = DesktopLock::acquire(Duration::from_secs(120));
    bounded(
        "клик по отсутствующей цели",
        LIMIT,
        || {
            // Цель заведомо отсутствует: действие не должно выполняться вообще.
            let outcome = run_tool(
                &UiClickTool,
                r#"{"text":"элемент-которого-точно-нет-ALICE-42"}"#,
            );
            assert_eq!(outcome.status, OperationStatus::Fail);
            assert!(
                outcome
                    .technical_reason
                    .as_deref()
                    .is_some_and(|reason| !reason.trim().is_empty()),
                "отказ без технической причины"
            );
            assert!(outcome.user_message.is_some());
        },
    );
}

#[test]
fn ui_type_and_keys_refuse_before_touching_the_system() {
    bounded(
        "отказ до системного вызова",
        LIMIT,
        || {
            let missing_text = run_tool(&UiTypeTool, "{}");
            assert_eq!(missing_text.status, OperationStatus::Fail);
            assert!(
                missing_text
                    .technical_reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains("text")),
                "{:?}",
                missing_text.technical_reason
            );

            let unknown_chord = run_tool(&UiKeysTool, r#"{"keys":"клавиша-которой-нет"}"#);
            assert_eq!(unknown_chord.status, OperationStatus::Fail);
            assert!(
                unknown_chord
                    .technical_reason
                    .as_deref()
                    .is_some_and(|reason| !reason.trim().is_empty()),
                "непонятная комбинация отклонена без причины"
            );
        },
    );
}
