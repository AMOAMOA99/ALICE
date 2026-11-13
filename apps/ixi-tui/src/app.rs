//! Состояние экрана: лента, ввод, история, панели и текущий запрос.
//!
//! Логика отделена от рисования и от терминала: её можно проверить без
//! настоящего ядра и без TTY. Все данные приходят из ответов ядра; ничего не
//! додумывается. Если ядро не ответило — в ленте честная ошибка, а не
//! «выполнено». Панели — тонкие обёртки над командами реестра: TUI не ходит в
//! память, файлы и разрешения напрямую и не обходит PDP.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{json, Value};

use crate::daemon::{self, Daemon, Reply};
use crate::panels;

/// Как часто подтягивать события ядра, пока выполняется просьба.
const EVENT_POLL: Duration = Duration::from_millis(700);
/// Как часто проверять, не ждёт ли ядро подтверждения человека.
const CONFIRM_POLL: Duration = Duration::from_millis(900);
/// Как часто обновлять шапку: состояние ядра меняется и без запроса.
const STATE_POLL: Duration = Duration::from_secs(5);

/// Роль строки в ленте: от неё зависит цвет и префикс.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// Просьба человека.
    User,
    /// Ответ модели.
    Assistant,
    /// Выполненное действие инструмента или событие ядра.
    Action,
    /// Служебная строка: справка, панель, состояние.
    System,
    /// Ошибка или честный отказ.
    Error,
}

/// Одна строка ленты.
pub(crate) struct Entry {
    pub(crate) role: Role,
    pub(crate) text: String,
}

/// Шапка экрана: то, что ядро реально сообщило о себе.
#[derive(Default)]
pub(crate) struct Header {
    pub(crate) version: String,
    pub(crate) commands: usize,
    pub(crate) core: String,
    pub(crate) profile: String,
    pub(crate) model: Option<String>,
    pub(crate) vram: String,
    pub(crate) data_dir: String,
}

/// Запрос, который сейчас выполняет ядро.
struct Request {
    method: String,
    started: Instant,
    /// Время старта в Unix ms: события раньше него не печатаются повторно.
    started_ms: i64,
    /// Следить за событиями: только у диалога, где важен каждый шаг.
    follow_events: bool,
    /// Человек уже попросил отменить запрос.
    cancel_sent: bool,
    receiver: Receiver<Reply>,
}

/// Короткий запрос, который не занимает слот диалога.
///
/// Нужен для ответа на подтверждение: ядро ждёт человека внутри
/// `send_command`, и второй запрос обязан пройти, пока первый ещё выполняется.
struct SideRequest {
    method: String,
    /// Что именно делали: печатается в результате, чтобы не спутать ответы.
    note: String,
    receiver: Receiver<Reply>,
}

/// Описание команды из `core_status`: тот же реестр, что у ядра.
///
/// TUI не тянет `ixi-contract` как зависимость: он остаётся клиентом
/// JSON-RPC, а метаданные получает тем же протоколом.
struct CommandMeta {
    name: String,
    group: String,
    doc: String,
    mutating: bool,
    args: Vec<CommandArg>,
}

struct CommandArg {
    name: String,
    kind: String,
    required: bool,
    doc: String,
}

impl CommandMeta {
    fn from_value(value: &Value) -> Option<Self> {
        let name = value.get("name")?.as_str()?.to_string();
        let doc = value
            .get("doc")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let group = value
            .get("group")
            .and_then(Value::as_str)
            .unwrap_or("без группы")
            .to_string();
        let mutating = value
            .get("mutating")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let args = value
            .get("args")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(CommandArg::from_value).collect())
            .unwrap_or_default();
        Some(Self {
            name,
            group,
            doc,
            mutating,
            args,
        })
    }

    /// Подробная справка по одной команде — из её же описания.
    fn help_text(&self) -> String {
        let mut text = format!(
            "{} · {}{}",
            self.name,
            self.group,
            if self.mutating {
                " · меняет состояние"
            } else {
                ""
            }
        );
        if !self.doc.trim().is_empty() {
            text.push('\n');
            text.push_str(&self.doc);
        }
        if self.args.is_empty() {
            text.push_str("\nаргументов нет");
        } else {
            text.push_str("\nаргументы:");
            for arg in &self.args {
                text.push_str(&format!(
                    "\n  {}{} ({}) — {}",
                    arg.name,
                    if arg.required {
                        " обязателен"
                    } else {
                        ""
                    },
                    arg.kind,
                    arg.doc
                ));
            }
        }
        text.push_str("\nвызов: /run ");
        text.push_str(&self.name);
        if !self.args.is_empty() {
            text.push_str(" {…}");
        }
        text
    }
}

impl CommandArg {
    fn from_value(value: &Value) -> Option<Self> {
        let name = value.get("name")?.as_str()?.to_string();
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let required = value
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let doc = value
            .get("doc")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Some(Self {
            name,
            kind,
            required,
            doc,
        })
    }
}

/// Вариант автодополнения: что вставить и чем объяснить.
pub(crate) struct CompletionItem {
    pub(crate) insert: String,
    pub(crate) hint: String,
}

/// Открытое автодополнение: диапазон ввода и варианты.
struct Completion {
    /// Начало токена в символах.
    start: usize,
    /// Конец токена в символах (обновляется при вставке варианта).
    end: usize,
    items: Vec<CompletionItem>,
    index: usize,
}

/// Что терминал умеет целиком: один список для Tab и для `/help`.
const SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/help", "справка; /help <команда> — детали команды"),
    ("/status", "состояние ядра"),
    ("/model", "модель и VRAM"),
    ("/events", "последние события"),
    ("/journal", "цепочки журнала"),
    ("/errors", "запомненные ошибки"),
    ("/tasks", "снимок задач"),
    ("/health", "компоненты и чего не хватает"),
    ("/telemetry", "счётчики сессии"),
    ("/memory", "записи памяти"),
    ("/learning", "навыки обучения"),
    ("/sources", "источники знаний"),
    ("/proc", "процессы"),
    ("/windows", "окна"),
    ("/services", "службы"),
    ("/roots", "корни файлового индекса"),
    ("/files", "поиск файлов"),
    ("/schedule", "расписания"),
    ("/macros", "макросы"),
    ("/integrations", "интеграции и их состояние"),
    ("/devices", "устройства умного дома"),
    ("/pairing", "сопряжение с телефоном"),
    ("/nowplaying", "что играет"),
    ("/weather", "погода"),
    ("/mail", "поиск в локальном IMAP"),
    ("/calendar", "события календаря"),
    ("/permissions", "очередь подтверждений"),
    ("/allow", "разрешить подтверждение"),
    ("/deny", "отклонить подтверждение"),
    ("/guard", "метрики защиты"),
    ("/sentinel", "история Sentinel"),
    ("/voice", "настройки голоса"),
    ("/commands", "каталог команд ядра"),
    ("/run", "любая команда реестра"),
    ("/cancel", "прервать текущий запрос"),
    ("/stop", "то же, что /cancel"),
    ("/clear", "очистить ленту"),
    ("/quit", "выйти"),
    ("/exit", "то же, что /quit"),
];

