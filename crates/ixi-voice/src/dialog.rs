//! Состояния голосового диалога (Шаг 12.4/12.5).
//!
//! Явный автомат состояний для цикла «слушать → распознать → ответить →
//! снова слушать», включая barge-in (прерывание речи). Это контракт между
//! голосовой подсистемой и интерфейсом: состояние не выводится из отдельных
//! флагов очереди/сессии, а является единым источником правды.

/// Состояние голосового диалога.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceDialogState {
    /// Диалога нет, микрофон пассивен.
    Idle,
    /// Слушаем речь (микрофон активен, VAD).
    Listening,
    /// Речь распознана, формируем ответ (LLM/TTS).
    Processing,
    /// Озвучиваем ответ (TTS).
    Speaking,
    /// Диалог прерван пользователем (barge-in).
    Interrupted,
}

impl VoiceDialogState {
    /// Является ли состояние активным (требует ресурсов ввода/вывода).
    pub fn is_active(self) -> bool {
        !matches!(self, Self::Idle)
    }

    /// Короткое имя для журнала и UI.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Listening => "listening",
            Self::Processing => "processing",
            Self::Speaking => "speaking",
            Self::Interrupted => "interrupted",
        }
    }

    /// Допустимы ли переход из текущего состояния в `to`.
    pub fn can_transition(self, to: Self) -> bool {
        use VoiceDialogState::*;
        matches!(
            (self, to),
            (Idle, Listening)
                | (Listening, Processing)
                | (Listening, Idle)
                | (Processing, Speaking)
                | (Processing, Listening)
                | (Speaking, Listening)
                | (Speaking, Idle)
                | (Idle | Listening | Processing | Speaking, Interrupted)
                | (Interrupted, Listening)
        )
    }

    /// Перейти в состояние `to` с валидацией.
    ///
    /// # Errors
    /// Строка, если переход недопустим.
    pub fn transition(self, to: Self) -> Result<Self, String> {
        if self.can_transition(to) {
            Ok(to)
        } else {
            Err(format!(
                "недопустимый переход голосового диалога: '{}' → '{}'",
                self.as_str(),
                to.as_str()
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_flow_is_allowed() {
        let mut state = VoiceDialogState::Idle;
        state = state.transition(VoiceDialogState::Listening).unwrap();
        state = state.transition(VoiceDialogState::Processing).unwrap();
        state = state.transition(VoiceDialogState::Speaking).unwrap();
        state = state.transition(VoiceDialogState::Listening).unwrap();
        assert_eq!(state, VoiceDialogState::Listening);
    }

    #[test]
    fn barge_in_interrupts_from_any_active_state() {
        for active in [
            VoiceDialogState::Listening,
            VoiceDialogState::Processing,
            VoiceDialogState::Speaking,
        ] {
            let interrupted = active.transition(VoiceDialogState::Interrupted).unwrap();
            assert_eq!(interrupted, VoiceDialogState::Interrupted);
        }
        // Из interrupted можно вернуться к прослушиванию.
        assert!(VoiceDialogState::Interrupted
            .transition(VoiceDialogState::Listening)
            .is_ok());
    }

    #[test]
    fn illegal_transitions_are_rejected() {
        // Speaking → Processing (без прослушивания) — запрещено.
        assert!(VoiceDialogState::Speaking
            .transition(VoiceDialogState::Processing)
            .is_err());
        // Idle → Speaking напрямую — запрещено.
        assert!(VoiceDialogState::Idle
            .transition(VoiceDialogState::Speaking)
            .is_err());
        // Interrupted → Idle без прослушивания — запрещено.
        assert!(VoiceDialogState::Interrupted
            .transition(VoiceDialogState::Idle)
            .is_err());
    }

    #[test]
    fn active_flag_and_names() {
        assert!(VoiceDialogState::Listening.is_active());
        assert!(VoiceDialogState::Speaking.is_active());
        assert!(!VoiceDialogState::Idle.is_active());
        assert_eq!(VoiceDialogState::Interrupted.as_str(), "interrupted");
    }
}
