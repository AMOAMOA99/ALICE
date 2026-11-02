//! Каталог намерений и соответствие инструментам v1 (Этап 5).
//!
//! Каталог детерминирован и не требует модели: он связывает слова-признаки
//! с намерениями, типами задач, рисками и инструментами.

use ixi_tasks::RiskLevel;

use crate::intent::{IntentSpec, Slot, TaskType};

/// Каталог поддерживаемых намерений.
#[derive(Debug, Clone)]
pub struct IntentCatalog {
    specs: Vec<IntentSpec>,
}

impl IntentCatalog {
    /// Создать каталог из перечня намерений.
    pub fn new(specs: Vec<IntentSpec>) -> Self {
        Self { specs }
    }

    /// Пустой каталог.
    pub fn empty() -> Self {
        Self { specs: Vec::new() }
    }

    /// Каталог намерений, соответствующий базовым инструментам v1
    /// (`ixi-tools`, Шаг 5.2) плюс опасные сценарии, требующие
    /// подтверждения (удаление, отправка).
    pub fn builtin() -> Self {
        let specs = vec![
            IntentSpec::new(
                "time.get",
                TaskType::Question,
                Some("time.get"),
                &[
                    "время",
                    "час",
                    "часы",
                    "дата",
                    "число",
                    "сегодня",
                    "time",
                    "date",
                ],
                vec![],
                RiskLevel::Low,
                "Сообщить текущее время или дату",
            ),
            IntentSpec::new(
                "sys.info",
                TaskType::Question,
                Some("sys.info"),
                &[
                    "система",
                    "память",
                    "озу",
                    "процессор",
                    "cpu",
                    "диск",
                    "загрузка",
                    "system",
                    "info",
                ],
                vec![],
                RiskLevel::Low,
                "Сообщить состояние системы",
            ),
            IntentSpec::new(
                "proc.list",
                TaskType::Question,
                Some("proc.list"),
                &["процессы", "процесс", "задачи", "process", "processes"],
                vec![],
                RiskLevel::Low,
                "Показать список процессов",
            ),
            IntentSpec::new(
                "app.open",
                TaskType::SystemControl,
                Some("app.open"),
                &[
                    "открой",
                    "запусти",
                    "включи",
                    "стартуй",
                    "приложение",
                    "программа",
                    "open",
                    "launch",
                    "start",
                ],
                vec![Slot::new(
                    "app",
                    &[
                        "браузер",
                        "почта",
                        "калькулятор",
                        "блокнот",
                        "проводник",
                        "app",
                    ],
                    "Какое приложение открыть?",
                )],
                RiskLevel::Medium,
                "Открыть приложение",
            ),
            IntentSpec::new(
                "url.open",
                TaskType::SystemControl,
                Some("url.open"),
                &[
                    "сайт",
                    "ссылка",
                    "страница",
                    "url",
                    "перейди",
                    "открой сайт",
                ],
                vec![Slot::new(
                    "url",
                    &["http", "https", "www", "сайт", "ссылка"],
                    "Какую ссылку открыть?",
                )],
                RiskLevel::Medium,
                "Открыть ссылку в браузере",
            ),
            IntentSpec::new(
                "file.find",
                TaskType::Search,
                Some("file.find"),
                &["найди", "поиск", "ищи", "папка", "find", "search"],
                vec![Slot::new(
                    "query",
                    &["файл", "папка", "документ", "имя"],
                    "Что именно найти?",
                )],
                RiskLevel::Low,
                "Найти файл",
            ),
            IntentSpec::new(
                "doc.read",
                TaskType::Search,
                Some("doc.read"),
                &["прочитай", "прочти", "документ", "текст", "doc", "read"],
                vec![Slot::new(
                    "path",
                    &["путь", "txt", "pdf"],
                    "Какой документ прочитать?",
                )],
                RiskLevel::Low,
                "Прочитать документ",
            ),
            IntentSpec::new(
                "note.create",
                TaskType::Capture,
                Some("note.create"),
                &[
                    "запиши",
                    "заметка",
                    "заметку",
                    "запомни",
                    "сохрани",
                    "note",
                    "remember",
                ],
                vec![Slot::new(
                    "text",
                    &["текст", "заметка", "что", "содержание"],
                    "Что записать в заметку?",
                )],
                RiskLevel::Medium,
                "Создать заметку",
            ),
            IntentSpec::new(
                "volume.set",
                TaskType::SystemControl,
                Some("volume.set"),
                &["громкость", "звук", "тише", "громче", "volume", "sound"],
                vec![Slot::new(
                    "level",
                    &["процент", "уровень", "на", "до"],
                    "На какой уровень установить громкость?",
                )],
                RiskLevel::Medium,
                "Изменить громкость",
            ),
            IntentSpec::new(
                "file.write",
                TaskType::Capture,
                Some("file.write"),
                &[
                    "запиши в файл",
                    "сохрани в файл",
                    "записать в файл",
                    "сохранить в файл",
                    "write to file",
                    "save to file",
                ],
                vec![
                    Slot::new("path", &["файл", "путь", "txt"], "Куда записать?"),
                    Slot::new("content", &["текст", "что", "содержание"], "Что записать?"),
                ],
                RiskLevel::Medium,
                "Записать текст в файл",
            ),
            IntentSpec::new(
                "file.delete",
                TaskType::SystemControl,
                None,
                &["удали", "удалить", "стереть", "delete", "remove"],
                vec![Slot::new(
                    "path",
                    &["файл", "папка", "путь"],
                    "Что именно удалить?",
                )],
                RiskLevel::High,
                "Удалить файл (необратимо, требует подтверждения)",
            ),
            IntentSpec::new(
                "message.send",
                TaskType::Communication,
                None,
                &[
                    "отправь",
                    "напиши",
                    "сообщение",
                    "сообщи",
                    "send",
                    "message",
                ],
                vec![
                    Slot::new(
                        "recipient",
                        &["кому", "контакт", "адрес"],
                        "Кому отправить?",
                    ),
                    Slot::new("text", &["текст", "что"], "Что отправить?"),
                ],
                RiskLevel::High,
                "Отправить сообщение (внешнее действие, требует подтверждения)",
            ),
        ];
        Self::new(specs)
    }

    /// Все намерения каталога.
    pub fn specs(&self) -> &[IntentSpec] {
        &self.specs
    }

    /// Найти намерение по имени.
    pub fn find(&self, name: &str) -> Option<&IntentSpec> {
        self.specs.iter().find(|s| s.name == name)
    }

    /// Число намерений.
    pub fn len(&self) -> usize {
        self.specs.len()
    }

    /// Пуст ли каталог.
    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }

    /// Добавить намерение (расширяемость без правки движка).
    pub fn add(&mut self, spec: IntentSpec) {
        self.specs.push(spec);
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn builtin_catalog_has_unique_names_and_tools() {
        let catalog = IntentCatalog::builtin();
        assert!(catalog.len() >= 9);
        let mut names: Vec<&str> = catalog.specs().iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        let before = names.len();
        names.dedup();
        assert_eq!(before, names.len(), "имена намерений уникальны");
        assert!(catalog.find("app.open").is_some());
        assert!(catalog.find("missing").is_none());
    }

    #[test]
    fn dangerous_intents_have_no_tool_and_high_risk() {
        let catalog = IntentCatalog::builtin();
        for name in ["file.delete", "message.send"] {
            let spec = catalog.find(name).unwrap();
            assert_eq!(spec.risk, RiskLevel::High);
            assert!(spec.tool.is_none(), "опасные сценарии без инструмента v1");
        }
    }
}
