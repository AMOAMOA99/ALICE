//! Распознавание фразы по кадрам PCM.
//!
//! Логика отделена от потока микрофона, чтобы её можно было проверить
//! детерминированно: тот же код работает и на живом устройстве, и в тесте,
//! который скармливает заранее синтезированную речь.

use alice_voice::{AsrEvent, EnergyVad, SpeechEngine, VadConfig, VadEvent, VoskConfig, VoskEngine};

/// Что распознаватель сообщает наружу.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Speech {
    /// Начало речи.
    Start,
    /// Промежуточный результат.
    Partial(String),
    /// Готовая фраза.
    Phrase(String),
    /// Конец речи (фраза закрыта).
    End,
}

/// Распознаватель: VAD + Vosk, одна фраза за раз.
pub struct Recognizer {
    vad: EnergyVad,
    engine: Option<VoskEngine>,
    /// Кадров тишины после речи (для определения конца фразы).
    silent: u32,
    /// Сколько кадров тишины считать концом фразы.
    hangover: u32,
    speaking: bool,
    error: Option<String>,
}

impl Recognizer {
    /// Создать распознаватель. `None` — если Vosk недоступен.
    ///
    /// Причина недоступности сохраняется и отдаётся через [`Self::error`].
    pub fn new() -> Option<Self> {
        let vad = EnergyVad::new(vad_config()).ok()?;
        let (engine, error) = match VoskConfig::discover() {
            Ok(config) => match VoskEngine::start(&config) {
                Ok(engine) => (Some(engine), None),
                Err(failure) => (None, Some(format!("Vosk не запустился: {failure}"))),
            },
            Err(failure) => (None, Some(format!("Vosk недоступен: {failure}"))),
        };
        Some(Self {
            vad,
            engine,
            silent: 0,
            hangover: 35,
            speaking: false,
            error,
        })
    }

    /// Причина, по которой распознавание не работает.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Готов ли движок принимать звук.
    pub fn ready(&self) -> bool {
        self.engine.is_some()
    }

    /// Обработать кадр PCM 16 кГц.
    ///
    /// Кадры должны быть одинакового размера: VAD считает длительность
    /// речи по их количеству.
    pub fn push(&mut self, frame: &[i16], frame_ms: u32) -> Vec<Speech> {
        let mut out = Vec::new();
        let event = self.vad.push(frame);
        match event {
            VadEvent::SpeechStart => {
                if !self.speaking {
                    self.speaking = true;
                    self.silent = 0;
                    out.push(Speech::Start);
                }
            }
            VadEvent::Speech | VadEvent::Silence => {
                if self.speaking {
                    self.silent += 1;
                }
            }
            VadEvent::SpeechEnd => {
                if self.speaking {
                    self.silent += 1;
                }
            }
        }

        if self.speaking {
            if let Some(engine) = self.engine.as_mut() {
                match engine.feed(frame) {
                    Ok(events) => out.extend(self.absorb(events)),
                    Err(failure) => {
                        self.error = Some(format!("распознавание: {failure}"));
                        self.engine = None;
                    }
                }
            }
        }

        let _ = frame_ms;
        if self.speaking && self.silent > self.hangover {
            out.extend(self.close());
        }
        out
    }

    /// Закрыть текущую фразу и забрать остаток распознавания.
    pub fn close(&mut self) -> Vec<Speech> {
        if !self.speaking {
            return Vec::new();
        }
        self.speaking = false;
        self.silent = 0;
        let mut out = Vec::new();
        if let Some(engine) = self.engine.as_mut() {
            if let Ok(events) = engine.finish() {
                out.extend(self.absorb(events));
            }
        }
        // Vosk после `finish` кадры не принимает: поднимаем новый движок.
        self.engine = match VoskConfig::discover() {
            Ok(config) => match VoskEngine::start(&config) {
                Ok(engine) => Some(engine),
                Err(failure) => {
                    self.error = Some(format!("Vosk не перезапустился: {failure}"));
                    None
                }
            },
            Err(failure) => {
                self.error = Some(format!("Vosk недоступен: {failure}"));
                None
            }
        };
        out.push(Speech::End);
        out
    }

    /// Подать целый буфер и закрыть фразу.
    ///
    /// Удобно для проверки и для разовых записей: кадры режутся по 20 мс.
    pub fn run(&mut self, samples: &[i16]) -> Vec<Speech> {
        let frame = 320;
        let mut out = Vec::new();
        for chunk in samples.chunks(frame) {
            out.extend(self.push(chunk, 20));
        }
        out.extend(self.close());
        out
    }

    fn absorb(&mut self, events: Vec<AsrEvent>) -> Vec<Speech> {
        let mut out = Vec::new();
        for event in events {
            match event {
                AsrEvent::Partial(text) => {
                    let text = text.trim().to_string();
                    if !text.is_empty() {
                        out.push(Speech::Partial(text));
                    }
                }
                AsrEvent::Final(text) => {
                    let text = text.trim().to_string();
                    if !text.is_empty() {
                        out.push(Speech::Phrase(text));
                    }
                }
            }
        }
        out
    }
}

/// Настройки VAD для живого микрофона.
///
/// `absolute_floor` намеренно низкий: у встроенных микрофонов ноутбука
/// сигнал с нормальной речью даёт RMS порядка 10–200, и порог 250 (как в
/// настройках по умолчанию) считает такую речь тишиной. Границу между
/// речью и фоном в этом случае держит адаптивный `ratio`, а не абсолют.
fn vad_config() -> VadConfig {
    VadConfig {
        sample_rate: 16_000,
        ratio: 1.6,
        absolute_floor: 6.0,
        min_speech: std::time::Duration::from_millis(120),
        hangover: std::time::Duration::from_millis(700),
        noise_adaptation: 0.03,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vad_settings_are_16khz_and_bounded() {
        let config = vad_config();
        assert_eq!(config.sample_rate, 16_000);
        assert!(config.validate().is_ok());
        assert!(config.ratio > 1.0);
    }
}
