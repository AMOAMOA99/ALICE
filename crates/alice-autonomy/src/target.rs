//! Универсальное управление приложением (Шаг 12.6.1.6).
//!
//! Стратегия выбирается по доступности, а не по «красоте»:
//! 1. UIA — найти элемент по имени/роли и вычислить его центр;
//! 2. OCR — найти слово/фразу и центр bounding box;
//! 3. координаты — только если переданы явно (последний способ).
//!
//! Модуль не выполняет ввод сам: он возвращает [`Target`], а действие
//! выполняет OPAV-цикл после проверки разрешения. Это не даёт обойти
//! Permission Engine.

use alice_platform::{Platform, UiNode, UiQuery};

/// Как найдена цель.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    /// Через UI Automation.
    Uia,
    /// Через OCR.
    Ocr,
    /// Явные координаты.
    Coordinates,
}

impl Strategy {
    /// Человекочитаемое имя.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Uia => "uia",
            Self::Ocr => "ocr",
            Self::Coordinates => "coordinates",
        }
    }
}

/// Найденная цель действия.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// Центр цели в координатах экрана.
    pub x: i32,
    /// Центр цели.
    pub y: i32,
    /// Чем найдено.
    pub strategy: Strategy,
    /// Описание для журнала.
    pub description: String,
    /// Уверенность сопоставления, % (§6.4).
    ///
    /// Для UIA и OCR это оценка того, что найден именно нужный элемент; для
    /// явных координат — 100, потому что точку назвал вызывающий.
    pub confidence: u8,
    /// Сколько кандидатов подошло. Больше одного — повод усомниться.
    pub candidates: usize,
    /// Цель запрещена для ввода по умолчанию (Фаза 0, deny-by-default).
    ///
    /// Причина объясняет, что именно запрещено: поле пароля, консоль или
    /// повышение привилегий. Пустая строка — цель обычная.
    pub blocked_reason: String,
}

/// Ниже этого порога действие по найденной цели не выполняется (§6.4).
pub const MIN_CONFIDENCE: u8 = 55;

/// Столько даёт цель, когда подошло несколько кандидатов.
///
/// Выбор одного из них — угадывание, поэтому такая цель заведомо ниже порога:
/// нужно уточнить текст, роль или снять состояние экрана заново.
const AMBIGUOUS_CONFIDENCE: u8 = 40;

impl Target {
    /// Достаточно ли уверенности, чтобы действовать.
    ///
    /// Явные координаты порог не проходят: там нет сопоставления, точку назвал
    /// вызывающий, и стратегия честно помечена как последний способ.
    pub fn is_reliable(&self) -> bool {
        match self.strategy {
            Strategy::Coordinates => true,
            Strategy::Uia | Strategy::Ocr => self.confidence >= MIN_CONFIDENCE,
        }
    }

    /// Запрещена ли цель для ввода.
    pub fn is_blocked(&self) -> bool {
        !self.blocked_reason.is_empty()
    }
}

/// Запрос цели.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetQuery {
    /// Имя/подпись элемента (UIA) или текст (OCR).
    pub text: String,
    /// Роль UIA (необязательно).
    pub role: Option<String>,
    /// Разрешить OCR, если UIA не нашёл.
    pub allow_ocr: bool,
    /// Явные координаты — только осознанный последний способ.
    pub fallback: Option<(i32, i32)>,
}

impl TargetQuery {
    /// Цель по тексту с разрешённым OCR.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            role: None,
            allow_ocr: true,
            fallback: None,
        }
    }

    /// Уточнить роль UIA.
    pub fn with_role(mut self, role: impl Into<String>) -> Self {
        self.role = Some(role.into());
        self
    }

    /// Явные координаты как последний способ.
    pub fn with_fallback(mut self, x: i32, y: i32) -> Self {
        self.fallback = Some((x, y));
        self
    }
}

/// Почему цель не найдена.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetError {
    /// Элемент не найден ни одним способом.
    NotFound(String),
    /// UIA/OCR недоступны, а координаты не заданы.
    Unavailable(String),
    /// Некорректный запрос.
    Invalid(String),
}

