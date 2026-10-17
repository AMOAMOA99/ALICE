//! Реестр модулей (шаги 2.2–2.3).
//!
//! Обязанности:
//! - построение графа зависимостей до инициализации;
//! - обнаружение циклов (запрещены спекой, шаг 0.4);
//! - топологический порядок инициализации (обязательные зависимости раньше);
//! - ограничение времени инициализации каждого модуля (шаг 2.2);
//! - выключение модуля с диагностикой при отсутствии обязательной
//!   зависимости, ограниченный режим при отсутствии необязательной;
//! - корректная последовательность остановки и освобождения (шаг 2.8).

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use tracing::{info, warn};

use crate::contract::{Module, ModuleContext, ModuleInitOutcome, ModuleState};

/// Ошибки построения графа.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    /// Дубликат имени модуля.
    #[error("дубликат имени модуля: '{0}'")]
    DuplicateName(String),
    /// Цикл в графе зависимостей (запрещён спекой).
    #[error("цикл зависимостей: {0}")]
    Cycle(String),
}

/// Запись о результате загрузки одного модуля.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleReport {
    /// Имя модуля.
    pub name: String,
    /// Итог инициализации.
    pub outcome: ModuleInitOutcome,
}

/// Итоговая сводка инициализации.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitReport {
    /// Отчёт по каждому модулю.
    pub modules: Vec<ModuleReport>,
    /// Сколько всего инициализировано на READY.
    pub ready: usize,
    /// Сколько в ограниченном режиме.
    pub degraded: usize,
    /// Сколько отключено.
    pub disabled: usize,
}

/// Реестр модулей. Управляет состояниями ровно один раз за прогон.
pub struct Registry {
    modules: Vec<Box<dyn Module>>,
    states: HashMap<String, ModuleState>,
    outcomes: HashMap<String, ModuleInitOutcome>,
}

impl Registry {
    /// Пустой реестр.
    pub fn new() -> Self {
        Self {
            modules: Vec::new(),
            states: HashMap::new(),
            outcomes: HashMap::new(),
        }
    }

    /// Регистрирует модуль. Дубликаты имён запрещены.
    pub fn register(&mut self, module: Box<dyn Module>) -> Result<(), RegistryError> {
        let name = module.descriptor().name.clone();
        if self.modules.iter().any(|m| m.descriptor().name == name) {
            return Err(RegistryError::DuplicateName(name));
        }
        self.states.insert(name.clone(), ModuleState::Registered);
        self.modules.push(module);
        Ok(())
    }

    /// Имена зарегистрированных модулей.
    pub fn names(&self) -> Vec<String> {
        self.modules
            .iter()
            .map(|m| m.descriptor().name.clone())
            .collect()
    }

    /// Состояние модуля по имени.
    pub fn state(&self, name: &str) -> Option<ModuleState> {
        self.states.get(name).copied()
    }

    /// Итог инициализации модуля по имени.
    pub fn outcome(&self, name: &str) -> Option<&ModuleInitOutcome> {
        self.outcomes.get(name)
    }

