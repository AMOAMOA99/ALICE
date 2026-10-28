//! Определение речевой активности (VAD).
//!
//! VAD решает две задачи: не отправлять в распознавание тишину и не терять
//! начало фразы. Порог адаптируется к уровню шума в помещении, но не опускается
//! ниже абсолютного предела — иначе шум вентилятора считался бы речью.
//!
//! Решение принимается по энергии кадра; это детерминированный алгоритм,
//! который проверяется на синтетических сигналах, а не «на слух».

use std::time::Duration;

use crate::error::{Result, VoiceError};

/// Параметры VAD.
#[derive(Clone, Debug, PartialEq)]
pub struct VadConfig {
    /// Частота дискретизации, Гц.
    pub sample_rate: u32,
    /// Во сколько раз речь должна превышать оценку шума.
    pub ratio: f32,
    /// Абсолютный нижний порог RMS: тише этого речь не считается.
    pub absolute_floor: f32,
    /// Минимальная длительность речи для запуска.
    pub min_speech: Duration,
    /// Сколько тишины терпеть, прежде чем считать фразу законченной.
    pub hangover: Duration,
    /// Скорость адаптации оценки шума (0…1 за кадр).
    pub noise_adaptation: f32,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            sample_rate: 16_000,
            ratio: 3.0,
            absolute_floor: 250.0,
            min_speech: Duration::from_millis(200),
            hangover: Duration::from_millis(400),
            noise_adaptation: 0.05,
        }
    }
}

impl VadConfig {
    /// Проверить параметры до начала работы.
    pub fn validate(&self) -> Result<()> {
        if self.sample_rate == 0 {
            return Err(VoiceError::Invalid(
                "частота дискретизации VAD не может быть нулевой".into(),
            ));
        }
        if !(1.0..=100.0).contains(&self.ratio) {
            return Err(VoiceError::Invalid(format!(
                "отношение сигнал/шум вне диапазона 1…100: {}",
                self.ratio
            )));
        }
        if !self.absolute_floor.is_finite() || self.absolute_floor < 0.0 {
            return Err(VoiceError::Invalid(
                "абсолютный порог должен быть неотрицательным числом".into(),
            ));
        }
        if !(0.0..=1.0).contains(&self.noise_adaptation) {
            return Err(VoiceError::Invalid(
                "скорость адаптации шума должна быть в диапазоне 0…1".into(),
            ));
        }
        if self.min_speech.is_zero() {
            return Err(VoiceError::Invalid(
                "минимальная длительность речи должна быть больше нуля".into(),
            ));
        }
        Ok(())
    }
}

/// Событие VAD для очередного кадра.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VadEvent {
    /// Речи нет.
    Silence,
    /// Начало речи (порог и минимальная длительность достигнуты).
    SpeechStart,
    /// Речь продолжается.
    Speech,
    /// Речь закончилась (сработал hangover).
    SpeechEnd,
}

/// Энергетический VAD с адаптацией к шуму.
#[derive(Clone, Debug)]
pub struct EnergyVad {
    config: VadConfig,
    noise_floor: f32,
    speech_samples: usize,
    quiet_samples: usize,
    speaking: bool,
}

impl EnergyVad {
    /// Новый VAD с проверкой параметров.
    pub fn new(config: VadConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            noise_floor: (config.absolute_floor / 3.0).max(10.0),
            config,
            speech_samples: 0,
            quiet_samples: 0,
            speaking: false,
        })
    }

    /// Текущая оценка уровня шума (RMS).
    pub fn noise_floor(&self) -> f32 {
        self.noise_floor
    }

    /// Идёт ли речь прямо сейчас.
    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    /// Обработать кадр PCM.
    pub fn push(&mut self, frame: &[i16]) -> VadEvent {
        if frame.is_empty() || self.config.sample_rate == 0 {
            return VadEvent::Silence;
        }
        let rms = rms(frame);
        let threshold = (self.noise_floor * self.config.ratio).max(self.config.absolute_floor);
        let voiced = rms >= threshold;
        let min_samples = duration_samples(self.config.min_speech, self.config.sample_rate);
        let hangover_samples = duration_samples(self.config.hangover, self.config.sample_rate);

        if voiced {
            self.quiet_samples = 0;
            self.speech_samples += frame.len();
            if self.speaking {
                VadEvent::Speech
            } else if self.speech_samples >= min_samples {
                self.speaking = true;
                VadEvent::SpeechStart
            } else {
                VadEvent::Silence
            }
        } else if self.speaking {
            self.quiet_samples += frame.len();
            if self.quiet_samples >= hangover_samples {
                self.speaking = false;
                self.speech_samples = 0;
                self.quiet_samples = 0;
                VadEvent::SpeechEnd
            } else {
                VadEvent::Speech
            }
        } else {
            self.speech_samples = 0;
            let weight = self.config.noise_adaptation;
            self.noise_floor = ((1.0 - weight) * self.noise_floor + weight * rms).max(10.0);
            VadEvent::Silence
        }
    }
}

