//! Память опыта компьютерного взаимодействия (Шаг 12.6.1.11).
//!
//! Сохраняются проверяемые сценарии (приложение, шаги, найденные элементы,
//! результат), **без** паролей, токенов и приватных документов. Перед
//! повторным использованием сценарий проверяется на актуальность; это не
//! «обучение нейросети», а повторное применение успешной стратегии.

use alice_memory::{MemoryDb, CATEGORY_EXPERIENCE};

use serde::{Deserialize, Serialize};

/// Сценарий взаимодействия.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Experience {
    /// Приложение/процесс.
    pub app: String,
    /// Последовательность шагов (инструмент + аргументы-шаблоны).
    pub steps: Vec<String>,
    /// Найденные элементы (роль/имя), без значений полей.
    pub elements: Vec<String>,
    /// Итог последнего выполнения.
    pub outcome: String,
    /// Ограничения/условия.
    pub constraints: Vec<String>,
    /// Версия схемы.
    pub schema: u32,
}

/// Текущая версия схемы опыта.
pub const EXPERIENCE_SCHEMA: u32 = 1;

impl Experience {
    /// Новый сценарий.
    pub fn new(app: impl Into<String>) -> Self {
        Self {
            app: app.into(),
            steps: Vec::new(),
            elements: Vec::new(),
            outcome: String::new(),
            constraints: Vec::new(),
            schema: EXPERIENCE_SCHEMA,
        }
    }

    /// Проверить, что запись не содержит секретов и валидна.
    pub fn validate(&self) -> Result<(), String> {
        if self.app.trim().is_empty() {
            return Err("приложение не указано".into());
        }
        if self.steps.is_empty() {
            return Err("сценарий без шагов".into());
        }
        if self.schema != EXPERIENCE_SCHEMA {
            return Err(format!("несовместимая версия схемы опыта: {}", self.schema));
        }
        for text in self
            .steps
            .iter()
            .chain(self.elements.iter())
            .chain(self.constraints.iter())
            .chain(std::iter::once(&self.outcome))
        {
            if contains_secret(text) {
                return Err("сценарий содержит похожее на секрет значение".into());
            }
        }
        Ok(())
    }

    /// Сериализовать для памяти.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Разобрать из памяти.
    pub fn from_json(value: &str) -> Result<Self, String> {
        serde_json::from_str(value).map_err(|error| format!("опыт: {error}"))
    }
}

/// Похоже ли значение на секрет (грубая, но безопасная проверка).
fn contains_secret(text: &str) -> bool {
    let lowered = text.to_lowercase();
    [
        "password", "passwd", "token", "api_key", "apikey", "secret", "bearer ",
    ]
    .iter()
    .any(|marker| lowered.contains(marker))
}

/// Сохранить опыт в память.
pub fn remember(db: &MemoryDb, experience: &Experience) -> Result<i64, String> {
    experience.validate()?;
    let key = format!("{}#{}", experience.app, experience.steps.join("|"));
    db.remember(CATEGORY_EXPERIENCE, &key, &experience.to_json(), "cae")
        .map_err(|error| error.to_string())
}

/// Найти опыт по приложению.
pub fn recall(db: &MemoryDb, app: &str) -> Result<Vec<Experience>, String> {
    let entries = db
        .entries(Some(CATEGORY_EXPERIENCE), false)
        .map_err(|error| error.to_string())?;
    let mut result = Vec::new();
    for entry in entries {
        if !entry.key.starts_with(app) {
            continue;
        }
        if let Ok(experience) = Experience::from_json(&entry.value) {
            if experience.validate().is_ok() {
                result.push(experience);
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

    fn experience() -> Experience {
        let mut value = Experience::new("notepad.exe");
        value.steps.push("app.open notepad".into());
        value.elements.push("Edit «Редактор текста»".into());
        value.outcome = "успех".into();
        value
    }

    #[test]
    fn valid_experience_is_saved_and_recalled() {
        let db = MemoryDb::open_in_memory().expect("память");
        let value = experience();
        remember(&db, &value).expect("сохранение");
        let found = recall(&db, "notepad").expect("поиск");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].app, "notepad.exe");
    }

    #[test]
    fn secrets_are_rejected() {
        let mut value = experience();
        value.outcome = "token=abc".into();
        assert!(value.validate().is_err());
        assert!(remember(&MemoryDb::open_in_memory().expect("память"), &value).is_err());
    }

    #[test]
    fn empty_or_wrong_schema_is_rejected() {
        let mut value = experience();
        value.steps.clear();
        assert!(value.validate().is_err());
        let mut value = experience();
        value.schema = 99;
        assert!(value.validate().is_err());
    }

    #[test]
    fn recall_returns_only_valid_entries() {
        let db = MemoryDb::open_in_memory().expect("память");
        let value = experience();
        remember(&db, &value).expect("сохранение");
        // Порча записи не должна возвращаться как опыт.
        let entries = db
            .entries(Some(CATEGORY_EXPERIENCE), false)
            .expect("записи");
        for entry in entries {
            db.update_entry(entry.id, "{broken", "test").expect("порча");
        }
        assert!(recall(&db, "notepad").expect("поиск").is_empty());
    }
}
