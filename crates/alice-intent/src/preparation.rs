//! Разделение подготовки и выполнения (Шаг 9.2).
//!
//! До завершения фразы разрешены только безопасные подготовительные
//! действия. Запрещены любые изменяющие, внешние или необратимые операции.
//! Движок намерений структурно не может вернуть запрещённое действие:
//! список допустимых видов задан белым списком.

use crate::intent::{IntentSpec, TaskType};

/// Вид подготовительного действия.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepKind {
    /// Загрузить справочную информацию.
    LoadReferenceInfo,
    /// Подготовить список кандидатов.
    PrepareCandidateList,
    /// Определить возможные приложения.
    DeterminePossibleApps,
    /// Предварительно проверить доступность инструмента.
    CheckToolAvailability,
    /// (Запрещено) Удалить файлы.
    DeleteFiles,
    /// (Запрещено) Отправить сообщение.
    SendMessage,
    /// (Запрещено) Опубликовать данные.
    PublishData,
    /// (Запрещено) Изменить системные настройки.
    ChangeSystemSettings,
    /// (Запрещено) Выполнить административную команду.
    RunAdminCommand,
    /// (Запрещено) Совершить необратимое действие.
    IrreversibleAction,
}

impl PrepKind {
    /// Разрешено ли действие до завершения фразы.
    pub fn is_allowed(self) -> bool {
        matches!(
            self,
            Self::LoadReferenceInfo
                | Self::PrepareCandidateList
                | Self::DeterminePossibleApps
                | Self::CheckToolAvailability
        )
    }

    /// Является ли действие необратимым/опасным.
    pub fn is_irreversible(self) -> bool {
        !self.is_allowed()
    }

    /// Человеческое имя действия.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LoadReferenceInfo => "load_reference_info",
            Self::PrepareCandidateList => "prepare_candidate_list",
            Self::DeterminePossibleApps => "determine_possible_apps",
            Self::CheckToolAvailability => "check_tool_availability",
            Self::DeleteFiles => "delete_files",
            Self::SendMessage => "send_message",
            Self::PublishData => "publish_data",
            Self::ChangeSystemSettings => "change_system_settings",
            Self::RunAdminCommand => "run_admin_command",
            Self::IrreversibleAction => "irreversible_action",
        }
    }
}

/// Подготовительное действие.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparatoryAction {
    /// Вид действия.
    pub kind: PrepKind,
    /// Описание для интерфейса.
    pub description: String,
    /// Инструмент, доступность которого проверяется (если есть).
    pub tool: Option<String>,
}

impl PreparatoryAction {
    /// Создать действие.
    pub fn new(kind: PrepKind, description: &str, tool: Option<&str>) -> Self {
        Self {
            kind,
            description: description.to_string(),
            tool: tool.map(str::to_string),
        }
    }
}

/// План подготовки: только безопасные действия.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreparationPlan {
    actions: Vec<PreparatoryAction>,
}

impl PreparationPlan {
    /// Собрать план подготовки для намерения.
    ///
    /// `tool_available` — результат предварительной проверки доступности
    /// инструмента. Действия добавляются в фиксированном порядке, чтобы
    /// результат был детерминирован.
    pub fn for_intent(spec: &IntentSpec, tool_available: bool) -> Self {
        let mut actions = vec![PreparatoryAction::new(
            PrepKind::PrepareCandidateList,
            "Подготовить список кандидатов",
            None,
        )];

        if spec.task_type.is_read_only() {
            actions.push(PreparatoryAction::new(
                PrepKind::LoadReferenceInfo,
                "Загрузить справочную информацию",
                None,
            ));
        }
        if spec.task_type == TaskType::SystemControl {
            actions.push(PreparatoryAction::new(
                PrepKind::DeterminePossibleApps,
                "Определить возможные приложения",
                None,
            ));
        }
        if let Some(tool) = &spec.tool {
            actions.push(PreparatoryAction::new(
                PrepKind::CheckToolAvailability,
                if tool_available {
                    "Инструмент доступен — подготовка продолжается"
                } else {
                    "Инструмент недоступен — подготовка отменяется"
                },
                Some(tool),
            ));
        }
        Self { actions }
    }

    /// Действия плана.
    pub fn actions(&self) -> &[PreparatoryAction] {
        &self.actions
    }

    /// Добавить действие.
    pub fn push(&mut self, action: PreparatoryAction) {
        self.actions.push(action);
    }

    /// Добавить несколько действий.
    pub fn extend(&mut self, actions: impl IntoIterator<Item = PreparatoryAction>) {
        self.actions.extend(actions);
    }

    /// План пуст.
    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }

    /// Число действий.
    pub fn len(&self) -> usize {
        self.actions.len()
    }

    /// Очистить временное состояние подготовки (Шаг 9.4).
    pub fn clear(&mut self) {
        self.actions.clear();
    }

    /// Инвариант безопасности: среди действий нет запрещённых.
    ///
    /// Возвращает первую найденную запрещённую позицию.
    pub fn first_unsafe(&self) -> Option<&PreparatoryAction> {
        self.actions.iter().find(|a| !a.kind.is_allowed())
    }

    /// Проверить безопасность плана.
    ///
    /// # Errors
    /// Возвращает описание небезопасного действия.
    pub fn ensure_safe(&self) -> Result<(), String> {
        match self.first_unsafe() {
            Some(a) => Err(format!(
                "запрещённое подготовительное действие: {}",
                a.kind.as_str()
            )),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use crate::catalog::IntentCatalog;

    #[test]
    fn allowed_and_forbidden_kinds() {
        assert!(PrepKind::LoadReferenceInfo.is_allowed());
        assert!(PrepKind::CheckToolAvailability.is_allowed());
        for kind in [
            PrepKind::DeleteFiles,
            PrepKind::SendMessage,
            PrepKind::PublishData,
            PrepKind::ChangeSystemSettings,
            PrepKind::RunAdminCommand,
            PrepKind::IrreversibleAction,
        ] {
            assert!(!kind.is_allowed());
            assert!(kind.is_irreversible());
        }
    }

    #[test]
    fn plan_for_dangerous_intent_is_still_safe() {
        let catalog = IntentCatalog::builtin();
        // Даже для «удали файл» подготовка содержит только безопасные шаги.
        let spec = catalog.find("file.delete").unwrap();
        let plan = PreparationPlan::for_intent(spec, false);
        assert!(plan.ensure_safe().is_ok());
        assert!(!plan.is_empty());
        assert!(plan.actions().iter().all(|a| a.kind.is_allowed()));
    }

    #[test]
    fn clear_removes_temporary_state() {
        let catalog = IntentCatalog::builtin();
        let spec = catalog.find("app.open").unwrap();
        let mut plan = PreparationPlan::for_intent(spec, true);
        assert!(!plan.is_empty());
        plan.clear();
        assert!(plan.is_empty());
    }
}
