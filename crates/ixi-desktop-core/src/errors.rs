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
    let Ok(db) = ixi_memory::MemoryDb::open_secure(&desktop.memory_path) else {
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
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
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

/// Что можно предложить в ответ на ошибку.
///
/// Список закрыт намеренно: модель выбирает из действий, которые ядро умеет
/// выполнять и которые уже прошли свою проверку. Свободный ответ модели здесь
/// был бы предложением «сделай что-нибудь», а не действием.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixAction {
    /// Перезапустить модель (`health_fix retry_model`).
    RetryModel,
    /// Докачать компоненты (`health_fix install_ai`).
    InstallAi,
    /// Посмотреть файлы компонентов (`components_report`).
    ComponentsReport,
    /// Выключить фоновое чтение (`background_reading`).
    BackgroundOff,
    /// Предложить нечего.
    None,
}

impl FixAction {
    /// Разбор имени действия — строго, по точному имени.
    ///
    /// В ответе модели действие ищется как слово внутри строки, а здесь имя
    /// приходит от вызывающего и должно совпасть целиком: «install_ai» — да,
    /// «install_ai_extra» — нет.
    pub fn from_name(value: &str) -> Option<Self> {
        let value = value
            .trim()
            .trim_matches(|ch: char| ch == '"' || ch == '`' || ch == '«' || ch == '»');
        match value {
            "retry_model" => Some(Self::RetryModel),
            "install_ai" => Some(Self::InstallAi),
            "components_report" => Some(Self::ComponentsReport),
            "background_off" => Some(Self::BackgroundOff),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// Имя действия — то же, что уходит в команду.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RetryModel => "retry_model",
            Self::InstallAi => "install_ai",
            Self::ComponentsReport => "components_report",
            Self::BackgroundOff => "background_off",
            Self::None => "none",
        }
    }
}

/// Предложение исправления.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixProposal {
    /// Действие из закрытого списка.
    pub action: String,
    /// Почему именно оно — словами модели.
    pub reason: String,
    /// Человеческая строка об итоге.
    pub note: String,
}

/// Спросить модель, что делать с ошибкой.
///
/// Модель только **предлагает**: ничего не выполняется здесь же. Выполнение —
/// отдельный шаг с подтверждением, потому что «перезапустить модель» и
/// «докачать 4 ГБ» — разные по цене действия, и решать должен человек.
///
/// # Errors
/// Нет запомненных ошибок, модель не поднята или не ответила.
pub fn error_fix(desktop: &Arc<Desktop>, error: Option<String>) -> Result<FixProposal, String> {
    let message = match error {
        Some(text) if !text.trim().is_empty() => text,
        _ => errors_recent(desktop, Some(1))?
            .into_iter()
            .next()
            .map(|record| record.summary)
            .ok_or_else(|| "нет запомненных ошибок: предлагать нечего".to_string())?,
    };

    // Ждём готовности так же, как `send_command`: ядро поднимается отдельным
    // потоком, и вопрос, пришедший сразу после старта, — обычное дело, а не
    // отказ.
    if !crate::wait_for_runtime(&desktop.runtime, crate::READY_WAIT) {
        return Err("модель не поднята: предложить исправление некому".to_string());
    }
    let guard = desktop
        .runtime
        .lock()
        .map_err(|_| "состояние ядра заблокировано".to_string())?;
    let runtime = guard
        .as_ref()
        .ok_or_else(|| "модель не поднята: предложить исправление некому".to_string())?;
    let answer = runtime
        .plain_answer(FIX_PROMPT, &without_paths(&message))
        .map_err(|error| format!("модель не ответила: {error}"))?;
    drop(guard);

    let (action, reason) = parse_fix(&answer);
    let note = if action == FixAction::None {
        "модель не нашла, что предложить: попробуйте поиск решения".to_string()
    } else {
        format!("предложено: {} — {reason}", action.as_str())
    };
    // Попытка запоминается: видно, что уже предлагали по этой ошибке, и
    // повторный вопрос не выглядит первым.
    if let Ok(db) = ixi_memory::MemoryDb::open_secure(&desktop.memory_path) {
        let _ = db.record_experience("error_fix", &normalize_error(&message), action.as_str());
    }
    Ok(FixProposal {
        action: action.as_str().to_string(),
        reason,
        note,
    })
}

/// Что сделало применённое действие.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyOutcome {
    /// Какое действие применили.
    pub action: String,
    /// Что получилось.
    pub note: String,
}