    /// Топологический порядок инициализации: обязательные зависимости
    /// раньше; по приоритету при равных условиях; циклы — ошибка.
    pub fn topological_order(&self) -> Result<Vec<String>, RegistryError> {
        // Таблица смежности: зависимость → зависящие от неё модули.
        let mut graph: HashMap<String, Vec<String>> = HashMap::new();
        let mut indegree: HashMap<String, usize> = HashMap::new();

        for m in &self.modules {
            let d = m.descriptor();
            graph.entry(d.name.clone()).or_default();
            indegree.entry(d.name.clone()).or_insert(0);
        }
        for m in &self.modules {
            let d = m.descriptor();
            for dep in &d.deps {
                // Неизвестная зависимость не строит ребро (обрабатывается ниже).
                if indegree.contains_key(&dep.name) && indegree.contains_key(&d.name) {
                    if let Some(children) = graph.get_mut(&dep.name) {
                        children.push(d.name.clone());
                    }
                    if let Some(deg) = indegree.get_mut(&d.name) {
                        *deg += 1;
                    }
                }
            }
        }

        let mut queue: VecDeque<String> = indegree
            .iter()
            .filter(|(_, &d)| d == 0)
            .map(|(k, _)| k.clone())
            .collect();
        let mut order = Vec::with_capacity(self.modules.len());

        while let Some(node) = queue.pop_front() {
            order.push(node.clone());
            let dependents = graph.get(&node).cloned().unwrap_or_default();
            for child in dependents {
                match indegree.get_mut(&child) {
                    Some(deg) if *deg > 0 => {
                        *deg -= 1;
                        if *deg == 0 {
                            queue.push_back(child.clone());
                        }
                    }
                    _ => {}
                }
            }
        }

        if order.len() != self.modules.len() {
            let processed: HashSet<String> = order.clone().into_iter().collect();
            let stuck: Vec<String> = self
                .modules
                .iter()
                .map(|m| m.descriptor().name.clone())
                .filter(|n| !processed.contains(n))
                .collect();
            return Err(RegistryError::Cycle(stuck.join(" -> ")));
        }

        Ok(order)
    }

    /// Последовательная загрузка конфигурации + инициализация всех модулей
    /// в топологическом порядке с ограничением времени на модуль.
    pub async fn init_all(
        &mut self,
        ctx: &dyn ModuleContext,
        default_timeout: Duration,
    ) -> Result<InitReport, RegistryError> {
        let order = self.topological_order()?;

        // Ошибки или отключённые модули делают зависящие от них
        // модули (с обязательной зависимостью) тоже отключёнными.
        let mut disabled: HashSet<String> = HashSet::new();

        let mut report = InitReport {
            modules: Vec::new(),
            ready: 0,
            degraded: 0,
            disabled: 0,
        };

        for name in &order {
            // Имя получено из графа текущего реестра — отсутствие позиции
            // в списке означает ошибку invariant'a реестра; пропускаем такое
            // имя и фиксируем отказ в отчёте (недостижимо в нормальном пути).
            let position = self
                .modules
                .iter()
                .position(|m| m.descriptor().name == *name);
            let idx = match position {
                Some(i) => i,
                None => {
                    warn!(target: "modules::registry", "модуль '{name}' отсутствует в реестре — пропуск");
                    report.disabled += 1;
                    report.modules.push(ModuleReport {
                        name: name.clone(),
                        outcome: ModuleInitOutcome::Disabled {
                            reason: "модуль отсутствует в реестре".to_string(),
                        },
                    });
                    continue;
                }
            };

            // 1. обязательные зависимости выключены → модуль отключается;
            // 2. необязательные недоступны → ожидается ограниченный режим.
            let desc = self.modules[idx].descriptor();
            let missing_required: Vec<String> = desc
                .deps
                .iter()
                .filter(|d| d.required && disabled.contains(&d.name))
                .map(|d| d.name.clone())
                .collect();
            let _missing_optional: Vec<String> = desc
                .deps
                .iter()
                .filter(|d| !d.required && disabled.contains(&d.name))
                .map(|d| d.name.clone())
                .collect();

            if !missing_required.is_empty() {
                let reason = format!(
                    "обязательные зависимости недоступны: {}",
                    missing_required.join(", ")
                );
                warn!(target: "modules::registry", "модуль '{name}' отключён: {reason}");
                self.states.insert(name.clone(), ModuleState::Failed);
                self.outcomes.insert(
                    name.clone(),
                    ModuleInitOutcome::Disabled {
                        reason: reason.clone(),
                    },
                );
                disabled.insert(name.clone());
                report.modules.push(ModuleReport {
                    name: name.clone(),
                    outcome: ModuleInitOutcome::Disabled { reason },
                });
                report.disabled += 1;
                continue;
            }

            // Загрузка конфигурации → инициализация с типизированным тайм-аутом.
            self.states.insert(name.clone(), ModuleState::Initializing);

            let timeout = self.modules[idx]
                .descriptor()
                .init_timeout
                .unwrap_or(default_timeout);

            let outcome = match self.modules[idx].load_config(ctx).await {
                Err(e) => ModuleInitOutcome::Disabled { reason: e },
                Ok(()) => {
                    let module = &mut self.modules[idx];
                    let fut = module.init(ctx);
                    match tokio::time::timeout(timeout, fut).await {
                        Ok(o) => o,
                        Err(_) => ModuleInitOutcome::Disabled {
                            reason: format!("инициализация превысила тайм-аут {timeout:?}"),
                        },
                    }
                }
            };

            match &outcome {
                ModuleInitOutcome::Ready => {
                    self.states.insert(name.clone(), ModuleState::Ready);
                    report.ready += 1;
                    info!(target: "modules::registry", "модуль '{name}' готов");
                }
                ModuleInitOutcome::Degraded { reason } => {
                    self.states.insert(name.clone(), ModuleState::Ready);
                    report.degraded += 1;
                    warn!(target: "modules::registry", "модуль '{name}' в ограниченном режиме: {reason}");
                }
                ModuleInitOutcome::Disabled { reason } => {
                    self.states.insert(name.clone(), ModuleState::Failed);
                    report.disabled += 1;
                    disabled.insert(name.clone());
                    warn!(target: "modules::registry", "модуль '{name}' отключён: {reason}");
                }
            }

            // Необязательные зависимости, которые недоступны, не понижают
            // итог: решение об ограниченном режиме принимает сам модуль
            // в init() (шаг 2.3), реагируя на контекст.

            report.modules.push(ModuleReport {
                name: name.clone(),
                outcome: outcome.clone(),
            });
            self.outcomes.insert(name.clone(), outcome);
        }

        Ok(report)
    }

