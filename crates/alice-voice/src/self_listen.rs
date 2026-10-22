//! Защита от самопрослушивания (Шаг 12.4/12.5).
//!
//! Когда ALICE озвучивает ответ, микрофон не должен захватывать её же речь
//! как «команду». Это чистый модуль принятия решений: он говорит, следует ли
//! обрабатывать порцию звука, исходя из состояния диалога. Реальный вывод
//! звука/запись выполняет платформа; здесь — логика фильтрации и её тесты.

use crate::dialog::VoiceDialogState;

/// Решение о том, пропустить ли порцию захваченного звука.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenDecision {
    /// Обрабатывать звук (диалог в прослушивании).
    Process,
    /// Игнорировать звук (ALICE говорит, либо диалог не активен).
    Ignore,
    /// Момент перехода: прозвучал barge-in. Звук — кандидат на прерывание.
    InterruptCandidate,
}

/// Проверить, нужно ли обрабатывать захваченный звук при данном состоянии.
pub fn decide(active: VoiceDialogState) -> ListenDecision {
    match active {
        VoiceDialogState::Listening => ListenDecision::Process,
        VoiceDialogState::Idle => ListenDecision::Ignore,
        VoiceDialogState::Processing => ListenDecision::Ignore,
        VoiceDialogState::Speaking => ListenDecision::Ignore,
        VoiceDialogState::Interrupted => ListenDecision::InterruptCandidate,
    }
}

/// Защита от самопрослушивания: обёртка над источником звука, которая
/// пропускает только те порции, что разрешены состоянием диалога.
pub struct SelfListenGuard<S> {
    source: S,
    state: VoiceDialogState,
    dropped_chunks: u64,
}

impl<S> SelfListenGuard<S> {
    /// Обернуть источник.
    pub fn new(source: S) -> Self {
        Self {
            source,
            state: VoiceDialogState::Idle,
            dropped_chunks: 0,
        }
    }

    /// Ссылка на внутренний источник (для чтения звука).
    pub fn source(&self) -> &S {
        &self.source
    }

    /// Разобрать защиту на внутренний источник.
    pub fn into_inner(self) -> S {
        self.source
    }

    /// Текущее состояние диалога.
    pub fn state(&self) -> VoiceDialogState {
        self.state
    }

    /// Перевести диалог в новое состояние (с валидацией).
    ///
    /// # Errors
    /// Строка при недопустимом переходе.
    pub fn transition(&mut self, to: VoiceDialogState) -> Result<(), String> {
        let next = self.state.transition(to)?;
        self.state = next;
        Ok(())
    }

    /// Сколько порций отброшено (для диагностики).
    pub fn dropped_chunks(&self) -> u64 {
        self.dropped_chunks
    }

    /// Пропустить порцию через защиту: вернуть `Some`, если её следует
    /// обработать, `None` — если это самопрослушивание.
    pub fn filter(
        &mut self,
        chunk: alice_platform::AudioChunk,
    ) -> Option<alice_platform::AudioChunk> {
        match decide(self.state) {
            ListenDecision::Process => Some(chunk),
            ListenDecision::Ignore => {
                self.dropped_chunks += 1;
                None
            }
            ListenDecision::InterruptCandidate => {
                // Barge-in: это намеренное прерывание речи, а не фоновый шум.
                Some(chunk)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alice_platform::{AudioChunk, PcmFormat};

    fn chunk() -> AudioChunk {
        AudioChunk {
            samples: vec![0i16; 160],
            format: PcmFormat::SPEECH,
        }
    }

    #[test]
    fn idle_and_speaking_drop_audio() {
        let mut guard = SelfListenGuard::new(());
        assert_eq!(decide(VoiceDialogState::Idle), ListenDecision::Ignore);
        assert_eq!(decide(VoiceDialogState::Speaking), ListenDecision::Ignore);
        assert_eq!(decide(VoiceDialogState::Processing), ListenDecision::Ignore);

        guard.transition(VoiceDialogState::Listening).unwrap();
        guard.transition(VoiceDialogState::Processing).unwrap();
        guard.transition(VoiceDialogState::Speaking).unwrap();
        assert!(guard.filter(chunk()).is_none());
        assert_eq!(guard.dropped_chunks(), 1);
    }

    #[test]
    fn listening_processes_and_interrupt_is_candidate() {
        let mut guard = SelfListenGuard::new(());
        guard.transition(VoiceDialogState::Listening).unwrap();
        assert!(guard.filter(chunk()).is_some());

        guard.transition(VoiceDialogState::Interrupted).unwrap();
        assert_eq!(
            decide(VoiceDialogState::Interrupted),
            ListenDecision::InterruptCandidate
        );
        assert!(guard.filter(chunk()).is_some());
    }

    #[test]
    fn speake_then_listen_cycles_without_dropping_listen() {
        let mut guard = SelfListenGuard::new(());
        guard.transition(VoiceDialogState::Listening).unwrap();
        guard.transition(VoiceDialogState::Processing).unwrap();
        guard.transition(VoiceDialogState::Speaking).unwrap();
        assert!(guard.filter(chunk()).is_none());

        // После речи снова слушаем.
        guard.transition(VoiceDialogState::Listening).unwrap();
        assert!(guard.filter(chunk()).is_some());
    }
}