/// Применить предложенное действие.
///
/// Здесь ядро выполняет то, что модель предложила, — но только из закрытого
/// списка и только по точному имени. Соответствие «действие → команда» живёт в
/// ядре, а не в интерфейсе: иначе панель знала бы, что `retry_model` — это
/// `health_fix`, и знание это расползлось бы по оболочке.
///
/// Нажатие человека на кнопке и есть подтверждение: отдельного вопроса
/// поверх нет, иначе действие спрашивалось бы дважды.
///
/// # Errors
/// Неизвестное действие или действие `none`.
pub fn error_apply(
    desktop: &Arc<Desktop>,
    action: String,
    error: Option<String>,
) -> Result<ApplyOutcome, String> {
    let Some(action) = FixAction::from_name(&action) else {
        return Err(format!("неизвестное действие: {action}"));
    };
    let note = match action {
        FixAction::RetryModel => {
            let result = crate::health_fix(desktop, "retry_model".to_string())?;
            result.note
        }
        FixAction::InstallAi => {
            let result = crate::health_fix(desktop, "install_ai".to_string())?;
            result.note
        }
        FixAction::ComponentsReport => {
            "файлы компонентов показаны в панели «Файлы компонентов»".to_string()
        }
        FixAction::BackgroundOff => {
            crate::set_reading(desktop, false)?;
            "фоновое чтение выключено".to_string()
        }
        FixAction::None => return Err("предлагать нечего".to_string()),
    };
    // Применение запоминается: без него подтвердить улучшение нечем, а
    // подтверждение без применения — это просто «помогло» без основания.
    if let Some(error) = error.filter(|text| !text.trim().is_empty()) {
        if let Ok(db) = ixi_memory::MemoryDb::open_secure(&desktop.memory_path) {
            let _ = db.record_experience(APPLY_KIND, &normalize_error(&error), action.as_str());
        }
    }
    Ok(ApplyOutcome {
        action: action.as_str().to_string(),
        note,
    })
}

/// Что дало подтверждение улучшения.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmOutcome {
    /// Сколько очков начислено за подтверждение.
    pub xp: u64,
    /// Человеческая строка об итоге.
    pub note: String,
}

/// Подтвердить, что исправление помогло.
///
/// Очки даёт **подтверждение человека**, а не факт поиска и не факт попытки:
/// поиск решения очков не приносит вовсе. Подтверждение засчитывается один раз
/// на ошибку: повторное нажатие «помогло» не накручивает очки, а говорит,
/// что уже засчитано.
///
/// # Errors
/// Нет ошибки, по ней ничего не применялось или подтверждение уже было.
pub fn error_confirm(
    desktop: &Arc<Desktop>,
    error: Option<String>,
) -> Result<ConfirmOutcome, String> {
    let message = match error {
        Some(text) if !text.trim().is_empty() => text,
        _ => errors_recent(desktop, Some(1))?
            .into_iter()
            .next()
            .map(|record| record.summary)
            .ok_or_else(|| "нет запомненных ошибок: нечего подтверждать".to_string())?,
    };
    let key = normalize_error(&message);
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    let records = db
        .experience_summary(200)
        .map_err(|error| error.to_string())?;
    let applied = records
        .iter()
        .any(|record| record.kind == APPLY_KIND && record.key == key);
    if !applied {
        return Err("исправление по этой ошибке не применялось: нечего подтверждать".to_string());
    }
    let already = records
        .iter()
        .any(|record| record.kind == crate::RELIABILITY_KIND && record.key == key);
    if already {
        return Ok(ConfirmOutcome {
            xp: 0,
            note: "уже подтверждено: очки повторно не начисляются".to_string(),
        });
    }
    db.record_experience(crate::RELIABILITY_KIND, &key, &message)
        .map_err(|error| error.to_string())?;
    let xp = ixi_learning::XpModel::CURRENT
        .award(ixi_learning::economy::AwardKind::ReliabilityConfirmed)
        .xp;
    Ok(ConfirmOutcome {
        xp,
        note: format!("улучшение подтверждено: +{xp} очков"),
    })
}

/// Вид опыта: применённое исправление.
const APPLY_KIND: &str = "error_apply";

/// Вопрос к модели: выбрать одно действие из списка.
const FIX_PROMPT: &str = "Ты предлагаешь одно действие, чтобы исправить ошибку. Возможные действия: retry_model — перезапустить модель; install_ai — докачать компоненты; components_report — посмотреть файлы компонентов; background_off — выключить фоновое чтение; none — предложить нечего. Ответь ОДНОЙ строкой: имя действия, двоеточие, короткая причина. Ничего не выдумывай и не выполняй.";

/// Разобрать ответ модели: действие и причина.
///
/// Правило домена: что считать действием из ответа. Модель любит добавлять
/// пояснения до и после, поэтому берётся первая строка, в которой названо
/// известное действие; всё остальное становится причиной.
fn parse_fix(answer: &str) -> (FixAction, String) {
    for line in answer.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // Действие ищется в строке целиком, а не только перед двоеточием:
        // модель пишет и «install_ai: …», и «install_ai — …», и «вот
        // install_ai, потому что …». Форма ответа — её дело, а не ядрового.
        if let Some((action, tail)) = find_action(line) {
            let reason = clean_reason(tail);
            return (action, reason);
        }
    }
    // Действия не названо: честно «нечего», а причина — ответ модели, чтобы
    // человек видел, о чём она говорила.
    let reason = answer.trim();
    (
        FixAction::None,
        if reason.is_empty() {
            "модель промолчала".to_string()
        } else {
            reason.chars().take(200).collect()
        },
    )
}

