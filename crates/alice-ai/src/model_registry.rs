//! Мультимодельный профиль (addendum §23): учёт зарегистрированных моделей, их
//! назначения и измеренных результатов. Выбор исполнителя — по сложности задачи
//! и подтверждённой надёжности, а не «по заявленным возможностям» (они не
//! считаются подтверждёнными без проверок).

use std::collections::BTreeMap;

/// Класс сложности задачи.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TaskClass {
    /// Тривиальная задача: короткий ответ, без инструментов.
    Trivial,
    /// Действие: выбор и вызов инструмента.
    Action,
    /// Сложная задача: планирование на несколько шагов.
    Hard,
}

/// Роль модели.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelRole {
    /// Быстрая модель для рутины и классификации.
    Fast,
    /// Основная рабочая модель.
    Workhorse,
    /// Тяжёлая модель для сложных задач.
    Heavy,
}

/// Измеренный профиль модели.
#[derive(Debug, Clone)]
pub struct ModelProfile {
    /// Идентификатор модели (имя файла или алиас провайдера).
    pub id: String,
    /// Роль в маршрутизации.
    pub role: ModelRole,
    /// Число успешных попыток по классу.
    pub successes: BTreeMap<TaskClass, u64>,
    /// Все попытки по классу.
    pub attempts: BTreeMap<TaskClass, u64>,
    /// Измеренный TTFT, мс (None — ещё не мерен).
    pub ttft_ms: Option<u64>,
}

impl ModelProfile {
    /// Профиль без измерений: попыток нет, TTFT неизвестен.
    pub fn new(id: impl Into<String>, role: ModelRole) -> Self {
        Self {
            id: id.into(),
            role,
            successes: BTreeMap::new(),
            attempts: BTreeMap::new(),
            ttft_ms: None,
        }
    }

    /// Надёжность по классу: доля успехов (0..=1) или None, если нет попыток.
    pub fn reliability(&self, class: TaskClass) -> Option<f64> {
        let attempts = *self.attempts.get(&class)?;
        if attempts == 0 {
            return None;
        }
        let successes = *self.successes.get(&class).unwrap_or(&0);
        Some(successes as f64 / attempts as f64)
    }

    /// Зафиксировать результат попытки.
    pub fn record(&mut self, class: TaskClass, success: bool) {
        *self.attempts.entry(class).or_insert(0) += 1;
        if success {
            *self.successes.entry(class).or_insert(0) += 1;
        }
    }
}

/// Реестр моделей и выбор исполнителя.
#[derive(Debug, Clone, Default)]
pub struct ModelRegistry {
    /// Профили моделей по идентификатору.
    pub models: BTreeMap<String, ModelProfile>,
}

impl ModelRegistry {
    /// Зарегистрировать модель; дубликат по `id` отклоняется.
    ///
    /// # Errors
    /// Модель с таким `id` уже зарегистрирована.
    pub fn register(&mut self, profile: ModelProfile) -> Result<(), String> {
        if self.models.contains_key(&profile.id) {
            return Err(format!("модель уже зарегистрирована: {}", profile.id));
        }
        self.models.insert(profile.id.clone(), profile);
        Ok(())
    }

    /// Выбрать модель по классу задачи.
    ///
    /// Быстрая у главная, если её надёжность по классу подтверждена и не хуже
    /// порога. Иначе — следующая по тяжести. Без попыток предпочитаем тяжёлую
    /// для `Hard`, лёгкую для остальных.
    pub fn choose(&self, class: TaskClass, min_reliability: f64) -> Option<String> {
        let order = match class {
            TaskClass::Trivial => [ModelRole::Fast, ModelRole::Workhorse, ModelRole::Heavy],
            TaskClass::Action => [ModelRole::Workhorse, ModelRole::Heavy, ModelRole::Fast],
            TaskClass::Hard => [ModelRole::Heavy, ModelRole::Workhorse, ModelRole::Fast],
        };
        for role in order {
            // Сначала кандидаты с измеренной надёжностью ≥ порога.
            let mut best: Option<String> = None;
            for (id, profile) in &self.models {
                if profile.role != role {
                    continue;
                }
                if let Some(rate) = profile.reliability(class) {
                    if rate >= min_reliability {
                        best = Some(id.clone());
                    }
                } else if best.is_none() {
                    // Нет попыток: считаем допустимым кандидатом по роли.
                    best = Some(id.clone());
                }
            }
            if best.is_some() {
                return best;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> ModelRegistry {
        let mut r = ModelRegistry::default();
        r.register(ModelProfile::new("fast", ModelRole::Fast))
            .unwrap();
        r.register(ModelProfile::new("heavy", ModelRole::Heavy))
            .unwrap();
        r
    }

    #[test]
    fn trivial_prefers_fast_with_measured_reliability() {
        let mut r = registry();
        r.models
            .get_mut("fast")
            .unwrap()
            .record(TaskClass::Trivial, true);
        r.models
            .get_mut("fast")
            .unwrap()
            .record(TaskClass::Trivial, true);
        r.models
            .get_mut("heavy")
            .unwrap()
            .record(TaskClass::Trivial, true);
        assert_eq!(r.choose(TaskClass::Trivial, 0.8).as_deref(), Some("fast"));
    }

    #[test]
    fn hard_prefers_heavy() {
        let r = registry();
        assert_eq!(r.choose(TaskClass::Hard, 0.8).as_deref(), Some("heavy"));
    }

    #[test]
    fn unreliable_fast_is_not_chosen_for_trivial() {
        let mut r = registry();
        // fast дважды провалился на простом — лёгкая не подходит.
        r.models
            .get_mut("fast")
            .unwrap()
            .record(TaskClass::Trivial, false);
        r.models
            .get_mut("fast")
            .unwrap()
            .record(TaskClass::Trivial, false);
        r.models
            .get_mut("heavy")
            .unwrap()
            .record(TaskClass::Trivial, true);
        assert_eq!(r.choose(TaskClass::Trivial, 0.8).as_deref(), Some("heavy"));
    }

    #[test]
    fn declared_capabilities_are_not_proof() {
        // Роль — это назначение, а не подтверждение: без попыток выбираем по
        // роли, но это не «заявлено = работает».
        let r = registry();
        assert_eq!(r.choose(TaskClass::Trivial, 0.8).as_deref(), Some("fast"));
    }

    #[test]
    fn action_maps_to_workhorse_route() {
        let mut r = ModelRegistry::default();
        r.register(ModelProfile::new("w", ModelRole::Workhorse))
            .unwrap();
        r.register(ModelProfile::new("fast", ModelRole::Fast))
            .unwrap();
        assert_eq!(r.choose(TaskClass::Action, 0.6).as_deref(), Some("w"));
    }
}