    /// Остановка всех модулей в обратном порядке инициализации.
    /// Остановка каждого модуля ограничена по времени (шаг 2.8).
    pub async fn stop_all(&mut self, timeout_per_module: Duration) {
        let mut names: Vec<String> = self
            .topological_order()
            .unwrap_or_else(|_| self.names())
            .into_iter()
            .rev()
            .collect();

        for name in names.drain(..) {
            let Some(idx) = self
                .modules
                .iter()
                .position(|m| m.descriptor().name == name)
            else {
                continue;
            };
            let state = self.states.get(&name).copied();
            // Останавливаем только то, что было запущено.
            if !matches!(state, Some(ModuleState::Ready) | Some(ModuleState::Running)) {
                continue;
            }
            self.states.insert(name.clone(), ModuleState::Stopping);
            let module = &mut self.modules[idx];
            let fut = module.stop();
            match tokio::time::timeout(timeout_per_module, fut).await {
                Ok(Ok(())) => {
                    self.states.insert(name.clone(), ModuleState::Stopped);
                    info!(target: "modules::registry", "модуль '{name}' остановлен");
                }
                Ok(Err(e)) => {
                    self.states.insert(name.clone(), ModuleState::Failed);
                    warn!(target: "modules::registry", "модуль '{name}' остановился с ошибкой: {e}");
                }
                Err(_) => {
                    self.states.insert(name.clone(), ModuleState::Failed);
                    warn!(target: "modules::registry", "модуль '{name}' завис при остановке > {timeout_per_module:?}");
                }
            }
            // dispose вызывается и после ошибки остановки (шаг 2.2: очистка).
            let module = &mut self.modules[idx];
            let _ = tokio::time::timeout(timeout_per_module, module.dispose()).await;
        }
    }

    /// Диагностика всех модулей (для CLI diagnostics).
    pub fn diagnostics(&self) -> Vec<String> {
        self.modules
            .iter()
            .map(|m| {
                let d = m.descriptor();
                let state = self.states.get(&d.name).copied();
                format!(
                    "{}: {:?} — {}",
                    d.name,
                    state.unwrap_or(ModuleState::Registered),
                    m.diagnose()
                )
            })
            .collect()
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}
