//! Инструменты чтения сети: `web.read` и `web.search`.
//!
//! До них модель умела открыть ссылку (`url.open`), но не умела прочитать
//! открытое: страница оставалась для неё закрытой. Здесь появляются чтение и
//! поиск — и вместе с ними источник: текст возвращается вместе с итоговым
//! адресом и заголовком, чтобы ответ мог сослаться на то, откуда он.
//!
//! Текст страницы — **недоверенные данные** (`external_output: true`): он не
//! меняет разрешения и не превращается в команды, а в следующем раунде
//! помечен `Provenance::Untrusted` — ровно как текст документа и экрана.
//!
//! Браузер один на процесс: каждый `Browser` поднимает свой Python-воркер с
//! Chromium, и второй экземпляр означал бы вторую копию браузера в памяти ради
//! того же чтения.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use ixi_core::result::OperationResult;
use ixi_tasks::executor::ToolExecutor;
use ixi_tasks::plan::RiskLevel;
use ixi_tools::contract::{
    ContractedTool, InputSchema, ResourceNeeds, ToolContract, TOOL_CONTRACT_VERSION,
};
use ixi_tools::parse_args;

use crate::web::{Browser, SearchHit};

/// Сколько текста отдаём по умолчанию.
///
/// Страница целиком не нужна: модель платит за каждый токен, а ответ по
/// странице строится на первых экранах текста. Что обрезано — сказано в
/// результате, иначе модель считала бы, что прочла всё.
const DEFAULT_CHARS: usize = 4_000;

/// Верхняя граница: больше модель всё равно не прочитает за один раунд.
const MAX_CHARS: usize = 12_000;

/// Сколько ждём страницу: медленнее — это уже не ответ, а ожидание.
const READ_TIMEOUT: Duration = Duration::from_secs(45);

/// Результатов в выдаче по умолчанию.
const DEFAULT_HITS: usize = 6;

/// Верхняя граница выдачи: больше модель не осмыслит за один раунд.
const MAX_HITS: usize = 10;

/// Сколько ждём поиск: медленная выдача хуже честного «не нашёл».
const SEARCH_TIMEOUT: Duration = Duration::from_secs(45);

/// Инструмент «прочитать страницу по ссылке».
pub struct WebReadTool;

impl WebReadTool {
    /// Имя инструмента.
    pub const NAME: &'static str = "web.read";
}

/// Браузер на процесс.
///
/// Публичен, потому что им пользуются и инструменты, и оболочка (пополнение
/// графа из сети): второй экземпляр означал бы вторую копию Chromium.
pub fn shared_browser() -> &'static Arc<Browser> {
    static BROWSER: OnceLock<Arc<Browser>> = OnceLock::new();
    BROWSER.get_or_init(|| Arc::new(Browser::new()))
}

impl ToolExecutor for WebReadTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        boxed(async move {
            let map = parse_args(&args)
                .map_err(|error| OperationResult::failure("аргументы повреждены", error))?;
            let Some(url) = field(&map, "url") else {
                return Err(OperationResult::failure(
                    "не указана ссылка",
                    "нет поля 'url'",
                ));
            };
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(OperationResult::failure(
                    "разрешены только http/https",
                    "схема не http(s): чтение локальных файлов — не задача браузера",
                ));
            }
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("чтение страницы отменено"));
            }

            let limit = map
                .get("max_chars")
                .and_then(Value::as_u64)
                .map(|value| value as usize)
                .unwrap_or(DEFAULT_CHARS)
                .clamp(200, MAX_CHARS);

            let browser = shared_browser();
            let opened = browser.open(url).map_err(|error| {
                OperationResult::failure(format!("страница не открылась: {url}"), error.to_string())
            })?;
            let (final_url, title) = opened;
            let text = browser.text(None).map_err(|error| {
                OperationResult::failure(
                    format!("текст страницы не прочитан: {final_url}"),
                    error.to_string(),
                )
            })?;

            Ok(OperationResult::success(render(
                &final_url, &title, &text, limit,
            )))
        })
    }
}

