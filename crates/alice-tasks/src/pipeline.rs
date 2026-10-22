//! Единый API цикла выполнения: OBSERVE → INTERPRET → PLAN → VALIDATE →
//! EXECUTE → VERIFY → RECOVER.
//!
//! Это каркас оркестрации: он не дублирует планировщик, а задаёт обязательный
//! порядок фаз и единую точку входа для сложных задач. Каждая фаза
//! реализуется драйвером ([`CycleDriver`]): восприятие/интерпретация/план/…
//! в живом приложении подключают существующие модули (snapshot, LLM,
//! `TaskManager`, verify, recovery). Фаза считается пройденной только когда
//! её реализация вернула `Ok`; при сбое выполняется [`CycleDriver::recover`].

/// Фаза цикла выполнения.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    /// OBSERVE — понять текущее состояние (экран, UIA, память).
    Observe,
    /// INTERPRET — сформулировать намерение/потребность.
    Interpret,
    /// PLAN — составить план действий.
    Plan,
    /// VALIDATE — проверить план (инструменты, зависимости, риски, одобрение).
    Validate,
    /// EXECUTE — выполнить план шаг за шагом.
    Execute,
    /// VERIFY — подтвердить результат наблюдением.
    Verify,
    /// RECOVER — восстановиться после сбоя.
    Recover,
}

impl Phase {
    /// Прогрессивные фазы цикла (RECOVER запускается только при сбое).
    pub const PROGRESS_ORDER: [Phase; 6] = [
        Phase::Observe,
        Phase::Interpret,
        Phase::Plan,
        Phase::Validate,
        Phase::Execute,
        Phase::Verify,
    ];

    /// Индекс фазы в каноническом порядке.
    pub fn index(self) -> usize {
        match self {
            Phase::Observe => 0,
            Phase::Interpret => 1,
            Phase::Plan => 2,
            Phase::Validate => 3,
            Phase::Execute => 4,
            Phase::Verify => 5,
            Phase::Recover => 6,
        }
    }

    /// Короткое имя для журнала.
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Observe => "observe",
            Phase::Interpret => "interpret",
            Phase::Plan => "plan",
            Phase::Validate => "validate",
            Phase::Execute => "execute",
            Phase::Verify => "verify",
            Phase::Recover => "recover",
        }
    }
}

/// Итог одного прохода цикла.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineReport {
    /// Фазы, пройденные успешно (в порядке цикла).
    pub phases: Vec<Phase>,
    /// Фаза, на которой цикл остановился из-за сбоя.
    pub stopped_at: Option<Phase>,
    /// Было ли выполнено восстановление (и оно не сообщило об ошибке).
    pub recovered: bool,
}

impl PipelineReport {
    /// Полный успешный проход (все семь фаз).
    pub fn is_complete(&self) -> bool {
        self.stopped_at.is_none() && !self.recovered
    }
}

/// Драйвер цикла: реализация каждой фазы.
pub trait CycleDriver {
    /// OBSERVE.
    fn observe(&mut self) -> Result<(), String>;
    /// INTERPRET.
    fn interpret(&mut self) -> Result<(), String>;
    /// PLAN.
    fn plan(&mut self) -> Result<(), String>;
    /// VALIDATE.
    fn validate(&mut self) -> Result<(), String>;
    /// EXECUTE.
    fn execute(&mut self) -> Result<(), String>;
    /// VERIFY.
    fn verify(&mut self) -> Result<(), String>;
    /// RECOVER: вернуть `true`, если восстановление выполнено успешно.
    fn recover(&mut self) -> Result<bool, String>;
}

/// Запустить цикл по каноническому порядку фаз.
///
/// Если фаза возвращает `Err`, цикл останавливается, вызывается `recover`,
/// и возвращается отчёт. Успешно пройденные фазы фиксируются в
/// [`PipelineReport::phases`].
pub fn run_cycle(driver: &mut dyn CycleDriver) -> PipelineReport {
    let mut phases = Vec::new();
    for phase in Phase::PROGRESS_ORDER {
        let result = match phase {
            Phase::Observe => driver.observe(),
            Phase::Interpret => driver.interpret(),
            Phase::Plan => driver.plan(),
            Phase::Validate => driver.validate(),
            Phase::Execute => driver.execute(),
            Phase::Verify => driver.verify(),
            Phase::Recover => unreachable!("RECOVER не прогрессивная фаза"),
        };
        match result {
            Ok(()) => phases.push(phase),
            Err(_) => {
                let recovered = driver.recover().unwrap_or(false);
                return PipelineReport {
                    phases,
                    stopped_at: Some(phase),
                    recovered,
                };
            }
        }
    }
    PipelineReport {
        phases,
        stopped_at: None,
        recovered: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Драйвер, который всегда успешен.
    struct AlwaysOk;
    impl CycleDriver for AlwaysOk {
        fn observe(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn interpret(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn plan(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn validate(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn execute(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn verify(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn recover(&mut self) -> Result<bool, String> {
            Ok(true)
        }
    }

    /// Драйвер, который падает на EXECUTE и восстанавливается.
    struct FailAtExecute {
        executed: bool,
    }
    impl CycleDriver for FailAtExecute {
        fn observe(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn interpret(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn plan(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn validate(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn execute(&mut self) -> Result<(), String> {
            self.executed = true;
            Err("инструмент недоступен".to_string())
        }
        fn verify(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn recover(&mut self) -> Result<bool, String> {
            Ok(true)
        }
    }

    #[test]
    fn phase_order_is_canonical() {
        let names: Vec<&str> = Phase::PROGRESS_ORDER.iter().map(|p| p.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "observe",
                "interpret",
                "plan",
                "validate",
                "execute",
                "verify"
            ]
        );
        for (i, phase) in Phase::PROGRESS_ORDER.iter().enumerate() {
            assert_eq!(phase.index(), i);
        }
    }

    #[test]
    fn full_success_runs_all_phases() {
        let mut driver = AlwaysOk;
        let report = run_cycle(&mut driver);
        assert!(report.is_complete());
        assert_eq!(
            report.phases,
            vec![
                Phase::Observe,
                Phase::Interpret,
                Phase::Plan,
                Phase::Validate,
                Phase::Execute,
                Phase::Verify,
            ]
        );
        assert_eq!(report.stopped_at, None);
    }

    #[test]
    fn failure_reports_stopped_phase_and_recovery() {
        let mut driver = FailAtExecute { executed: false };
        let report = run_cycle(&mut driver);
        assert!(!report.is_complete());
        assert_eq!(report.stopped_at, Some(Phase::Execute));
        assert!(report.recovered);
        assert!(driver.executed);
        assert!(report.phases.contains(&Phase::Plan));
        assert!(!report.phases.contains(&Phase::Execute));
        assert!(!report.phases.contains(&Phase::Verify));
    }
}
