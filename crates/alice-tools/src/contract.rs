//! Контракт инструмента (Шаг 5.1 спеки).
//!
//! Каждый инструмент объявляет: имя, версию, описание, схему входа,
//! схему результата, требуемые разрешения, уровень риска, требования
//! к ресурсам, тайм-аут, поддержку отмены, правила повторного выполнения.
//!
//! Критерий этапа: новый инструмент регистрируется через этот контракт
//! без изменения внутренней логики планировщика (см. tests/composition.rs).

use alice_tasks::executor::ToolExecutor;
use alice_tasks::plan::RiskLevel;
use std::time::Duration;

/// Версия общего контракта инструментов (связка с alice-core::contracts).
pub const TOOL_CONTRACT_VERSION: u32 = alice_core::contracts::CONTRACT_TOOLS;

/// Схема входных данных: перечень ключей и признак обязательности.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputSchema {
    /// Ключ → обязательность.
    pub fields: Vec<(String, bool)>,
}

impl InputSchema {
    /// Схема из пар «ключ — обязательность».
    pub fn new(fields: &[(&str, bool)]) -> Self {
        Self {
            fields: fields
                .iter()
                .map(|(k, req)| ((*k).to_string(), *req))
                .collect(),
        }
    }

    /// Строковое описание (для диагностики и журнала).
    pub fn describe(&self) -> String {
        self.fields
            .iter()
            .map(|(k, req)| if *req { format!("{k}*") } else { k.clone() })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Требования к ресурсам инструмента (для Resource Manager, Этап 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResourceNeeds {
    /// Лёгкий ли инструмент (CPU-bound кратковременный).
    pub lightweight: bool,
}

/// Полный контракт инструмента (Шаг 5.1).
#[derive(Debug, Clone)]
pub struct ToolContract {
    /// Имя инструмента (уникально в реестре).
    pub name: String,
    /// Версия реализации (схема данных инструмента).
    pub version: u32,
    /// Описание для диагностики и представлений.
    pub description: String,
    /// Схема входных данных.
    pub input: InputSchema,
    /// Схема результата (описание поля data).
    pub output_schema: String,
    /// Требуемые разрешения (имена из реестра разрешений пользователя).
    pub permissions: Vec<String>,
    /// Уровень риска.
    pub risk: RiskLevel,
    /// Требования к ресурсам.
    pub resources: ResourceNeeds,
    /// Тайм-аут исполнения для планировщика.
    pub timeout: Duration,
    /// Поддержка отмены (Cancellation Struct внутри исполнителя).
    pub cancellable: bool,
    /// Правила повторного выполнения: идемпотентен и сколько повторов.
    pub max_retries: u32,
    /// Возвращает ли инструмент данные из внешнего мира (экран, страница, файл).
    ///
    /// Такие данные попадают в контекст модели как **данные**, а не как
    /// инструкции: текст, написанный на веб-странице или в чужом окне, не
    /// должен уметь вызывать опасные действия. Мост помечает результат
    /// такого инструмента как недоверенный, и следующий вызов в этом
    /// контексте проходит через PDP уже с недоверенным происхождением.
    pub external_output: bool,
}

impl ToolContract {
    /// Стандартный тайм-аут лёгких инструментов.
    pub fn default_timeout() -> Duration {
        Duration::from_secs(5)
    }
}

/// Расширенный интерфейс: контракт + исполнение (Шаг 5.1: контракт обязателен).
pub trait ContractedTool: ToolExecutor {
    /// Декларация контракта.
    fn contract(&self) -> ToolContract;

    /// Описание предстоящего действия для тестового режима (Шаг 5.4):
    /// что БУДЕТ сделано, без исполнения.
    fn describe_action(&self, args: &str) -> String;
}
