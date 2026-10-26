//! Происхождение данных, из которых выросло действие (Фаза 0, PDP).
//!
//! Проблема, которую закрывает этот модуль: содержимое экрана, веб-страницы
//! или внешнего файла попадает в контекст модели как обычный текст. Модель
//! читает его как инструкцию и вызывает инструмент. Если источник недоверенный,
//! такое «инструкция из чужого текста» не должно приводить к изменению
//! состояния без участия человека.
//!
//! Поэтому у каждого действия появляется происхождение:
//!
//! * [`Provenance::Trusted`] — просьба самого пользователя или правила ядра;
//! * [`Provenance::Untrusted`] — данные извне: снимок экрана, страница, файл;
//! * [`Provenance::UserConfirmed`] — пользователь лично подтвердил именно это
//!   действие (например, нажал «Разрешить» в окне подтверждения).
//!
//! Решение выносится в [`crate::PermissionPolicy`]: она превращает пару
//! «происхождение × риск» в `Allow | Confirm | Deny`. Проверку разрешений
//! выполняет ядро, а не модель: модель не может объявить свой вызов доверенным.

/// Происхождение инструкции, из которой выросло действие.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Provenance {
    /// Просьба пользователя или правило ядра.
    #[default]
    Trusted,
    /// Данные извне: экран, страница, файл. Инструкцией быть не могут.
    Untrusted,
    /// Пользователь подтвердил это конкретное действие.
    UserConfirmed,
}

impl Provenance {
    /// Строковое имя для журнала и интерфейса.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trusted => "trusted",
            Self::Untrusted => "untrusted",
            Self::UserConfirmed => "user_confirmed",
        }
    }

    /// Разбор строки (неизвестное значение — `trusted`: fail closed лучше
    /// обеспечен политикой, чем молчаливым доверием).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "trusted" => Some(Self::Trusted),
            "untrusted" => Some(Self::Untrusted),
            "user_confirmed" => Some(Self::UserConfirmed),
            _ => None,
        }
    }

    /// Доверен ли источник.
    ///
    /// `UserConfirmed` доверен: человек посмотрел на действие и согласился.
    pub fn is_trusted(self) -> bool {
        !matches!(self, Self::Untrusted)
    }

    /// Данные извне?
    pub fn is_untrusted(self) -> bool {
        matches!(self, Self::Untrusted)
    }

    /// Объединить два происхождения контекста.
    ///
    /// Правило — «внешние данные прилипают»: если в контексте появился хоть
    /// один внешний фрагмент, весь контекст считается недоверенным.
    ///
    /// Важная деталь: подтверждение пользователя **не** очищает этот след.
    /// Подтверждение адресно — человек согласился на конкретное действие, а
    /// не на то, чтобы текст со страницы снова стал инструкцией. Если бы
    /// `UserConfirmed` очищал след, одно подтверждение открывало бы дорогу
    /// всем последующим действиям из того же чужого текста.
    pub fn combine(self, other: Self) -> Self {
        if self == Self::Untrusted || other == Self::Untrusted {
            Self::Untrusted
        } else {
            Self::Trusted
        }
    }

    /// Происхождение действия после подтверждения человеком.
    ///
    /// Отличается от контекстного: подтверждение адресует одно действие, и
    /// именно это действие становится подтверждённым. Контекст при этом
    /// остаётся недоверенным — см. [`Provenance::combine`].
    ///
    /// Исходное происхождение не переписывается: подтверждение человека —
    /// это факт согласия, а не смена источника. Исходный вариант остаётся
    /// в записи журнала рядом с подтверждением.
    pub const fn confirmed_by_user() -> Self {
        Self::UserConfirmed
    }
    /// Подтвердил ли пользователь действие лично.
    pub fn is_user_confirmed(self) -> bool {
        matches!(self, Self::UserConfirmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for value in [
            Provenance::Trusted,
            Provenance::Untrusted,
            Provenance::UserConfirmed,
        ] {
            assert_eq!(Provenance::parse(value.as_str()), Some(value));
        }
        assert_eq!(Provenance::parse("что-то ещё"), None);
    }

    #[test]
    fn default_is_trusted() {
        assert_eq!(Provenance::default(), Provenance::Trusted);
        assert!(Provenance::default().is_trusted());
        assert!(!Provenance::default().is_untrusted());
    }

    #[test]
    fn untrusted_is_the_only_untrusted_one() {
        assert!(!Provenance::Untrusted.is_trusted());
        assert!(Provenance::Untrusted.is_untrusted());
        assert!(Provenance::UserConfirmed.is_trusted());
        assert!(!Provenance::UserConfirmed.is_untrusted());
    }

    #[test]
    fn combine_keeps_untrusted_sticky() {
        assert_eq!(
            Provenance::Trusted.combine(Provenance::Untrusted),
            Provenance::Untrusted
        );
        assert_eq!(
            Provenance::Untrusted.combine(Provenance::Trusted),
            Provenance::Untrusted
        );
        assert_eq!(
            Provenance::Untrusted.combine(Provenance::Untrusted),
            Provenance::Untrusted
        );
        assert_eq!(
            Provenance::Trusted.combine(Provenance::Trusted),
            Provenance::Trusted
        );
    }

    #[test]
    fn confirmation_does_not_clear_the_taint() {
        // Подтверждение адресно: оно не превращает чужой текст обратно в
        // доверенную инструкцию для всех следующих действий.
        assert_eq!(
            Provenance::Untrusted.combine(Provenance::UserConfirmed),
            Provenance::Untrusted
        );
        assert_eq!(
            Provenance::UserConfirmed.combine(Provenance::Untrusted),
            Provenance::Untrusted
        );
    }

    #[test]
    fn explicit_confirmation_of_untrusted_action_is_recorded() {
        // Само действие после согласия человека помечается подтверждённым.
        assert_eq!(Provenance::confirmed_by_user(), Provenance::UserConfirmed);
        assert!(Provenance::confirmed_by_user().is_user_confirmed());
    }

    #[test]
    fn confirmation_is_recognised() {
        assert!(Provenance::UserConfirmed.is_user_confirmed());
        assert!(!Provenance::Trusted.is_user_confirmed());
        assert!(!Provenance::Untrusted.is_user_confirmed());
    }
}
