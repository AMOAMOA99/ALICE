//! Опыт: что IXI делает часто и с каким результатом.
//!
//! Запись опыта — это устойчивый паттерн и число его повторений. Достоверность
//! записи и правила обучения живут в [`crate::skill`], хранение — в
//! `ixi-memory`.

use serde::Serialize;

/// Запись опыта: один устойчивый паттерн и число его повторений.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceRecord {
    /// Идентификатор записи.
    pub id: i64,
    /// Класс: `task`, `task_sequence`, `error`, `strategy`.
    pub kind: String,
    /// Нормализованный ключ паттерна.
    pub key: String,
    /// Человекочитаемое описание.
    pub summary: String,
    /// Сколько раз паттерн повторён.
    pub count: i64,
    /// Первое наблюдение.
    pub first_seen_ms: i64,
    /// Последнее наблюдение.
    pub last_seen_ms: i64,
}

/// Сводка по опыту: итого и разбивка по классам.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceStats {
    /// Всего наблюдений (сумма счётчиков).
    pub total_observations: i64,
    /// Всего уникальных паттернов.
    pub total_patterns: i64,
    /// Разбивка по классам.
    pub by_kind: Vec<KindCount>,
}

/// Число паттернов и наблюдений одного класса.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindCount {
    /// Класс.
    pub kind: String,
    /// Число уникальных паттернов класса.
    pub patterns: i64,
    /// Суммарное число наблюдений класса.
    pub observations: i64,
}
