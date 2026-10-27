//! Оркестрация провайдеров: резервные модели, отказоустойчивость, локальный
//! запуск (Шаги 12.2–12.3).
//!
//! Здесь ИИ-слой использует общие системы ядра, а не свои копии:
//! [`alice_fault::run_chain`] — переключение между провайдерами с полной
//! причиной, [`alice_fault::CircuitBreaker`] — защита от повторных отказов,
//! [`alice_resources::ResourceManager`] — проверка памяти до загрузки модели,
//! [`alice_resources::SystemSnapshot`] — фактические ресурсы машины.

use crate::catalog::ModelSpec;
use crate::error::{AiError, Result};
use crate::local::{LlamaServer, LocalRuntime};
use crate::message::{ChatRequest, ChatResponse};
use crate::provider::{AiProvider, Availability};
use crate::selection::{select_available, select_exact_available, Requirements, Selection};
use alice_core::cancel::CancelScope;
use alice_core::result::OperationResult;
use alice_fault::{
    run_chain, CircuitBreaker, FallbackStep, PerformedRegistry, SwitchContext, Tier,
};
use alice_resources::{Profile, ResourceManager, SystemSnapshot, VramArbiter};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// Звено резервной цепочки — один провайдер.
#[derive(Clone)]
pub struct RouterStep {
    id: String,
    tier: Tier,
    provider: Arc<dyn AiProvider>,
}

impl RouterStep {
    /// Основной провайдер.
    pub fn primary(provider: Arc<dyn AiProvider>) -> Self {
        let id = provider.id().to_string();
        Self {
            id,
            tier: Tier::Primary,
            provider,
        }
    }

    /// Резервный провайдер.
    pub fn reserve(provider: Arc<dyn AiProvider>) -> Self {
        let id = provider.id().to_string();
        Self {
            id,
            tier: Tier::Reserve,
            provider,
        }
    }

    /// Провайдер звена.
    pub fn provider(&self) -> &dyn AiProvider {
        self.provider.as_ref()
    }

    /// Идентификатор звена.
    pub fn id(&self) -> &str {
        &self.id
    }
}

impl FallbackStep for RouterStep {
    fn name(&self) -> &str {
        &self.id
    }

    fn tier(&self) -> Tier {
        self.tier
    }
}

/// Итог переключения.
#[derive(Debug)]
pub struct ChatOutcome {
    /// Ответ провайдера.
    pub response: ChatResponse,
    /// Провайдеры, отказавшие до успеха.
    pub switched_from: Vec<String>,
    /// Уровень, на котором получен ответ.
    pub tier: Tier,
    /// Полная причина переключения (по Шагу 7.6).
    pub context: SwitchContext,
}

impl ChatOutcome {
    /// Нужно ли сообщить пользователю об изменении качества.
    pub fn quality_changed(&self) -> bool {
        self.tier.quality_change_reported()
    }
}

/// Маршрутизатор ИИ-провайдеров.
pub struct AiRouter {
    steps: Vec<RouterStep>,
    performed: PerformedRegistry,
    breakers: BTreeMap<String, CircuitBreaker>,
    failures_to_open: u32,
    cooldown: Duration,
}

impl Default for AiRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl AiRouter {
    /// Пустой маршрутизатор (по умолчанию: 3 отказа до размыкания, 30 с).
    pub fn new() -> Self {
        Self::with_breaker_policy(3, Duration::from_secs(30))
    }

    /// Маршрутизатор с настройками предохранителя.
    pub fn with_breaker_policy(failures_to_open: u32, cooldown: Duration) -> Self {
        Self {
            steps: Vec::new(),
            performed: PerformedRegistry::new(),
            breakers: BTreeMap::new(),
            failures_to_open: failures_to_open.max(1),
            cooldown,
        }
    }

    /// Добавить звено цепочки.
    pub fn add(&mut self, step: RouterStep) {
        self.breakers
            .entry(step.id.clone())
            .or_insert_with(|| CircuitBreaker::new(&step.id, self.failures_to_open, self.cooldown));
        self.steps.push(step);
    }