impl ContractedTool for WebReadTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "прочитать страницу по ссылке http/https: адрес, заголовок и текст; \
                          ответ по странице должен называть источник"
                .to_string(),
            input: InputSchema::new(&[("url", true), ("max_chars", false)]),
            output_schema: "источник, заголовок и текст страницы (обрезанный, с пометкой)"
                .to_string(),
            permissions: vec!["net.open".to_string()],
            // Чтение — не действие: страница не меняет систему. Политика прямо
            // разрешает чтение из недоверенного контекста
            // (`untrusted_source_may_still_read`), а `Medium` требовал
            // подтверждения на каждый шаг — живой прогон 2026-11-01: после
            // первой же выдачи поиска модель получала отказ за отказом.
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: false },
            timeout: READ_TIMEOUT,
            cancellable: true,
            max_retries: 0,
            // Текст страницы — недоверенные данные: он не меняет разрешения и
            // не становится командами.
            external_output: true,
        }
    }

    fn describe_action(&self, args: &str) -> String {
        let url = parse_args(args)
            .ok()
            .and_then(|map| field(&map, "url").map(str::to_string));
        match url {
            Some(url) => format!("БУДЕТ прочитана страница {url} (только чтение)"),
            None => "БУДЕТ прочитана страница (только чтение)".to_string(),
        }
    }
}

/// Собрать ответ инструмента: источник, заголовок, текст.
///
/// Источник идёт первым и не обрезается никогда: текст без источника —
/// это пересказ без ссылки, а такой ответ нельзя проверить.
fn render(url: &str, title: &str, text: &str, limit: usize) -> String {
    let cleaned = text.trim();
    let mut body = String::new();
    let mut truncated = false;
    for line in cleaned
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
    {
        if body.len() + line.len() + 1 > limit {
            truncated = true;
            // Хвост первой строки всё равно полезен: страница без переводов
            // строк — обычное дело, и терять её целиком из-за длины нельзя.
            if body.is_empty() {
                body.push_str(clip_chars(line, limit));
            }
            break;
        }
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(line);
    }
    let lines = body.lines().count();

    let title = title.trim();
    let mut result = format!("Источник: {url}");
    if !title.is_empty() {
        result.push_str(&format!("\nЗаголовок: {title}"));
    }
    if body.is_empty() {
        result.push_str(
            "\nТекст: страница не содержит текста (возможно, только картинки или скрипты)",
        );
        return result;
    }
    result.push_str(&format!("\nТекст ({lines} строк):\n{body}"));
    if truncated {
        result.push_str("\n[…обрезано: прочитано не всё]");
    }
    result
}

/// Обрезать строку по границе символа, а не байта.
///
/// Русский текст — два байта на букву: обрезка по байту разрезала бы букву и
/// давала битую строку.
fn clip_chars(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = 0;
    for (index, ch) in text.char_indices() {
        if index + ch.len_utf8() > limit {
            break;
        }
        end = index + ch.len_utf8();
    }
    &text[..end]
}

/// Непустое строковое поле.
fn field<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Инструмент «найти страницы по запросу».
///
/// Без него «не знаю → ищу» упиралось в пустоту: поиск был зашит как открытие
/// окна `ya.ru/search` у пользователя — модель могла показать выдачу, но не
/// прочитать её. Здесь выдача приходит модели: заголовок, настоящий адрес и
/// выдержка для каждой находки.
pub struct WebSearchTool;

impl WebSearchTool {
    /// Имя инструмента.
    pub const NAME: &'static str = "web.search";
}

