//! Ошибки запросов: запомнить и, по просьбе, поискать решение.
//!
//! Первая половина учебного цикла по ошибкам: ошибка перестаёт быть строкой,
//! которую человек прочитал и забыл, и становится опытом, который копится.
//!
//! Вторая половина — поиск решения — **не автоматическая**. Текст ошибки
//! содержит пути, имена файлов и иногда куски ответа модели; отправлять его в
//! поисковик без спроса значило бы унести наружу больше, чем человек сказал.
//! Поэтому поиск запускается явной командой, а из запроса вычищается всё, что
//! похоже на локальный путь.
//!
//! Одинаковые ошибки не плодятся: ключ — нормализованный текст, поэтому
//! «не удалось прочитать файл C:\a\b.txt» и «...C:\c\d.txt» — один опыт с
//! двумя наблюдениями, а не два разных.

use std::sync::Arc;

use serde::Serialize;

use crate::Desktop;

/// Вид опыта для ошибок запросов.
pub const ERROR_KIND: &str = "request_error";

/// Длина ключа: длиннее — уже не «та же ошибка», а уникальный текст.
const KEY_CHARS: usize = 120;

/// Сколько находок показываем по ошибке.
const HELP_HITS: usize = 5;

/// Ошибка, которую запомнили.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestError {
    /// Нормализованный ключ (по нему считается повторяемость).
    pub key: String,
    /// Полный текст последнего наблюдения.
    pub summary: String,
    /// Сколько раз встретилась.
    pub count: u32,
    /// Когда встретилась в последний раз, мс с эпохи.
    pub last_ms: i64,
}

/// Находка по запросу «как исправить».
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpHit {
    /// Заголовок страницы.
    pub title: String,
    /// Адрес.
    pub url: String,
    /// Выдержка.
    pub snippet: String,
}

/// Что нашлось по ошибке.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorHelp {
    /// Запрос, который ушёл в поиск (уже без путей).
    pub query: String,
    /// Находки.
    pub hits: Vec<HelpHit>,
    /// Человеческая строка об итоге.
    pub note: String,
}

/// Запомнить ошибку запроса.
///
/// Best-effort: ошибка памяти не должна подменять исходную ошибку ответа.
pub fn record_request_error(desktop: &Desktop, message: &str) {
    let key = normalize_error(message);
    if key.is_empty() {
        return;
    }
    let Ok(db) = ixi_memory::MemoryDb::open(&desktop.memory_path) else {
        return;
    };
    let _ = db.record_experience(ERROR_KIND, &key, message);
}

/// Последние ошибки запросов.
///
/// # Errors
/// Ошибка чтения хранилища.
pub fn errors_recent(
    desktop: &Arc<Desktop>,
    limit: Option<u32>,
) -> Result<Vec<RequestError>, String> {
    let limit = limit.unwrap_or(10).clamp(1, 50) as usize;
    let db = ixi_memory::MemoryDb::open(&desktop.memory_path).map_err(|e| e.to_string())?;
    let records = db
        .experience_summary(limit * 4)
        .map_err(|e| e.to_string())?;
    Ok(records
        .into_iter()
        .filter(|record| record.kind == ERROR_KIND)
        .take(limit)
        .map(|record| RequestError {
            key: record.key,
            summary: record.summary,
            count: record.count as u32,
            last_ms: record.last_seen_ms,
        })
        .collect())
}

/// Поискать решение по ошибке.
///
/// Без аргумента берётся последняя запомненная ошибка: человек только что её
/// видел, и просить его скопировать текст — лишняя работа.
///
/// # Errors
/// Нет ошибки для поиска, недоступен поиск или хранилище.
pub fn error_help(desktop: &Arc<Desktop>, error: Option<String>) -> Result<ErrorHelp, String> {
    let message = match error {
        Some(text) if !text.trim().is_empty() => text,
        _ => errors_recent(desktop, Some(1))?
            .into_iter()
            .next()
            .map(|record| record.summary)
            .ok_or_else(|| "нет запомненных ошибок: искать нечего".to_string())?,
    };
    let query = help_query(&message);
    if query.is_empty() {
        return Err("в ошибке не осталось текста для поиска".to_string());
    }

    let browser = ixi_autonomy::shared_browser();
    let hits = browser
        .search_web(&query, HELP_HITS)
        .map_err(|error| format!("поиск не удался: {error}"))?;
    let note = if hits.is_empty() {
        "поиск не дал результатов".to_string()
    } else {
        format!("находок: {}", hits.len())
    };
    Ok(ErrorHelp {
        query,
        hits: hits
            .into_iter()
            .map(|hit| HelpHit {
                title: hit.title,
                url: hit.url,
                snippet: hit.snippet,
            })
            .collect(),
        note,
    })
}

