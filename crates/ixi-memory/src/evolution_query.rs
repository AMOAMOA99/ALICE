//! Срез данных Evolution Engine для интерфейса (addendum §17): агрегация
//! профиля, графа навыков и квестов из персистентного хранилища. Никакой
//! логики принятия решений здесь нет — только честный снимок для панели.

use crate::db::{DbError, MemoryDb};
use ixi_learning::evolution::{Dimension, Mastery, SkillGraph, SkillNode};

/// Текущее значение направления.
#[derive(Debug, Clone)]
pub struct DimensionView {
    /// Направление компетентности.
    pub dimension: Dimension,
    /// Последнее значение (0..=1); `None`, если замеров не было.
    pub value: Option<f64>,
    /// Суммарное число испытаний по направлению.
    pub trials: u64,
}

/// Мастерство навыка для панели.
#[derive(Debug, Clone)]
pub struct SkillView {
    /// Идентификатор навыка.
    pub id: String,
    /// Производный уровень мастерства.
    pub mastery: Mastery,
    /// Успешные испытания.
    pub successful_trials: u64,
    /// Все испытания.
    pub total_trials: u64,
    /// Зависимости, которые ещё не освоены.
    pub missing_dependencies: Vec<String>,
}

/// Квест для панели.
#[derive(Debug, Clone)]
pub struct QuestView {
    /// Идентификатор квеста.
    pub id: String,
    /// Цель квеста.
    pub goal: String,
    /// Статус в виде строки для интерфейса.
    pub status: String,
    /// Недостающие компетенции, мешающие старту.
    pub missing_skills: Vec<String>,
}

/// Полный снимок Evolution Engine.
#[derive(Debug, Clone, Default)]
pub struct EvolutionSnapshot {
    /// Общая оценка развития (0..=1).
    pub overall: f64,
    /// Значения по направлениям.
    pub dimensions: Vec<DimensionView>,
    /// Навыки с мастерством.
    pub skills: Vec<SkillView>,
    /// Квесты.
    pub quests: Vec<QuestView>,
}

impl EvolutionSnapshot {
    /// Число освоенных навыков.
    pub fn acquired_skills(&self) -> usize {
        self.skills
            .iter()
            .filter(|s| s.mastery >= Mastery::Practiced)
            .count()
    }
}

/// Собрать снимок из хранилища.
pub fn snapshot(db: &MemoryDb) -> Result<EvolutionSnapshot, DbError> {
    // Профиль.
    let samples = db.profile_samples()?;
    let mut by_dim: std::collections::BTreeMap<Dimension, Vec<(f64, u64)>> = Default::default();
    for (dim_str, value, _method, trials, _unc, _at) in samples {
        // Парсим только известные направления; неизвестное игнорируем.
        let dim = match dim_str.as_str() {
            "progress" => Dimension::Progress,
            "competence" => Dimension::Competence,
            "reliability" => Dimension::Reliability,
            "transfer" => Dimension::Transfer,
            "planning" => Dimension::Planning,
            "resilience" => Dimension::Resilience,
            "recovery" => Dimension::Recovery,
            "efficiency" => Dimension::Efficiency,
            "memory" => Dimension::Memory,
            "autonomy" => Dimension::Autonomy,
            _ => continue,
        };
        by_dim.entry(dim).or_default().push((value, trials));
    }
    let dimensions: Vec<DimensionView> = by_dim
        .into_iter()
        .map(|(dimension, mut history)| {
            history.sort_by_key(|entry| entry.1);
            let value = history.last().map(|(v, _)| *v);
            let trials = history.iter().map(|(_, t)| *t).sum();
            DimensionView {
                dimension,
                value,
                trials,
            }
        })
        .collect();
    let overall = if dimensions.is_empty() {
        0.0
    } else {
        let sum: f64 = dimensions.iter().filter_map(|d| d.value).sum();
        sum / dimensions.len() as f64
    };

    // Граф навыков.
    let mut graph = SkillGraph::default();
    // Собираем узлы: сначала все id, затем зависимости (которые могут
    // регистрироваться в любом порядке).
    let mut ids: Vec<String> = Vec::new();
    let mut raw: Vec<(String, Vec<String>, u64, u64)> = Vec::new();
    load_skill_ids(db, &mut ids, &mut raw)?;

    for (id, deps, ok, total) in raw {
        let mut node = SkillNode::new(id.clone());
        for dep in deps {
            node.dependencies.insert(dep);
        }
        for _ in 0..ok {
            node.record_trial(true);
        }
        for _ in 0..(total.saturating_sub(ok)) {
            node.record_trial(false);
        }
        if graph.register(node).is_err() {
            // Цикл/дубликат — пропускаем, не роняем весь снимок.
        }
    }

    let mut skills: Vec<SkillView> = Vec::new();
    for (id, node) in &graph.nodes {
        let missing_dependencies = node
            .dependencies
            .iter()
            .filter(|dep| graph.get(dep).map(|n| !n.acquired(&graph)).unwrap_or(true))
            .cloned()
            .collect();
        skills.push(SkillView {
            id: id.clone(),
            mastery: node.mastery(),
            successful_trials: node.successful_trials,
            total_trials: node.total_trials,
            missing_dependencies,
        });
    }
    skills.sort_by(|a, b| a.id.cmp(&b.id));

    // Квесты.
    let mut quests = Vec::new();
    load_quests(db, &mut quests, &graph)?;

    Ok(EvolutionSnapshot {
        overall,
        dimensions,
        skills,
        quests,
    })
}

