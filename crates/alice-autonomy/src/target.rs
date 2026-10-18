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
            if let Some(node) = best_node(&nodes) {
                if let Some(target) = node_target(node) {
                    return Ok(target);
                }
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
        });
    }

    Err(TargetError::NotFound(format!(
        "«{}» не найден через UIA и OCR",
        query.text
    )))
}

fn best_node(nodes: &[UiNode]) -> Option<&UiNode> {
    // Предпочитаем видимые элементы с ненулевыми размерами; при равенстве —
    // первого в порядке обхода.
    nodes
        .iter()
        .filter(|node| !node.offscreen && node.enabled)
        .find(|node| node.bounds.width > 0 && node.bounds.height > 0)
        .or_else(|| {
            nodes
                .iter()
                .find(|node| node.bounds.width > 0 && node.bounds.height > 0)
        })
}

fn node_target(node: &UiNode) -> Option<Target> {
    if node.bounds.width <= 0 || node.bounds.height <= 0 {
        return None;
    }
    let x = node.bounds.x + node.bounds.width / 2;
    let y = node.bounds.y + node.bounds.height / 2;
    Some(Target {
        x,
        y,
        strategy: Strategy::Uia,
        description: format!("UIA: {} «{}»", node.role, node.name),
    })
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
    let wanted = text.to_lowercase();
    let word = ocr
        .words
        .iter()
        .find(|word| word.text.to_lowercase().contains(&wanted))?;
    let x = word.x + word.width / 2.0;
    let y = word.y + word.height / 2.0;
    Some(Target {
        x: x.round() as i32,
        y: y.round() as i32,
        strategy: Strategy::Ocr,
        description: format!("OCR: «{}»", word.text),
    })
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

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
    fn node_target_uses_center() {
        let node = UiNode {
            path: vec![0],
            depth: 1,
            role: "Button".into(),
            name: "OK".into(),
            automation_id: String::new(),
            class_name: String::new(),
            bounds: alice_platform::UiRect {
                x: 10,
                y: 20,
                width: 100,
                height: 40,
            },
            enabled: true,
            offscreen: false,
            is_password: false,
            patterns: Vec::new(),
            child_count: 0,
        };
        let target = node_target(&node).expect("цель");
        assert_eq!(target.strategy, Strategy::Uia);
        assert_eq!((target.x, target.y), (60, 40));
    }
}
