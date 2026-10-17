//! Реестр сервисов ALICE (Шаг 2.5 спецификации).
//!
//! Компоненты получают сервисы **через определённые интерфейсы**: экземпляр
//! реестра явно внедряется потребителю (никаких глобальных статики и
//! одноразовых `get_*`-функций). Реализация заменяется заменой объекта при
//! регистрации — код потребителей не меняется.
//!
//! Требования спеки:
//! - явное внедрение зависимостей (реестр передаётся по ссылке/`Arc`);
//! - типизированный доступ по имени и интерфейсу;
//! - отказ при отсутствии сервиса или дубликате имени/типа;
//! - отсутствие произвольного глобального доступа ко всем объектам
//!   (список имён есть, а прямого перебора произвольных объектов — нет).

use std::any::{type_name, Any};
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

/// Ошибка реестра сервисов.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    /// Сервис с таким именем не зарегистрирован.
    /// Поле `known` подсказывает администратору ближайшее имя (для диагностики).
    NotFound {
        /// Запрошенное имя.
        name: String,
        /// Имена всех известных сервисов (отсортированы).
        known: Vec<String>,
    },
    /// Сервис зарегистрирован, но не приводим к запрошенному интерфейсу.
    WrongType {
        /// Имя сервиса.
        name: String,
        /// Запрошенный интерфейс (имя типа).
        requested: &'static str,
    },
    /// Имя уже занято другим сервисом (молчаливая подмена запрещена).
    Duplicate {
        /// Имя, которое уже зарегистрировано.
        name: String,
    },
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServiceError::NotFound { name, known } => {
                write!(f, "сервис '{name}' не найден; известные имена: {known:?}")
            }
            ServiceError::WrongType { name, requested } => {
                write!(f, "сервис '{name}' не реализует интерфейс {requested}")
            }
            ServiceError::Duplicate { name } => {
                write!(f, "имя сервиса '{name}' уже занято — подмена запрещена")
            }
        }
    }
}

impl std::error::Error for ServiceError {}

/// Единый реестр сервисов.
///
/// Хранит сервисы как `Arc<dyn Any + Send + Sync>` под уникальными именами.
/// Потребитель запрашивает типизированный `Arc<T>` по имени — так доступ
/// остаётся явным и проверяемым, но реализацию можно заменить без правок
/// потребителей (регистрация другого объекта под тем же интерфейсом).
#[derive(Debug, Default)]
pub struct ServiceRegistry {
    services: RwLock<BTreeMap<String, Arc<dyn Any + Send + Sync>>>,
}

impl ServiceRegistry {
    /// Новый пустой реестр.
    pub fn new() -> Self {
        Self::default()
    }

    /// Регистрирует сервис под именем. Дубликат имени — отказ.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use alice_services::ServiceRegistry;
    ///
    /// struct Clock;
    /// let reg = ServiceRegistry::new();
    /// reg.register("clock", Arc::new(Clock)).unwrap();
    /// ```
    ///
    /// # Errors
    /// [`ServiceError::Duplicate`] — имя уже занято.
    pub fn register<T: ?Sized + Any + Send + Sync>(
        &self,
        name: impl Into<String>,
        service: Arc<T>,
    ) -> Result<(), ServiceError> {
        let name = name.into();
        let mut map = self.locked_mut();
        if map.contains_key(&name) {
            return Err(ServiceError::Duplicate { name });
        }
        // Храним обёртку Arc<Arc<T>>, чтобы поддерживать и целые типы,
        // и объекты интерфейсов (dyn Trait) — downcast работает к Sized-типу.
        let holder: Arc<dyn Any + Send + Sync> = Arc::new(service);
        map.insert(name, holder);
        Ok(())
    }

    /// Возвращает типизированный сервис по имени.
    ///
    /// # Errors
    /// [`ServiceError::NotFound`] — имя неизвестно;
    /// [`ServiceError::WrongType`] — сервис есть, но другого интерфейса.
    pub fn get<T: ?Sized + Any + Send + Sync>(&self, name: &str) -> Result<Arc<T>, ServiceError> {
        let map = self.locked();
        let holder = map
            .get(name)
            .ok_or_else(|| ServiceError::NotFound {
                name: name.to_string(),
                known: self.names_inner(&map),
            })?
            .clone();
        drop(map);
        // Восстанавливаем внутренний Arc<T> пользователя (без лишней аллокации).
        let arc_of_arc: Arc<Arc<T>> =
            holder
                .downcast::<Arc<T>>()
                .map_err(|_| ServiceError::WrongType {
                    name: name.to_string(),
                    requested: type_name::<T>(),
                })?;
        Ok(Arc::unwrap_or_clone(arc_of_arc))
    }

