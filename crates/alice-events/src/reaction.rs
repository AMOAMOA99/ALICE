//! Политика реакции защитного контура (Этап 7, §6 ТЗ).
//!
//! Уровни реакции 1–6 из ТЗ. Политика детерминирована и **безопасна**:
//! она только классифицирует, какая реакция уместна, но не выполняет
//! действий. Опасные/необратимые действия остаются за подтверждением
//! пользователя (уровень 6), а не за решением языковой модели.

use crate::guard::{Detection, RiskLevel};

/// Уровни реакции.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReactionLevel {
    /// 1. Записать событие.
    Log,
    /// 2. Уведомить пользователя.
    Notify,
    /// 3. Собрать дополнительную диагностику.
    CollectDiagnostics,
    /// 4. Предложить исправление.
    ProposeFix,
    /// 5. Выполнить предварительно разрешённое обратимое действие.
    ExecuteApproved,
    /// 6. Запросить подтверждение перед потенциально опасным действием.
    AskConfirm,
}

impl ReactionLevel {
    /// Номер уровня.
    pub fn number(self) -> u8 {
        match self {
            Self::Log => 1,
            Self::Notify => 2,
            Self::CollectDiagnostics => 3,
            Self::ProposeFix => 4,
            Self::ExecuteApproved => 5,
            Self::AskConfirm => 6,
        }
    }

    /// Имя для журнала.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Log => "log",
            Self::Notify => "notify",
            Self::CollectDiagnostics => "collect_diagnostics",
            Self::ProposeFix => "propose_fix",
            Self::ExecuteApproved => "execute_approved",
            Self::AskConfirm => "ask_confirm",
        }
    }

    /// Человекочитаемое описание уровня.
    pub fn description(self) -> &'static str {
        match self {
            Self::Log => "записать событие",
            Self::Notify => "уведомить пользователя",
            Self::CollectDiagnostics => "собрать дополнительную диагностику",
            Self::ProposeFix => "предложить исправление",
            Self::ExecuteApproved => "выполнить предварительно разрешённое обратимое действие",
            Self::AskConfirm => "запросить подтверждение перед потенциально опасным действием",
        }
    }
}

/// Политика реакции детерминирована по уровню риска.
///
/// - Info → записать (1);
/// - Suspicious → собрать диагностику (3) и уведомить (2 — как минимум запись);
/// - High → запросить подтверждение (6): никаких авто-действий.
pub fn policy_for(risk: RiskLevel) -> ReactionLevel {
    match risk {
        RiskLevel::Info => ReactionLevel::Log,
        RiskLevel::Suspicious => ReactionLevel::CollectDiagnostics,
        RiskLevel::High => ReactionLevel::AskConfirm,
    }
}

/// Пара «обнаружение, реакция».
#[derive(Debug, Clone, PartialEq)]
pub struct Reaction {
    /// Обнаружение.
    pub detection: Detection,
    /// Уровень реакции.
    pub level: ReactionLevel,
}

/// Применить политику к списку обнаружений.
pub fn reactions_for(detections: &[Detection]) -> Vec<Reaction> {
    detections
        .iter()
        .map(|detection| Reaction {
            detection: detection.clone(),
            level: policy_for(detection.risk),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

    fn detection(risk: RiskLevel) -> Detection {
        Detection {
            title: "тест".to_string(),
            risk,
            confidence: 0.5,
            explanation: "x".to_string(),
            observed_facts: vec![],
            missing_info: vec![],
        }
    }

    #[test]
    fn policy_maps_risk_to_safe_levels() {
        assert_eq!(policy_for(RiskLevel::Info), ReactionLevel::Log);
        assert_eq!(
            policy_for(RiskLevel::Suspicious),
            ReactionLevel::CollectDiagnostics
        );
        assert_eq!(policy_for(RiskLevel::High), ReactionLevel::AskConfirm);
    }

    #[test]
    fn high_risk_never_executes_without_confirm() {
        // Критерий ТЗ: уровень 6 не выполняется автоматически.
        assert!(ReactionLevel::AskConfirm.number() >= 6);
        assert_ne!(policy_for(RiskLevel::High), ReactionLevel::ExecuteApproved);
    }

    #[test]
    fn reactions_for_applies_policy() {
        let reactions = reactions_for(&[detection(RiskLevel::Info), detection(RiskLevel::High)]);
        assert_eq!(reactions.len(), 2);
        assert_eq!(reactions[0].level, ReactionLevel::Log);
        assert_eq!(reactions[1].level, ReactionLevel::AskConfirm);
    }
}
