//! # ixi-learning — домен обучения (Фаза 4)
//!
//! Крейт отвечает на вопрос «что IXI умеет и как это проверено»:
//!
//! - **навыки и качество** ([`skill`]): достоверность записи, эксперимент
//!   с подтверждённым выигрышем, навык, который публикуется только после
//!   тестов;
//! - **опыт** ([`experience`]): повторяющиеся наблюдения и их счётчики;
//! - **отзыв** ([`feedback`]): явная оценка человека — единственный источник
//!   достоверности `Fact`;
//! - **источники и чанки** ([`source`]): откуда берутся знания и как текст
//!   режется на части;
//! - **оценка правил** ([`evaluation`]): метрики на контрольных примерах и
//!   честный откат при ухудшении;
//! - **эволюция** ([`evolution`], [`evolution_lab`], [`orchestrator`],
//!   [`quest_engine`], [`adaptive`], [`composition`], [`specializations`],
//!   [`economy`]): граф навыков, квесты, XP и политика допуска;
//! - **граф знаний** ([`knowledge`]): сущности, связи и упоминания, с
//!   уровнем добычи у каждой связи.
//!
//! # Граница
//!
//! Здесь нет SQL и нет базы: крейт ничего не хранит. Хранение — в
//! `ixi-memory`. Поэтому правила обучения проверяются без базы, и смена
//! хранилища не трогает домен.
//!
//! Граница проверяется структурно, а не обещанием: инвариант в
//! `ixi-contract` не даёт этому крейту обзавестись SQLite, а слои — зависеть
//! от хранилища. Пока домену не нужно читать данные, портов нет: объявленный
//! «на будущее» порт без единого потребителя — это место, где граница
//! выглядит проведённой, но не проверена. Порты появятся вместе с первой
//! функцией, которой понадобится чужая таблица.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod adaptive;
pub mod composition;
pub mod economy;
pub mod evaluation;
pub mod evolution;
pub mod evolution_lab;
pub mod experience;
pub mod feedback;
pub mod knowledge;
pub mod orchestrator;
pub mod quest_engine;
pub mod skill;
pub mod source;
pub mod specializations;
pub mod xp;

pub use evaluation::{ControlCase, Evaluation, RollbackOutcome, VersionComparison};
pub use experience::{ExperienceRecord, ExperienceStats, KindCount};
pub use feedback::{Feedback, Verdict};
pub use knowledge::{
    entity_id, extract, Entity, EntityKind, Hop, KnowledgeGraph, Mention, Relation, RelationKind,
    Tier,
};
pub use skill::{
    Experiment, ExperimentDecision, QualityRecord, Skill, SkillStatus, TrainingCandidate,
    TrainingSample, Trust, MIN_SEQUENCE_REPEATS,
};
pub use source::{LearningChunk, LearningSource, SourceIndexReport};
pub use xp::{
    Mastery, MasteryChange, MigrationReport, XpModel, XpTally, CURRENT_VERSION, LEVEL_STEP,
};
