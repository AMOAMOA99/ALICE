//! Словарь и порт журнала запроса (фаза 4).
//!
//! Зачем в слое 0. Журнал — это общая история запроса: что попросили, во
//! что запрос разложился, что разрешили, что сделали и чем кончилось. Пишут
//! в неё слои, которые не должны знать, где именно хранится база: модель и
//! инструменты (`ixi-ai`), цикл агента (`ixi-runtime`), оболочка
//! (`ixi-desktop-core`). Поэтому словарь и порт объявлены здесь, а
//! реализация (SQLite) живёт в `ixi-memory` — слое 1.
//!
//! Разделение «словарь внизу, хранилище вверху» — не украшение, а
//! требование слоёв: `ixi-core` не может зависеть от `ixi-memory` (цикл), а
//! `ixi-ai` не должен зависеть от базы ради записи одной строки.
//!
//! Что важно в устройстве:
//!
//! * **цепочка — это сеанс записи одного запроса.** Она ходит вместе с
//!   запросом и собирает его шаги в одну историю;
//! * **приёмника может не быть.** Журнал — свидетельство, а не условие
//!   работы: путь без базы (тест, проба, слой без хранилища) не должен
//!   падать из-за того, что писать некуда;
//! * **идентификатор цепочки подставляет цепочка.** Вызывающий не повторяет
//!   его в каждом вызове: одна забытая копия разорвала бы цепочку молча.

use std::sync::Arc;

use serde_json::Value;

/// Шаг цепочки запроса.
///
/// Порядок шагов предсказуем: запрос → план → решение → действие → проверка →
/// опыт → навык.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalKind {
    /// Запрос: что попросили (и откуда — из доверенного канала или нет).
    Request,
    /// План: во что запрос разложен.
    Plan,
    /// Решение: что выбрано и почему (включая отказ по разрешениям).
    Decision,
    /// Действие: вызов инструмента.
    Action,
    /// Проверка: чем закончилось и совпало ли с ожиданием.
    Verify,
    /// Опыт: что стоит запомнить на будущее.
    Experience,
    /// Навык: во что опыт превратился.
    Skill,
    /// Отзыв: как человек оценил ответ (явное «так» или «не так»).
    Feedback,
}

impl JournalKind {
    /// Имя шага (как оно лежит в базе).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Plan => "plan",
            Self::Decision => "decision",
            Self::Action => "action",
            Self::Verify => "verify",
            Self::Experience => "experience",
            Self::Skill => "skill",
            Self::Feedback => "feedback",
        }
    }

    /// Разбор имени шага.
    ///
    /// # Errors
    /// [`JournalError::UnknownKind`], если имя неизвестно: неизвестный шаг в
    /// журнале — это не «пусто», а данные, которые нельзя прочитать правильно.
    pub fn parse(value: &str) -> Result<Self, JournalError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "request" => Ok(Self::Request),
            "plan" => Ok(Self::Plan),
            "decision" => Ok(Self::Decision),
            "action" => Ok(Self::Action),
            "verify" => Ok(Self::Verify),
            "experience" => Ok(Self::Experience),
            "skill" => Ok(Self::Skill),
            "feedback" => Ok(Self::Feedback),
            other => Err(JournalError::UnknownKind(other.to_string())),
        }
    }

    /// Все шаги в порядке цепочки.
    pub fn all() -> [Self; 7] {
        [
            Self::Request,
            Self::Plan,
            Self::Decision,
            Self::Action,
            Self::Verify,
            Self::Experience,
            Self::Skill,
        ]
    }
}

/// Ошибка журнала запроса.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalError {
    /// Неизвестный шаг цепочки: данные нельзя прочитать правильно.
    UnknownKind(String),
    /// Домен памяти отключён пользователем — запись запрещена.
    Disabled,
    /// Хранилище ответило ошибкой.
    Storage(String),
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownKind(kind) => write!(formatter, "неизвестный шаг журнала '{kind}'"),
            Self::Disabled => write!(formatter, "журнал отключён пользователем"),
            Self::Storage(message) => write!(formatter, "журнал: {message}"),
        }
    }
}

impl std::error::Error for JournalError {}

/// Событие цепочки: что произошло.
///
/// Идентификатора цепочки здесь нет — его подставляет [`Chain`]. Иначе
/// вызывающий вынужден повторять его в каждом вызове, и одна забытая копия
/// разорвала бы цепочку молча.
#[derive(Debug, Clone)]
pub struct JournalNote<'a> {
    /// Шаг цепочки.
    pub kind: JournalKind,
    /// Кто: `user`, `agent`, `tool`, `policy`.
    pub actor: &'a str,
    /// О чём: имя инструмента, команда, файл.
    pub subject: &'a str,
    /// Чем кончилось: `ok`, `denied`, `failed`, `skipped`.
    pub status: &'a str,
    /// Происхождение данных: `trusted`, `untrusted`, `user_confirmed`.
    pub provenance: &'a str,
    /// Детали шага (JSON).
    pub payload: Value,
}

