//! Инструменты браузера: открыть, найти, нажать — без клавиатуры и OCR.
//!
//! Зачем отдельно от `web.search`/`web.read`: те работают в тихом
//! изолированном браузере и хороши для «прочитай и ответь». Но когда просят
//! *включить* что-то в браузере, раньше модель шла путём человека за
//! компьютером — `window.focus`, `ui.keys ctrl+l`, `ui.type`, `ui.keys enter`.
//! Живой прогон 2026-11-01 показал цену: адрес попал в буфер, но не вставился,
//! OCR не нашёл ввод, а модель доложила о переходе, которого не видела.
//!
//! Здесь браузером управляют напрямую: `browser.open` открывает адрес,
//! `browser.search` оставляет выдачу на экране и отдаёт находки,
//! `browser.click` нажимает по видимому тексту, `browser.state` говорит, что
//! сейчас открыто. Подтверждение перехода приходит из самого браузера —
//! адрес и заголовок, — а не из распознавания пикселей.
//!
//! Содержимое страниц — **недоверенные данные** (`external_output: true`):
//! чужие страницы не задают разрешения и не превращаются в команды.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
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

use crate::web::SearchHit;
use crate::web_tools::shared_browser;

/// Сколько ждём браузер: запуск окна Chrome — это секунды, не минуты.
const BROWSER_TIMEOUT: Duration = Duration::from_secs(45);

/// Результатов в выдаче по умолчанию.
const DEFAULT_HITS: usize = 6;

/// Верхняя граница выдачи.
const MAX_HITS: usize = 10;

/// Инструмент «открыть адрес в браузере».
pub struct BrowserOpenTool;

impl BrowserOpenTool {
    /// Имя инструмента.
    pub const NAME: &'static str = "browser.open";
}

impl ToolExecutor for BrowserOpenTool {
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
                    "не указан адрес",
                    "нет поля 'url'",
                ));
            };
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("открытие адреса отменено"));
            }
            let (final_url, title) = shared_browser().open_visible(url).map_err(|error| {
                OperationResult::failure(
                    format!("браузер не открыл адрес: {url}"),
                    error.to_string(),
                )
            })?;
            Ok(OperationResult::success(format!(
                "Открыто в браузере: {final_url}\nЗаголовок: {}",
                if title.is_empty() {
                    "без заголовка"
                } else {
                    title.as_str()
                }
            )))
        })
    }
}

impl ContractedTool for BrowserOpenTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "открыть адрес http/https в видимом окне браузера; возвращает \
                          итоговый адрес и заголовок — это и есть подтверждение перехода"
                .to_string(),
            input: InputSchema::new(&[("url", true)]),
            output_schema: "итоговый адрес и заголовок открытой страницы".to_string(),
            permissions: vec!["net.open".to_string()],
            // Открытие страницы — чтение: система не меняется, паузы на
            // согласие не требуется (как у `url.open` и `web.read`).
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: false },
            timeout: BROWSER_TIMEOUT,
            cancellable: true,
            max_retries: 0,
            external_output: true,
        }
    }

    fn describe_action(&self, args: &str) -> String {
        let url = parse_args(args)
            .ok()
            .and_then(|map| field(&map, "url").map(str::to_string));
        match url {
            Some(url) => format!("БУДЕТ открыт адрес в браузере: {url}"),
            None => "БУДЕТ открыт адрес в браузере (адрес не указан)".to_string(),
        }
    }
}

/// Инструмент «найти в браузере».
pub struct BrowserSearchTool;

impl BrowserSearchTool {
    /// Имя инструмента.
    pub const NAME: &'static str = "browser.search";
}

impl ToolExecutor for BrowserSearchTool {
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
            let hits = shared_browser()
                .search_visible(query, limit)
                .map_err(|error| {
                    OperationResult::failure(format!("поиск не удался: {query}"), error.to_string())
                })?;
            Ok(OperationResult::success(render_search(query, &hits)))
        })
    }
}

impl ContractedTool for BrowserSearchTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "найти по запросу в видимом окне браузера: выдача остаётся на экране, \
                          возвращаются заголовки и адреса находок; чтобы открыть находку — \
                          browser.click по её заголовку"
                .to_string(),
            input: InputSchema::new(&[("query", true), ("limit", false)]),
            output_schema: "нумерованный список находок или честное «ничего не найдено»"
                .to_string(),
            permissions: vec!["net.open".to_string()],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: false },
            timeout: BROWSER_TIMEOUT,
            cancellable: true,
            max_retries: 0,
            external_output: true,
        }
    }

    fn describe_action(&self, args: &str) -> String {
        match parse_args(args)
            .ok()
            .and_then(|map| field(&map, "query").map(str::to_string))
        {
            Some(query) => format!("БУДЕТ выполнен поиск в браузере: «{query}»"),
            None => "БУДЕТ выполнен поиск в браузере".to_string(),
        }
    }
}

/// Инструмент «нажать по тексту на странице».
pub struct BrowserClickTool;

impl BrowserClickTool {
    /// Имя инструмента.
    pub const NAME: &'static str = "browser.click";
}

