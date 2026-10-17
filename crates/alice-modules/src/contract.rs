//! Контракт модуля (шаг 2.2 спеки).
//!
//! Каждый модуль объявляет свои зависимости и возможности, поддерживает
//! полный жизненный цикл и диагностику. Зависший необязательный модуль
//! не блокирует запуск (ограничение времени — на стороне реестра).

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;

/// Провайдер окружения для инициализации модуля. Будет расширяться
/// вместе с реестром сервисов (шаг 2.5), оставаясь за контрактом.
#[async_trait]
pub trait ModuleContext: Send + Sync {
    /// Значение по имени из общей конфигурации (валидация слоёв — ядро).
    fn config_value(&self, key: &str) -> Option<String>;

    /// Записать строку диагностики в общий журнал компонентов.
    fn journal(&self, message: &str);
}

/// Флаг: является ли зависимость обязательной (иначе — ограниченный
/// режим при её отсутствии).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    /// Имя компонента-зависимости.
    pub name: String,
    /// Необязательная зависимость — модуль запускается в ограниченном
    /// режиме, если её нет (шаг 2.3); обязательная — модуль отключается.
    pub required: bool,
}

impl Dependency {
    /// Обязательная зависимость.
    pub fn required(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            required: true,
        }
    }

    /// Необязательная зависимость.
    pub fn optional(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            required: false,
        }
    }
}

/// Возможность, которую модуль предоставляет другим компонентам (шаг 2.3).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Capability(pub String);

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Манифест (дескриптор) модуля.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleDescriptor {
    /// Уникальное имя модуля.
    pub name: String,
    /// Все зависимости (обязательные флаги внутри `Dependency`).
    pub deps: Vec<Dependency>,
    /// Порядок инициализации позже этого числа: меньшие — раньше.
    pub priority: i32,
    /// Допустимое ограничение времени инициализации, отличное от общего.
    pub init_timeout: Option<Duration>,
}

impl ModuleDescriptor {
    /// Простой дескриптор без зависимостей.
    pub fn simple(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            deps: Vec::new(),
            priority: 0,
            init_timeout: None,
        }
    }
}

/// Состояние модуля жизненного цикла (шаг 2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleState {
    /// Зарегистрирован, не инициализирован.
    Registered,
    /// Инициализация продолжается.
    Initializing,
    /// Готов к работе (или ограниченный режим — см. причину в отчёте).
    Ready,
    /// Работает.
    Running,
    /// Останавливается.
    Stopping,
    /// Остановлен.
    Stopped,
    /// Отказ (инициализация или работа).
    Failed,
}

/// Итог инициализации модуля.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleInitOutcome {
    /// Полная готовность.
    Ready,
    /// Ограниченный режим: необязательная зависимость недоступна
    /// или частичная инициализация (шаги 2.2–2.3).
    Degraded {
        /// Причина.
        reason: String,
    },
    /// Модуль отключён с диагностикой: обязательная зависимость
    /// отсутствует или модуль сам отказался запускаться.
    Disabled {
        /// Причина.
        reason: String,
    },
}

/// Контракт модуля (шаг 2.2: загрузка конфигурации → инициализация →
/// проверка готовности → запуск → остановка → освобождение → диагностика).
#[async_trait]
pub trait Module: Send {
    /// Дескриптор модуля (имя, зависимости, приоритет, тайм-аут).
    fn descriptor(&self) -> ModuleDescriptor;

    /// Загрузка конфигурации из контекста (до инициализации).
    /// Ошибка здесь отключает модуль с диагностикой.
    async fn load_config(&mut self, ctx: &dyn ModuleContext) -> Result<(), String>;

    /// Инициализация. Ограничена по времени реестром (шаг 2.2).
    async fn init(&mut self, ctx: &dyn ModuleContext) -> ModuleInitOutcome;

    /// Проверка готовности (health, шаг 7.2). Быстрая операция.
    async fn ready_check(&self) -> Result<(), String>;

    /// Запуск фоновых задач модуля.
    async fn start(&mut self) -> Result<(), String>;

    /// Остановка (должна быть ограничена по времени, шаг 2.8).
    async fn stop(&mut self) -> Result<(), String>;

    /// Освобождение ресурсов. Вызывается всегда, даже после отказа.
    async fn dispose(&mut self);

    /// Диагностическое описание (появится в CLI diagnostics).
    fn diagnose(&self) -> String {
        format!("модуль '{}'", self.descriptor().name)
    }
}
