//! Платформенно-нейтральные заглушки голосовых возможностей.
//!
//! Заглушка здесь — не имитация: каждый метод возвращает `Unavailable` с
//! причиной. Она нужна только для ОС, где синтез речи ещё не реализован, чтобы
//! контракт [`SpeechService`](crate::traits::SpeechService) был одинаковым, а
//! вызывающий код получал честный отказ вместо паники или тишины.

use crate::error::{PlatformError, Result};
use crate::traits::{SpeechRequest, SpeechService, SpeechVoice};

/// Синтез речи, которого нет на этой платформе.
#[derive(Clone, Copy, Debug)]
pub struct UnavailableSpeechService {
    what: &'static str,
}

impl UnavailableSpeechService {
    /// Заглушка с описанием отсутствующей возможности.
    pub fn new(what: &'static str) -> Self {
        Self { what }
    }

    fn unavailable(&self) -> PlatformError {
        PlatformError::unavailable(
            self.what,
            "локальный синтез речи для этой ОС не реализован; текстовый fallback остаётся доступен",
        )
    }
}

impl SpeechService for UnavailableSpeechService {
    fn name(&self) -> &'static str {
        "unavailable"
    }

    fn voices(&self) -> Result<Vec<SpeechVoice>> {
        Err(self.unavailable())
    }

    fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>> {
        request.validate()?;
        Err(self.unavailable())
    }

    fn play(&self, _wav: &[u8]) -> Result<()> {
        Err(self.unavailable())
    }

    fn stop(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_speech_is_never_a_silent_success() {
        let service = UnavailableSpeechService::new("синтез речи");
        assert!(service.voices().is_err());
        assert!(service.synthesize(&SpeechRequest::new("текст")).is_err());
        assert!(service.play(b"RIFF").is_err());
        assert!(service.stop().is_ok());
    }
}
