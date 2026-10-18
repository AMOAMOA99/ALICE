//! Распознавание фразы по кадрам PCM.
//!
//! Логика отделена от потока микрофона, чтобы её можно было проверить
//! детерминированно: тот же код работает и на живом устройстве, и в тесте,
//! который скармливает заранее синтезированную речь.
//!
//! Важное решение: в Vosk уходят **все** кадры, пока включён микрофон, а VAD
//! используется только для границ фразы. Иначе тихий микрофон (RMS 10–30)
//! не проходит порог, кадры не доходят до распознавателя — и ALICE молчит,
//! хотя индикатор уровня двигается.

use std::time::Duration;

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
    /// Кадров с начала текущей фразы (защита от бесконечной речи).
    spoken: u32,
    speaking: bool,
    /// Идёт ли приём звука (микрофон включён).
    active: bool,
    /// Пришёл ли финал от Vosk для текущей фразы.
    final_seen: bool,
    error: Option<String>,
}

impl Recognizer {
    /// Создать распознаватель. `None` — если VAD не создался.
    ///
    /// Причина недоступности Vosk сохраняется и отдаётся через [`Self::error`].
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
            spoken: 0,
            speaking: false,
            active: true,
            final_seen: false,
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

    /// Включить или выключить приём звука.
    pub fn set_active(&mut self, active: bool) {
        if !active {
            self.reset();
        }
        self.active = active;
    }

    /// Обработать кадр PCM 16 кГц.
    ///
    /// Кадры должны быть одинакового размера: длительность речи считается
    /// по их количеству.
    pub fn push(&mut self, frame: &[i16]) -> Vec<Speech> {
        let mut out = Vec::new();
        if !self.active {
            return out;
        }

        // 1. VAD: только границы фразы. Его собственный hangover уже
        //    учитывает паузы, поэтому второй счётчик не нужен: дублирование
        //    закрывало фразу раньше, чем Vosk успевал отдать финал.
        let event = self.vad.push(frame);
        let mut ended = false;
        match event {
            VadEvent::SpeechStart => {
                if !self.speaking {
                    self.speaking = true;
                    self.spoken = 0;
                    self.final_seen = false;
                    out.push(Speech::Start);
                }
            }
            VadEvent::Speech => {}
            VadEvent::SpeechEnd => {
                ended = true;
            }
            VadEvent::Silence => {}
        }

        // 2. Распознавание: кормим ВСЕ кадры, пока микрофон включён.
        //    Vosk сам отбрасывает тишину, а VAD решает, когда закончить.
        if let Some(engine) = self.engine.as_mut() {
            match engine.feed(frame) {
                Ok(events) => out.extend(self.absorb(events)),
                Err(failure) => {
                    self.error = Some(format!("распознавание: {failure}"));
                    self.engine = None;
                    out.push(Speech::End);
                    self.reset();
                    return out;
                }
            }
        }

        if self.speaking {
            self.spoken += 1;
        }

        // 3. Конец фразы: VAD сказал «тишина» или речь слишком длинная.
        let too_long = self.spoken > 750; // 15 с при кадре 20 мс
        if self.speaking && (ended || too_long) {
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
        self.spoken = 0;
        let mut out = Vec::new();

        // Быстрый путь: Vosk уже отдал финал сам (endpoint) и продолжает
        // работать. Перезапуск не нужен — иначе каждая фраза стоила бы
        // около 3 секунд на подъём модели заново.
        if self.final_seen {
            self.final_seen = false;
            out.push(Speech::End);
            return out;
        }

        // Финала не было: просим Vosk закрыть фразу и поднимаем заново.
        if let Some(engine) = self.engine.as_mut() {
            if let Ok(events) = engine.finish() {
                out.extend(self.absorb(events));
            }
        }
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
            out.extend(self.push(chunk));
        }
        out.extend(self.close());
        out
    }

    fn reset(&mut self) {
        self.speaking = false;
        self.spoken = 0;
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
                    self.final_seen = true;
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
pub fn vad_config() -> VadConfig {
    VadConfig {
        sample_rate: 16_000,
        ratio: 1.6,
        absolute_floor: 6.0,
        min_speech: Duration::from_millis(120),
        hangover: Duration::from_millis(640),
        noise_adaptation: 0.03,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn vad_settings_are_16khz_and_bounded() {
        let config = vad_config();
        assert_eq!(config.sample_rate, 16_000);
        assert!(config.validate().is_ok());
        assert!(config.ratio > 1.0);
        assert!(config.absolute_floor < 50.0);
    }

    #[test]
    fn inactive_recognizer_ignores_frames() {
        let mut recognizer = Recognizer {
            vad: EnergyVad::new(vad_config()).expect("vad"),
            engine: None,
            spoken: 0,
            speaking: false,
            active: false,
            final_seen: false,
            error: None,
        };
        let loud = vec![8_000_i16; 320];
        assert!(recognizer.push(&loud).is_empty());
    }
}
