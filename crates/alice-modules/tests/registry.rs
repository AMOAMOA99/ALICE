//! Тесты реестра модулей (шаги 2.2–2.3 спеки).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::Duration;

use alice_modules::contract::{
    Capability, Dependency, Module, ModuleContext, ModuleDescriptor, ModuleInitOutcome,
};

use alice_modules::registry::Registry;

/// Простой сохранённый контекст для тестов.
struct TestCtx;

#[async_trait::async_trait]
impl ModuleContext for TestCtx {
    fn config_value(&self, _key: &str) -> Option<String> {
        None
    }
    fn journal(&self, _message: &str) {}
}

/// Учебный модуль с настраиваемым поведением.
struct TestModule {
    name: String,
    deps: Vec<Dependency>,
    init_delay: Option<Duration>,
    init_outcome: ModuleInitOutcome,
    load_config_error: Option<String>,
    started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    disposed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl TestModule {
    fn ready(name: &str) -> Self {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        Self {
            name: name.to_string(),
            deps: Vec::new(),
            init_delay: None,
            init_outcome: ModuleInitOutcome::Ready,
            load_config_error: None,
            started: Arc::new(AtomicBool::new(false)),
            disposed: Arc::new(AtomicBool::new(false)),
        }
    }

    fn with_dep(mut self, dep: Dependency) -> Self {
        self.deps.push(dep);
        self
    }

    fn with_delay(mut self, d: Duration) -> Self {
        self.init_delay = Some(d);
        self
    }

    fn with_outcome(mut self, o: ModuleInitOutcome) -> Self {
        self.init_outcome = o;
        self
    }
}

#[async_trait::async_trait]
impl Module for TestModule {
    fn descriptor(&self) -> ModuleDescriptor {
        ModuleDescriptor {
            name: self.name.clone(),
            deps: self.deps.clone(),
            priority: 0,
            init_timeout: None,
        }
    }