    /// Идентификаторы звеньев в порядке приоритета.
    pub fn ids(&self) -> Vec<String> {
        self.steps.iter().map(|step| step.id.clone()).collect()
    }

    /// Проверить все звенья; недоступность — это состояние, а не паника.
    pub fn probe_all(&self) -> Vec<(String, Availability)> {
        self.steps
            .iter()
            .map(|step| {
                let availability =
                    step.provider
                        .probe()
                        .unwrap_or_else(|error| Availability::Unavailable {
                            reason: error.to_string(),
                        });
                (step.id.clone(), availability)
            })
            .collect()
    }

    /// Состояние предохранителей.
    pub fn breaker_states(&self) -> Vec<(String, alice_fault::BreakerState)> {
        self.breakers
            .iter()
            .map(|(id, breaker)| (id.clone(), breaker.state()))
            .collect()
    }

    /// Сгенерировать ответ с переключением на резерв.
    pub fn chat(
        &mut self,
        request: &ChatRequest,
        cancel: &CancelScope,
        task_id: &str,
    ) -> Result<ChatOutcome> {
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }

        let chain = self
            .steps
            .iter()
            .filter(|step| {
                self.breakers
                    .get_mut(step.id())
                    .map(|breaker| breaker.allow_call())
                    .unwrap_or(true)
            })
            .cloned()
            .collect::<Vec<_>>();

        if chain.is_empty() {
            return Err(AiError::unavailable(
                "ИИ-провайдер",
                "все провайдеры временно отключены предохранителем после отказов",
            ));
        }

        let mut attempts: Vec<(String, bool, bool)> = Vec::new();
        let (context, tier, result) = run_chain(
            &chain,
            task_id,
            "ai.chat",
            &self.performed,
            |step, _reason| {
                let outcome = step.provider.generate(request, cancel);
                let cancelled = matches!(&outcome, Err(AiError::Cancelled));
                attempts.push((step.id.clone(), outcome.is_ok(), cancelled));
                match outcome {
                    Ok(response) => OperationResult::success(response),
                    Err(error) => operation_result_for(&step.id, error),
                }
            },
            || OperationResult::unavailable("ИИ недоступен", "ни один провайдер не смог ответить"),
        );

        for (id, success, cancelled) in &attempts {
            // Отмена — не отказ: пользователь сам остановил ответ. Считать её
            // отказом значит размыкать предохранитель за несколько нажатий
            // «стоп» и потом честно, но неверно сообщать «ИИ недоступен».
            if *cancelled {
                continue;
            }
            if let Some(breaker) = self.breakers.get_mut(id) {
                if *success {
                    breaker.record_success();
                } else {
                    breaker.record_failure();
                }
            }
        }

        if let Some(response) = result.data.clone() {
            let switched_from = attempts
                .iter()
                .filter(|(_, success, _)| !success)
                .map(|(id, _, _)| id.clone())
                .collect();
            return Ok(ChatOutcome {
                response,
                switched_from,
                tier,
                context,
            });
        }

        Err(from_chain_result(result, &context))
    }
}

fn operation_result_for(provider: &str, error: AiError) -> OperationResult<ChatResponse> {
    let technical = format!("{provider}: {error}");
    match error {
        AiError::Unavailable { .. } => {
            OperationResult::unavailable("ИИ временно недоступен", technical)
        }
        AiError::Timeout { .. } => OperationResult::timeout("ИИ не ответил вовремя", technical),
        AiError::Cancelled => OperationResult::cancelled(technical),
        error if error.retryable() => {
            OperationResult::failure_retryable("ИИ не ответил", technical, "повторить запрос позже")
        }
        _ => OperationResult::failure("ИИ не смог ответить", technical),
    }
}

