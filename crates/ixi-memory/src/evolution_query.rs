//! Срез данных Evolution Engine для интерфейса (addendum §17): агрегация
//! профиля, графа навыков и квестов из персистентного хранилища. Никакой
//! логики принятия решений здесь нет — только честный снимок для панели.

use crate::db::{DbError, MemoryDb};
use ixi_learning::evolution::{
    Dimension, DimensionSample, EvolutionProfile, Mastery, SkillGraph, SkillNode,
};
use ixi_learning::xp::{MigrationReport, XpModel};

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
#[derive(Debug, Clone)]
pub struct EvolutionSnapshot {
    /// Общая оценка развития (0..=1).
    pub overall: f64,
    /// Версия методики, по которой посчитаны оценки.
    pub xp_model: u16,
    /// С какой версии пересчитали при загрузке (если пересчитывали).
    pub migrated_from: Option<u16>,
    /// Значения по направлениям.
    pub dimensions: Vec<DimensionView>,
    /// Навыки с мастерством.
    pub skills: Vec<SkillView>,
    /// Квесты.
    pub quests: Vec<QuestView>,
}

impl Default for EvolutionSnapshot {
    fn default() -> Self {
        // Пустой снимок считается по текущей методике, а не по «нулевой»:
        // версия 0 не существует, и показывать её значило бы врать.
        Self {
            overall: 0.0,
            xp_model: XpModel::CURRENT.version(),
            migrated_from: None,
            dimensions: Vec::new(),
            skills: Vec::new(),
            quests: Vec::new(),
        }
    }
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
///
/// Единственное место, где чтение пишет: если база записана другой версией
/// методики, выводы пересчитываются и версия ставится заново. Сырьё при этом
/// не трогается — меняется только то, что из него следует.
///
/// # Errors
/// Версия методики в базе новее этой сборки или не число.
pub fn snapshot(db: &MemoryDb) -> Result<EvolutionSnapshot, DbError> {
    // Профиль: сырьё как есть. Никаких выводов здесь — их делает методика.
    let mut profile = EvolutionProfile::default();
    for (dim_str, value, method, trials, uncertainty, at) in db.profile_samples()? {
        // Парсим только известные направления; неизвестное игнорируем.
        let Some(dimension) = parse_dimension(&dim_str) else {
            continue;
        };
        profile.record(
            dimension,
            DimensionSample {
                value,
                method,
                trials,
                uncertainty,
                at,
            },
        );
    }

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

    // Методика: какой версией записана база и надо ли пересчитать выводы.
    let (model, migration) = ensure_model(db, &profile, &graph)?;

    let dimensions: Vec<DimensionView> = profile
        .dimensions
        .iter()
        .map(|(dimension, samples)| DimensionView {
            dimension: *dimension,
            value: model.dimension_value(samples),
            trials: samples.iter().map(|sample| sample.trials).sum(),
        })
        .collect();
    let overall = model.overall(&profile);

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
        xp_model: model.version(),
        migrated_from: migration.map(|report| report.from),
        dimensions,
        skills,
        quests,
    })
}

/// Ключ настройки, в которой записана версия методики.
const XP_MODEL_SETTING: &str = "xp_model_version";

/// Привести хранилище к текущей методике.
///
/// Сырьё не переписывается — пересчитываются только выводы. Поэтому
/// «миграция» здесь означает: заметить, что база писалась другой методикой,
/// показать разницу и поставить новую версию.
///
/// # Errors
/// Версия в базе новее этой сборки или не число: читать такую базу старыми
/// формулами значило бы выдать старое за новое.
fn ensure_model(
    db: &MemoryDb,
    profile: &EvolutionProfile,
    graph: &SkillGraph,
) -> Result<(XpModel, Option<MigrationReport>), DbError> {
    let stored = db.get_setting(XP_MODEL_SETTING)?;
    let current = XpModel::CURRENT;

    let Some(stored) = stored else {
        // Базы ещё не касалась ни одна методика: ставим текущую.
        db.set_setting(XP_MODEL_SETTING, &current.version().to_string())?;
        return Ok((current, None));
    };

    let version: u16 = stored.trim().parse().map_err(|_| {
        DbError::Logic(format!(
            "версия методики XP в базе не число: '{stored}' — база испорчена или чужая"
        ))
    })?;

    if version > current.version() {
        return Err(DbError::Logic(format!(
            "база записана методикой XP v{version}, эта сборка знает до v{}: \
             не пересчитываю вниз",
            current.version()
        )));
    }

    let Some(previous) = XpModel::of(version) else {
        return Err(DbError::Logic(format!(
            "неизвестная версия методики XP: v{version}"
        )));
    };

    if previous.version() == current.version() {
        return Ok((current, None));
    }

    let report = current.migrate_from(previous, profile, graph);
    db.set_setting(XP_MODEL_SETTING, &current.version().to_string())?;
    Ok((current, Some(report)))
}