/// Найти действие в строке: первое известное имя как отдельное слово.
fn find_action(line: &str) -> Option<(FixAction, &str)> {
    let lowered = line.to_lowercase();
    let mut best: Option<(usize, FixAction)> = None;
    for action in [
        FixAction::RetryModel,
        FixAction::InstallAi,
        FixAction::ComponentsReport,
        FixAction::BackgroundOff,
        FixAction::None,
    ] {
        let needle = action.as_str();
        let mut from = 0;
        while let Some(offset) = lowered[from..].find(needle) {
            let begin = from + offset;
            let end = begin + needle.len();
            let before_ok = begin == 0
                || !lowered[..begin]
                    .chars()
                    .next_back()
                    .is_some_and(|ch| ch.is_alphanumeric() || ch == '_');
            let after_ok = end >= lowered.len()
                || !lowered[end..]
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_alphanumeric() || ch == '_');
            if before_ok && after_ok {
                if best.map_or(true, |(position, _)| begin < position) {
                    best = Some((begin, action));
                }
                break;
            }
            from = end;
        }
    }
    best.map(|(position, action)| {
        let tail = &line[position + action.as_str().len()..];
        (action, tail)
    })
}

/// Причина: хвост строки без разделителей и вводных слов.
fn clean_reason(tail: &str) -> String {
    let trimmed = tail
        .trim_start_matches(|ch: char| {
            ch == ':' || ch == '-' || ch == '—' || ch == '–' || ch == ',' || ch == ' '
        })
        .trim();
    if trimmed.is_empty() {
        "без пояснения".to_string()
    } else {
        trimmed.to_string()
    }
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

    /// Ответ модели разбирается в действие и причину.
    #[test]
    fn a_model_answer_becomes_an_action() {
        let (action, reason) = parse_fix("retry_model: модель не загрузилась");
        assert_eq!(action, FixAction::RetryModel);
        assert_eq!(reason, "модель не загрузилась");
    }

    /// Пояснение перед действием не мешает: берётся строка с действием.
    #[test]
    fn a_preamble_does_not_hide_the_action() {
        let (action, _) = parse_fix("Вот что можно сделать:\ninstall_ai: не хватает компонентов");
        assert_eq!(action, FixAction::InstallAi);
    }

    /// Неизвестное действие — это «нечего», а не догадка.
    #[test]
    fn an_unknown_action_is_not_guessed() {
        let (action, reason) = parse_fix("перезапусти компьютер");
        assert_eq!(action, FixAction::None);
        assert!(reason.contains("перезапусти"), "{reason}");
    }

    /// Пустой ответ — «нечего» с честной причиной.
    #[test]
    fn silence_is_no_proposal() {
        let (action, reason) = parse_fix("   ");
        assert_eq!(action, FixAction::None);
        assert_eq!(reason, "модель промолчала");
    }

    /// Имена действий совпадают с командами, которые их выполняют.
    #[test]
    fn action_names_are_the_command_names() {
        for (action, name) in [
            (FixAction::RetryModel, "retry_model"),
            (FixAction::InstallAi, "install_ai"),
            (FixAction::ComponentsReport, "components_report"),
            (FixAction::BackgroundOff, "background_off"),
        ] {
            assert_eq!(action.as_str(), name);
            let (found, _) = parse_fix(&format!("{name}: причина"));
            assert_eq!(found, action);
        }
    }

    /// Действие, написанное через тире, тоже узнаётся.
    #[test]
    fn an_action_written_with_a_dash_is_found() {
        let (action, reason) =
            parse_fix("install_ai — компоненты не установлены, нужно их докачать");
        assert_eq!(action, FixAction::InstallAi);
        assert!(reason.contains("компоненты не установлены"), "{reason}");
    }

    /// Действие внутри предложения узнаётся, а причина — хвост строки.
    #[test]
    fn an_action_inside_a_sentence_is_found() {
        let (action, reason) = parse_fix("вот install_ai, потому что файлов нет");
        assert_eq!(action, FixAction::InstallAi);
        assert!(reason.contains("файлов нет"), "{reason}");
    }

    /// Слово, похожее на действие, действием не является.
    #[test]
    fn a_similar_word_is_not_an_action() {
        let (action, _) = parse_fix("install_aix: что-то");
        assert_eq!(action, FixAction::None);
    }

    /// Имя действия разбирается строго: похожее имя — не действие.
    #[test]
    fn an_action_name_is_matched_exactly() {
        assert_eq!(
            FixAction::from_name("install_ai"),
            Some(FixAction::InstallAi)
        );
        assert_eq!(
            FixAction::from_name(" install_ai "),
            Some(FixAction::InstallAi)
        );
        assert_eq!(FixAction::from_name("install_ai_extra"), None);
        assert_eq!(FixAction::from_name("перезапустить"), None);
    }
}