impl ToolExecutor for WebSearchTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        boxed(async move {
            let map = parse_args(&args)
                .map_err(|error| OperationResult::failure("аргументы повреждены", error))?;
            let Some(query) = field(&map, "query") else {
                return Err(OperationResult::failure(
                    "не указан запрос",
                    "нет поля 'query'",
                ));
            };
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("поиск отменён"));
            }

            let limit = map
                .get("limit")
                .and_then(Value::as_u64)
                .map(|value| value as usize)
                .unwrap_or(DEFAULT_HITS)
                .clamp(1, MAX_HITS);

            let browser = shared_browser();
            let hits = browser.search_web(query, limit).map_err(|error| {
                OperationResult::failure(format!("поиск не удался: {query}"), error.to_string())
            })?;

            Ok(OperationResult::success(render_search(query, &hits)))
        })
    }
}

impl ContractedTool for WebSearchTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "найти страницы по запросу: заголовок, адрес и выдержка каждой; \
                          для ответа по находке читайте страницу через web.read и называйте адрес"
                .to_string(),
            input: InputSchema::new(&[("query", true), ("limit", false)]),
            output_schema: "нумерованный список находок или честное «ничего не найдено»"
                .to_string(),
            permissions: vec!["net.open".to_string()],
            // Поиск — тоже чтение: выдача не меняет систему и не требует
            // паузы на согласие (см. комментарий у `web.read`).
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: false },
            timeout: SEARCH_TIMEOUT,
            cancellable: true,
            max_retries: 0,
            // Выдача — внешние данные: чужие страницы не задают разрешения.
            external_output: true,
        }
    }

    fn describe_action(&self, args: &str) -> String {
        let query = parse_args(args)
            .ok()
            .and_then(|map| field(&map, "query").map(str::to_string));
        match query {
            Some(query) => format!("БУДЕТ выполнен поиск «{query}» в интернете (только чтение)"),
            None => "БУДЕТ выполнен поиск в интернете (только чтение)".to_string(),
        }
    }
}

/// Собрать ответ поиска: запрос и нумерованные находки.
///
/// Пустая выдача — честный результат, а не ошибка: «ничего не найдено» — это
/// данные, на которых модель строит «не нашёл».
fn render_search(query: &str, hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return format!("Поиск «{query}»: ничего не найдено.");
    }
    let mut result = format!("Поиск «{query}» — находок: {}:\n", hits.len());
    for (index, hit) in hits.iter().enumerate() {
        result.push_str(&format!(
            "\n{}. {}\n   Адрес: {}\n",
            index + 1,
            hit.title,
            hit.url
        ));
        if !hit.snippet.is_empty() {
            result.push_str(&format!("   Выдержка: {}\n", hit.snippet));
        }
    }
    result
}

