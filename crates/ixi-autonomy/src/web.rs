//! Браузер и локальные документы (Шаг 12.6.1.7).
//!
//! Браузер — Python-воркер на Playwright с установленным Chrome; контекст
//! изолирован (без профиля, cookies и паролей пользователя). Документы —
//! локальный воркер (pypdf/python-docx), без облака.
//!
//! Содержимое страниц и документов — недоверенные данные: оно не меняет
//! разрешения и не превращается в команды.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

/// Встроенные воркеры.
const BROWSER_SCRIPT: &str = include_str!("../../../services/browser/browser_worker.py");
const DOCUMENT_SCRIPT: &str = include_str!("../../../services/documents/document_worker.py");

/// Верхняя граница ответа воркера.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);

/// Ошибка браузера/документов.
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    /// Возможность недоступна.
    #[error("недоступно: {what}: {why}")]
    Unavailable {
        /// Чего нет.
        what: String,
        /// Почему.
        why: String,
    },
    /// Ошибка выполнения.
    #[error("ошибка: {0}")]
    Failed(String),
    /// Тайм-аут.
    #[error("тайм-аут: {0}")]
    Timeout(String),
}

fn unavailable(what: &str, why: impl Into<String>) -> WebError {
    WebError::Unavailable {
        what: what.to_string(),
        why: why.into(),
    }
}

impl From<String> for WebError {
    fn from(error: String) -> Self {
        WebError::Failed(error)
    }
}

impl From<&str> for WebError {
    fn from(error: &str) -> Self {
        WebError::Failed(error.to_string())
    }
}