fn from_chain_result(result: OperationResult<ChatResponse>, context: &SwitchContext) -> AiError {
    let technical = result
        .technical_reason
        .clone()
        .unwrap_or_else(|| "причина не указана".into());
    let reason = if context.reason.is_empty() {
        technical
    } else {
        format!("{}; переключение: {}", technical, context.reason)
    };
    match result.status {
        alice_core::result::OperationStatus::Cancelled => AiError::Cancelled,
        alice_core::result::OperationStatus::Timeout => AiError::Timeout {
            what: "ответ ИИ".into(),
            after: result.duration.unwrap_or(Duration::from_secs(120)),
        },
        alice_core::result::OperationStatus::Unavailable => {
            AiError::unavailable("ИИ-провайдер", reason)
        }
        _ => AiError::Provider {
            provider: "chain".into(),
            status: None,
            message: reason,
        },
    }
}

/// Локальный ИИ: каталог, выбор модели и запуск runtime.
pub struct LocalAi {
    runtime: LocalRuntime,
    profile: Profile,
    catalog: Vec<ModelSpec>,
    /// Журнал VRAM, общий на процесс: в нём учитываются все запущенные модели.
    arbiter: &'static VramArbiter,
}

/// Готовая к работе локальная модель.
pub struct PreparedAi {
    /// Выбор модели с причинами отказов.
    pub selection: Selection,
    /// Запущенный сервер.
    pub server: LlamaServer,
    /// Снимок ресурсов, по которому принималось решение.
    pub snapshot: SystemSnapshot,
}

impl LocalAi {
    /// Локальный ИИ с профилем ресурсов.
    pub fn new(runtime: LocalRuntime, profile: Profile) -> Self {
        Self {
            runtime,
            profile,
            catalog: crate::catalog::builtin_catalog(),
            arbiter: alice_resources::arbiter::shared(),
        }
    }

    /// Собственный журнал VRAM вместо общего на процесс.
    ///
    /// Нужен тестам: проверка «модель не помещается» должна управлять
    /// ёмкостью карты, а не зависеть от железа, на котором идёт сборка.
    pub fn with_arbiter(mut self, arbiter: &'static VramArbiter) -> Self {
        self.arbiter = arbiter;
        self
    }

    /// Использовать собственный каталог (например, расширенный установщиком).
    pub fn with_catalog(mut self, catalog: Vec<ModelSpec>) -> Self {
        self.catalog = catalog;
        self
    }

    /// Только выбрать модель, не загружая её (для отчётов и тестов).
    pub fn select(&self, requirements: &Requirements) -> Result<Selection> {
        self.select_in(requirements, &SystemSnapshot::capture())
    }

    /// Выбрать модель по готовому снимку ресурсов.
    ///
    /// Снимок передаётся снаружи, когда вызывающий уже снял его: повторный
    /// вызов `nvidia-smi` стоит десятки миллисекунд, а решение о модели не
    /// должно зависеть от того, снят снимок или нет. Особенно важно, когда
    /// вызывающий сравнивает выбор с уже работающей моделью: два решения,
    /// принятые по разным снимкам, могут разойтись.
    pub fn select_in(
        &self,
        requirements: &Requirements,
        snapshot: &SystemSnapshot,
    ) -> Result<Selection> {
        select_available(
            &self.catalog,
            requirements,
            snapshot,
            self.profile,
            |model| self.runtime.is_installed(model),
        )
    }

    /// Выбрать конкретную установленную модель, не загружая её.
    ///
    /// Нужна голосовому ходу: модель выбирается не «побольше» и не «поменьше»,
    /// а точно — иначе 9B рядом с синтезом речи не помещается.
    pub fn select_exact(&self, requirements: &Requirements, id: &str) -> Result<Selection> {
        self.select_exact_in(requirements, &SystemSnapshot::capture(), id)
    }

    /// Выбрать конкретную модель по готовому снимку ресурсов.
    pub fn select_exact_in(
        &self,
        requirements: &Requirements,
        snapshot: &SystemSnapshot,
        id: &str,
    ) -> Result<Selection> {
        select_exact_available(&self.catalog, requirements, snapshot, id, |model| {
            self.runtime.is_installed(model)
        })
    }