impl std::fmt::Display for TargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(reason) => write!(formatter, "цель не найдена: {reason}"),
            Self::Unavailable(reason) => write!(formatter, "восприятие недоступно: {reason}"),
            Self::Invalid(reason) => write!(formatter, "некорректный запрос: {reason}"),
        }
    }
}

/// Найти цель, не выполняя действие.
pub fn locate(platform: &Platform, query: &TargetQuery) -> Result<Target, TargetError> {
    if query.text.trim().is_empty() && query.fallback.is_none() {
        return Err(TargetError::Invalid("пустой текст и нет координат".into()));
    }

    if !query.text.trim().is_empty() {
        let uia_query = UiQuery {
            name: Some(query.text.clone()),
            role: query.role.clone(),
            automation_id: None,
            max_results: 10,
        };
        if let Ok(nodes) = platform.uia().find(&uia_query) {
            if let Some(target) = best_uia_target(&nodes, &query.text) {
                return Ok(target);
            }
        }
    }

    if query.allow_ocr && !query.text.trim().is_empty() {
        if let Some(target) = ocr_target(platform, &query.text) {
            return Ok(target);
        }
    }

    if let Some((x, y)) = query.fallback {
        return Ok(Target {
            x,
            y,
            strategy: Strategy::Coordinates,
            description: format!("координаты ({x}, {y})"),
            confidence: 100,
            candidates: 1,
            blocked_reason: String::new(),
        });
    }

    Err(TargetError::NotFound(format!(
        "«{}» не найден через UIA и OCR",
        query.text
    )))
}

/// Оценка UIA-совпадения: точное имя надёжнее частичного.
///
/// `None` — имя вообще не подходит. Отключённый элемент тоже понижается:
/// клик по нему чаще всего ничего не делает. Одна функция на `locate` и
/// `ui.find`, чтобы инструменты не расходились в оценке.
pub fn uia_match_confidence(name: &str, wanted: &str, enabled: bool) -> Option<u8> {
    let name = name.trim().to_lowercase();
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let exact = name == wanted;
    if !exact && !name.contains(&wanted) {
        return None;
    }
    let base: i32 = if exact { 95 } else { 70 };
    let penalty: i32 = if enabled { 0 } else { 20 };
    Some((base - penalty).clamp(0, 100) as u8)
}

/// Лучшая цель среди узлов UIA с учётом неоднозначности.
fn best_uia_target(nodes: &[UiNode], wanted: &str) -> Option<Target> {
    let mut best: Option<(u8, &UiNode)> = None;
    let mut candidates = 0usize;
    for node in nodes
        .iter()
        .filter(|node| !node.offscreen && node.bounds.width > 0 && node.bounds.height > 0)
    {
        let Some(score) = uia_match_confidence(&node.name, wanted, node.enabled) else {
            continue;
        };
        candidates += 1;
        if best.map_or(true, |(best_score, _)| score > best_score) {
            best = Some((score, node));
        }
    }
    let (score, node) = best?;
    // Несколько похожих элементов — признак того, что запрос неточен.
    let confidence = if candidates > 1 {
        score.min(AMBIGUOUS_CONFIDENCE)
    } else {
        score
    };
    let mut description = format!("UIA: {} «{}»", node.role, node.name);
    if candidates > 1 {
        description.push_str(&format!(", похожих: {candidates}"));
    }
    // Опасная цель помечается здесь же: решение «вводить или нет» принимает
    // вызывающий, а находка обязана нести причину запрета.
    let blocked_reason =
        match crate::guard::guard_uia_node(&node.role, &node.name, node.is_password) {
            crate::guard::GuardVerdict::Allowed => String::new(),
            crate::guard::GuardVerdict::Denied { reason } => reason,
        };
    Some(Target {
        x: node.bounds.x + node.bounds.width / 2,
        y: node.bounds.y + node.bounds.height / 2,
        strategy: Strategy::Uia,
        description,
        confidence,
        candidates,
        blocked_reason,
    })
}

