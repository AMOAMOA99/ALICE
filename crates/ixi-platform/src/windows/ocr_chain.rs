//! Два движка OCR за одним контрактом: RapidOCR первым, Tesseract резервом.
//!
//! Раньше `Platform` собирал один конкретный адаптер и при неудаче подставлял
//! заглушку «OCR недоступен». Это скрывало главное: на машине мог не найтись
//! русский `traineddata`, и тогда OCR не работал вовсе, хотя второй движок был
//! готов. Здесь неудача одного движка не отменяет другой, а если не готов ни
//! один — отказ называет обе причины, а не одну.
//!
//! Порядок можно переопределить переменной `IXI_OCR_ENGINE` (`tesseract`),
//! чтобы сравнить замеры на одном и том же кадре. Это инструмент замера, а не
//! рабочий режим: по умолчанию первым идёт тот движок, который быстрее.

use crate::error::{PlatformError, Result};
use crate::traits::{OcrService, OcrText};

use super::{RapidOcrService, TesseractOcrService};

/// Цепочка движков OCR.
#[derive(Clone, Debug)]
pub struct OcrChain {
    rapid: Option<RapidOcrService>,
    tesseract: Option<TesseractOcrService>,
    /// Почему движок не поднялся — для честного отказа.
    notes: Vec<String>,
}

impl OcrChain {
    /// Собрать цепочку из того, что есть. Не падает: отсутствие движка — это
    /// состояние, а не ошибка композиции.
    pub fn discover() -> Self {
        let prefer_tesseract = std::env::var("IXI_OCR_ENGINE")
            .map(|value| value.eq_ignore_ascii_case("tesseract"))
            .unwrap_or(false);
        let mut notes = Vec::new();

        let rapid = match RapidOcrService::discover() {
            Ok(service) => Some(service),
            Err(error) => {
                notes.push(error.to_string());
                None
            }
        };
        let tesseract = match TesseractOcrService::discover() {
            Ok(service) => Some(service),
            Err(error) => {
                notes.push(error.to_string());
                None
            }
        };
        let (rapid, tesseract) = if prefer_tesseract {
            notes.push("IXI_OCR_ENGINE=tesseract: RapidOCR не используется".to_string());
            (None, tesseract)
        } else {
            (rapid, tesseract)
        };
        Self {
            rapid,
            tesseract,
            notes,
        }
    }

    /// Какой движок отвечает первым.
    pub fn active_engine(&self) -> &'static str {
        if self.rapid.is_some() {
            "rapidocr"
        } else if self.tesseract.is_some() {
            "tesseract"
        } else {
            "none"
        }
    }

    /// Почему движков нет (для диагностики).
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    fn unavailable(&self) -> PlatformError {
        let reason = if self.notes.is_empty() {
            "ни один движок OCR не установлен".to_string()
        } else {
            self.notes.join("; ")
        };
        PlatformError::unavailable("OCR", reason)
    }
}

impl OcrService for OcrChain {
    fn languages(&self) -> Result<Vec<String>> {
        if let Some(rapid) = &self.rapid {
            return rapid.languages();
        }
        if let Some(tesseract) = &self.tesseract {
            return tesseract.languages();
        }
        Err(self.unavailable())
    }

    fn recognize(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        language: Option<&str>,
    ) -> Result<OcrText> {
        let mut errors = Vec::new();
        if let Some(rapid) = &self.rapid {
            match rapid.recognize(pixels, width, height, language) {
                Ok(text) => return Ok(text),
                // Резерв существует именно для этого случая: движок сломался
                // или не поднялся. Причину запоминаем, чтобы отказ не врал.
                Err(error) => errors.push(error),
            }
        }
        if let Some(tesseract) = &self.tesseract {
            match tesseract.recognize(pixels, width, height, language) {
                Ok(text) => return Ok(text),
                Err(error) => errors.push(error),
            }
        }
        if errors.iter().all(|error| error.is_unavailable()) {
            return Err(self.unavailable());
        }
        // Первая настоящая ошибка полезнее перечня «движка нет».
        match errors.into_iter().find(|error| !error.is_unavailable()) {
            Some(error) => Err(error),
            None => Err(self.unavailable()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chain_names_the_engine_it_will_use() {
        let chain = OcrChain::discover();
        assert!(
            matches!(chain.active_engine(), "rapidocr" | "tesseract" | "none"),
            "движок: {}",
            chain.active_engine()
        );
        // Резерв — не повод молчать: если первый движок не поднялся, причина
        // должна быть в отчёте, иначе «почему медленно» выясняется наугад.
        if chain.active_engine() != "rapidocr" {
            assert!(!chain.notes().is_empty(), "нет причин отказа");
        }
    }

    #[test]
    fn without_any_engine_the_refusal_names_the_reasons() {
        let chain = OcrChain::discover();
        if chain.active_engine() != "none" {
            return;
        }
        let error = chain
            .recognize(&[0u8; 16], 2, 2, Some("rus+eng"))
            .expect_err("отказ без движков");
        assert!(error.is_unavailable(), "{error:?}");
        let message = error.to_string();
        assert!(
            message.contains("rapidocr")
                || message.contains("Tesseract")
                || message.contains("OCR"),
            "отказ без причины: {message}"
        );
    }
}