/// Всё состояние терминала.
pub(crate) struct App {
    daemon: Arc<Daemon>,
    entries: Vec<Entry>,
    input: String,
    /// Позиция курсора в символах, не в байтах.
    cursor: usize,
    history: Vec<String>,
    history_pos: Option<usize>,
    status: String,
    header: Header,
    scroll_back: usize,
    pending: Option<Request>,
    /// Фоновый опрос событий, пока идёт диалог.
    event_poll: Option<Receiver<Reply>>,
    last_event_poll: Instant,
    last_event_id: i64,
    /// Фоновый опрос очереди подтверждений.
    confirm_poll: Option<Receiver<Reply>>,
    last_confirm_poll: Instant,
    /// Фоновое обновление шапки: состояние ядра меняется без запроса человека.
    state_poll: Option<Receiver<Reply>>,
    last_state_poll: Instant,
    /// Какие подтверждения уже показаны: повторять их в ленте незачем.
    seen_confirmations: Vec<i64>,
    /// Короткие запросы (ответ на подтверждение, просмотр очереди).
    side: Vec<SideRequest>,
    /// Метаданные реестра из `core_status`: справка и автодополнение.
    catalog: Vec<CommandMeta>,
    /// Открытый список вариантов Tab.
    completion: Option<Completion>,
    /// Ответ на `core_cancel`: показать честно, отменилось ли что-то.
    cancel_poll: Option<Receiver<Reply>>,
    quit: bool,
}

impl App {
    /// Собрать состояние; шапка заполняется отдельно запросом `system_state`.
    pub(crate) fn new(daemon: Arc<Daemon>) -> Self {
        let header = Header {
            version: daemon.version().to_string(),
            commands: daemon.commands(),
            data_dir: daemon::data_dir(),
            ..Header::default()
        };
        Self {
            daemon,
            entries: Vec::new(),
            input: String::new(),
            cursor: 0,
            history: Vec::new(),
            history_pos: None,
            status: String::new(),
            header,
            scroll_back: 0,
            pending: None,
            event_poll: None,
            last_event_poll: Instant::now(),
            last_event_id: 0,
            confirm_poll: None,
            last_confirm_poll: Instant::now(),
            state_poll: None,
            last_state_poll: Instant::now(),
            seen_confirmations: Vec::new(),
            side: Vec::new(),
            catalog: Vec::new(),
            completion: None,
            cancel_poll: None,
            quit: false,
        }
    }

    /// Стартовое состояние: шапка, сводка и каталог команд.
    pub(crate) fn start(&mut self) {
        if let Some(summary) = self.refresh_state() {
            self.entries.insert(
                0,
                Entry {
                    role: Role::System,
                    text: summary,
                },
            );
        }
        match self.load_catalog() {
            Ok(count) => {
                self.status = format!("каталог команд: {count}");
                if count != self.header.commands {
                    self.push(
                        Role::System,
                        format!(
                            "каталог команд: {count}, ядро объявило {} — использую каталог",
                            self.header.commands
                        ),
                    );
                }
            }
            Err(error) => self.push(
                Role::System,
                format!(
                    "каталог команд недоступен: {error}; Tab и /help <команда> ограничены встроенным списком"
                ),
            ),
        }
    }

    /// Загрузить метаданные реестра тем же протоколом, что и всё остальное.
    fn load_catalog(&mut self) -> Result<usize, String> {
        let value = self.daemon.call("core_status", json!({}))?;
        let commands = value.get("commands").cloned().unwrap_or(Value::Null);
        let catalog = parse_catalog(&commands);
        if catalog.is_empty() {
            return Err("ядро ответило без списка команд".to_string());
        }
        let count = catalog.len();
        self.catalog = catalog;
        Ok(count)
    }

    /// Лента для рисования.
    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Шапка экрана.
    pub(crate) fn header(&self) -> &Header {
        &self.header
    }

    /// Текущий ввод и позиция курсора в нём (в символах).
    pub(crate) fn input(&self) -> (&str, usize) {
        (&self.input, self.cursor)
    }

    /// Строка состояния под лентой.
    pub(crate) fn status(&self) -> String {
        match &self.pending {
            Some(request) => {
                let elapsed = request.started.elapsed().as_secs_f32();
                if request.cancel_sent {
                    format!("отмена отправлена · ждём ядро ({elapsed:.1} с)")
                } else {
                    format!(
                        "{} · выполняется {elapsed:.1} с · Esc — отменить",
                        request.method
                    )
                }
            }
            None if self.status.is_empty() => "готово".to_string(),
            None => self.status.clone(),
        }
    }

    /// Сколько строк ленты прокручено вверх.
    pub(crate) fn scroll_back(&self) -> usize {
        self.scroll_back
    }

    /// Пора выходить.
    pub(crate) fn should_quit(&self) -> bool {
        self.quit
    }

    /// Сколько идёт текущий запрос (для спиннера).
    pub(crate) fn busy(&self) -> Option<Duration> {
        self.pending
            .as_ref()
            .map(|request| request.started.elapsed())
    }

    /// Открытые варианты Tab: список и выбранный индекс.
    pub(crate) fn completion(&self) -> Option<(&[CompletionItem], usize)> {
        self.completion
            .as_ref()
            .map(|completion| (completion.items.as_slice(), completion.index))
    }

    /// Вставить текст из буфера обмена.
    ///
    /// Переводы строк не должны отправлять запрос: вставленный многострочный
    /// текст превращается в одну строку, а ввод не завершается сам.
    pub(crate) fn on_paste(&mut self, text: &str) {
        self.completion = None;
        let cleaned = sanitize_paste(text);
        if cleaned.is_empty() {
            return;
        }
        let index = byte_index(&self.input, self.cursor);
        self.input.insert_str(index, &cleaned);
        self.cursor += cleaned.chars().count();
    }

