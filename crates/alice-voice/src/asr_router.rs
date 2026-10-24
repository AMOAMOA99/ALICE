//! Маршрутизация распознавания речи по профилю (Шаг 6, STT Router).
//!
//! Router выбирает движок/модель STT по профилю ресурсов и требуемому качеству.
//! Правило проекта: **не заявлять то, что не проверено бенчмарком**. Сейчас
//! фактический движок — Vosk (офлайн). faster-whisper не подключён, пока не
//! пройден бенчмарк против Vosk (гейт D5): WER/CER, задержка, RAM/VRAM.
//! Поэтому выбор для всех профилей возвращает Vosk, а флаг
//! [`AsrEngineChoice::pending_benchmark`] честно указывает, какой профиль
//! ожидает бенчмарка, чтобы переключиться.

/// Профиль STT: требования к качеству и ресурсам.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SttProfile {
    /// Быстрый ответ, минимальная задержка (короткие команды).
    Fast,
    /// Баланс качества и скорости.
    Normal,
    /// Максимальная точность (допустима задержка).
    Accurate,
    /// Минимум ресурсов (слабые машины).
    LowResource,
    /// Только локальное распознавание (без сети), всегда.
    Offline,
}

impl SttProfile {
    /// Все профили.
    pub const ALL: [SttProfile; 5] = [
        SttProfile::Fast,
        SttProfile::Normal,
        SttProfile::Accurate,
        SttProfile::LowResource,
        SttProfile::Offline,
    ];

    /// Короткое имя.
    pub fn as_str(self) -> &'static str {
        match self {
            SttProfile::Fast => "fast",
            SttProfile::Normal => "normal",
            SttProfile::Accurate => "accurate",
            SttProfile::LowResource => "low_resource",
            SttProfile::Offline => "offline",
        }
    }

    /// Требует ли профиль офлайн-режима (всегда).
    pub fn requires_offline(self) -> bool {
        true
    }
}

/// Выбранный движок распознавания.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrEngineChoice {
    /// Провайдер: `vosk` (фактический) или `faster-whisper` (ожидает бенчмарка).
    pub provider: &'static str,
    /// Имя модели/набор.
    pub model: String,
    /// Работает локально, без сети.
    pub offline: bool,
    /// Профиль хотел бы лучший движок, но он ещё не проверен бенчмарком.
    pub pending_benchmark: bool,
}

/// STT Router: выбор движка по профилю без скрытых «успехов».
pub struct SttRouter;

impl SttRouter {
    /// Выбрать движок для профиля.
    ///
    /// Сейчас все профили получают Vosk: faster-whisper не подключён до
    /// бенчмарка (гейт D5). Профили `Accurate`/`Fast` помечаются как ожидающие
    /// пересмотра после бенчмарка.
    pub fn choose(profile: SttProfile) -> AsrEngineChoice {
        // Модель — фактическая, какую выберет `VoskConfig::discover()` (енв
        // `ALICE_VOSK_MODEL` или лучшая из установленных), а не застывшая
        // строка: иначе телеметрия врёт, какая модель реально распознаёт.
        let model = crate::vosk::VoskConfig::discover()
            .ok()
            .map(|config| config.model_name())
            .unwrap_or_else(|| "vosk-model-small-ru-0.22".to_string());
        AsrEngineChoice {
            provider: "vosk",
            model,
            offline: true,
            pending_benchmark: matches!(profile, SttProfile::Accurate | SttProfile::Fast),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_profiles_are_offline_vosk_for_now() {
        for profile in SttProfile::ALL {
            let choice = SttRouter::choose(profile);
            assert_eq!(choice.provider, "vosk");
            assert!(choice.offline);
            assert!(!choice.model.is_empty());
        }
    }

    #[test]
    fn accurate_and_fast_mark_pending_benchmark() {
        assert!(SttRouter::choose(SttProfile::Accurate).pending_benchmark);
        assert!(SttRouter::choose(SttProfile::Fast).pending_benchmark);
        assert!(!SttRouter::choose(SttProfile::Normal).pending_benchmark);
        assert!(!SttRouter::choose(SttProfile::LowResource).pending_benchmark);
        assert!(!SttRouter::choose(SttProfile::Offline).pending_benchmark);
    }

    #[test]
    fn profile_names_are_stable() {
        assert_eq!(SttProfile::LowResource.as_str(), "low_resource");
        assert_eq!(SttProfile::Offline.as_str(), "offline");
        assert!(SttProfile::Offline.requires_offline());
    }
}
