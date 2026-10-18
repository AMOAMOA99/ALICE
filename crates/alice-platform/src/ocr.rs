//! OCR, недоступный на этой платформе.
//!
//! Заглушка не подменяет распознавание пустым текстом: каждый метод возвращает
//! `Unavailable`. На Windows используются Tesseract (основной) и WinRT
//! (резерв).

use crate::error::{PlatformError, Result};
use crate::traits::{OcrService, OcrText};

/// OCR, которого нет на этой платформе.
#[derive(Clone, Copy, Debug)]
pub struct UnavailableOcrService {
    what: &'static str,
}

impl UnavailableOcrService {
    /// Заглушка с описанием отсутствующей возможности.
    pub fn new(what: &'static str) -> Self {
        Self { what }
    }
}

impl OcrService for UnavailableOcrService {
    fn languages(&self) -> Result<Vec<String>> {
        Err(PlatformError::unavailable(
            self.what,
            "локальный OCR для этой ОС не реализован",
        ))
    }

    fn recognize(
        &self,
        _pixels: &[u8],
        _width: u32,
        _height: u32,
        _language: Option<&str>,
    ) -> Result<OcrText> {
        Err(PlatformError::unavailable(
            self.what,
            "локальный OCR для этой ОС не реализован",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_ocr_is_not_empty_text() {
        let service = UnavailableOcrService::new("OCR");
        assert!(service.languages().is_err());
        assert!(service.recognize(&[0u8; 4], 1, 1, Some("ru")).is_err());
    }
}
