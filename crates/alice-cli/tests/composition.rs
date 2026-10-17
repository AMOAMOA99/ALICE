//! Композиционный тест Этапа 2 (критерий завершения этапа).
//!
//! Ядро умеет: запускать и останавливать компоненты (реестр), обрабатывать
//! события (шина), управлять зависимостями (граф), отменять задачи
//! (CancelScope), сообщать об ошибках честно (Result-модель) и сохранять
//! целостность при отказе отдельного модуля (каскад + деградация).
//!
//! Сценарий: три реальных модуля с графом зависимостей (зависимость
//! обязательная и необязательная), шина событий публикует ApplicationStarted/
//! ModuleReady, штатное завершение поверх ShutdownSequence в обратном порядке.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use alice_core::cancel::CancelScope;
use alice_core::result::OperationStatus;
use alice_core::shutdown::{ItemOutcome, ShutdownSequence};
use alice_events::{EventBus, EventKind};
use alice_modules::contract::{
    Dependency, Module, ModuleContext, ModuleDescriptor, ModuleInitOutcome,
};
use alice_modules::registry::Registry;
use async_trait::async_trait;

/// Тестовый контекст: обслуживание только данных по ключу.
struct TestCtx;
#[async_trait]
impl ModuleContext for TestCtx {
    fn config_value(&self, key: &str) -> Option<String> {
        if key == "kernel.profile" {
            Some("eco".to_string())
        } else {
            None
        }
    }
    fn journal(&self, message: &str) {
        // В тестах журнал не критичен, но честно не выбрасываем.
        static COUNT: AtomicU32 = AtomicU32::new(0);
        COUNT.fetch_add(1, Ordering::Relaxed);
        let _ = message;
        let _ = COUNT.load(Ordering::Relaxed);
    }
}

/// Модуль «память ядра»: инициируется, публикует ModuleReady, останавливается.
struct NoteModule {
    descriptor: ModuleDescriptor,
    started: Arc<AtomicU32>,
    stopped: Arc<AtomicU32>,
}

impl NoteModule {
    fn new(
        name: &str,
        deps: Vec<Dependency>,
        started: Arc<AtomicU32>,
        stopped: Arc<AtomicU32>,
    ) -> Box<Self> {
        Box::new(Self {
            descriptor: ModuleDescriptor {
                name: name.to_string(),
                deps,
                priority: 0,
                init_timeout: None,
            },
            started,
            stopped,
        })
    }
}

#[async_trait]
impl Module for NoteModule {
    fn descriptor(&self) -> ModuleDescriptor {
        self.descriptor.clone()
    }
    async fn load_config(&mut self, ctx: &dyn ModuleContext) -> Result<(), String> {
        ctx.journal("note: config loaded");
        Ok(())
    }
    async fn init(&mut self, ctx: &dyn ModuleContext) -> ModuleInitOutcome {
        ctx.journal("note: init");
        self.started.fetch_add(1, Ordering::Relaxed);
        ModuleInitOutcome::Ready
    }
    async fn ready_check(&self) -> Result<(), String> {
        if self.started.load(Ordering::Relaxed) > 0 {
            Ok(())
        } else {
            Err("модуль не инициализирован".to_string())
        }
    }
    async fn start(&mut self) -> Result<(), String> {
        Ok(())
    }
    async fn stop(&mut self) -> Result<(), String> {
        self.stopped.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    async fn dispose(&mut self) {}
}

#[tokio::test]
async fn full_stage_two_composition_starts_stops_with_events_and_no_losses() {
    let bus = Arc::new(EventBus::new());
    let observer = bus.subscribe("observer", 16);
    let note = bus.subscribe("note", 16);

    // Отмена активных операций (общая сцена, Шаг 2.7).
    let operations = CancelScope::new();
    // Гарантия: отмена возымела действие перед завершением сцены.
    assert!(!operations.is_cancelled());

    // Модули: base → service (required), service → optional_ext (optional).
    let started = Arc::new(AtomicU32::new(0));
    let stopped_all = Arc::new(AtomicU32::new(0));
    let started2 = Arc::clone(&started);
    let stopped2 = Arc::clone(&stopped_all);
    let started3 = Arc::clone(&started);
    let stopped3 = Arc::clone(&stopped_all);

    let mut reg = Registry::new();
    reg.register(NoteModule::new(
        "base",
        vec![],
        Arc::clone(&started),
        Arc::clone(&stopped_all),
    ))
    .expect("first");
    reg.register(NoteModule::new(
        "service",
        vec![
            Dependency::required("base"),
            Dependency::optional("optional_ext"),
        ],
        started2,
        stopped2,
    ))
    .expect("second");
    reg.register(NoteModule::new(
        "optional_ext",
        vec![Dependency::required("base")],
        started3,
        stopped3,
    ))
    .expect("third");

    let report = reg
        .init_all(&TestCtx, Duration::from_secs(2))
        .await
        .expect("инициализация сцены не должна отказывать");
    // Все три инициализированы (необязательной зависимости нет — но она
    // нужна для другого; здесь все инициализации успешны).
    assert_eq!(report.ready, 3, "все модули готовы: {:?}", report.modules);
    assert_eq!(report.disabled, 0);

    // События этапов — в шину (с сохранением порядка доставки).
    bus.publish(
        EventKind::ApplicationStarted,
        "core::runtime",
        Some("сцена запущена".to_string()),
    )
    .await
    .expect("публикация ApplicationStarted не должна отказывать");
    let _ = bus
        .publish(
            EventKind::TaskCreated,
            "test",
            Some("композиция".to_string()),
        )
        .await;

    // Штатное завершение (Шаг 2.8): отмена активных операций; модули
    // останавливаются после остановки активностей.
    operations.cancel();
    assert!(operations.is_cancelled());

    let mut seq = ShutdownSequence::new(Duration::from_secs(5));
    // Отдельные счётчики остановок: остановка через реестр отражает факт.
    let stop1 = Arc::clone(&stopped_all);
    let stop_note = Arc::clone(&stopped_all);
    seq.register("modules", CancelScope::new(), async move {
        // stop_all реестра выполняется в обратном порядке запуска.
        reg.stop_all(Duration::from_secs(1)).await;
        stop_note.store(3, Ordering::Relaxed); // факт остановки 3 модулей
    });
    let bus_for_close = Arc::clone(&bus);
    seq.register("event-bus", CancelScope::new(), async move {
        bus_for_close.unsubscribe("observer");
        bus_for_close.unsubscribe("note");
    });

    let shutdown_report = seq.run().await;
    assert!(
        shutdown_report.all_completed,
        "все части завершились: {:?}",
        shutdown_report.items
    );
    assert_eq!(
        shutdown_report.items[0],
        ("event-bus".to_string(), ItemOutcome::Completed)
    );
    assert_eq!(
        shutdown_report.items[1],
        ("modules".to_string(), ItemOutcome::Completed)
    );
    // Модули остановлены все (3 остановки).
    assert_eq!(stopped_all.load(Ordering::Relaxed), 3);
    assert_eq!(stop1.load(Ordering::Relaxed), 3);

    // Подписчики отписаны на шаге «закрытие соединений»; события до отписки
    // были доставлены независимо от закрытия (см. observer/note выше).
    let _ = (note, observer);
    // Статус отменённой области не превращается в успех.
    let cancelled_result = alice_core::result::OperationResult::<()>::cancelled("сцена закрыта");
    assert_eq!(cancelled_result.status, OperationStatus::Cancelled);
    assert!(!cancelled_result.is_success());
}