    async fn load_config(&mut self, _ctx: &dyn ModuleContext) -> Result<(), String> {
        match &self.load_config_error {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }

    async fn init(&mut self, _ctx: &dyn ModuleContext) -> ModuleInitOutcome {
        if let Some(d) = self.init_delay {
            tokio::time::sleep(d).await;
        }
        self.init_outcome.clone()
    }

    async fn ready_check(&self) -> Result<(), String> {
        if self.started.load(std::sync::atomic::Ordering::SeqCst) {
            Ok(())
        } else {
            Err("не запущен".to_string())
        }
    }

    async fn start(&mut self) -> Result<(), String> {
        self.started.load(std::sync::atomic::Ordering::SeqCst);
        self.started
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    async fn stop(&mut self) -> Result<(), String> {
        Ok(())
    }

    async fn dispose(&mut self) {
        self.disposed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn diagnose(&self) -> String {
        format!("учебный модуль '{}'", self.name)
    }
}

#[tokio::test]
async fn topological_order_respects_dependencies() {
    let mut reg = Registry::new();
    reg.register(Box::new(TestModule::ready("base"))).unwrap();
    reg.register(Box::new(
        TestModule::ready("upper").with_dep(Dependency::required("base")),
    ))
    .unwrap();
    reg.register(Box::new(
        TestModule::ready("service")
            .with_dep(Dependency::required("base"))
            .with_dep(Dependency::optional("upper")),
    ))
    .unwrap();

    let order = reg.topological_order().unwrap();
    assert_eq!(order[0], "base", "базовый модуль должен быть первым");
    let idx = |n: &str| order.iter().position(|s| s == n).unwrap();
    assert!(idx("base") < idx("upper"), "зависимость раньше зависящего");
    assert!(idx("base") < idx("service"));
}

#[tokio::test]
async fn cycle_detection_blocks_init() {
    let mut reg = Registry::new();
    reg.register(Box::new(
        TestModule::ready("a").with_dep(Dependency::required("b")),
    ))
    .unwrap();
    reg.register(Box::new(
        TestModule::ready("b").with_dep(Dependency::required("a")),
    ))
    .unwrap();

    let err = reg.topological_order().unwrap_err();
    assert!(
        format!("{err}").contains("цикл"),
        "ошибка должна говорить о цикле: {err}"
    );

    // Инициализация невозможна — инициализация не начинается.
    let ctx = TestCtx;
    let result = reg.init_all(&ctx, Duration::from_secs(1)).await;
    assert!(result.is_err(), "init_all обязан отказать на цикле");
}

#[tokio::test]
async fn init_timeout_disables_module() {
    let mut reg = Registry::new();
    reg.register(Box::new(
        TestModule::ready("зависший")
            .with_delay(Duration::from_secs(5))
            .with_outcome(ModuleInitOutcome::Ready),
    ))
    .unwrap();

    let ctx = TestCtx;
    let report = reg
        .init_all(&ctx, Duration::from_millis(100))
        .await
        .unwrap();

    assert_eq!(report.disabled, 1);
    assert_eq!(report.ready, 0);
    match &report.modules[0].outcome {
        ModuleInitOutcome::Disabled { reason } => {
            assert!(reason.contains("тайм-аут"), "в отчёте: {reason}");
        }
        other => panic!("ожидался Disabled, получен: {other:?}"),
    }
    assert_eq!(
        reg.state("зависший"),
        Some(alice_modules::ModuleState::Failed)
    );
}

#[tokio::test]
async fn required_dep_failure_cascades() {
    let mut reg = Registry::new();
    reg.register(Box::new(TestModule::ready("сломанный").with_outcome(
        ModuleInitOutcome::Disabled {
            reason: "ошибка БД".to_string(),
        },
    )))
    .unwrap();
    reg.register(Box::new(
        TestModule::ready("потребитель").with_dep(Dependency::required("сломанный")),
    ))
    .unwrap();

    let ctx = TestCtx;
    let report = reg.init_all(&ctx, Duration::from_secs(1)).await.unwrap();

    assert_eq!(report.disabled, 2, "каскадное отключение");
    match &report.modules[1].outcome {
        ModuleInitOutcome::Disabled { reason } => {
            assert!(
                reason.contains("сломанный") && reason.contains("обязательные"),
                "причина каскада: {reason}"
            );
        }
        other => panic!("ожидался Disabled, получен: {other:?}"),
    }
}

#[tokio::test]
async fn degraded_module_is_not_disabled() {
    let mut reg = Registry::new();
    reg.register(Box::new(TestModule::ready("нет сети").with_outcome(
        ModuleInitOutcome::Degraded {
            reason: "нет необязательного источника".to_string(),
        },
    )))
    .unwrap();

    let ctx = TestCtx;
    let report = reg.init_all(&ctx, Duration::from_secs(1)).await.unwrap();
    assert_eq!(report.degraded, 1);
    assert_eq!(report.ready, 0);
    assert_eq!(report.disabled, 0);
    assert_eq!(
        reg.state("нет сети"),
        Some(alice_modules::ModuleState::Ready)
    );
}

#[tokio::test]
async fn load_config_error_disables_without_init() {
    // Ошибка загрузки конфигурации → Disabled, init() не вызывается.
    let mut reg = Registry::new();
    let broken = TestModule {
        load_config_error: Some("схема конфигурации не поддерживается".to_string()),
        // Если init был вызван с этой ошибкой, модуль вернул бы Disabled
        // со своим текстом — ниже мы проверяем текст именно load_config.
        init_outcome: ModuleInitOutcome::Disabled {
            reason: "init не должен вызываться".to_string(),
        },
        ..TestModule::ready("cfg")
    };
    reg.register(Box::new(broken)).unwrap();

    let ctx = TestCtx;
    let report = reg.init_all(&ctx, Duration::from_secs(1)).await.unwrap();
    assert_eq!(report.disabled, 1);
    match &report.modules[0].outcome {
        ModuleInitOutcome::Disabled { reason } => {
            assert!(
                reason.contains("схема конфигурации"),
                "в отчёте причина должна быть из load_config: {reason}"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn stop_all_reverses_and_disposes() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    let mut reg = Registry::new();
    let mut a = TestModule::ready("a");
    let flag_a = Arc::new(AtomicBool::new(false));
    a.disposed = Arc::clone(&flag_a);
    reg.register(Box::new(a)).unwrap();
    let mut b = TestModule::ready("b").with_dep(Dependency::required("a"));
    let flag_b = Arc::new(AtomicBool::new(false));
    b.disposed = Arc::clone(&flag_b);
    reg.register(Box::new(b)).unwrap();

    let ctx = TestCtx;
    reg.init_all(&ctx, Duration::from_secs(1)).await.unwrap();
    reg.stop_all(Duration::from_secs(1)).await;

    assert_eq!(reg.state("a"), Some(alice_modules::ModuleState::Stopped));
    assert_eq!(reg.state("b"), Some(alice_modules::ModuleState::Stopped));
    assert!(
        flag_a.load(std::sync::atomic::Ordering::SeqCst),
        "dispose a"
    );
    assert!(
        flag_b.load(std::sync::atomic::Ordering::SeqCst),
        "dispose b"
    );
}

#[tokio::test]
async fn duplicate_name_rejected() {
    let mut reg = Registry::new();
    reg.register(Box::new(TestModule::ready("x"))).unwrap();
    assert!(reg.register(Box::new(TestModule::ready("x"))).is_err());
}

#[tokio::test]
async fn capabilities_documented_in_descriptor() {
    // Проверка переносимости дескриптора: capability у модуля описан в его
    // диагностировании; сам реестр работает только с зависимостями.
    let m = TestModule::ready("m");
    assert_eq!(Capability("runtime".to_string()).to_string(), "runtime");
    assert!(m.descriptor().deps.is_empty());
}
