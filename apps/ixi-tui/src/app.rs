//! Состояние экрана: лента, ввод, история, ожидание ответа.
//!
//! Логика отделена от рисования и от терминала: её можно проверить без
//! настоящего ядра и без TTY. Все данные приходят из ответов ядра; ничего не
//! додумывается. Если ядро не ответило — в ленте честная ошибка, а не
//! «выполнено».

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{json, Value};

use crate::daemon::{data_dir, Daemon};

/// Роль строки в ленте: от неё зависит цвет и префикс.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// Просьба человека.
    User,
    /// Ответ модели.
    Assistant,
    /// Выполненное действие инструмента.
    Action,
    /// Служебная строка: справка, состояние, подсказка.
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

/// Ответ, пришедший из рабочего потока.
type Reply = Result<Value, String>;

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
    pending: Option<Receiver<Reply>>,
    busy_since: Option<Instant>,
    quit: bool,
}

impl App {
    /// Собрать состояние; шапка заполняется отдельно запросом `system_state`.
    pub(crate) fn new(daemon: Arc<Daemon>) -> Self {
        let header = Header {
            version: daemon.version().to_string(),
            commands: daemon.commands(),
            data_dir: data_dir(),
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
            busy_since: None,
            quit: false,
        }
    }

    /// Стартовое состояние: шапка и краткая сводка в ленте.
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
        match self.busy_since {
            Some(started) => {
                let elapsed = started.elapsed().as_secs_f32();
                format!(
                    "выполняется {elapsed:.1} с · отмена запроса пока не поддержана, дождитесь ответа"
                )
            }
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

    /// Обработать нажатие клавиши.
    pub(crate) fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        match key.code {
            KeyCode::Enter => self.submit(),
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    let index = byte_index(&self.input, self.cursor);
                    self.input.remove(index);
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.input.chars().count() {
                    let index = byte_index(&self.input, self.cursor);
                    self.input.remove(index);
                }
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => {
                if self.cursor < self.input.chars().count() {
                    self.cursor += 1;
                }
            }
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.input.chars().count(),
            KeyCode::Up => self.history_up(),
            KeyCode::Down => self.history_down(),
            KeyCode::PageUp => self.scroll_back = self.scroll_back.saturating_add(10),
            KeyCode::PageDown => self.scroll_back = self.scroll_back.saturating_sub(10),
            KeyCode::Esc => {
                self.input.clear();
                self.cursor = 0;
            }
            KeyCode::Char(character) => {
                let index = byte_index(&self.input, self.cursor);
                self.input.insert(index, character);
                self.cursor += 1;
            }
            _ => {}
        }
    }

    /// Подтянуть всё, что пришло из рабочего потока.
    pub(crate) fn tick(&mut self) {
        let Some(receiver) = &self.pending else {
            return;
        };
        match receiver.try_recv() {
            Ok(reply) => {
                self.pending = None;
                self.busy_since = None;
                self.apply_reply(reply);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.busy_since = None;
                self.push(Role::Error, "запрос завершился без ответа".to_string());
            }
        }
    }

    /// Запросить состояние ядра, обновить шапку и вернуть сводку для ленты.
    ///
    /// `None` — состояние не получено; причина уже добавлена в ленту.
    pub(crate) fn refresh_state(&mut self) -> Option<String> {
        let state = match self.daemon.call("system_state", json!({})) {
            Ok(state) => state,
            Err(error) => {
                self.header.core = "неизвестно".to_string();
                self.push(Role::Error, format!("system_state не получен: {error}"));
                return None;
            }
        };
        if state.get("core").is_none() {
            // Ответ другого вида не выдаём за состояние ядра.
            self.push(
                Role::Error,
                "system_state ответил без поля core: состояние не показано".to_string(),
            );
            return None;
        }
        self.header.core = text(&state, "/core/status").unwrap_or_else(|| "неизвестно".to_string());
        if state.pointer("/core/degraded").and_then(Value::as_bool) == Some(true) {
            self.header.core.push_str(" (DEGRADED)");
        }
        self.header.profile =
            text(&state, "/profile").unwrap_or_else(|| "профиль неизвестен".to_string());
        self.header.model = text(&state, "/ai/model");
        let vram_state = text(&state, "/ai/vramState").unwrap_or_else(|| "неизвестно".to_string());
        let vram_mb = state.pointer("/ai/vramMb").and_then(Value::as_u64);
        self.header.vram = match vram_mb {
            Some(mb) => format!("{vram_state}, {mb} МиБ"),
            None => vram_state,
        };
        Some(format!(
            "ядро: {} · профиль: {}\nмодель: {} · VRAM: {}\nданные: {}\nкоманд в реестре: {}",
            self.header.core,
            self.header.profile,
            self.header
                .model
                .clone()
                .unwrap_or_else(|| "не названа".to_string()),
            self.header.vram,
            self.header.data_dir,
            self.header.commands
        ))
    }

