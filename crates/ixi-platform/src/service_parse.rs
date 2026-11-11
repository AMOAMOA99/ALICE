//! Разбор вывода `sc.exe` для служб Windows.
//!
//! Чистые функции без запуска программ: их проверяют тесты на любой системе.
//! Метки `SERVICE_NAME`, `STATE` и названия состояний `sc.exe` печатает
//! по-английски и на локализованной Windows, поэтому разбор опирается только
//! на них. Отображаемые имена (локализованные, в кодовой странице консоли)
//! не читаются.

#![cfg_attr(not(windows), allow(dead_code))]

use crate::traits::UnitStatus;

/// Допустимое имя службы: без управляющих символов, слэшей и кавычек.
///
/// Имя уходит в `sc.exe` отдельным аргументом, без оболочки, но проверка
/// всё равно нужна: `sc` по-своему трактует аргументы вида `name=`.
pub(crate) fn valid_service_name(name: &str) -> bool {
    let len = name.chars().count();
    (1..=256).contains(&len)
        && name == name.trim()
        && !name.ends_with('=')
        && name.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '$' | '@' | '#' | ' ')
        })
}

/// Разобрать вывод `sc query` (одной службы или всех).
pub(crate) fn parse_sc_query(text: &str) -> Vec<UnitStatus> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("SERVICE_NAME:") {
            current = Some(rest.trim().to_string());
            continue;
        }
        if line.starts_with("STATE") {
            if let (Some(name), Some(after)) = (current.take(), line.split_once(':')) {
                // «4  RUNNING»: код, затем слово.
                let word = after.1.split_whitespace().nth(1).unwrap_or("UNKNOWN");
                out.push(UnitStatus {
                    unit: name,
                    active: word == "RUNNING",
                    state: word.to_ascii_lowercase(),
                });
            }
        }
    }
    out
}

/// Что означает код возврата `sc.exe` (он равен коду ошибки Win32).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScOutcome {
    /// Команда выполнена.
    Done,
    /// Службы с таким именем нет (1060).
    NotFound,
    /// Не хватает прав (5): нужен запуск от имени администратора.
    AccessDenied,
    /// Уже запущена (1056): для `start` это не ошибка.
    AlreadyRunning,
    /// Не запущена (1062): для `stop` это не ошибка.
    NotRunning,
    /// Любая другая ошибка.
    Other(i32),
}

pub(crate) fn classify_exit(code: i32) -> ScOutcome {
    match code {
        0 => ScOutcome::Done,
        1060 => ScOutcome::NotFound,
        5 => ScOutcome::AccessDenied,
        1056 => ScOutcome::AlreadyRunning,
        1062 => ScOutcome::NotRunning,
        other => ScOutcome::Other(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "\nSERVICE_NAME: Spooler\n\
DISPLAY_NAME: Диспетчер печати\n\
        TYPE               : 110  WIN32_OWN_PROCESS  (interactive)\n\
        STATE              : 4  RUNNING\n\
                                (STOPPABLE, NOT_PAUSABLE, ACCEPTS_SHUTDOWN)\n\
        WIN32_EXIT_CODE    : 0  (0x0)\n";

    #[test]
    fn parses_a_single_running_service() {
        let units = parse_sc_query(ONE);
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].unit, "Spooler");
        assert!(units[0].active);
        assert_eq!(units[0].state, "running");
    }

    #[test]
    fn parses_many_services_and_pending_states() {
        let text = format!(
            "{ONE}\nSERVICE_NAME: wuauserv\nDISPLAY_NAME: x\n        TYPE : 30  WIN32\n        STATE              : 1  STOPPED\n\nSERVICE_NAME: BITS\n        STATE              : 2  START_PENDING\n"
        );
        let units = parse_sc_query(&text);
        let states: Vec<_> = units
            .iter()
            .map(|u| (u.unit.as_str(), u.state.as_str(), u.active))
            .collect();
        assert_eq!(
            states,
            vec![
                ("Spooler", "running", true),
                ("wuauserv", "stopped", false),
                ("BITS", "start_pending", false)
            ]
        );
    }

    #[test]
    fn garbage_yields_nothing() {
        assert!(parse_sc_query("").is_empty());
        assert!(parse_sc_query("[SC] EnumQueryServicesStatus: ошибка").is_empty());
        assert!(
            parse_sc_query("STATE : 4 RUNNING").is_empty(),
            "состояние без имени игнорируется"
        );
    }

    #[test]
    fn service_names_are_validated() {
        for ok in [
            "Spooler",
            "WSearch",
            "Wcmsvc",
            "Foo_Bar-1.2",
            "svc$inst",
            "Windows Audio",
        ] {
            assert!(valid_service_name(ok), "{ok}");
        }
        for bad in [
            "",
            " x",
            "x ",
            "a/b",
            "a\\b",
            "a\"b",
            "name=",
            "a\nb",
            "type=",
            &"x".repeat(300),
        ] {
            assert!(!valid_service_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn exit_codes_map_to_outcomes() {
        assert_eq!(classify_exit(0), ScOutcome::Done);
        assert_eq!(classify_exit(1060), ScOutcome::NotFound);
        assert_eq!(classify_exit(5), ScOutcome::AccessDenied);
        assert_eq!(classify_exit(1056), ScOutcome::AlreadyRunning);
        assert_eq!(classify_exit(1062), ScOutcome::NotRunning);
        assert_eq!(classify_exit(1053), ScOutcome::Other(1053));
    }
}