impl ToolExecutor for BrowserClickTool {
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
            let Some(text) = field(&map, "text") else {
                return Err(OperationResult::failure(
                    "не указан текст для нажатия",
                    "нет поля 'text'",
                ));
            };
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("нажатие отменено"));
            }
            let (url, title) = shared_browser().click_text(text).map_err(|error| {
                OperationResult::failure(
                    format!("нажать по тексту не удалось: «{text}»"),
                    error.to_string(),
                )
            })?;
            Ok(OperationResult::success(format!(
                "Нажато по тексту «{text}».\nСейчас открыто: {url}\nЗаголовок: {}",
                if title.is_empty() {
                    "без заголовка"
                } else {
                    title.as_str()
                }
            )))
        })
    }
}

impl ContractedTool for BrowserClickTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "нажать на странице по видимому тексту (ссылка, кнопка, строка выдачи); \
                          возвращает адрес и заголовок страницы после нажатия"
                .to_string(),
            input: InputSchema::new(&[("text", true)]),
            output_schema: "подтверждение нажатия, новый адрес и заголовок".to_string(),
            permissions: vec!["net.open".to_string()],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: false },
            timeout: BROWSER_TIMEOUT,
            cancellable: true,
            max_retries: 0,
            external_output: true,
        }
    }

    fn describe_action(&self, args: &str) -> String {
        match parse_args(args)
            .ok()
            .and_then(|map| field(&map, "text").map(str::to_string))
        {
            Some(text) => format!("БУДЕТ нажатие по тексту на странице: «{text}»"),
            None => "БУДЕТ нажатие по тексту на странице".to_string(),
        }
    }
}

/// Инструмент «что сейчас открыто в браузере».
pub struct BrowserStateTool;

impl BrowserStateTool {
    /// Имя инструмента.
    pub const NAME: &'static str = "browser.state";
}

impl ToolExecutor for BrowserStateTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        _args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let cancel = cancel.clone();
        boxed(async move {
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("проверка отменена"));
            }
            let (url, title) = shared_browser().state().map_err(|error| {
                OperationResult::failure("браузер не ответил, что открыто", error.to_string())
            })?;
            Ok(OperationResult::success(format!(
                "Открыто: {url}\nЗаголовок: {}",
                if title.is_empty() {
                    "без заголовка"
                } else {
                    title.as_str()
                }
            )))
        })
    }
}

impl ContractedTool for BrowserStateTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "показать, что сейчас открыто в браузере: адрес и заголовок; \
                          так проверяют, что переход состоялся"
                .to_string(),
            input: InputSchema::new(&[]),
            output_schema: "адрес и заголовок текущей страницы".to_string(),
            permissions: vec!["net.open".to_string()],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: false },
            timeout: BROWSER_TIMEOUT,
            cancellable: true,
            max_retries: 0,
            external_output: true,
        }
    }

    fn describe_action(&self, _args: &str) -> String {
        "БУДЕТ получено состояние браузера (адрес и заголовок)".to_string()
    }
}

/// Инструменты браузера для моста.
pub fn browser_contracted_tools() -> Vec<Arc<dyn ContractedTool>> {
    vec![
        Arc::new(BrowserOpenTool),
        Arc::new(BrowserSearchTool),
        Arc::new(BrowserClickTool),
        Arc::new(BrowserStateTool),
    ]
}

/// Непустое строковое поле.
fn field<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Собрать ответ поиска: запрос и нумерованные находки.
fn render_search(query: &str, hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return format!("Поиск «{query}» в браузере: ничего не найдено.");
    }
    let mut result = format!("Поиск «{query}» в браузере — находок: {}:\n", hits.len());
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

    /// Имена инструментов — часть контракта: по ним модель их и вызывает.
    #[test]
    fn browser_tools_have_stable_names_and_contracts() {
        let tools = browser_contracted_tools();
        let names: Vec<String> = tools.iter().map(|tool| tool.contract().name).collect();
        assert_eq!(
            names,
            vec![
                "browser.open".to_string(),
                "browser.search".to_string(),
                "browser.click".to_string(),
                "browser.state".to_string(),
            ]
        );
        for tool in &tools {
            let contract = tool.contract();
            assert_eq!(contract.permissions, vec!["net.open".to_string()]);
            // Чтение сети не должно требовать подтверждения на каждый вызов:
            // иначе цепочка «найти → открыть» упирается в «не подтверждено».
            assert_eq!(contract.risk, RiskLevel::Low);
            assert!(contract.external_output, "{}", contract.name);
        }
    }

    /// Пустые аргументы — отказ, а не поход в браузер с пустой строкой.
    #[tokio::test]
    async fn empty_arguments_are_refused() {
        let tool = BrowserClickTool;
        let outcome = tool
            .execute(r#"{"text":"   "}"#, &CancellationToken::new())
            .await;
        assert_eq!(outcome.status, ixi_core::result::OperationStatus::Fail);
    }

    #[test]
    fn search_answer_names_every_hit() {
        let hits = vec![SearchHit {
            title: "Заголовок".to_string(),
            url: "https://example.com".to_string(),
            snippet: "выдержка".to_string(),
        }];
        let text = render_search("запрос", &hits);
        assert!(text.contains("https://example.com"), "{text}");
        assert!(text.contains("Заголовок"), "{text}");
    }
}