    /// Отправить просьбу модели.
    fn ask(&mut self, text: &str) {
        if self.pending.is_some() {
            self.status = "ядро ещё отвечает на прошлый запрос".to_string();
            return;
        }
        self.push(Role::User, text.to_string());
        self.status = "отправлено ядру".to_string();
        self.busy_since = Some(Instant::now());
        let daemon = Arc::clone(&self.daemon);
        let request = text.to_string();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let reply = daemon.call("send_command", json!({ "text": request, "voice": false }));
            let _ = sender.send(reply);
        });
        self.pending = Some(receiver);
    }

    /// Разобрать ввод: слэш-команда или просьба модели.
    fn submit(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input.clear();
        self.cursor = 0;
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
        let name = command.split_whitespace().next().unwrap_or_default();
        match name {
            "/help" => self.push(Role::System, HELP.to_string()),
            "/status" => {
                if self.pending.is_some() {
                    self.status = "ядро занято ответом; состояние покажу после него".to_string();
                } else if let Some(summary) = self.refresh_state() {
                    self.push(Role::System, summary);
                }
            }
            "/model" => {
                if self.pending.is_some() {
                    self.status = "ядро занято ответом".to_string();
                } else if self.refresh_state().is_some() {
                    let model = self
                        .header
                        .model
                        .clone()
                        .unwrap_or_else(|| "модель не названа ядром".to_string());
                    self.push(
                        Role::System,
                        format!(
                            "модель: {model}\nпрофиль: {}\nVRAM: {}",
                            self.header.profile, self.header.vram
                        ),
                    );
                }
            }
            "/clear" => {
                self.entries.clear();
                self.status = "лента очищена".to_string();
            }
            "/quit" | "/exit" => self.quit = true,
            other => self.push(
                Role::Error,
                format!("неизвестная команда {other}: список команд — /help"),
            ),
        }
    }

    /// Показать ответ ядра в ленте: текст, действия, источники.
    fn apply_reply(&mut self, reply: Reply) {
        let result = match reply {
            Ok(result) => result,
            Err(error) => {
                self.push(Role::Error, error);
                self.status = "ответа нет".to_string();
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
                self.push(Role::Error, format!("ошибка: {error}"));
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
            Some(ms) => format!("ответ получен за {ms} мс"),
            None if ok => "ответ получен".to_string(),
            None => "ответ получен с ошибкой".to_string(),
        };
        if !ok && result.get("text").is_none() && result.get("error").is_none() {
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

/// Что умеет каркас — без обещаний того, чего ещё нет.
pub(crate) const HELP: &str = "\
команды:
  /help     эта справка
  /status   состояние ядра (system_state)
  /model    модель, профиль и VRAM
  /clear    очистить ленту
  /quit     выйти (ядро останавливается)

ввод:
  обычный текст уходит ядру командой send_command;
  ответ, действия инструментов и источники печатаются в ленте.

пока не поддержано: потоковая выдача ответа, отмена запроса (Esc),
голосовой ввод и панели памяти/файлов/расписаний.";

impl App {
    /// Сколько идёт текущий запрос к ядру (для спиннера).
    pub(crate) fn busy(&self) -> Option<Duration> {
        self.busy_since.map(|started| started.elapsed())
    }
}