fn load_skill_ids(
    db: &MemoryDb,
    _ids: &mut Vec<String>,
    raw: &mut Vec<(String, Vec<String>, u64, u64)>,
) -> Result<(), DbError> {
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "SELECT skill_id, dependencies, successful_trials, total_trials
         FROM evolution_skill_nodes",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)? as u64,
            row.get::<_, i64>(3)? as u64,
        ))
    })?;
    for row in rows {
        let (id, deps_json, ok, total) = row?;
        let deps: Vec<String> =
            serde_json::from_str(&deps_json).map_err(|e| DbError::Logic(format!("json: {e}")))?;
        raw.push((id, deps, ok, total));
    }
    Ok(())
}

fn load_quests(
    db: &MemoryDb,
    quests: &mut Vec<QuestView>,
    graph: &SkillGraph,
) -> Result<(), DbError> {
    let conn = db.lock();
    let mut stmt =
        conn.prepare("SELECT quest_id, goal, required_skills, status FROM evolution_quests")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    for row in rows {
        let (id, goal, skills_json, status) = row?;
        let required: Vec<String> =
            serde_json::from_str(&skills_json).map_err(|e| DbError::Logic(format!("json: {e}")))?;
        let missing_skills = graph.missing_for(&required);
        quests.push(QuestView {
            id,
            goal,
            status,
            missing_skills,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::MemoryDb;

    #[test]
    fn snapshot_aggregates_empty_state() {
        let db = MemoryDb::open_in_memory().unwrap();
        let s = snapshot(&db).unwrap();
        assert_eq!(s.overall, 0.0);
        assert!(s.dimensions.is_empty());
        assert!(s.skills.is_empty());
        assert!(s.quests.is_empty());
    }

    #[test]
    fn snapshot_reads_seeded_profile_and_skills() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.record_profile_sample("reliability", 0.8, "тест", 4, 0.1)
            .unwrap();
        db.record_profile_sample("efficiency", 0.6, "тест", 2, 0.2)
            .unwrap();
        db.upsert_skill_node("a", &[], 6, 6).unwrap();
        db.upsert_skill_node("b", &["a".to_string()], 5, 6).unwrap();
        db.save_quest("q", "цель", &["b".to_string()], &[], &[], "active")
            .unwrap();

        let s = snapshot(&db).unwrap();
        assert_eq!(s.dimensions.len(), 2);
        assert!((s.overall - 0.7).abs() < 1e-9);
        assert_eq!(s.acquired_skills(), 2);
        assert_eq!(s.quests.len(), 1);
        assert!(s.quests[0].missing_skills.is_empty());
    }
}
