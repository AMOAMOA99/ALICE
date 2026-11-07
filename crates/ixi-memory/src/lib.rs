//! # ixi-memory — хранилище памяти и обучения (Этап 8)
//!
//! Крейт отвечает на вопрос «где это лежит», а не «что это значит». Домен
//! обучения — навыки, опыт, правила публикации, нарезка текста — живёт в
//! `ixi-learning`; здесь SQLite и только он.
//!
//! Граница проходит по SQL: всё, что требует запроса к базе, — здесь; всё,
//! что решается без базы (пригоден ли навык к публикации, засчитан ли
//! эксперимент, как режется текст), — там. Иначе правило проверялось бы
//! только вместе с файлом базы, а смена хранилища тянула бы за собой логику.
//!
//! Крейт реализует раздел XI спецификации IXI:
//!
//! - **Шаг 8.1. Хранилище** ([`db`]): SQLite (ADR-0003) — режим WAL,
//!   версионируемые миграции, проверка целостности при старте, резервные
//!   копии перед миграциями и по требованию, ограниченное число копий,
//!   восстановление с проверкой целостности.
//! - **Шаг 8.2. Краткосрочная память** ([`short_term`]): ограниченный
//!   контекст диалога и активной задачи с выбором релевантной части.
//! - **Шаг 8.3. Долговременная память** ([`long_term`]): записи с
//!   источником, временем создания, историей изменений и изменяемостью.
//! - **Шаг 8.4. Обучение на исправлениях** ([`corrections`]): фиксация
//!   исправления, область действия, проверка конфликтов, предложение
//!   правила, активация после разрешения, проверка поведения, отмена.
//! - **Шаг 8.5. Статистическое обучение** ([`stats`]): ранжирование
//!   инструментов и маршрутов, повторяющиеся задачи, оценка длительности.
//! - **Шаг 8.6. Оценка улучшений** ([`evaluation`]): контрольные примеры,
//!   точность, ложные срабатывания, ненужные уточнения; откат при ухудшении.
//! - **Шаг 8.7. Управление памятью** ([`management`]): просмотр, изменение,
//!   удаление, экспорт, импорт, отключение категорий.
//!
//! Критерий завершения этапа: Элис умеет сохранять предпочтения, учитывать
//! исправления и улучшать выбор инструментов без обязательного переобучения
//! большой модели. Все решения детерминированы; случайных изменений
//! поведения нет.

// Тесты проверяют поведение и паникуют намеренно: `unwrap` в тесте — это
// утверждение «здесь ошибки быть не может», а не обработка сбоя.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod clipboard_history;
pub mod conversation_history;
pub mod corrections;
pub mod db;
pub mod evaluation;
pub mod evolution_query;
pub mod experience;
pub mod facts;
pub mod feature_store;
pub mod feedback;
pub mod filesystem;
pub mod journal;
pub mod knowledge;
pub mod learning;
pub mod long_term;
pub mod management;
pub mod schedule_store;
pub mod search;
pub mod short_term;
pub mod stats;
pub mod vector;
pub mod wiki;

pub use corrections::{
    AdaptiveRule, Correction, CorrectionStatus, RuleConflict, RuleTestOutcome, CLARIFY_MARKER,
};
pub use db::{now_millis, DbError, Domain, MemoryDb, MAX_BACKUPS, SCHEMA_VERSION};
pub use journal::{
    new_correlation_id, JournalChain, JournalEntry, JournalError, JournalKind, JournalNote,
    JournalSink,
};
pub use long_term::{
    EntryChange, MemoryEntry, CATEGORIES, CATEGORY_ABBREVIATIONS, CATEGORY_APPS,
    CATEGORY_EXPERIENCE, CATEGORY_INTERACTION, CATEGORY_PREFERENCES, CATEGORY_PROJECTS,
    CATEGORY_RULES,
};
pub use management::{
    DedupGroup, DedupReport, DomainOverview, ImportMode, ImportReport, MemorySnapshot, Note,
    RetentionReport, SettingPair, SNAPSHOT_FORMAT,
};
pub use short_term::{ShortTermMemory, Turn, TurnRole};
pub use stats::{
    Ranked, RepeatedTask, Stat, TaskRecord, ToolResultRecord, SCOPE_SCENARIO, SCOPE_TOOL,
};

/// Единая память Элис: долговременное хранилище и краткосрочный контекст.
///
/// Объединяет [`MemoryDb`] и [`ShortTermMemory`] для удобства верхних слоёв
/// (планировщик, диспетчер задач).
pub struct Memory {
    db: MemoryDb,
    short_term: ShortTermMemory,
}

impl Memory {
    /// Создать память поверх открытой базы с лимитами краткосрочного
    /// контекста по умолчанию.
    pub fn new(db: MemoryDb) -> Self {
        Self {
            db,
            short_term: ShortTermMemory::default(),
        }
    }

    /// Краткосрочный контекст.
    pub fn short_term(&self) -> &ShortTermMemory {
        &self.short_term
    }

    /// Краткосрочный контекст (изменяемый).
    pub fn short_term_mut(&mut self) -> &mut ShortTermMemory {
        &mut self.short_term
    }

    /// Долговременное хранилище.
    pub fn db(&self) -> &MemoryDb {
        &self.db
    }

    /// Долговременное хранилище (потребление/восстановление).
    pub fn into_db(self) -> MemoryDb {
        self.db
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_facade_combines_short_and_long_term() {
        let mut memory = Memory::new(MemoryDb::open_in_memory().unwrap());
        memory
            .db()
            .remember(long_term::CATEGORY_PREFERENCES, "язык", "русский", "user")
            .unwrap();
        memory.short_term_mut().set_active_task(Some("task-1"));
        memory
            .short_term_mut()
            .push(TurnRole::User, "привет", Some("task-1"));
        assert_eq!(memory.short_term().len(), 1);
        assert_eq!(memory.short_term().active_task(), Some("task-1"));
        assert_eq!(
            memory
                .db()
                .recall(long_term::CATEGORY_PREFERENCES, "язык")
                .unwrap()
                .unwrap()
                .value,
            "русский"
        );
    }
}