    /// Выбрать модель под конкретный профиль по готовому снимку.
    ///
    /// Отдельный путь, а не профиль слоя: вызывающему нужно знать, какая модель
    /// соответствует *другому* профилю, чтобы сравнить её с уже работающей и
    /// не перезапускать сервер из-за смены подписи.
    pub fn model_for(
        &self,
        profile: Profile,
        requirements: &Requirements,
        snapshot: &SystemSnapshot,
    ) -> Result<Selection> {
        select_available(&self.catalog, requirements, snapshot, profile, |model| {
            self.runtime.is_installed(model)
        })
    }

    /// Проверить ресурсы, выбрать модель и запустить сервер.
    pub fn prepare(&self, requirements: &Requirements) -> Result<PreparedAi> {
        let snapshot = SystemSnapshot::capture();
        let selection = select_available(
            &self.catalog,
            requirements,
            &snapshot,
            self.profile,
            |model| self.runtime.is_installed(model),
        )?;
        self.start(&selection, &snapshot)
    }

    /// Запустить сервер для уже выбранной модели.
    ///
    /// Выбор и запуск разделены намеренно: вызывающему нужно знать
    /// идентификатор модели **до** запуска, чтобы сравнить его с уже
    /// работающей и не перезапускать сервер зря.
    pub fn start(&self, selection: &Selection, snapshot: &SystemSnapshot) -> Result<PreparedAi> {
        let manager = ResourceManager::with_profile(self.profile);
        let server = LlamaServer::start(
            &self.runtime,
            &selection.chosen,
            snapshot,
            &manager,
            self.arbiter,
            Duration::from_secs(120),
        )?;
        Ok(PreparedAi {
            selection: selection.clone(),
            server,
            snapshot: snapshot.clone(),
        })
    }

    /// Runtime, которым пользуется слой.
    pub fn runtime(&self) -> &LocalRuntime {
        &self.runtime
    }