    /// Обработать нажатие клавиши.
    pub(crate) fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') => {
                    // Во время ответа ctrl+c — это отмена, а не мгновенное
                    // убийство ядра: незавершённая работа не должна пропадать.
                    if self.pending.is_some() {
                        self.cancel();
                    } else {
                        self.quit = true;
                    }
                }
                KeyCode::Char('a') => {
                    self.completion = None;
                    self.cursor = 0;
                }
                KeyCode::Char('e') => {
                    self.completion = None;
                    self.cursor = self.input.chars().count();
                }
                KeyCode::Char('u') => {
                    self.completion = None;
                    self.input.clear();
                    self.cursor = 0;
                }
                KeyCode::Char('k') => {
                    self.completion = None;
                    let end = byte_index(&self.input, self.cursor);
                    self.input.truncate(end);
                }
                KeyCode::Char('w') => {
                    self.completion = None;
                    let start = word_start(&self.input, self.cursor);
                    let byte_start = byte_index(&self.input, start);
                    let byte_end = byte_index(&self.input, self.cursor);
                    self.input.replace_range(byte_start..byte_end, "");
                    self.cursor = start;
                }
                KeyCode::Left => {
                    self.completion = None;
                    self.cursor = word_start(&self.input, self.cursor);
                }
                KeyCode::Right => {
                    self.completion = None;
                    self.cursor = word_end(&self.input, self.cursor);
                }
                KeyCode::Backspace => {
                    self.completion = None;
                    let start = word_start(&self.input, self.cursor);
                    let byte_start = byte_index(&self.input, start);
                    let byte_end = byte_index(&self.input, self.cursor);
                    self.input.replace_range(byte_start..byte_end, "");
                    self.cursor = start;
                }
                KeyCode::Delete => {
                    self.completion = None;
                    let end = word_end(&self.input, self.cursor);
                    let byte_start = byte_index(&self.input, self.cursor);
                    let byte_end = byte_index(&self.input, end);
                    self.input.replace_range(byte_start..byte_end, "");
                }
                KeyCode::Char('l') => {
                    self.entries.clear();
                    self.status = "лента очищена".to_string();
                }
                KeyCode::End => self.scroll_back = 0,
                // Остальные ctrl-сочетания не вставляют букву в текст.
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Enter => {
                if self.completion.is_some() {
                    // Enter принимает подсказку: отправлять недописанную
                    // команду вместо выбранной было бы сюрпризом.
                    self.completion = None;
                } else {
                    self.submit();
                }
            }
            KeyCode::Tab => self.complete(),
            KeyCode::Backspace => {
                self.completion = None;
                if self.cursor > 0 {
                    self.cursor -= 1;
                    let index = byte_index(&self.input, self.cursor);
                    self.input.remove(index);
                }
            }
            KeyCode::Delete => {
                self.completion = None;
                if self.cursor < self.input.chars().count() {
                    let index = byte_index(&self.input, self.cursor);
                    self.input.remove(index);
                }
            }
            KeyCode::Left => {
                self.completion = None;
                self.cursor = self.cursor.saturating_sub(1);
            }
            KeyCode::Right => {
                self.completion = None;
                if self.cursor < self.input.chars().count() {
                    self.cursor += 1;
                }
            }
            KeyCode::Home => {
                self.completion = None;
                self.cursor = 0;
            }
            KeyCode::End => {
                self.completion = None;
                self.cursor = self.input.chars().count();
            }
            KeyCode::Up => {
                self.completion = None;
                self.history_up();
            }
            KeyCode::Down => {
                self.completion = None;
                self.history_down();
            }
            KeyCode::PageUp => self.scroll_back = self.scroll_back.saturating_add(10),
            KeyCode::PageDown => self.scroll_back = self.scroll_back.saturating_sub(10),
            KeyCode::Esc => {
                if self.completion.is_some() {
                    self.completion = None;
                } else if self
                    .pending
                    .as_ref()
                    .is_some_and(|request| request.method == "send_command")
                {
                    self.cancel();
                } else if self.pending.is_some() {
                    self.status = "панель уже выполняется: отмена к ней не относится".to_string();
                } else {
                    self.input.clear();
                    self.cursor = 0;
                }
            }
            KeyCode::Char(character) => {
                self.completion = None;
                let index = byte_index(&self.input, self.cursor);
                self.input.insert(index, character);
                self.cursor += 1;
            }
            _ => {}
        }
    }

    /// Дополнить текущий токен по Tab; повторный Tab перебирает варианты.
    fn complete(&mut self) {
        if let Some(completion) = &mut self.completion {
            if completion.items.is_empty() {
                self.completion = None;
                return;
            }
            completion.index = (completion.index + 1) % completion.items.len();
            self.replace_completion_item();
            return;
        }
        let (start, end) = token_bounds(&self.input, self.cursor);
        let chars: Vec<char> = self.input.chars().collect();
        let before: String = chars[..start].iter().collect();
        let prefix: String = chars[start..self.cursor.min(chars.len())].iter().collect();
        let items = completion_candidates(&self.catalog, &before, &prefix);
        match items.len() {
            0 => {
                self.status = if prefix.is_empty() {
                    "здесь нечего дополнять: Tab работает на /командах и аргументах /run и /help"
                        .to_string()
                } else {
                    format!("нет совпадений для «{prefix}»")
                };
            }
            1 => {
                self.completion = Some(Completion {
                    start,
                    end,
                    items,
                    index: 0,
                });
                self.replace_completion_item();
                self.completion = None;
            }
            _ => {
                self.completion = Some(Completion {
                    start,
                    end,
                    items,
                    index: 0,
                });
                self.replace_completion_item();
            }
        }
    }

    /// Вставить выбранный вариант вместо текущего токена.
    fn replace_completion_item(&mut self) {
        let Some((insert, start, end)) = self.completion.as_ref().and_then(|completion| {
            completion
                .items
                .get(completion.index)
                .map(|item| (item.insert.clone(), completion.start, completion.end))
        }) else {
            return;
        };
        if start > end || end > self.input.chars().count() {
            return;
        }
        let byte_start = byte_index(&self.input, start);
        let byte_end = byte_index(&self.input, end);
        self.input.replace_range(byte_start..byte_end, &insert);
        let new_end = start + insert.chars().count();
        self.cursor = new_end;
        if let Some(completion) = self.completion.as_mut() {
            completion.end = new_end;
        }
    }

    /// Подтянуть всё, что пришло из рабочих потоков.
    pub(crate) fn tick(&mut self) {
        self.poll_state();
        self.poll_events();
        self.poll_confirmations();
        self.poll_cancel();
        self.poll_side();
        self.poll_reply();
    }

    /// Запросить состояние ядра, обновить шапку и вернуть сводку для ленты.
    ///
    /// `None` — состояние не получено; причина уже добавлена в ленту.
    /// Синхронный вариант нужен только на старте, до включения экрана.
    pub(crate) fn refresh_state(&mut self) -> Option<String> {
        match self.daemon.call("system_state", json!({})) {
            Ok(state) => match self.apply_state(&state) {
                Ok(summary) => Some(summary),
                Err(error) => {
                    self.push(Role::Error, error);
                    None
                }
            },
            Err(error) => {
                self.header.core = "неизвестно".to_string();
                self.push(Role::Error, format!("system_state не получен: {error}"));
                None
            }
        }
    }

    /// Разобрать `system_state`: шапка и сводка. Ответ другого вида не
    /// выдаётся за состояние ядра.
    fn apply_state(&mut self, state: &Value) -> Result<String, String> {
        if state.get("core").is_none() {
            return Err("system_state ответил без поля core: состояние не показано".to_string());
        }
        self.header.core = text(state, "/core/status").unwrap_or_else(|| "неизвестно".to_string());
        if state.pointer("/core/degraded").and_then(Value::as_bool) == Some(true) {
            self.header.core.push_str(" (DEGRADED)");
        }
        self.header.profile =
            text(state, "/profile").unwrap_or_else(|| "профиль неизвестен".to_string());
        self.header.model = text(state, "/ai/model");
        let vram_state = text(state, "/ai/vramState").unwrap_or_else(|| "неизвестно".to_string());
        let vram_mb = state.pointer("/ai/vramMb").and_then(Value::as_u64);
        self.header.vram = match vram_mb {
            Some(mb) => format!("{vram_state}, {mb} МиБ"),
            None => vram_state,
        };
        Ok(format!(
            "{}\nданные: {}\nкоманд в реестре: {}",
            panels::format("system_state", state),
            self.header.data_dir,
            self.header.commands
        ))
    }

    /// Разобрать ввод: слэш-команда или просьба модели.
    fn submit(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input.clear();
        self.cursor = 0;
        self.completion = None;
        self.history.push(text.clone());
        self.history_pos = None;
        self.scroll_back = 0;
        if text.starts_with('/') {
            self.run_command(&text);
        } else {
            self.ask(&text);
        }
    }

    /// Слэш-команды — тонкие обёртки над реестром ядра.
    fn run_command(&mut self, command: &str) {
        let mut parts = command.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or_default();
        let rest = parts.next().unwrap_or("").trim();
        match name {
            "/clear" => {
                self.entries.clear();
                self.status = "лента очищена".to_string();
                return;
            }
            "/quit" | "/exit" => {
                self.quit = true;
                return;
            }
            _ => {}
        }
        self.push(Role::User, command.to_string());
        match name {
            "/help" => {
                if rest.is_empty() {
                    self.push(Role::System, HELP.to_string());
                } else {
                    self.show_command_help(rest);
                }
            }
            "/commands" => self.list_commands(rest),
            "/status" | "/model" => self.panel("system_state", json!({}), rest),
            "/events" => self.panel("events", json!({ "limit": limit(rest, 20) }), rest),
            "/errors" => self.panel("errors_recent", json!({ "limit": limit(rest, 10) }), rest),
            "/journal" => self.panel("journal_recent", json!({ "limit": limit(rest, 10) }), rest),
            "/tasks" => self.panel("tasks", json!({}), rest),
            "/health" => self.panel("health", json!({}), rest),
            "/telemetry" => self.panel("telemetry", json!({}), rest),
            "/memory" => self.panel("memory_entries", query_argument(rest), rest),
            "/files" => {
                if rest.is_empty() {
                    self.status = "нужен запрос: /files <слова в имени файла>".to_string();
                } else {
                    self.panel("filesystem_search", json!({ "query": rest }), rest);
                }
            }
            "/roots" => self.panel("filesystem_roots", json!({}), rest),
            "/proc" => self.panel("system_processes", query_argument(rest), rest),
            "/windows" => self.panel("system_windows", json!({}), rest),
            "/services" => self.panel("system_services", json!({}), rest),
            "/schedule" => self.panel("evolution_schedule_list", json!({}), rest),
            "/macros" => self.panel("macro_list", json!({}), rest),
            "/integrations" => self.panel("integration_list", json!({}), rest),
            "/devices" => self.panel("smarthome_devices", json!({}), rest),
            "/pairing" => self.panel("mobile_pairing_status", json!({}), rest),
            "/nowplaying" => self.panel("media_now_playing", json!({}), rest),
            "/weather" => self.panel("weather", json!({}), rest),
            "/mail" => {
                if rest.is_empty() {
                    self.status = "нужен запрос: /mail <слова для поиска>".to_string();
                } else {
                    self.panel("mail_search", json!({ "query": rest }), rest);
                }
            }
            "/calendar" => {
                let days = limit(rest, 7).clamp(1, 365) as i64;
                let now = panels::now_ms();
                let to = now + days * 24 * 60 * 60 * 1000;
                self.panel(
                    "calendar_events",
                    json!({ "fromMs": now, "toMs": to }),
                    rest,
                );
            }
            "/permissions" => self.side(
                "permission_pending",
                json!({}),
                "очередь подтверждений".to_string(),
            ),
            "/allow" => self.answer_confirmation(rest, true),
            "/deny" => self.answer_confirmation(rest, false),
            "/voice" => self.panel("voice_settings", json!({}), rest),
            "/guard" => self.panel("guard_metrics", json!({}), rest),
            "/sentinel" => self.panel("sentinel_history", json!({ "limit": 20 }), rest),
            "/learning" => self.panel("learning_skills", json!({}), rest),
            "/sources" => self.panel("learning_sources", json!({}), rest),
            "/cancel" | "/stop" => self.cancel(),
            "/run" => self.run_raw(rest),
            other => self.push(
                Role::Error,
                format!("неизвестная команда {other}: список команд — /help"),
            ),
        }
    }

    /// Отправить произвольную команду реестра: `/run <метод> [json]`.
    ///
    /// Так доступны все команды ядра, включая те, для которых ещё нет
    /// отдельной панели. Аргументы обязаны быть JSON-объектом: строка вместо
    /// объекта молча не превращается в «правильные» параметры.
    fn run_raw(&mut self, rest: &str) {
        let mut parts = rest.splitn(2, char::is_whitespace);
        let method = parts.next().unwrap_or("").trim();
        if method.is_empty() {
            self.status = "нужен метод: /run <команда> [json-аргументы]".to_string();
            return;
        }
        let raw = parts.next().unwrap_or("").trim();
        let params = if raw.is_empty() {
            json!({})
        } else {
            match serde_json::from_str::<Value>(raw) {
                Ok(value @ Value::Object(_)) => value,
                Ok(_) => {
                    self.push(
                        Role::Error,
                        "аргументы /run должны быть JSON-объектом".to_string(),
                    );
                    return;
                }
                Err(error) => {
                    self.push(Role::Error, format!("аргументы /run не разобраны: {error}"));
                    return;
                }
            }
        };
        if !self.catalog.is_empty() {
            if let Some(command) = self.catalog.iter().find(|command| command.name == method) {
                let missing: Vec<String> = command
                    .args
                    .iter()
                    .filter(|arg| arg.required)
                    .map(|arg| arg.name.clone())
                    .collect();
                let empty_params = params.as_object().map_or(true, |object| object.is_empty());
                if !missing.is_empty() && empty_params {
                    let help = command.help_text();
                    self.push(Role::System, help);
                    self.status = format!("{method}: нужны аргументы {}", missing.join(", "));
                    return;
                }
            } else {
                self.push(
                    Role::Error,
                    format!(
                        "команда {method} не найдена в реестре: /commands <фильтр> или /help <команда>"
                    ),
                );
                return;
            }
        }
        self.panel(method, params, rest);
    }

    /// Справка по одной команде реестра: описание и аргументы из ядра.
    fn show_command_help(&mut self, rest: &str) {
        let raw = rest.split_whitespace().next().unwrap_or("");
        if raw.starts_with('/') {
            if let Some((name, hint)) = SLASH_COMMANDS.iter().find(|(name, _)| *name == raw) {
                self.push(
                    Role::System,
                    format!(
                        "{name} — {hint}\nэто команда терминала; команды ядра — /commands, вызов — /run"
                    ),
                );
                return;
            }
            self.push(
                Role::Error,
                format!("{raw}: такой команды терминала нет; список — /help"),
            );
            return;
        }
        let name = raw.trim_start_matches('/');
        if name.is_empty() {
            self.status = "нужно имя команды: /help <команда>".to_string();
            return;
        }
        if self.catalog.is_empty() {
            self.push(
                Role::System,
                "каталог команд недоступен: справка по отдельной команде не получена, /run работает без проверки аргументов".to_string(),
            );
            return;
        }
        if let Some(command) = self.catalog.iter().find(|command| command.name == name) {
            let text = command.help_text();
            self.push(Role::System, text);
            self.status = format!("справка: {name}");
        } else {
            let suggestions: Vec<String> = self
                .catalog
                .iter()
                .filter(|command| command.name.contains(name))
                .take(5)
                .map(|command| command.name.clone())
                .collect();
            let tail = if suggestions.is_empty() {
                String::new()
            } else {
                format!("; похожие: {}", suggestions.join(", "))
            };
            self.push(Role::Error, format!("команда {name} не найдена{tail}"));
            self.status = "справки нет: команда не найдена".to_string();
        }
    }

    /// Каталог команд ядра с фильтром по имени и описанию.
    fn list_commands(&mut self, rest: &str) {
        if self.catalog.is_empty() {
            self.push(
                Role::System,
                "каталог команд недоступен: ядро не вернуло список в core_status".to_string(),
            );
            return;
        }
        let needle = rest.trim().to_lowercase();
        let matches: Vec<&CommandMeta> = self
            .catalog
            .iter()
            .filter(|command| {
                needle.is_empty()
                    || command.name.to_lowercase().contains(&needle)
                    || command.doc.to_lowercase().contains(&needle)
            })
            .collect();
        let shown = matches.len().min(30);
        let total = matches.len();
        let mut lines = vec![format!("команды ядра: {total} (показано {shown})")];
        for command in matches.iter().take(shown) {
            lines.push(format!(
                "{}{} — {}",
                if command.mutating { "* " } else { "" },
                command.name,
                command.doc
            ));
        }
        if total > shown {
            lines.push(format!("… ещё {}", total - shown));
        }
        lines.push("подробно: /help <команда> · вызов: /run <команда> [json-объект]".to_string());
        self.push(Role::System, lines.join("\n"));
        self.status = format!("каталог: найдено {total}");
    }

    /// Запросить панель: ответ печатается человекочитаемой подписью.
    fn panel(&mut self, method: &str, params: Value, _rest: &str) {
        if self.pending.is_some() {
            self.status =
                "ядро занято: дождитесь ответа или нажмите Esc, затем повторите".to_string();
            return;
        }
        self.send(method, params, false);
    }

    /// Ответить на запрос подтверждения, не дожидаясь конца диалога.
    ///
    /// Подтверждение приходит из ядра внутри `send_command`; ответ идёт
    /// отдельным коротким вызовом, иначе человек не смог бы разрешить действие,
    /// пока модель ждёт. Неизвестный номер — честная ошибка ядра, не «ок».
    fn answer_confirmation(&mut self, rest: &str, allow: bool) {
        let Some(id) = id_argument(rest) else {
            self.status = "нужен номер подтверждения: /allow <id> или /deny <id>".to_string();
            return;
        };
        let note = format!(
            "подтверждение #{id}: {}",
            if allow {
                "разрешено"
            } else {
                "отклонено"
            }
        );
        self.side(
            "permission_answer",
            json!({ "id": id, "allow": allow }),
            note,
        );
    }

    /// Короткий фоновый вызов: не занимает слот диалога.
    fn side(&mut self, method: &str, params: Value, note: String) {
        if self.side.len() >= 8 {
            self.status = "слишком много фоновых запросов: дождитесь ответов".to_string();
            return;
        }
        let daemon = Arc::clone(&self.daemon);
        let name = method.to_string();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(daemon.call(&name, params));
        });
        self.side.push(SideRequest {
            method: method.to_string(),
            note,
            receiver,
        });
    }

    /// Отправить просьбу модели.
    fn ask(&mut self, text: &str) {
        self.push(Role::User, text.to_string());
        self.send(
            "send_command",
            json!({ "text": text, "voice": false }),
            true,
        );
    }

    /// Запустить запрос в рабочем потоке и запомнить его.
    fn send(&mut self, method: &str, params: Value, follow_events: bool) {
        if self.pending.is_some() {
            self.status = "ядро уже отвечает на прошлый запрос".to_string();
            return;
        }
        let daemon = Arc::clone(&self.daemon);
        let label = method.to_string();
        let name = method.to_string();
        let started = Instant::now();
        let started_ms = panels::now_ms();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let reply = daemon.call(&name, params);
            let _ = sender.send(reply);
        });
        self.status = format!("отправлено: {label}");
        self.pending = Some(Request {
            method: label,
            started,
            started_ms,
            follow_events,
            cancel_sent: false,
            receiver,
        });
        self.event_poll = None;
        self.last_event_poll = Instant::now()
            .checked_sub(EVENT_POLL)
            .unwrap_or_else(Instant::now);
        if follow_events {
            self.last_event_id = 0;
        }
    }

    /// Попросить ядро прервать текущий запрос.
    fn cancel(&mut self) {
        if self.pending.is_none() {
            self.status = "нечего отменять: запрос не выполняется".to_string();
            return;
        }
        if let Some(request) = self.pending.as_mut() {
            request.cancel_sent = true;
        }
        if self.cancel_poll.is_some() {
            return;
        }
        let daemon = Arc::clone(&self.daemon);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(daemon.call("core_cancel", json!({})));
        });
        self.cancel_poll = Some(receiver);
        self.status = "запрос отмены отправлен".to_string();
    }

    fn poll_cancel(&mut self) {
        let Some(receiver) = &self.cancel_poll else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(reply)) => {
                self.cancel_poll = None;
                let cancelled = reply
                    .get("cancelled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if cancelled {
                    self.push(
                        Role::System,
                        "отмена принята: ядро прерывает генерацию между фрагментами".to_string(),
                    );
                } else {
                    self.push(
                        Role::System,
                        "отменять нечего: генерация уже завершилась или ещё не начиналась"
                            .to_string(),
                    );
                }
            }
            Ok(Err(error)) => {
                self.cancel_poll = None;
                self.push(Role::Error, format!("отмена не доставлена: {error}"));
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.cancel_poll = None;
            }
        }
    }

    fn poll_reply(&mut self) {
        let outcome = self
            .pending
            .as_ref()
            .map(|request| request.receiver.try_recv());
        let Some(outcome) = outcome else {
            return;
        };
        let reply = match outcome {
            Ok(reply) => reply,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("запрос завершился без ответа".to_string()),
        };
        let Some(request) = self.pending.take() else {
            return;
        };
        self.event_poll = None;
        self.confirm_poll = None;
        if request.method == "send_command" {
            self.apply_reply(reply, request.cancel_sent);
        } else {
            self.apply_panel(&request.method, reply);
        }
    }

    /// Обновлять шапку в фоне.
    ///
    /// Состояние ядра меняется и без запроса человека: воркер упал, модель
    /// выгрузилась, профиль переключился. Сбой фонового опроса не засоряет
    /// ленту, но и не оставляет старое значение: честнее показать «неизвестно».
    fn poll_state(&mut self) {
        if self.state_poll.is_none() && self.last_state_poll.elapsed() >= STATE_POLL {
            let daemon = Arc::clone(&self.daemon);
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = sender.send(daemon.call("system_state", json!({})));
            });
            self.state_poll = Some(receiver);
            self.last_state_poll = Instant::now();
        }
        let Some(receiver) = &self.state_poll else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(state)) => {
                self.state_poll = None;
                if self.apply_state(&state).is_err() {
                    self.header.core = "неизвестно".to_string();
                }
            }
            Ok(Err(_)) => {
                self.state_poll = None;
                self.header.core = "неизвестно".to_string();
            }
            Err(TryRecvError::Disconnected) => {
                self.state_poll = None;
                self.header.core = "неизвестно".to_string();
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Пока идёт диалог, подтягивать события ядра: реальные шаги инструментов,
    /// а не выдуманный «стриминг». События идут отдельным запросом, поэтому
    /// не задерживают ответ модели.
    fn poll_events(&mut self) {
        let Some(request) = &self.pending else {
            self.event_poll = None;
            return;
        };
        if !request.follow_events {
            return;
        }
        let started_ms = request.started_ms;
        if self.event_poll.is_none() && self.last_event_poll.elapsed() >= EVENT_POLL {
            let daemon = Arc::clone(&self.daemon);
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = sender.send(daemon.call("events", json!({ "limit": 40 })));
            });
            self.event_poll = Some(receiver);
            self.last_event_poll = Instant::now();
        }
        let Some(receiver) = &self.event_poll else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(value)) => {
                self.event_poll = None;
                self.show_events(&value, started_ms);
            }
            // Фоновый опрос не засоряет ленту: сбой покажется на самом ответе.
            Ok(Err(_)) | Err(TryRecvError::Disconnected) => self.event_poll = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Пока идёт диалог, проверять очередь подтверждений.
    ///
    /// Рискованное действие не выполняется молча: ядро ждёт ответа человека.
    /// Терминал показывает запрос и подсказывает `/allow`/`/deny`, а не
    /// пропускает его по тайм-ауту без объяснения.
    fn poll_confirmations(&mut self) {
        let Some(request) = &self.pending else {
            self.confirm_poll = None;
            return;
        };
        if !request.follow_events {
            return;
        }
        if self.confirm_poll.is_none() && self.last_confirm_poll.elapsed() >= CONFIRM_POLL {
            let daemon = Arc::clone(&self.daemon);
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = sender.send(daemon.call("permission_pending", json!({})));
            });
            self.confirm_poll = Some(receiver);
            self.last_confirm_poll = Instant::now();
        }
        let Some(receiver) = &self.confirm_poll else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(value)) => {
                self.confirm_poll = None;
                self.show_confirmations(&value);
            }
            // Ошибка опроса не выдаётся за «подтверждений нет»: она просто
            // не показывается, а настоящий запрос придёт в ответе ядра.
            Ok(Err(_)) | Err(TryRecvError::Disconnected) => self.confirm_poll = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    fn show_confirmations(&mut self, value: &Value) {
        let Some(items) = value.as_array() else {
            return;
        };
        for item in items {
            let Some((id, line)) = panels::confirmation_line(item) else {
                continue;
            };
            if self.seen_confirmations.contains(&id) {
                continue;
            }
            self.seen_confirmations.push(id);
            self.push(
                Role::System,
                format!("{line}\nответить: /allow {id} или /deny {id}"),
            );
        }
    }

    /// Забрать ответы коротких фоновых вызовов.
    fn poll_side(&mut self) {
        let mut index = 0;
        while index < self.side.len() {
            let outcome = self.side[index].receiver.try_recv();
            let (request, reply) = match outcome {
                Err(TryRecvError::Empty) => {
                    index += 1;
                    continue;
                }
                Ok(reply) => (self.side.remove(index), reply),
                Err(TryRecvError::Disconnected) => (
                    self.side.remove(index),
                    Err("фоновый запрос завершился без ответа".to_string()),
                ),
            };
            if request.method == "permission_answer" {
                match reply {
                    Ok(_) => {
                        self.push(Role::System, format!("{}: принято ядром", request.note));
                        self.status = "ответ на подтверждение отправлен".to_string();
                    }
                    Err(error) => {
                        self.push(Role::Error, format!("{}: {error}", request.note));
                        self.status = "подтверждение не отправлено".to_string();
                    }
                }
            } else {
                self.apply_panel(&request.method, reply);
            }
        }
    }

    fn show_events(&mut self, value: &Value, started_ms: i64) {
        let Some(items) = value.as_array() else {
            return;
        };
        let mut fresh = Vec::new();
        let mut newest = self.last_event_id;
        for item in items {
            let Some((id, timestamp, is_error, line)) = panels::event_fields(item) else {
                continue;
            };
            newest = newest.max(id);
            if id > self.last_event_id && timestamp >= started_ms {
                fresh.push((id, is_error, line));
            }
        }
        self.last_event_id = newest;
        fresh.sort_by_key(|(id, _, _)| *id);
        for (_, is_error, line) in fresh {
            let role = if is_error { Role::Error } else { Role::Action };
            self.push(role, line);
        }
    }

    /// Показать ответ панели: подпись строится по имени команды.
    fn apply_panel(&mut self, method: &str, reply: Reply) {
        match reply {
            Ok(value) => {
                if method == "system_state" {
                    match self.apply_state(&value) {
                        Ok(summary) => {
                            self.push(Role::System, summary);
                            self.status = "состояние обновлено".to_string();
                        }
                        Err(error) => {
                            self.push(Role::Error, error);
                            self.status = "ответ не похож на состояние ядра".to_string();
                        }
                    }
                    return;
                }
                let text = panels::format(method, &value);
                self.push(Role::System, text);
                self.status = format!("{method}: ответ получен");
            }
            Err(error) => {
                self.push(Role::Error, format!("{method}: {error}"));
                self.status = format!("{method}: ошибка");
            }
        }
    }

    /// Показать ответ ядра в ленте: текст, действия, источники.
    fn apply_reply(&mut self, reply: Reply, cancelled: bool) {
        let result = match reply {
            Ok(result) => result,
            Err(error) => {
                if cancelled {
                    self.push(Role::System, format!("запрос прерван: {error}"));
                    self.status = "прервано".to_string();
                } else {
                    self.push(Role::Error, error);
                    self.status = "ответа нет".to_string();
                }
                return;
            }
        };
        let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if let Some(text) = result.get("text").and_then(Value::as_str) {
            if !text.trim().is_empty() {
                let role = if ok { Role::Assistant } else { Role::Error };
                self.push(role, text.to_string());
            }
        }
        if let Some(error) = result.get("error").and_then(Value::as_str) {
            if !error.trim().is_empty() {
                if cancelled {
                    self.push(Role::System, format!("запрос прерван: {error}"));
                } else {
                    self.push(Role::Error, format!("ошибка: {error}"));
                }
            }
        }
        if let Some(actions) = result.get("actions").and_then(Value::as_array) {
            for action in actions {
                if let Some(action) = action.as_str() {
                    self.push(Role::Action, action.to_string());
                }
            }
        }
        if let Some(sources) = result.get("sources").and_then(Value::as_array) {
            for source in sources {
                let title = source
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|title| !title.trim().is_empty());
                let url = source
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let line = match title {
                    Some(title) => format!("источник: {title} — {url}"),
                    None => format!("источник: {url}"),
                };
                self.push(Role::Action, line);
            }
        }
        let duration = result.get("durationMs").and_then(Value::as_u64);
        self.status = match duration {
            Some(ms) if cancelled => format!("прервано (успело пройти {ms} мс)"),
            Some(ms) => format!("ответ получен за {ms} мс"),
            None if cancelled => "прервано".to_string(),
            None if ok => "ответ получен".to_string(),
            None => "ответ получен с ошибкой".to_string(),
        };
        if !ok && !cancelled && result.get("text").is_none() && result.get("error").is_none() {
            self.push(
                Role::Error,
                "ядро ответило ok=false без текста и без причины".to_string(),
            );
        }
    }

    /// Добавить строку в ленту.
    fn push(&mut self, role: Role, text: String) {
        self.entries.push(Entry { role, text });
        self.scroll_back = 0;
    }

    fn history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = match self.history_pos {
            Some(0) | None => self.history.len() - 1,
            Some(index) => index - 1,
        };
        self.history_pos = Some(index);
        if let Some(text) = self.history.get(index) {
            self.input = text.clone();
            self.cursor = self.input.chars().count();
        }
    }

    fn history_down(&mut self) {
        let Some(index) = self.history_pos else {
            return;
        };
        if index + 1 >= self.history.len() {
            self.history_pos = None;
            self.input.clear();
            self.cursor = 0;
            return;
        }
        self.history_pos = Some(index + 1);
        if let Some(text) = self.history.get(index + 1) {
            self.input = text.clone();
            self.cursor = self.input.chars().count();
        }
    }
}

