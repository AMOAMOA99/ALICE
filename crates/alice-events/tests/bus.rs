//! Тесты шины событий (шаг 2.4 спеки).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::sync::Arc;

use alice_events::{EventBus, EventKind};

#[tokio::test]
async fn delivery_to_all_subscribers() {
    let bus = EventBus::new();
    let mut a = bus.subscribe("sub-a", 8);
    let mut b = bus.subscribe("sub-b", 8);

    let stats = bus
        .publish(EventKind::ApplicationStarted, "core", None)
        .await
        .unwrap();
    assert_eq!((stats.delivered, stats.dropped), (2, 0));

    let ea = a.recv().await.unwrap();
    let eb = b.recv().await.unwrap();

    assert_eq!(ea.kind, EventKind::ApplicationStarted);
    assert_eq!(ea.source, "core");
    assert_eq!(ea.schema_version, 1);
    assert_eq!(ea, eb, "одно и то же событие у обоих подписчиков");
}

#[tokio::test]
async fn event_ids_are_monotonic() {
    let bus = EventBus::new();
    let mut s = bus.subscribe("s", 8);

    bus.publish(EventKind::TaskCreated, "tasks", None)
        .await
        .unwrap();
    bus.publish(EventKind::TaskCompleted, "tasks", None)
        .await
        .unwrap();

    let first = s.recv().await.unwrap();
    let second = s.recv().await.unwrap();
    assert!(second.id > first.id, "порядок потока нарушен");
}

#[tokio::test]
async fn queue_overflow_drops_with_log_and_counter() {
    let bus = EventBus::new();
    // Ёмкость 1: не вычитываем подписку → каждое событие сверх первой
    // выбрасывается с журналом.
    let mut s = bus.subscribe("slow", 1);

    let s1 = bus
        .publish(EventKind::TaskCreated, "t", None)
        .await
        .unwrap();
    assert_eq!(
        (s1.delivered, s1.dropped),
        (1, 0),
        "первое событие должно уйти"
    );

    let s2 = bus
        .publish(EventKind::TaskCompleted, "t", None)
        .await
        .unwrap();
    assert_eq!((s2.delivered, s2.dropped), (0, 1), "второе не помещается");

    let s3 = bus.publish(EventKind::TaskFailed, "t", None).await.unwrap();
    assert_eq!(
        (s3.delivered, s3.dropped),
        (0, 1),
        "третье тоже не помещается"
    );

    assert_eq!(bus.stats().dropped, 2, "счётчик потерь должен расти");
    assert_eq!(bus.stats().published, 3);

    // В очереди — ровно первое событие.
    assert_eq!(s.recv().await.unwrap().kind, EventKind::TaskCreated);
    assert!(
        s.try_recv().is_none(),
        "после первого события очередь пуста"
    );
}

#[tokio::test]
async fn many_sequential_publishes_are_not_a_cycle() {
    // Guard от циклов срабатывает только на вложенные публикации
    // (публикация из синхронного обработчика). Последовательный поток
    // событий — нормальный режим, его он не должен блокировать.
    let bus = EventBus::new();
    for i in 0..40 {
        let r = bus
            .publish(EventKind::ModuleFailed, "mods", Some(format!("#{i}")))
            .await;
        assert!(
            r.is_ok(),
            "последовательная публикация #{i} отклонена: {r:?}"
        );
    }
    assert_eq!(bus.stats().published, 40);
}

#[tokio::test]
async fn unsubscribe_stops_delivery() {
    let bus = EventBus::new();
    let a = bus.subscribe("gone", 4);

    bus.publish(EventKind::ConfigurationChanged, "cfg", None)
        .await
        .unwrap();
    // Событие ушло в очередь a, но получатель сброшен (канал не читается).
    drop(a);

    // Повторная отписка (синхронный путь) — подписок 0, доставок 1.
    assert_eq!(bus.subscriber_count(), 1);
    assert_eq!(bus.unsubscribe("gone"), 1, "отписка по имени");
    assert_eq!(bus.subscriber_count(), 0);
    assert_eq!(bus.unsubscribe("gone"), 0, "повторная отписка — ничего");

    let stats = bus
        .publish(EventKind::ConfigurationChanged, "cfg", None)
        .await
        .unwrap();
    assert_eq!((stats.delivered, stats.dropped), (0, 0));
}

#[tokio::test]
async fn task_id_carried_through() {
    let bus = EventBus::new();
    let mut s = bus.subscribe("s", 4);

    bus.publish_with_task(
        EventKind::TaskCompleted,
        "tasks",
        Some("p".into()),
        Some("task-42".into()),
    )
    .await
    .unwrap();

    let e = s.recv().await.unwrap();
    assert_eq!(e.task_id.as_deref(), Some("task-42"));
    assert_eq!(e.payload.as_deref(), Some("p"));
}

#[tokio::test]
async fn same_event_shared_across_threads_is_sync() {
    // Строгий запрет: шина обязана быть совместима между тредами (ядерные задачи).
    let bus = Arc::new(EventBus::new());
    let mut worker = bus.subscribe("worker", 8);

    let b = Arc::clone(&bus);
    tokio::spawn(async move {
        for _ in 0..5 {
            b.publish(EventKind::ModuleReady, "mods", None)
                .await
                .unwrap();
        }
    });

    let mut got = 0;
    while let Some(_e) = worker.recv().await {
        got += 1;
        if got == 5 {
            break;
        }
    }
    assert_eq!(got, 5);
}
