//! Динамические специализации (addendum §15): объединение навыков в
//! специализации по повторяющимся классам задач, востребованным комбинациям,
//! новым инструментам и подтверждённым процедурам. Специализация не даёт
//! автоматически новых привилегий — только группирует компетенции.

use crate::evolution::Mastery;
use crate::evolution::SkillGraph;

/// Статус специализации.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecializationStatus {
    /// Формируется (кандидат).
    Proposed,
    /// Активна.
    Active,
    /// Удалена/неактивна.
    Retired,
}

/// Специализация.
#[derive(Debug, Clone)]
pub struct Specialization {
    /// Идентификатор специализации.
    pub id: String,
    /// Название для пользователя.
    pub title: String,
    /// Назначение.
    pub purpose: String,
    /// Необходимые навыки.
    pub required_skills: Vec<String>,
    /// Текущий статус.
    pub status: SpecializationStatus,
    /// Версия описания: меняется при пересмотре состава навыков.
    pub version: u32,
}

impl Specialization {
    /// Предложить специализацию: статус `Proposed`, версия 1.
    pub fn propose(
        id: impl Into<String>,
        title: impl Into<String>,
        purpose: impl Into<String>,
        required_skills: Vec<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            purpose: purpose.into(),
            required_skills,
            status: SpecializationStatus::Proposed,
            version: 1,
        }
    }

    /// Активировать, только если все навыки освоены.
    pub fn activate(&mut self, graph: &SkillGraph) -> Result<(), String> {
        let missing: Vec<String> = self
            .required_skills
            .iter()
            .filter(|skill| {
                graph
                    .get(skill)
                    .map(|node| node.mastery() < Mastery::Practiced)
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(format!("не хватает навыков: {}", missing.join(", ")));
        }
        self.status = SpecializationStatus::Active;
        Ok(())
    }
}

/// Параметры предложения специализаций.
#[derive(Debug, Clone, Copy)]
pub struct SpecializationParams {
    /// Минимум навыков в специализации.
    pub min_skills: usize,
}

impl Default for SpecializationParams {
    fn default() -> Self {
        Self { min_skills: 2 }
    }
}

/// Реестр специализаций.
#[derive(Debug, Clone)]
pub struct SpecializationRegistry {
    /// Все известные специализации.
    pub items: Vec<Specialization>,
    /// Параметры предложения.
    pub params: SpecializationParams,
}

impl Default for SpecializationRegistry {
    fn default() -> Self {
        Self::new(SpecializationParams::default())
    }
}

impl SpecializationRegistry {
    /// Пустой реестр с заданными параметрами.
    pub fn new(params: SpecializationParams) -> Self {
        Self {
            items: Vec::new(),
            params,
        }
    }

    /// Добавить специализацию; дубликат по `id` отклоняется.
    ///
    /// # Errors
    /// Специализация с таким `id` уже зарегистрирована.
    pub fn add(&mut self, spec: Specialization) -> Result<(), String> {
        if self.items.iter().any(|s| s.id == spec.id) {
            return Err(format!("специализация уже есть: {}", spec.id));
        }
        self.items.push(spec);
        Ok(())
    }

    /// Перевести специализацию в статус `Retired`.
    ///
    /// # Errors
    /// Специализации с таким `id` нет.
    pub fn retire(&mut self, id: &str) -> Result<(), String> {
        let item = self
            .items
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| "нет специализации".to_string())?;
        item.status = SpecializationStatus::Retired;
        Ok(())
    }

    /// Предложить специализацию из набора освоенных навыков (комбинация).
    pub fn propose_from(&mut self, skills: &[String], title: &str, purpose: &str) {
        if skills.len() < self.params.min_skills {
            return;
        }
        let id = format!("spec-{}", skills.join("+"));
        if self.items.iter().any(|s| s.id == id) {
            return;
        }
        let spec = Specialization::propose(id, title, purpose, skills.to_vec());
        let _ = self.add(spec);
    }

    /// Активные специализации.
    pub fn active(&self) -> Vec<&Specialization> {
        self.items
            .iter()
            .filter(|s| s.status == SpecializationStatus::Active)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evolution::SkillNode;

    fn trained_graph(skills: &[&str]) -> SkillGraph {
        let mut graph = SkillGraph::default();
        for skill in skills {
            let mut node = SkillNode::new(*skill);
            for _ in 0..6 {
                node.record_trial(true);
            }
            graph.register(node).unwrap();
        }
        graph
    }

    #[test]
    fn requires_skills_before_activation() {
        let graph = trained_graph(&["a"]);
        let mut spec = Specialization::propose("s", "S", "p", vec!["b".to_string()]);
        assert!(spec.activate(&graph).is_err());
        assert_eq!(spec.status, SpecializationStatus::Proposed);
    }

    #[test]
    fn activates_when_all_skills_acquired() {
        let graph = trained_graph(&["a", "b"]);
        let mut spec =
            Specialization::propose("s", "S", "p", vec!["a".to_string(), "b".to_string()]);
        spec.activate(&graph).unwrap();
        assert_eq!(spec.status, SpecializationStatus::Active);
    }

    #[test]
    fn propose_requires_minimum_and_no_duplicates() {
        let mut registry = SpecializationRegistry::default();
        registry.propose_from(&["only".to_string()], "T", "p");
        assert!(registry.items.is_empty());
        registry.propose_from(&["a".to_string(), "b".to_string()], "AB", "p");
        registry.propose_from(&["a".to_string(), "b".to_string()], "AB", "p");
        assert_eq!(registry.items.len(), 1);
    }

    #[test]
    fn retire_marks_inactive() {
        let mut registry = SpecializationRegistry::default();
        registry
            .add(Specialization::propose("s", "S", "p", vec![]))
            .unwrap();
        registry.retire("s").unwrap();
        assert!(registry.active().is_empty());
    }
}