/// Интерпретаторы, которые стоит попробовать, по порядку.
///
/// `IXI_PYTHON` — выбор человека и последнее слово: если он задан, других
/// попыток нет, иначе настройка спорила бы сама с собой.
///
/// Порядок остальных не случаен: сначала venv рядом с моделями (там
/// зависимости ставит установщик), потом `python` из PATH, потом `python3`.
/// Раньше брался только `python` из PATH, и всё ломалось, стоило другому
/// интерпретатору оказаться первым: поиск отвечал «playwright недоступен»,
/// хотя рабочий Python на машине был.
fn python_candidates() -> Vec<OsString> {
    if let Some(explicit) = std::env::var_os("IXI_PYTHON") {
        return vec![explicit];
    }
    let mut candidates = Vec::new();
    let venv = ixi_platform::data_dir::data_dir()
        .join("runtime")
        .join("venv")
        .join("Scripts")
        .join("python.exe");
    if venv.is_file() {
        candidates.push(venv.into_os_string());
    }
    candidates.push(OsString::from("python"));
    candidates.push(OsString::from("python3"));
    // Лончер `py` сюда НЕ входит: он выбирает свою «любимую» версию (на этой
    // машине — free-threaded 3.14), где playwright импортируется, а greenlet
    // без C-расширения. Готовность такого воркера обманывает: проверено
    // 2026-10-31, поиск падал на `No module named 'greenlet._greenlet'`.
    candidates
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl Worker {
    fn start(pythons: &[OsString], script: &std::path::Path, what: &str) -> Result<Self, WebError> {
        let mut failures: Vec<String> = Vec::new();
        for python in pythons {
            match Self::start_one(python, script, what) {
                Ok(worker) => return Ok(worker),
                Err(error) => failures.push(format!("{}: {error}", python.to_string_lossy())),
            }
        }
        Err(unavailable(
            what,
            format!(
                "ни один Python не подошёл ({}); укажите рабочий через IXI_PYTHON",
                failures.join("; ")
            ),
        ))
    }

    fn start_one(
        python: &OsString,
        script: &std::path::Path,
        what: &str,
    ) -> Result<Self, WebError> {
        let mut process_command = Command::new(python);
        ixi_platform::hide_console(&mut process_command);
        // Web-воркер работает с внешними страницами: секреты IXI ему не нужны
        // и не должны быть достижимы из его окружения. Два browser-параметра
        // передаются явно: адрес CDP и выбор attach-only не являются секретами.
        ixi_platform::env::apply(&mut process_command);
        for name in ["IXI_BROWSER_CDP", "IXI_BROWSER_ATTACH_ONLY"] {
            if let Some(value) = std::env::var_os(name) {
                process_command.env(name, value);
            }
        }
        let mut child = process_command
            .arg("-u")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| unavailable(what, format!("Python не запущен: {error}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| WebError::Failed("воркер не отдал stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| WebError::Failed("воркер не отдал stdout".into()))?;
        let mut worker = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        };
        let ready = worker.read_line(Duration::from_secs(20))?;
        if ready.get("type").and_then(Value::as_str) == Some("error") {
            let message = ready
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("воркер не готов");
            return Err(unavailable(what, message));
        }
        Ok(worker)
    }

    fn send(&mut self, request: &Value) -> Result<Value, WebError> {
        let line = serde_json::to_string(request)
            .map_err(|error| WebError::Failed(format!("запрос: {error}")))?;
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.write_all(b"\n"))
            .and_then(|()| self.stdin.flush())
            .map_err(|error| WebError::Failed(format!("передача запроса: {error}")))?;
        self.read_line(RESPONSE_TIMEOUT)
    }

    fn read_line(&mut self, timeout: Duration) -> Result<Value, WebError> {
        // Чтение с верхней границей времени: воркер может зависнуть.
        let deadline = Instant::now() + timeout;
        let mut line = String::new();
        loop {
            if Instant::now() >= deadline {
                return Err(WebError::Timeout("ответ воркера".into()));
            }
            line.clear();
            let read = self
                .stdout
                .read_line(&mut line)
                .map_err(|error| WebError::Failed(format!("чтение ответа: {error}")))?;
            if read == 0 {
                return Err(WebError::Failed("воркер закрыл поток".into()));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(trimmed)
                .map_err(|error| WebError::Failed(format!("некорректный JSON: {error}")))?;
            if value.get("type").and_then(Value::as_str) == Some("error") {
                let message = value
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("ошибка воркера");
                return Err(WebError::Failed(message.to_string()));
            }
            return Ok(value);
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.stdin.write_all(b"{\"cmd\":\"shutdown\"}\n");
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Браузер (Playwright).
pub struct Browser {
    script: PathBuf,
    worker: Mutex<Option<Worker>>,
}

impl Browser {
    /// Создать адаптер.
    pub fn new() -> Self {
        Self {
            // Кандидаты Python не хранятся: они оцениваются заново при каждом
            // запуске воркера. Иначе venv, появившийся после первого запроса
            // (догрузка fetch_runtime), никогда не будет подхвачен живым
            // процессом — проверено 2026-11-02, поиск падал до рестарта.
            script: std::env::var_os("IXI_BROWSER_WORKER")
                .map(PathBuf::from)
                .unwrap_or_else(|| write_script("browser_worker.py", BROWSER_SCRIPT)),
            worker: Mutex::new(None),
        }
    }

    fn call(&self, request: &Value) -> Result<Value, WebError> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| WebError::Failed("состояние браузера повреждено".into()))?;
        if guard.is_none() {
            *guard = Some(Worker::start(
                &python_candidates(),
                &self.script,
                "браузер",
            )?);
        }
        let worker = guard
            .as_mut()
            .ok_or_else(|| WebError::Failed("воркер не запущен".into()))?;
        worker.send(request)
    }

    /// Проверить доступность.
    pub fn probe(&self) -> Result<String, WebError> {
        let response = self.call(&serde_json::json!({"cmd": "probe"}))?;
        Ok(response
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("playwright")
            .to_string())
    }

    /// Открыть URL; возвращает итоговый адрес и заголовок.
    pub fn open(&self, url: &str) -> Result<(String, String), WebError> {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(WebError::Failed(
                "разрешены только http/https (file:// и data: запрещены)".into(),
            ));
        }
        let response = self.call(&serde_json::json!({"cmd": "open", "url": url}))?;
        Ok((
            response
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or(url)
                .to_string(),
            response
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ))
    }

    /// Текст страницы или элемента.
    pub fn text(&self, selector: Option<&str>) -> Result<String, WebError> {
        let response = self.call(&serde_json::json!({"cmd": "text", "selector": selector}))?;
        Ok(response
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// Текст текущей страницы в видимом браузере.
    pub fn text_visible(&self, selector: Option<&str>) -> Result<String, WebError> {
        let response = self.call(&serde_json::json!({
            "cmd": "text",
            "selector": selector,
            "visible": true,
        }))?;
        Ok(response
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    /// Клик по селектору.
    pub fn click(&self, selector: &str) -> Result<(), WebError> {
        self.call(&serde_json::json!({"cmd": "click", "selector": selector}))?;
        Ok(())
    }

    /// Заполнить поле.
    pub fn fill(&self, selector: &str, text: &str) -> Result<(), WebError> {
        self.call(&serde_json::json!({"cmd": "fill", "selector": selector, "text": text}))?;
        Ok(())
    }

    /// Заполнить поле в видимом браузере.
    pub fn fill_visible(&self, selector: &str, text: &str) -> Result<(), WebError> {
        self.call(&serde_json::json!({
            "cmd": "fill",
            "selector": selector,
            "text": text,
            "visible": true,
        }))?;
        Ok(())
    }

    /// Нажать клавишу в элементе видимой страницы.
    pub fn press_visible(&self, selector: Option<&str>, key: &str) -> Result<(), WebError> {
        self.call(&serde_json::json!({
            "cmd": "press",
            "selector": selector,
            "key": key,
            "visible": true,
        }))?;
        Ok(())
    }

    /// Ссылки страницы.
    pub fn links(&self) -> Result<Vec<(String, String)>, WebError> {
        let response = self.call(&serde_json::json!({"cmd": "links"}))?;
        let links = response
            .get("links")
            .and_then(Value::as_array)
            .ok_or_else(|| WebError::Failed("ответ без links".into()))?;
        Ok(links
            .iter()
            .map(|link| {
                (
                    link.get("href")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    link.get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                )
            })
            .collect())
    }

    /// Ссылки текущей страницы в видимом браузере.
    pub fn links_visible(&self) -> Result<Vec<(String, String)>, WebError> {
        let response = self.call(&serde_json::json!({"cmd": "links", "visible": true}))?;
        let links = response
            .get("links")
            .and_then(Value::as_array)
            .ok_or_else(|| WebError::Failed("ответ без links".into()))?;
        Ok(links
            .iter()
            .map(|link| {
                (
                    link.get("href")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    link.get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                )
            })
            .collect())
    }

    /// Переместиться по истории страницы в видимом браузере.
    pub fn history_visible(&self, direction: &str) -> Result<(String, String), WebError> {
        if !matches!(direction, "back" | "forward" | "reload") {
            return Err(WebError::Failed(format!(
                "неизвестное направление: {direction}"
            )));
        }
        let response = self.call(&serde_json::json!({
            "cmd": direction,
            "visible": true,
        }))?;
        Ok((
            response
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            response
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ))
    }

    /// Открыть адрес в новой вкладке того же видимого окна.
    pub fn open_new_tab_visible(&self, url: &str) -> Result<(String, String), WebError> {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(WebError::Failed(
                "разрешены только http/https (file:// и data: запрещены)".into(),
            ));
        }
        let response = self.call(&serde_json::json!({
            "cmd": "new_tab",
            "url": url,
            "visible": true,
        }))?;
        Ok((
            response
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or(url)
                .to_string(),
            response
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ))
    }

    /// Список вкладок текущего окна и активная вкладка.
    pub fn tabs_visible(&self) -> Result<Vec<(String, String, bool)>, WebError> {
        let response = self.call(&serde_json::json!({"cmd": "tabs", "visible": true}))?;
        let tabs = response
            .get("tabs")
            .and_then(Value::as_array)
            .ok_or_else(|| WebError::Failed("ответ без tabs".into()))?;
        Ok(tabs
            .iter()
            .map(|tab| {
                (
                    tab.get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    tab.get("url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    tab.get("active").and_then(Value::as_bool).unwrap_or(false),
                )
            })
            .collect())
    }

    /// Переключиться на вкладку по номеру, части заголовка или URL.
    pub fn switch_tab_visible(&self, target: &str) -> Result<(String, String), WebError> {
        if target.trim().is_empty() {
            return Err(WebError::Failed("не указана вкладка".into()));
        }
        let response = self.call(&serde_json::json!({
            "cmd": "switch",
            "target": target,
            "visible": true,
        }))?;
        Ok((
            response
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            response
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ))
    }

    /// Открыть URL в видимом окне браузера.
    ///
    /// Отличие от [`Browser::open`] только в окне: тот же Chrome, но человек
    /// его видит и может перехватить. Возвращает итоговый адрес и заголовок —
    /// по ним и подтверждается переход, без OCR и без буфера обмена.
    pub fn open_visible(&self, url: &str) -> Result<(String, String), WebError> {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(WebError::Failed(
                "разрешены только http/https (file:// и data: запрещены)".into(),
            ));
        }
        let response = self.call(&serde_json::json!({
            "cmd": "open",
            "url": url,
            "visible": true,
        }))?;
        Ok((
            response
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or(url)
                .to_string(),
            response
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ))
    }

    /// Что сейчас открыто в браузере: адрес и заголовок.
    pub fn state(&self) -> Result<(String, String), WebError> {
        let response = self.call(&serde_json::json!({"cmd": "state"}))?;
        Ok((
            response
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            response
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ))
    }

    /// Состояние текущей страницы в видимом браузере.
    pub fn state_visible(&self) -> Result<(String, String), WebError> {
        let response = self.call(&serde_json::json!({"cmd": "state", "visible": true}))?;
        Ok((
            response
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            response
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ))
    }

    /// Нажать на элемент по видимому тексту; возвращает новый адрес и заголовок.
    ///
    /// Модель не знает вёрстку страницы, а человек нажимает именно по тексту —
    /// поэтому здесь текст, а не селектор.
    pub fn click_text(&self, text: &str) -> Result<(String, String), WebError> {
        if text.trim().is_empty() {
            return Err(WebError::Failed("пустой текст для нажатия".into()));
        }
        let response = self.call(&serde_json::json!({
            "cmd": "click_text",
            "text": text,
            "visible": true,
        }))?;
        Ok((
            response
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            response
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ))
    }

    /// Найти страницы по запросу в видимом окне: выдача остаётся на экране.
    pub fn search_visible(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, WebError> {
        if query.trim().is_empty() {
            return Err(WebError::Failed("пустой поисковый запрос".into()));
        }
        let response = self.call(&serde_json::json!({
            "cmd": "search",
            "query": query,
            "limit": limit.clamp(1, 10),
            "visible": true,
        }))?;
        parse_hits(&response)
    }

    /// Найти страницы по запросу (Яндекс, выдача в браузере).
    ///
    /// Выдача приходит очищенной: редиректы поисковика раскрыты в настоящие
    /// адреса, дубли удалены, мусор без http(s) отсеян.
    pub fn search_web(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, WebError> {
        if query.trim().is_empty() {
            return Err(WebError::Failed("пустой поисковый запрос".into()));
        }
        let response = self.call(&serde_json::json!({
            "cmd": "search",
            "query": query,
            "limit": limit.clamp(1, 10),
        }))?;
        parse_hits(&response)
    }
}

/// Разобрать ответ воркера с находками.
fn parse_hits(response: &Value) -> Result<Vec<SearchHit>, WebError> {
    let results = response
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| WebError::Failed("ответ без results".into()))?;
    Ok(results
        .iter()
        .map(|hit| SearchHit {
            title: hit
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            url: hit
                .get("href")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            snippet: hit
                .get("snippet")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
        .collect())
}

impl Default for Browser {
    fn default() -> Self {
        Self::new()
    }
}

/// Извлечённая страница документа.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentPage {
    /// Номер страницы (1 для текста/DOCX).
    pub page: u32,
    /// Текст.
    pub text: String,
}

/// Одна находка поиска.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// Заголовок страницы.
    pub title: String,
    /// Настоящий адрес (редиректы поисковика раскрыты).
    pub url: String,
    /// Выдержка из выдачи.
    pub snippet: String,
}

/// Локальные документы.
pub struct Documents {
    script: PathBuf,
    worker: Mutex<Option<Worker>>,
}

impl Documents {
    /// Создать адаптер.
    pub fn new() -> Self {
        Self {
            // Как у Browser: кандидаты Python оцениваются при каждом запуске
            // воркера, а не один раз на жизнь процесса.
            script: std::env::var_os("IXI_DOCUMENTS_WORKER")
                .map(PathBuf::from)
                .unwrap_or_else(|| write_script("document_worker.py", DOCUMENT_SCRIPT)),
            worker: Mutex::new(None),
        }
    }

    /// Извлечь текст из локального файла.
    pub fn extract(&self, path: &std::path::Path) -> Result<Vec<DocumentPage>, WebError> {
        if !path.is_file() {
            return Err(WebError::Failed(format!(
                "файл не найден: {}",
                path.display()
            )));
        }
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| WebError::Failed("состояние документов повреждено".into()))?;
        if guard.is_none() {
            *guard = Some(Worker::start(
                &python_candidates(),
                &self.script,
                "документы",
            )?);
        }
        let worker = guard
            .as_mut()
            .ok_or_else(|| WebError::Failed("воркер не запущен".into()))?;
        let response = worker.send(&serde_json::json!({
            "cmd": "extract",
            "path": path.to_string_lossy(),
        }))?;
        let pages = response
            .get("pages")
            .and_then(Value::as_array)
            .ok_or_else(|| WebError::Failed("ответ без pages".into()))?;
        Ok(pages
            .iter()
            .map(|page| DocumentPage {
                page: page.get("page").and_then(Value::as_u64).unwrap_or(1) as u32,
                text: page
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
            .collect())
    }
}

impl Default for Documents {
    fn default() -> Self {
        Self::new()
    }
}

/// Найти фрагменты текста по запросу (без embeddings: точное вхождение).
pub fn search(pages: &[DocumentPage], query: &str, limit: usize) -> Vec<(u32, String)> {
    let wanted = query.trim().to_lowercase();
    if wanted.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut result = Vec::new();
    for page in pages {
        for line in page.text.lines() {
            if line.to_lowercase().contains(&wanted) {
                result.push((page.page, line.trim().to_string()));
                if result.len() >= limit {
                    return result;
                }
            }
        }
    }
    result
}

fn write_script(name: &str, body: &str) -> PathBuf {
    let directory = std::env::temp_dir().join("ixi-workers");
    if std::fs::create_dir_all(&directory).is_err() {
        return PathBuf::from("");
    }
    let path = directory.join(name);
    let current = std::fs::read_to_string(&path).ok();
    if current.as_deref() != Some(body) && std::fs::write(&path, body).is_err() {
        return PathBuf::from("");
    }
    path
}