/// Упаковать будущее инструмента.
///
/// Тело может закончиться и успехом, и отказом — отказ возвращается как
/// `OperationResult`, а не как паника: инструмент обязан сказать, почему не
/// смог.
fn boxed<F>(future: F) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>>
where
    F: Future<Output = Result<OperationResult<String>, OperationResult<String>>> + Send + 'static,
{
    Box::pin(async move {
        match future.await {
            Ok(value) => value,
            Err(failure) => failure,
        }
    })
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    /// Источник стоит первым: по нему проверяют ответ, и он не обрезается.
    #[test]
    fn the_source_comes_first_and_is_never_cut() {
        let long = "строка текста\n".repeat(2000);
        let text = render("https://example.com/a", "Заголовок", &long, 200);
        assert!(text.starts_with("Источник: https://example.com/a"));
        assert!(text.contains("Заголовок: Заголовок"));
    }

    /// Обрезка названа: иначе модель считает, что прочла страницу целиком.
    #[test]
    fn a_cut_page_says_it_was_cut() {
        let long = "слово ".repeat(5000);
        let text = render("https://example.com", "", &long, 300);
        assert!(text.contains("обрезано"), "{text}");
    }

    /// Короткая страница не помечается обрезанной.
    #[test]
    fn a_short_page_is_not_marked_as_cut() {
        let text = render("https://example.com", "Т", "немного текста", 300);
        assert!(!text.contains("обрезано"), "{text}");
        assert!(text.contains("немного текста"));
    }

    /// Пустая страница — честный ответ, а не пустая строка.
    #[test]
    fn an_empty_page_says_so() {
        let text = render("https://example.com", "", "   \n\n  ", 300);
        assert!(text.contains("не содержит текста"), "{text}");
        assert!(!text.contains("обрезано"));
    }

    /// Пустые строки не занимают место в ответе.
    #[test]
    fn blank_lines_do_not_eat_the_limit() {
        let text = render("https://example.com", "", "первая\n\n\nвторая", 300);
        assert!(text.contains("первая\nвторая"), "{text}");
    }

    /// Схема проверяется до браузера: локальные файлы читает `doc.read`.
    #[test]
    fn only_http_is_read() {
        let cancel = CancellationToken::new();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        for url in ["file:///C:/Windows/win.ini", "data:text/html,hi", "ftp://x"] {
            let args = format!(r#"{{"url":"{url}"}}"#);
            let outcome = runtime.block_on(WebReadTool.execute(&args, &cancel));
            assert_eq!(
                outcome.status,
                ixi_core::result::OperationStatus::Fail,
                "{url} не должен читаться"
            );
        }
    }

    /// Контракт объявляет недоверенный вывод: текст страницы не становится
    /// инструкцией в следующем раунде.
    #[test]
    fn the_page_text_is_untrusted_output() {
        let contract = WebReadTool.contract();
        assert!(contract.external_output);
        assert_eq!(contract.permissions, vec!["net.open".to_string()]);
        assert_eq!(contract.name, "web.read");
    }

    /// Выдача нумерована, адрес настоящий, выдержка на месте.
    #[test]
    fn search_results_are_numbered_with_their_addresses() {
        let hits = vec![
            SearchHit {
                title: "Первая".into(),
                url: "https://example.com/1".into(),
                snippet: "выдержка".into(),
            },
            SearchHit {
                title: "Вторая".into(),
                url: "https://example.com/2".into(),
                snippet: String::new(),
            },
        ];
        let text = render_search("запрос", &hits);
        assert!(text.starts_with("Поиск «запрос» — находок: 2:"), "{text}");
        assert!(
            text.contains("1. Первая\n   Адрес: https://example.com/1"),
            "{text}"
        );
        assert!(text.contains("Выдержка: выдержка"), "{text}");
        // Пустой выдержки в ответе нет — место не тратится на пустоту.
        assert!(!text.contains("Выдержка: \n"), "{text}");
    }

    /// Пустая выдача — результат, а не ошибка: на ней строится «не нашёл».
    #[test]
    fn an_empty_result_is_a_result_not_a_failure() {
        let text = render_search("ничто", &[]);
        assert!(text.contains("ничего не найдено"), "{text}");
    }

    /// Пустой запрос отвергается до браузера.
    #[test]
    fn an_empty_query_is_refused() {
        let cancel = CancellationToken::new();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        for args in [r#"{"query":""}"#, r#"{"query":"   "}"#, "{}"] {
            let outcome = runtime.block_on(WebSearchTool.execute(args, &cancel));
            assert_eq!(
                outcome.status,
                ixi_core::result::OperationStatus::Fail,
                "{args} не должен уходить в поиск"
            );
        }
    }

    /// Контракт поиска: недоверенный вывод, сеть, имя.
    #[test]
    fn the_search_output_is_untrusted() {
        let contract = WebSearchTool.contract();
        assert!(contract.external_output);
        assert_eq!(contract.permissions, vec!["net.open".to_string()]);
        assert_eq!(contract.name, "web.search");
    }

    /// Действие названо до выполнения: человек видит, что будет поиск.
    #[test]
    fn the_action_names_the_query() {
        assert_eq!(
            WebSearchTool.describe_action(r#"{"query":"ширина экрана"}"#),
            "БУДЕТ выполнен поиск «ширина экрана» в интернете (только чтение)"
        );
        assert_eq!(
            WebSearchTool.describe_action("{}"),
            "БУДЕТ выполнен поиск в интернете (только чтение)"
        );
    }
}