/// Текст без локальных путей.
///
/// Одно правило на два места: путь не должен ни уходить в поиск, ни дробить
/// ключ ошибки — иначе одна и та же ошибка считалась бы новой при каждом
/// повторе с другим файлом.
fn without_paths(message: &str) -> String {
    let mut cleaned = String::with_capacity(message.len());
    for token in message.split_whitespace() {
        let looks_like_path = token.contains(":\\")
            || token.starts_with('/')
            || token.starts_with("\\\\")
            || token.contains(":/");
        if looks_like_path {
            continue;
        }
        if !cleaned.is_empty() {
            cleaned.push(' ');
        }
        cleaned.push_str(token);
    }
    cleaned.trim().to_string()
}

/// Ключ ошибки: регистр, пробелы и всё переменное убрано.
///
/// Переменное — это пути, числа и адреса: из-за них одна и та же ошибка
/// выглядела бы разной при каждом повторе.
fn normalize_error(message: &str) -> String {
    let lowered = without_paths(message).to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    let mut last_space = true;
    for ch in lowered.chars() {
        let ch = if ch.is_ascii_digit() { '#' } else { ch };
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    let trimmed = out.trim();
    trimmed.chars().take(KEY_CHARS).collect()
}

/// Запрос для поиска: ошибка без локальных путей и без лишней длины.
///
/// Пути вырезаются до отправки: `C:\Users\имя\...` в поисковом запросе — это
/// утечка имени пользователя и структуры его диска, а пользы для ответа нет.
fn help_query(message: &str) -> String {
    let cleaned = without_paths(message);
    if cleaned.is_empty() {
        return String::new();
    }
    // Хвост длинного ответа модели к ошибке не относится.
    let short: String = cleaned.chars().take(160).collect();
    format!("{short} как исправить")
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    /// Пути и числа не делают из одной ошибки две разные.
    #[test]
    fn the_same_error_has_one_key() {
        let a = normalize_error("Не удалось прочитать файл C:\\a\\b.txt (код 5)");
        let b = normalize_error("не удалось   прочитать файл C:\\c\\d.txt (код 7)");
        assert_eq!(a, b, "{a} != {b}");
    }

    /// Регистр и лишние пробелы не создают новых ключей.
    #[test]
    fn case_and_spaces_do_not_split_the_key() {
        assert_eq!(
            normalize_error("Модель не загружена"),
            normalize_error("  модель   НЕ загружена ")
        );
    }

    /// Ключ не бесконечен: хвост уникального текста в ключ не идёт.
    #[test]
    fn the_key_is_cut() {
        let long = "о".repeat(500);
        assert_eq!(normalize_error(&long).chars().count(), KEY_CHARS);
    }

    /// Локальные пути в поисковый запрос не уходят.
    #[test]
    fn paths_do_not_leave_the_machine() {
        let query =
            help_query("Не удалось открыть C:\\Users\\иван\\Documents\\отчёт.docx: файл занят");
        assert!(!query.contains("C:\\"), "{query}");
        assert!(!query.contains("иван"), "{query}");
        assert!(query.contains("файл занят"), "{query}");
        assert!(query.ends_with("как исправить"), "{query}");
    }

    /// Запрос без путей всё равно ищется, а пустая ошибка — нет.
    #[test]
    fn a_clean_error_is_searched_as_is() {
        assert!(help_query("модель не загружена").starts_with("модель не загружена"));
        assert!(help_query("C:\\Windows\\a.dll").is_empty());
        assert!(help_query("   ").is_empty());
    }
}