    /// Имена зарегистрированных сервисов (отсортированы). Только имена —
    /// прямого перебора произвольных объектов нет.
    pub fn names(&self) -> Vec<String> {
        self.names_inner(&self.locked())
    }

    /// Число зарегистрированных сервисов.
    pub fn len(&self) -> usize {
        self.locked().len()
    }

    /// Пуст ли реестр.
    pub fn is_empty(&self) -> bool {
        self.locked().is_empty()
    }

    fn locked(
        &self,
    ) -> std::sync::RwLockReadGuard<'_, BTreeMap<String, Arc<dyn Any + Send + Sync>>> {
        self.services
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn locked_mut(
        &self,
    ) -> std::sync::RwLockWriteGuard<'_, BTreeMap<String, Arc<dyn Any + Send + Sync>>> {
        self.services
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn names_inner(&self, map: &BTreeMap<String, Arc<dyn Any + Send + Sync>>) -> Vec<String> {
        map.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(unused, clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Интерфейс «часы» (пример заменяемой реализации).
    pub trait Clock: Send + Sync {
        /// Текущее значение.
        fn now(&self) -> u64;
    }

    /// Реализация A.
    pub struct FakeClock(AtomicU64);
    impl Clock for FakeClock {
        fn now(&self) -> u64 {
            self.0.fetch_add(1, Ordering::Relaxed)
        }
    }

    /// Реализация B (замена A без изменения потребителей).
    pub struct FixedClock(u64);
    impl Clock for FixedClock {
        fn now(&self) -> u64 {
            self.0
        }
    }

    /// Сервис иного интерфейса — для проверки WrongType.
    pub struct Storage;

    #[test]
    fn register_and_get_typed() {
        let reg = ServiceRegistry::new();
        reg.register(
            "clock",
            Arc::new(FakeClock(AtomicU64::new(10))) as Arc<dyn Clock>,
        )
        .unwrap();
        let clock = reg.get::<dyn Clock>("clock").unwrap();
        assert_eq!(clock.now(), 10);
        assert_eq!(clock.now(), 11);
    }

    #[test]
    fn missing_service_reports_known_names() {
        let reg = ServiceRegistry::new();
        reg.register("a", Arc::new(Storage)).unwrap();
        let err = match reg.get::<dyn Clock>("clock") {
            Err(e) => e,
            Ok(_) => panic!("сервис отсутствовал — ожидалась ошибка"),
        };
        match err {
            ServiceError::NotFound { name, known } => {
                assert_eq!(name, "clock");
                assert_eq!(known, vec!["a".to_string()]);
            }
            other => panic!("неожиданная ошибка: {other:?}"),
        }
    }

    #[test]
    fn wrong_interface_is_not_silent() {
        let reg = ServiceRegistry::new();
        reg.register("store", Arc::new(Storage)).unwrap();
        let err = match reg.get::<dyn Clock>("store") {
            Err(e) => e,
            Ok(_) => panic!("интерфейс другой — ожидалась ошибка WrongType"),
        };
        assert!(matches!(err, ServiceError::WrongType { .. }));
    }

    #[test]
    fn duplicate_name_rejected() {
        let reg = ServiceRegistry::new();
        reg.register("clock", Arc::new(FixedClock(1))).unwrap();
        assert!(matches!(
            reg.register("clock", Arc::new(FixedClock(2))),
            Err(ServiceError::Duplicate { .. })
        ));
    }

    #[test]
    fn implementation_is_swappable() {
        // Потребитель принимает Arc<dyn Clock> — реализация не важна.
        fn consumer(clock: Arc<dyn Clock>) -> u64 {
            clock.now()
        }
        let reg = ServiceRegistry::new();
        let clock: Arc<dyn Clock> = Arc::new(FixedClock(42));
        reg.register("clock", clock).unwrap();
        assert_eq!(consumer(reg.get::<dyn Clock>("clock").unwrap()), 42);
    }

    #[test]
    fn names_and_counters() {
        let reg = ServiceRegistry::new();
        assert!(reg.is_empty());
        reg.register("b", Arc::new(Storage)).unwrap();
        reg.register("a", Arc::new(FixedClock(0))).unwrap();
        assert_eq!(reg.len(), 2);
        assert_eq!(reg.names(), vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn registry_is_shareable_across_threads() {
        // Явное внедрение: Arc передаётся потребителям, глобальной статики нет.
        let reg = Arc::new(ServiceRegistry::new());
        let reg2 = Arc::clone(&reg);
        let handle = std::thread::spawn(move || {
            reg2.register("clock", Arc::new(FixedClock(7)) as Arc<dyn Clock>)
                .unwrap();
        });
        handle.join().unwrap();
        assert_eq!(reg.names(), vec!["clock".to_string()]);
        assert_eq!(reg.get::<dyn Clock>("clock").unwrap().now(), 7);
    }
}