impl<'a> JournalNote<'a> {
    /// Событие с пустыми деталями.
    ///
    /// Короткая запись для шагов, у которых нет ничего сказать, кроме самого
    /// факта: «действие выполнено» — и всё.
    pub fn new(
        kind: JournalKind,
        actor: &'a str,
        subject: &'a str,
        status: &'a str,
        provenance: &'a str,
    ) -> Self {
        Self {
            kind,
            actor,
            subject,
            status,
            provenance,
            payload: Value::Null,
        }
    }

    /// Добавить детали к событию.
    #[must_use]
    pub fn with_payload(mut self, payload: Value) -> Self {
        self.payload = payload;
        self
    }
}

/// Порт записи в журнал запроса.
///
/// Реализация — в `ixi-memory`: там база. Порт объявлен здесь, чтобы
/// верхние слои писали в журнал, не зная, что под ним база, и не зависели от
/// неё.
pub trait JournalSink: Send + Sync {
    /// Записать событие в цепочку `chain`.
    ///
    /// # Errors
    /// Ошибка записи: домен отключён или хранилище ответило ошибкой.
    fn record(&self, chain: &str, note: &JournalNote<'_>) -> Result<(), JournalError>;
}

/// Цепочка журнала: идентификатор запроса и место записи.
///
/// Цепочка ходит вместе с запросом и собирает его шаги в одну историю.
/// Приёмника может не быть — тогда запись не идёт никуда, и это не ошибка.
#[derive(Clone)]
pub struct Chain {
    correlation_id: String,
    sink: Option<Arc<dyn JournalSink>>,
}

impl Chain {
    /// Цепочка с приёмником.
    pub fn new(correlation_id: impl Into<String>, sink: Arc<dyn JournalSink>) -> Self {
        Self {
            correlation_id: correlation_id.into(),
            sink: Some(sink),
        }
    }

    /// Цепочка без приёмника: запись не идёт никуда.
    pub fn detached() -> Self {
        Self {
            correlation_id: String::new(),
            sink: None,
        }
    }

    /// Идентификатор цепочки.
    pub fn correlation_id(&self) -> &str {
        &self.correlation_id
    }

    /// Есть ли приёмник: запись уйдёт в журнал.
    pub fn is_recorded(&self) -> bool {
        self.sink.is_some()
    }

    /// Записать событие в цепочку.
    ///
    /// # Errors
    /// Ошибка записи (домен отключён, хранилище ответило ошибкой). Вызывающий
    /// решает, что с ней делать: журнал — свидетельство, а не условие работы,
    /// поэтому чаще всего ошибка просто логируется.
    pub fn record(&self, note: &JournalNote<'_>) -> Result<(), JournalError> {
        match &self.sink {
            Some(sink) => sink.record(&self.correlation_id, note),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    /// Приёмник, который помнит всё записанное.
    #[derive(Default)]
    struct Recorder {
        events: Mutex<Vec<(String, JournalKind, String)>>,
    }

    impl JournalSink for Recorder {
        fn record(&self, chain: &str, note: &JournalNote<'_>) -> Result<(), JournalError> {
            let mut events = self.events.lock().expect("замок");
            events.push((chain.to_string(), note.kind, note.status.to_string()));
            Ok(())
        }
    }

    #[test]
    fn a_kind_is_read_back_by_its_name() {
        for kind in JournalKind::all() {
            assert_eq!(JournalKind::parse(kind.as_str()).unwrap(), kind);
        }
        // Неизвестный шаг — ошибка, а не догадка: иначе в цепочке появился бы
        // шаг, которого никто не ждёт.
        assert!(JournalKind::parse("выдумка").is_err());
    }

    #[test]
    fn a_chain_writes_to_its_sink_with_its_own_id() {
        let recorder = Arc::new(Recorder::default());
        let chain = Chain::new("chain-1", recorder.clone());
        assert!(chain.is_recorded());
        chain
            .record(&JournalNote::new(
                JournalKind::Request,
                "user",
                "привет",
                "ok",
                "trusted",
            ))
            .unwrap();
        let events = recorder.events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "chain-1");
        assert_eq!(events[0].1, JournalKind::Request);
    }

    #[test]
    fn a_detached_chain_writes_nowhere_and_does_not_fail() {
        // Путь без базы (тест, проба) не должен падать из-за того, что писать
        // некуда: журнал — свидетельство, а не условие работы.
        let chain = Chain::detached();
        assert!(!chain.is_recorded());
        assert!(chain.correlation_id().is_empty());
        assert!(chain
            .record(&JournalNote::new(
                JournalKind::Action,
                "tool",
                "screen.see",
                "ok",
                "trusted"
            ))
            .is_ok());
    }

    #[test]
    fn a_note_carries_its_details() {
        let note = JournalNote::new(JournalKind::Plan, "agent", "plan", "ok", "trusted")
            .with_payload(serde_json::json!({"steps": 2}));
        assert_eq!(note.payload["steps"], 2);
    }
}