/// Байтовый индекс символа `chars` (для вставки в `String`).
pub(crate) fn byte_index(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(index, _)| index)
}

/// Строковое поле по JSON-пути.
fn text(value: &Value, pointer: &str) -> Option<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
}

/// Лимит из первого слова: мусор не превращается в ноль молча.
fn limit(rest: &str, default: usize) -> usize {
    match rest.split_whitespace().next() {
        Some(word) => word.parse().unwrap_or(default),
        None => default,
    }
}

/// Аргументы фильтра: пустая строка — без аргумента, а не пустой запрос.
fn query_argument(rest: &str) -> Value {
    if rest.is_empty() {
        json!({})
    } else {
        json!({ "query": rest })
    }
}

/// Номер подтверждения из первого слова. Мусор не превращается в ноль:
/// подтвердить «что-нибудь» нельзя.
fn id_argument(rest: &str) -> Option<u64> {
    rest.split_whitespace().next()?.parse().ok()
}

/// Разобрать список команд из `core_status`.
fn parse_catalog(value: &Value) -> Vec<CommandMeta> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(CommandMeta::from_value).collect())
        .unwrap_or_default()
}

/// Текст из буфера в одну строку: управляющие символы не попадают в запрос.
fn sanitize_paste(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// Границы токена под курсором в символах.
///
/// Токен — всё до ближайшего пробела слева и справа: Tab заменяет его целиком,
/// а не дописывает к последнему символу.
fn token_bounds(input: &str, cursor: usize) -> (usize, usize) {
    let chars: Vec<char> = input.chars().collect();
    let cursor = cursor.min(chars.len());
    let mut start = cursor;
    while start > 0 && !chars[start - 1].is_whitespace() {
        start -= 1;
    }
    let mut end = cursor;
    while end < chars.len() && !chars[end].is_whitespace() {
        end += 1;
    }
    (start, end)
}

/// Начало слова перед курсором в символах: сначала пробелы, потом само слово.
///
/// Это `ctrl+w`: он стирает слово целиком, но не съедает соседнее.
fn word_start(input: &str, cursor: usize) -> usize {
    let chars: Vec<char> = input.chars().collect();
    let mut index = cursor.min(chars.len());
    while index > 0 && chars[index - 1].is_whitespace() {
        index -= 1;
    }
    while index > 0 && !chars[index - 1].is_whitespace() {
        index -= 1;
    }
    index
}

/// Конец слова после курсора в символах: пробелы пропускаются, слово — нет.
fn word_end(input: &str, cursor: usize) -> usize {
    let chars: Vec<char> = input.chars().collect();
    let mut index = cursor.min(chars.len());
    while index < chars.len() && chars[index].is_whitespace() {
        index += 1;
    }
    while index < chars.len() && !chars[index].is_whitespace() {
        index += 1;
    }
    index
}

/// Варианты Tab: слэш-команды в начале ввода, команды реестра после `/run` и
/// `/help`. В остальных местах подсказок нет: выдумывать аргументы нельзя.
fn completion_candidates(
    catalog: &[CommandMeta],
    before: &str,
    prefix: &str,
) -> Vec<CompletionItem> {
    let context = before.trim_end();
    let mut items = Vec::new();
    if context.is_empty() && (prefix.is_empty() || prefix.starts_with('/')) {
        for (name, hint) in SLASH_COMMANDS {
            if name.starts_with(prefix) {
                items.push(CompletionItem {
                    insert: (*name).to_string(),
                    hint: (*hint).to_string(),
                });
            }
        }
    } else if matches!(context, "/run" | "/help") && !prefix.starts_with('/') {
        for command in catalog {
            if command.name.starts_with(prefix) {
                items.push(CompletionItem {
                    insert: command.name.clone(),
                    hint: format!(
                        "{}{}",
                        if command.mutating {
                            "⚠ меняет · "
                        } else {
                            ""
                        },
                        command.doc
                    ),
                });
            }
        }
    }
    items
}

/// Что умеет терминал — без обещаний того, чего ещё нет.
pub(crate) const HELP: &str = "\
диалог:
  обычный текст            просьба модели (send_command)
  Tab                     дополнить /команду или имя команды; ещё Tab — перебрать
  Esc                     закрыть подсказку; прервать запрос; иначе очистить ввод
  ctrl+c                  прервать запрос; без запроса — выйти
  ctrl+a, ctrl+e          курсор в начало / в конец строки
  ctrl+u, ctrl+k          стереть до курсора / после курсора
  ctrl+w                  стереть слово
  ctrl+←/→                курсор по словам
  ctrl+Backspace/Delete   удалить слово слева / справа
  ctrl+l                  очистить ленту
  ctrl+End                вернуться к концу ленты

состояние и диагностика:
  /status, /model         состояние ядра (system_state)
  /events [N]             последние события оболочки
  /journal [N]            цепочки журнала запросов
  /errors [N]             запомненные ошибки запросов
  /tasks                  снимок задач
  /health                 компоненты: что работает и чего не хватает
  /telemetry              счётчики текущей сессии

память и знания:
  /memory [запрос]        записи памяти
  /learning               навыки обучения
  /sources                источники знаний

компьютер и файлы:
  /proc [фильтр]          процессы с PID и памятью
  /windows                окна и активное окно
  /services               системные службы
  /roots                  разрешённые корни файлового индекса
  /files <слова>          поиск по индексу файлов
  /schedule               черновики расписаний
  /macros                 пользовательские макросы

мир и интеграции:
  /integrations           интеграции и их состояние
  /devices                устройства умного дома
  /pairing                сопряжение с телефоном
  /nowplaying             что играет
  /weather                погода
  /mail <слова>           поиск в локальном IMAP
  /calendar [дней]        события календаря (по умолчанию 7 дней)

безопасность и голос:
  /permissions            запросы подтверждения
  /allow <id>             разрешить запрос подтверждения
  /deny <id>              отклонить запрос подтверждения
  /guard                  метрики защитного контура
  /sentinel               история Sentinel
  /voice                  настройки голоса

прочее:
  /commands [фильтр]      каталог команд ядра с описаниями
  /help <команда>         описание и аргументы одной команды
  /run <команда> [json]   любая команда реестра ядра
  /cancel, /stop          прервать текущий запрос (то же, что Esc)
  /clear                  очистить ленту
  /quit, /exit            выйти

потоковой выдачи токенов в контракте ядра нет: строка «выполняется N с»
и события шагов показывают реальный ход работы, но не придуманный текст.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_keeps_the_default_for_garbage() {
        assert_eq!(limit("", 20), 20);
        assert_eq!(limit("5", 20), 5);
        assert_eq!(limit("много", 20), 20);
    }

    #[test]
    fn empty_filter_is_not_sent_as_an_empty_query() {
        assert_eq!(query_argument(""), json!({}));
        assert_eq!(query_argument("алиса"), json!({ "query": "алиса" }));
    }

    #[test]
    fn byte_index_handles_multibyte_text() {
        assert_eq!(byte_index("привет", 2), 4);
        assert_eq!(byte_index("привет", 99), "привет".len());
    }

    #[test]
    fn confirmation_id_must_be_a_number() {
        assert_eq!(id_argument("7"), Some(7));
        assert_eq!(id_argument(" 12 причина"), Some(12));
        assert_eq!(id_argument("седьмое"), None);
        assert_eq!(id_argument(""), None);
    }

    fn fake_catalog() -> Vec<CommandMeta> {
        parse_catalog(&json!([
            {
                "name": "memory_entries",
                "group": "memory",
                "doc": "Записи памяти",
                "mutating": false,
                "args": [{"name": "query", "type": "string", "required": false, "doc": "Подстрока"}]
            },
            {
                "name": "memory_forget",
                "group": "memory",
                "doc": "Удалить запись",
                "mutating": true,
                "args": [{"name": "id", "type": "integer", "required": true, "doc": "Идентификатор"}]
            }
        ]))
    }

    #[test]
    fn catalog_keeps_docs_and_required_arguments() {
        let catalog = fake_catalog();
        assert_eq!(catalog.len(), 2);
        let help = catalog
            .iter()
            .find(|command| command.name == "memory_forget")
            .map(CommandMeta::help_text)
            .unwrap_or_default();
        assert!(help.contains("меняет состояние"), "{help}");
        assert!(help.contains("id обязателен (integer)"), "{help}");
        assert!(help.contains("Удалить запись"), "{help}");
    }

    #[test]
    fn token_bounds_cover_the_word_under_cursor() {
        assert_eq!(token_bounds("/run mem", 8), (5, 8));
        assert_eq!(token_bounds("", 0), (0, 0));
        assert_eq!(token_bounds("/run ", 5), (5, 5));
    }

    #[test]
    fn word_start_skips_trailing_spaces_and_stops_at_the_word() {
        assert_eq!(word_start("/run memory_", 12), 5);
        assert_eq!(word_start("/run mem", 8), 5);
        assert_eq!(word_start("/run mem   ", 11), 5);
        assert_eq!(word_start("", 0), 0);
        assert_eq!(word_start("/run ", 5), 0);
    }

    #[test]
    fn word_end_skips_spaces_and_stops_after_the_word() {
        assert_eq!(word_end("/run memory_", 0), 4);
        assert_eq!(word_end("/run   memory_", 4), 14);
        assert_eq!(word_end("/run ", 4), 5);
        assert_eq!(word_end("", 0), 0);
        assert_eq!(word_end("/run mem", 9), 8);
    }

    #[test]
    fn pasted_text_stays_one_line_and_loses_control_characters() {
        let cleaned = sanitize_paste("строка 1\r\nстрока 2\n\tтретья\u{7}");
        assert!(!cleaned.contains('\n'), "{cleaned}");
        assert!(!cleaned.contains('\r'), "{cleaned}");
        assert!(!cleaned.contains('\t'), "{cleaned}");
        assert_eq!(cleaned, "строка 1  строка 2  третья ");
    }

    #[test]
    fn completion_offers_slash_commands_and_registry_names() {
        let catalog = fake_catalog();
        let slash = completion_candidates(&catalog, "", "/he");
        let names: Vec<&str> = slash.iter().map(|item| item.insert.as_str()).collect();
        assert!(names.contains(&"/help"), "{names:?}");
        assert!(names.contains(&"/health"), "{names:?}");

        let registry = completion_candidates(&catalog, "/run ", "memory_");
        assert_eq!(registry.len(), 2);
        assert!(
            registry
                .iter()
                .any(|item| item.insert == "memory_forget" && item.hint.contains("меняет")),
            "{:?}",
            registry
                .iter()
                .map(|item| item.insert.as_str())
                .collect::<Vec<_>>()
        );

        let none = completion_candidates(&catalog, "/memory ", "алиса");
        assert!(none.is_empty(), "аргументы памяти не выдумываются");
    }

    #[test]
    fn help_mentions_every_slash_command() {
        for (name, _) in SLASH_COMMANDS {
            assert!(HELP.contains(name), "в /help нет {name}");
        }
    }
}