/// Оценка OCR-совпадения: дословное слово надёжнее вхождения.
///
/// Уверенность движка умножается на вес совпадения, поэтому «слово распознано
/// на 60 %» не может дать высокую итоговую уверенность.
fn ocr_score(exact: bool, confidence_percent: f32) -> u8 {
    let engine = if confidence_percent > 0.0 {
        confidence_percent.clamp(0.0, 100.0) / 100.0
    } else {
        // Движок не сообщил уверенность — считаем её умеренной, а не полной.
        0.7
    };
    let base = if exact { 80.0 } else { 45.0 };
    (base * engine).round().clamp(0.0, 100.0) as u8
}

fn ocr_target(platform: &Platform, text: &str) -> Option<Target> {
    let capture = platform
        .screen()
        .capture(&alice_platform::CaptureTarget::Primary)
        .ok()?;
    let ocr = platform
        .ocr()
        .recognize(&capture.pixels, capture.width, capture.height, None)
        .ok()?;
    let wanted = text.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let mut matches: Vec<(&alice_platform::OcrWord, bool)> = Vec::new();
    for word in &ocr.words {
        let candidate = word.text.trim().to_lowercase();
        let exact = candidate == wanted;
        if exact || candidate.contains(&wanted) {
            matches.push((word, exact));
        }
    }
    let (word, exact) = *matches
        .iter()
        .max_by_key(|(word, exact)| ocr_score(*exact, word.confidence_percent))?;
    let score = ocr_score(exact, word.confidence_percent);
    let confidence = if matches.len() > 1 {
        score.min(AMBIGUOUS_CONFIDENCE)
    } else {
        score
    };
    let x = word.x + word.width / 2.0;
    let y = word.y + word.height / 2.0;
    Some(Target {
        x: x.round() as i32,
        y: y.round() as i32,
        strategy: Strategy::Ocr,
        description: format!("OCR: «{}», уверенность {confidence} %", word.text),
        confidence,
        candidates: matches.len(),
        // OCR не знает, что за полем стоит: текст «Пароль» виден, а сам
        // элемент — нет. Запрет по имени осторожен и работает по подсказке.
        blocked_reason: match crate::guard::guard_uia_node("Text", &word.text, false) {
            crate::guard::GuardVerdict::Allowed => String::new(),
            crate::guard::GuardVerdict::Denied { reason } => reason,
        },
    })
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

    use std::time::{Duration, Instant};

    /// Верхняя граница на одну проверку.
    const LIMIT: Duration = Duration::from_secs(5);

    /// Узел UIA с центром в известном месте.
    fn node(role: &str, name: &str, x: i32, y: i32, enabled: bool) -> UiNode {
        UiNode {
            path: vec![0],
            depth: 1,
            role: role.into(),
            name: name.into(),
            automation_id: String::new(),
            class_name: String::new(),
            bounds: alice_platform::UiRect {
                x,
                y,
                width: 100,
                height: 40,
            },
            enabled,
            offscreen: false,
            is_password: false,
            patterns: Vec::new(),
            child_count: 0,
        }
    }

    #[test]
    fn empty_query_without_fallback_is_invalid() {
        let platform = Platform::current().expect("платформа");
        let query = TargetQuery {
            text: String::new(),
            role: None,
            allow_ocr: false,
            fallback: None,
        };
        assert!(matches!(
            locate(&platform, &query),
            Err(TargetError::Invalid(_))
        ));
    }

    #[test]
    fn explicit_fallback_is_used_only_when_nothing_else_works() {
        let platform = Platform::current().expect("платформа");
        let query =
            TargetQuery::text("совершенно-несуществующий-элемент-42").with_fallback(100, 200);
        let target = locate(&platform, &query).expect("fallback");
        assert_eq!(target.strategy, Strategy::Coordinates);
        assert_eq!((target.x, target.y), (100, 200));
    }

    #[test]
    fn strategy_names_are_stable() {
        assert_eq!(Strategy::Uia.as_str(), "uia");
        assert_eq!(Strategy::Ocr.as_str(), "ocr");
        assert_eq!(Strategy::Coordinates.as_str(), "coordinates");
    }

    #[test]
    fn uia_exact_name_beats_partial_and_absent() {
        let started = Instant::now();
        let exact = uia_match_confidence("OK", "ok", true).expect("точное");
        let partial = uia_match_confidence("OK, продолжить", "ok", true).expect("частичное");
        assert!(exact > partial, "{exact} против {partial}");
        assert_eq!(uia_match_confidence("Отмена", "ok", true), None);
        let disabled = uia_match_confidence("OK", "ok", false).expect("отключённое");
        assert!(
            disabled < exact,
            "отключённый элемент не должен быть наравне"
        );
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn uia_target_uses_center_and_refuses_ambiguity() {
        let started = Instant::now();
        let nodes = vec![node("Button", "OK", 10, 20, true)];
        let target = best_uia_target(&nodes, "OK").expect("цель");
        assert_eq!(target.strategy, Strategy::Uia);
        assert_eq!((target.x, target.y), (60, 40));
        assert_eq!(target.candidates, 1);
        assert!(
            target.is_reliable(),
            "одна кнопка — можно действовать: {target:?}"
        );

        let many = vec![
            node("Button", "OK", 0, 0, true),
            node("Button", "OK", 200, 200, true),
        ];
        let ambiguous = best_uia_target(&many, "OK").expect("цель");
        assert_eq!(ambiguous.candidates, 2);
        assert!(
            !ambiguous.is_reliable(),
            "две одинаковые кнопки — не повод кликать наугад"
        );
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn ocr_confidence_multiplies_engine_confidence() {
        let started = Instant::now();
        assert!(ocr_score(true, 95.0) > ocr_score(true, 60.0));
        assert!(ocr_score(true, 90.0) > ocr_score(false, 90.0));
        // Слабо распознанное вхождение не дотягивает до порога.
        assert!(ocr_score(false, 55.0) < MIN_CONFIDENCE);
        // Дословное слово с высокой уверенностью — надёжно.
        assert!(ocr_score(true, 90.0) >= MIN_CONFIDENCE);
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn explicit_coordinates_do_not_need_confidence() {
        let started = Instant::now();
        let target = Target {
            x: 1,
            y: 2,
            strategy: Strategy::Coordinates,
            description: "координаты (1, 2)".to_string(),
            confidence: 100,
            candidates: 1,
            blocked_reason: String::new(),
        };
        assert!(target.is_reliable());
        assert!(!target.is_blocked());
        assert!(started.elapsed() < LIMIT);
    }

    // ── Детерминированные пороги (grounding-точность без живого экрана) ──
    // Эти тесты фиксируют, что score-функции не «ожидают» от движка больше,
    // чем тот может дать, и что порог MIN_CONFIDENCE отсекает слабые находки.
    // Живой бенчмарк точности на реальном экране требует ground-truth-набора
    // и делается вручную; здесь проверяется математика оценки.

    #[test]
    fn uia_exact_enabled_is_above_threshold() {
        assert!(uia_match_confidence("OK", "ok", true) >= Some(MIN_CONFIDENCE));
    }

    #[test]
    fn uia_partial_disabled_drops_below_threshold() {
        let partial_disabled = uia_match_confidence("OkButton", "ok", false);
        assert!(partial_disabled < Some(MIN_CONFIDENCE));
        let partial_enabled = uia_match_confidence("OkButton", "ok", true);
        assert!(partial_enabled >= Some(MIN_CONFIDENCE));
    }

    #[test]
    fn uia_nonmatching_is_none() {
        assert_eq!(uia_match_confidence("Cancel", "ok", true), None);
    }

    #[test]
    fn ocr_exact_high_confidence_clears_threshold() {
        // 80% * 0.95 = 76 ≥ 55.
        assert!(ocr_score(true, 95.0) >= MIN_CONFIDENCE);
    }

    #[test]
    fn ocr_partial_low_confidence_stays_below_threshold() {
        // 45% * 0.55 ≈ 25 < 55.
        assert!(ocr_score(false, 55.0) < MIN_CONFIDENCE);
    }

    #[test]
    fn ocr_engine_without_confidence_is_moderate() {
        // Без уверенности движка — 0.7: exact 56 ≥ 55, partial 32 < 55.
        // Это честно: «не знаем» не равно «уверены».
        assert!(ocr_score(true, 0.0) >= MIN_CONFIDENCE);
        assert!(ocr_score(false, 0.0) < MIN_CONFIDENCE);
    }
}
