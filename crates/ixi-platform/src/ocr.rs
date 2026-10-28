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

/// Найти температуру вида «+12°» в распознанном тексте.
///
/// Нужна для погоды через зрение: OCR читает страницу браузера, а здесь мы
/// вытаскиваем из потока слов сам показатель. Требуется знак градуса - иначе
/// «10 дней дождя» превратилось бы в температуру.
pub fn find_temperature(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if !chars[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let start = if index > 0 && matches!(chars[index - 1], '-' | '+' | '−') {
            index - 1
        } else {
            index
        };
        let mut end = index;
        while end < chars.len()
            && (chars[end].is_ascii_digit() || chars[end] == ',' || chars[end] == '.')
        {
            end += 1;
        }
        let mut degree = end;
        while degree < chars.len() && chars[degree] == ' ' {
            degree += 1;
        }
        if degree < chars.len() && matches!(chars[degree], '°' | '℃') {
            let value: String = chars[start..end].iter().collect();
            return Some(format!("{value}°"));
        }
        index = end.max(index + 1);
    }
    None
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

    #[test]
    fn temperature_is_found_only_with_a_degree_sign() {
        assert_eq!(
            find_temperature("Москва +12° облачно").as_deref(),
            Some("+12°")
        );
        assert_eq!(find_temperature("сейчас -5 °C").as_deref(), Some("-5°"));
        assert_eq!(
            find_temperature("ощущается как +7,5°").as_deref(),
            Some("+7,5°")
        );
        assert_eq!(find_temperature("10 дней дождя"), None);
        assert_eq!(find_temperature(""), None);
    }
}
