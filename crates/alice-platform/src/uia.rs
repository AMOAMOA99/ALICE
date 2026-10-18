//! UI Automation, недоступный на этой платформе.
//!
//! Заглушка не изображает дерево интерфейса: каждый метод возвращает
//! `Unavailable` с причиной. На Windows используется
//! [`crate::windows::PythonUiAutomation`].

use crate::error::{PlatformError, Result};
use crate::traits::{UiAutomationService, UiNode, UiQuery, UiTree};

/// UIA, которого нет на этой платформе.
#[derive(Clone, Copy, Debug)]
pub struct UnavailableUiAutomation {
    what: &'static str,
}

impl UnavailableUiAutomation {
    /// Заглушка с описанием отсутствующей возможности.
    pub fn new(what: &'static str) -> Self {
        Self { what }
    }

    fn unavailable(&self) -> PlatformError {
        PlatformError::unavailable(self.what, "Windows UI Automation для этой ОС не реализован")
    }
}

impl UiAutomationService for UnavailableUiAutomation {
    fn probe(&self) -> Result<String> {
        Err(self.unavailable())
    }

    fn tree(&self, max_depth: u32, max_nodes: usize) -> Result<UiTree> {
        if max_depth == 0 || max_nodes == 0 {
            return Err(PlatformError::invalid(
                "глубина и число узлов должны быть > 0",
            ));
        }
        Err(self.unavailable())
    }

    fn find(&self, query: &UiQuery) -> Result<Vec<UiNode>> {
        query.validate()?;
        Err(self.unavailable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_uia_is_not_an_empty_tree() {
        let service = UnavailableUiAutomation::new("UI Automation");
        assert!(service.probe().is_err());
        assert!(service.tree(4, 100).is_err());
        let query = UiQuery {
            name: Some("OK".into()),
            max_results: 5,
            ..Default::default()
        };
        assert!(service.find(&query).is_err());
    }
}
