//! Модель намерения, кандидатов и результата предсказания (Шаг 9.1).

use alice_tasks::RiskLevel;

use crate::confidence::Confidence;
use crate::preparation::PreparatoryAction;

/// Тип задачи (влияет на порог уверенности, Шаг 9.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskType {
    /// Вопрос/справка (только чтение).
    Question,
    /// Поиск файла/документа (только чтение).
    Search,
    /// Управление системой (изменение состояния).
    SystemControl,
    /// Захват информации (заметки).
    Capture,
    /// Коммуникация (отправка сообщений) — внешнее действие.
    Communication,
}

impl TaskType {
    /// Имя типа задачи.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Question => "question",
            Self::Search => "search",
            Self::SystemControl => "system_control",
            Self::Capture => "capture",
            Self::Communication => "communication",
        }
    }

    /// Слог сведений, которых требует тип задачи (для уточнения).
    pub fn is_read_only(self) -> bool {
        matches!(self, Self::Question | Self::Search)
    }
}

/// Слот (обязательное сведение) намерения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    /// Имя слота (например `app`).
    pub name: String,
    /// Слова-признаки, по которым слот считается заполненным.
    pub synonyms: Vec<String>,
    /// Вопрос пользователю, если слот не заполнен.
    pub question: String,
}

impl Slot {
    /// Создать слот.
    pub fn new(name: &str, synonyms: &[&str], question: &str) -> Self {
        Self {
            name: name.to_string(),
            synonyms: synonyms.iter().map(|s| s.to_string()).collect(),
            question: question.to_string(),
        }
    }
}

/// Описание поддерживаемого намерения (элемент каталога).
#[derive(Debug, Clone, PartialEq)]
pub struct IntentSpec {
    /// Имя намерения (совпадает с именем инструмента, если он есть).
    pub name: String,
    /// Тип задачи.
    pub task_type: TaskType,
    /// Инструмент, которым намерение исполняется (если существует).
    pub tool: Option<String>,
    /// Слова-признаки намерения.
    pub keywords: Vec<String>,
    /// Обязательные сведения.
    pub required: Vec<Slot>,
    /// Уровень риска.
    pub risk: RiskLevel,
    /// Человеческое описание.
    pub summary: String,
}

impl IntentSpec {
    /// Создать описание намерения.
    pub fn new(
        name: &str,
        task_type: TaskType,
        tool: Option<&str>,
        keywords: &[&str],
        required: Vec<Slot>,
        risk: RiskLevel,
        summary: &str,
    ) -> Self {
        Self {
            name: name.to_string(),
            task_type,
            tool: tool.map(str::to_string),
            keywords: keywords.iter().map(|k| k.to_string()).collect(),
            required,
            risk,
            summary: summary.to_string(),
        }
    }
}

/// Кандидат предсказания.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// Имя намерения.
    pub name: String,
    /// Тип задачи.
    pub task_type: TaskType,
    /// Инструмент (если есть).
    pub tool: Option<String>,
    /// Уровень риска.
    pub risk: RiskLevel,
    /// Оценка соответствия (0..1), НЕ откалиброванная вероятность.
    pub score: f64,
    /// Заполнены ли все обязательные сведения.
    pub slots_filled: bool,
}

/// Недостающее сведение.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingInfo {
    /// Имя недостающего слота.
    pub slot: String,
    /// Вопрос для уточнения.
    pub question: String,
}

/// Готовая к исполнению интерпретация (не исполняется движком).
#[derive(Debug, Clone, PartialEq)]
pub struct ReadyPlan {
    /// Ревизия сессии на момент подготовки.
    pub revision: u64,
    /// Имя намерения.
    pub intent: String,
    /// Инструмент.
    pub tool: Option<String>,
    /// Уровень риска.
    pub risk: RiskLevel,
    /// Подтверждён ли пользователем (обязательно для высокого риска).
    pub confirmed: bool,
}

/// Результат предсказания намерения (Шаг 9.1).
#[derive(Debug, Clone, PartialEq)]
pub struct Prediction {
    /// Предполагаемое намерение (наиболее вероятное).
    pub intent: Option<Candidate>,
    /// Альтернативные интерпретации.
    pub alternatives: Vec<Candidate>,
    /// Уверенность (сырая и, при наличии калибровки, откалиброванная).
    pub confidence: Confidence,
    /// Недостающие сведения.
    pub missing: Vec<MissingInfo>,
    /// Допустимые предварительные действия (только безопасные).
    pub prep_actions: Vec<PreparatoryAction>,
    /// Требуется ли уточнение намерения.
    pub requires_clarification: bool,
}

impl Prediction {
    /// Пустое предсказание (намерение не определено).
    pub fn none(confidence: Confidence) -> Self {
        Self {
            intent: None,
            alternatives: Vec::new(),
            confidence,
            missing: Vec::new(),
            prep_actions: Vec::new(),
            requires_clarification: true,
        }
    }

    /// Вопрос для уточнения намерения (первый недостающий слот или
    /// общий вопрос при неоднозначности).
    pub fn clarification_question(&self) -> Option<String> {
        if !self.requires_clarification {
            return None;
        }
        if let Some(first) = self.missing.first() {
            return Some(first.question.clone());
        }
        let names: Vec<&str> = self
            .alternatives
            .iter()
            .take(3)
            .map(|c| c.name.as_str())
            .collect();
        if names.is_empty() {
            Some("Уточните, что именно нужно сделать?".to_string())
        } else {
            Some(format!(
                "Уточните, что именно нужно: {}?",
                names.join(" или ")
            ))
        }
    }

    /// Готово ли предсказание к исполнению (без уточнений и сведений).
    pub fn is_actionable(&self) -> bool {
        self.intent.is_some() && !self.requires_clarification && self.missing.is_empty()
    }
}