/// Разбор названия направления; неизвестное — не ошибка, а пропуск.
fn parse_dimension(name: &str) -> Option<Dimension> {
    match name {
        "progress" => Some(Dimension::Progress),
        "competence" => Some(Dimension::Competence),
        "reliability" => Some(Dimension::Reliability),
        "transfer" => Some(Dimension::Transfer),
        "planning" => Some(Dimension::Planning),
        "resilience" => Some(Dimension::Resilience),
        "recovery" => Some(Dimension::Recovery),
        "efficiency" => Some(Dimension::Efficiency),
        "memory" => Some(Dimension::Memory),
        "autonomy" => Some(Dimension::Autonomy),
        _ => None,
    }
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
        // Не среднее 0,7: методика v2 взвешивает направления по объёму
        // доказательств, а 4 испытания весят больше двух.
        assert!((s.overall - 0.7385).abs() < 1e-3, "{}", s.overall);
        assert_eq!(s.acquired_skills(), 2);
        assert_eq!(s.quests.len(), 1);
        assert!(s.quests[0].missing_skills.is_empty());
    }

    #[test]
    fn a_fresh_database_gets_the_current_model() {
        // База, которую ещё не касалась ни одна методика, получает текущую —
        // и это записано, чтобы следующий запуск знал, чем считали.
        let db = MemoryDb::open_in_memory().unwrap();
        let s = snapshot(&db).unwrap();
        assert_eq!(s.xp_model, XpModel::CURRENT.version());
        assert_eq!(s.migrated_from, None);
        assert_eq!(
            db.get_setting("xp_model_version").unwrap(),
            Some(XpModel::CURRENT.version().to_string())
        );
    }

    #[test]
    fn an_older_model_is_recomputed_and_stamped() {
        // Сырьё: навык пробовали семь раз, ни разу не вышло. Методика v1
        // называла это `Novice`, v2 — `Attempted`.
        let db = MemoryDb::open_in_memory().unwrap();
        db.upsert_skill_node("open-app", &[], 0, 7).unwrap();
        db.set_setting("xp_model_version", "1").unwrap();

        let s = snapshot(&db).unwrap();
        assert_eq!(s.migrated_from, Some(1));
        assert_eq!(s.xp_model, XpModel::CURRENT.version());
        assert_eq!(s.skills[0].mastery, Mastery::Attempted);
        // Штамп обновлён: следующий запуск пересчитывать уже не станет.
        assert_eq!(
            db.get_setting("xp_model_version").unwrap(),
            Some(XpModel::CURRENT.version().to_string())
        );
        assert_eq!(snapshot(&db).unwrap().migrated_from, None);
    }

    #[test]
    fn the_evidence_is_not_rewritten_by_a_migration() {
        // Пересчёт меняет выводы, а не историю: иначе сравнивать станет
        // нечего.
        let db = MemoryDb::open_in_memory().unwrap();
        db.upsert_skill_node("open-app", &[], 3, 9).unwrap();
        db.set_setting("xp_model_version", "1").unwrap();
        snapshot(&db).unwrap();

        let (_, ok, total) = db.skill_node("open-app").unwrap().expect("навык");
        assert_eq!((ok, total), (3, 9));
    }

    #[test]
    fn a_newer_model_is_refused_not_downgraded() {
        // База записана методикой новее этой сборки. Пересчитать её старыми
        // формулами значило бы выдать старое за новое.
        let db = MemoryDb::open_in_memory().unwrap();
        db.set_setting("xp_model_version", "99").unwrap();
        let error = snapshot(&db).unwrap_err();
        assert!(matches!(error, DbError::Logic(_)), "{error:?}");
        // Штамп не переписан: база осталась за новой методикой.
        assert_eq!(
            db.get_setting("xp_model_version").unwrap(),
            Some("99".to_string())
        );
    }

    #[test]
    fn a_garbled_version_is_an_error_not_a_default() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.set_setting("xp_model_version", "не версия").unwrap();
        assert!(snapshot(&db).is_err());
    }

    #[test]
    fn the_value_of_a_dimension_comes_from_the_latest_sample() {
        // Регрессия: хранилище когда-то сортировало замеры по числу
        // испытаний и показывало значение из самого «тяжёлого» замера,
        // а не из последнего по времени.
        let db = MemoryDb::open_in_memory().unwrap();
        {
            let conn = db.lock();
            conn.execute(
                "INSERT INTO evolution_profile_samples
                   (dimension, value, method, trials, uncertainty, at_ms)
                 VALUES ('competence', 0.2, 'старый', 50, 0.0, 100),
                        ('competence', 0.9, 'новый', 1, 0.0, 300)",
                [],
            )
            .unwrap();
        }
        let s = snapshot(&db).unwrap();
        assert_eq!(s.dimensions.len(), 1);
        assert_eq!(s.dimensions[0].value, Some(0.9));
        assert_eq!(s.dimensions[0].trials, 51);
    }
}