/// Среднеквадратичный уровень сигнала.
pub fn rms(frame: &[i16]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum: f64 = frame
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum();
    (sum / frame.len() as f64).sqrt() as f32
}

fn duration_samples(duration: Duration, sample_rate: u32) -> usize {
    (duration.as_secs_f64() * f64::from(sample_rate)).round() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 16_000;
    const FRAME: usize = 320; // 20 мс

    fn tone(amplitude: f64, samples: usize, phase: &mut f64) -> Vec<i16> {
        let mut frame = Vec::with_capacity(samples);
        for _ in 0..samples {
            let value = (amplitude * phase.sin()) as i16;
            *phase += 2.0 * std::f64::consts::PI * 440.0 / f64::from(RATE);
            frame.push(value);
        }
        frame
    }

    fn feed(vad: &mut EnergyVad, frame: &[i16]) -> Vec<VadEvent> {
        // Кадр может быть длиннее одного шага VAD: режем по 20 мс.
        frame.chunks(FRAME).map(|chunk| vad.push(chunk)).collect()
    }

    #[test]
    fn silence_stays_silence_and_does_not_start() {
        let mut vad = EnergyVad::new(VadConfig::default()).expect("VAD");
        let silence = vec![10i16; FRAME * 50];
        let events = feed(&mut vad, &silence);
        assert!(events.iter().all(|event| *event == VadEvent::Silence));
        assert!(!vad.is_speaking());
    }

    #[test]
    fn speech_is_bounded_by_start_and_hangover() {
        let mut vad = EnergyVad::new(VadConfig::default()).expect("VAD");
        let mut phase = 0.0;
        let speech = tone(4000.0, RATE as usize / 2, &mut phase);
        let events = feed(&mut vad, &speech);
        assert!(events.contains(&VadEvent::SpeechStart));
        assert!(vad.is_speaking());

        let quiet = vec![5i16; RATE as usize];
        let events = feed(&mut vad, &quiet);
        assert!(events.contains(&VadEvent::SpeechEnd));
        assert!(!vad.is_speaking());
    }

    #[test]
    fn short_click_does_not_trigger_recognition() {
        let mut vad = EnergyVad::new(VadConfig::default()).expect("VAD");
        let mut phase = 0.0;
        let click = tone(5000.0, FRAME * 2, &mut phase); // 40 мс < 200 мс
        let events = feed(&mut vad, &click);
        assert!(!events.contains(&VadEvent::SpeechStart));
        assert!(!vad.is_speaking());
    }

    #[test]
    fn noise_floor_adapts_but_does_not_swallow_speech() {
        let mut vad = EnergyVad::new(VadConfig::default()).expect("VAD");
        let mut phase = 0.0;
        let noise: Vec<i16> = (0..FRAME * 50)
            .map(|index| if index % 2 == 0 { 60 } else { -60 })
            .collect();
        feed(&mut vad, &noise);
        let floor = vad.noise_floor();
        assert!(floor >= 10.0);

        let speech = tone(4000.0, RATE as usize / 4, &mut phase);
        let events = feed(&mut vad, &speech);
        assert!(events.contains(&VadEvent::SpeechStart));
    }

    #[test]
    fn invalid_configuration_is_rejected() {
        assert!(EnergyVad::new(VadConfig {
            sample_rate: 0,
            ..VadConfig::default()
        })
        .is_err());

        assert!(EnergyVad::new(VadConfig {
            ratio: 0.5,
            ..VadConfig::default()
        })
        .is_err());

        // Нулевой hangover допустим (мгновенное завершение), но min_speech — нет.
        assert!(EnergyVad::new(VadConfig {
            hangover: Duration::ZERO,
            ..VadConfig::default()
        })
        .is_ok());

        assert!(EnergyVad::new(VadConfig {
            min_speech: Duration::ZERO,
            ..VadConfig::default()
        })
        .is_err());
    }
}