    /// Профиль ресурсов.
    pub fn profile(&self) -> Profile {
        self.profile
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::find;
    use crate::message::{Message, Usage};
    use crate::provider::ProviderCapabilities;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ScriptedProvider {
        id: String,
        fail: bool,
        calls: Arc<AtomicUsize>,
    }

    impl ScriptedProvider {
        fn new(id: &str, fail: bool, calls: Arc<AtomicUsize>) -> Self {
            Self {
                id: id.into(),
                fail,
                calls,
            }
        }
    }

    impl AiProvider for ScriptedProvider {
        fn id(&self) -> &str {
            &self.id
        }

        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::text_only(4096)
        }

        fn probe(&self) -> Result<Availability> {
            if self.fail {
                Ok(Availability::Unavailable {
                    reason: "сломан".into(),
                })
            } else {
                Ok(Availability::Ready {
                    latency: Duration::from_millis(1),
                })
            }
        }

        fn generate(&self, request: &ChatRequest, _cancel: &CancelScope) -> Result<ChatResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                return Err(AiError::unavailable("модель", "нет памяти"));
            }
            let mut response = ChatResponse::empty(&self.id, &request.model);
            response.text = "ответ".into();
            response.usage = Usage {
                prompt_tokens: 1,
                completion_tokens: 1,
            };
            Ok(response)
        }
    }

    fn request() -> ChatRequest {
        ChatRequest::new("qwen2.5-1.5b-instruct-q4", vec![Message::user("привет")])
    }

    #[test]
    fn reserve_is_used_when_primary_fails() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut router = AiRouter::new();
        router.add(RouterStep::primary(Arc::new(ScriptedProvider::new(
            "primary",
            true,
            Arc::clone(&calls),
        ))));
        router.add(RouterStep::reserve(Arc::new(ScriptedProvider::new(
            "reserve",
            false,
            Arc::clone(&calls),
        ))));

        let outcome = router
            .chat(&request(), &CancelScope::new(), "task-1")
            .expect("резерв");
        assert_eq!(outcome.response.text, "ответ");
        assert_eq!(outcome.switched_from, vec!["primary".to_string()]);
        assert!(outcome.quality_changed());
        assert!(outcome.context.reason.contains("primary"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn all_providers_failing_is_unavailable_with_reasons() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut router = AiRouter::new();
        router.add(RouterStep::primary(Arc::new(ScriptedProvider::new(
            "primary",
            true,
            Arc::clone(&calls),
        ))));
        router.add(RouterStep::reserve(Arc::new(ScriptedProvider::new(
            "reserve",
            true,
            Arc::clone(&calls),
        ))));

        let error = router
            .chat(&request(), &CancelScope::new(), "task-2")
            .expect_err("нет ответа");
        match error {
            AiError::Unavailable { why, .. } => {
                assert!(why.contains("primary") || why.contains("нет памяти"));
            }
            other => panic!("ожидалась недоступность, получено {other:?}"),
        }
    }

    /// Провайдер, который «отменяется» во время генерации.
    struct CancellingProvider {
        id: String,
        calls: Arc<AtomicUsize>,
    }

    impl AiProvider for CancellingProvider {
        fn id(&self) -> &str {
            &self.id
        }

        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::text_only(4096)
        }

        fn probe(&self) -> Result<Availability> {
            Ok(Availability::Ready {
                latency: Duration::from_millis(1),
            })
        }

        fn generate(&self, _request: &ChatRequest, _cancel: &CancelScope) -> Result<ChatResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(AiError::Cancelled)
        }
    }

    #[test]
    fn repeated_cancellation_does_not_open_the_breaker() {
        // Пользователь трижды подряд остановил ответ (порог отказа — тоже 3).
        // Если считать отмену отказом, предохранитель разомкнётся и ИИ начнёт
        // честно, но неверно сообщать «недоступен после отказов».
        let primary_calls = Arc::new(AtomicUsize::new(0));
        let reserve_calls = Arc::new(AtomicUsize::new(0));
        let mut router = AiRouter::with_breaker_policy(3, Duration::from_secs(60));
        router.add(RouterStep::primary(Arc::new(CancellingProvider {
            id: "primary".into(),
            calls: Arc::clone(&primary_calls),
        })));
        router.add(RouterStep::reserve(Arc::new(ScriptedProvider::new(
            "reserve",
            false,
            Arc::clone(&reserve_calls),
        ))));

        for index in 0..5 {
            let error = router
                .chat(
                    &request(),
                    &CancelScope::new(),
                    &format!("task-cancel-{index}"),
                )
                .expect_err("отмена");
            assert!(matches!(error, AiError::Cancelled), "ожидалась отмена");
        }

        // Резерв не запускался ни разу: отмена не повод переключаться.
        assert_eq!(reserve_calls.load(Ordering::SeqCst), 0);
        // Основной провайдер вызывался все 5 раз: предохранитель не разомкнут.
        assert_eq!(primary_calls.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn cancellation_is_not_retried_on_reserve() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut router = AiRouter::new();
        router.add(RouterStep::primary(Arc::new(ScriptedProvider::new(
            "primary",
            false,
            Arc::clone(&calls),
        ))));
        let cancel = CancelScope::new();
        cancel.cancel();
        let error = router
            .chat(&request(), &cancel, "task-3")
            .expect_err("отмена");
        assert!(matches!(error, AiError::Cancelled));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn open_breaker_skips_provider() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut router = AiRouter::with_breaker_policy(1, Duration::from_secs(60));
        router.add(RouterStep::primary(Arc::new(ScriptedProvider::new(
            "primary",
            true,
            Arc::clone(&calls),
        ))));
        router.add(RouterStep::reserve(Arc::new(ScriptedProvider::new(
            "reserve",
            false,
            Arc::clone(&calls),
        ))));

        // Первый отказ размыкает предохранитель основного провайдера.
        router
            .chat(&request(), &CancelScope::new(), "task-4")
            .expect("резерв");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Второй запрос не трогает сломанный основной провайдер.
        router
            .chat(&request(), &CancelScope::new(), "task-5")
            .expect("резерв");
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(router
            .breaker_states()
            .iter()
            .any(|(id, state)| id == "primary" && *state == alice_fault::BreakerState::Open));
    }

    #[test]
    fn probe_all_reports_state_instead_of_panicking() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut router = AiRouter::new();
        router.add(RouterStep::primary(Arc::new(ScriptedProvider::new(
            "primary",
            false,
            Arc::clone(&calls),
        ))));
        router.add(RouterStep::reserve(Arc::new(ScriptedProvider::new(
            "reserve",
            true,
            Arc::clone(&calls),
        ))));
        let probes = router.probe_all();
        assert_eq!(probes.len(), 2);
        assert!(probes[0].1.is_ready());
        assert!(!probes[1].1.is_ready());
        assert_eq!(
            router.ids(),
            vec!["primary".to_string(), "reserve".to_string()]
        );
    }

    #[test]
    fn local_selection_requires_installed_model() {
        let root = tempfile::tempdir().expect("каталог");
        let runtime = LocalRuntime::with_paths(
            root.path().join("llama-server.exe"),
            root.path().join("models"),
        );
        let local = LocalAi::new(runtime, Profile::Eco);
        let error = local
            .select(&Requirements::default())
            .expect_err("нет модели");
        assert!(matches!(error, AiError::Unavailable { .. }));
        assert!(error
            .to_string()
            .contains("qwen2.5-1.5b-instruct-q4_k_m.gguf"));
    }

    #[test]
    fn local_selection_uses_installed_models_only() {
        let root = tempfile::tempdir().expect("каталог");
        let models = root.path().join("models");
        std::fs::create_dir_all(&models).expect("каталог");
        let spec = find("qwen2.5-1.5b-instruct-q4").expect("модель");
        std::fs::write(models.join(spec.file), b"gguf").expect("файл");
        let runtime = LocalRuntime::with_paths(root.path().join("llama-server.exe"), &models);
        let local = LocalAi::new(runtime, Profile::Eco);
        let selection = local.select(&Requirements::default()).expect("выбор");
        assert_eq!(selection.chosen.id, "qwen2.5-1.5b-instruct-q4");
    }

    /// Выбор под чужой профиль даёт ту же модель, что и выбор под свой.
    ///
    /// Runtime перебирает профили, чтобы узнать, какие ведут к уже поднятой
    /// модели; если пути расходятся, резидентность будет решаться неверно.
    #[test]
    fn a_model_can_be_chosen_for_another_profile() {
        let root = tempfile::tempdir().expect("каталог");
        let models = root.path().join("models");
        std::fs::create_dir_all(&models).expect("каталог");
        for id in ["qwen2.5-0.5b-instruct-q4", "qwen2.5-1.5b-instruct-q4"] {
            let spec = find(id).expect("модель");
            std::fs::write(models.join(spec.file), b"gguf").expect("файл");
        }
        let runtime = LocalRuntime::with_paths(root.path().join("llama-server.exe"), &models);
        let local = LocalAi::new(runtime, Profile::Eco);
        let snapshot = SystemSnapshot::capture();
        let requirements = Requirements::default();
        let own = local
            .model_for(Profile::Eco, &requirements, &snapshot)
            .expect("свой профиль");
        let other = local
            .model_for(Profile::Performance, &requirements, &snapshot)
            .expect("чужой профиль");
        // Профили различаются выбором, но путь один и тот же.
        assert_eq!(own.chosen.id, "qwen2.5-0.5b-instruct-q4");
        assert_eq!(other.chosen.id, "qwen2.5-1.5b-instruct-q4");
        let again = local
            .select_in(&requirements, &snapshot)
            .expect("тот же выбор");
        assert_eq!(again.chosen.id, own.chosen.id);
    }
}
