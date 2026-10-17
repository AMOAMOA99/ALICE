//! Безопасное применение настроек (Шаг 3.4).
//!
//! Требование спеки: изменение настроек атомарно; неприёмлемый параметр
//! отвергается целиком, прежнее значение сохраняется; недопустима ситуация,
//! когда половина модулей видит новую конфигурацию, другая — старую.
//!
//! Реализация: снапшот-владение `RwLock<AppConfig>` — заменяется только
//! после полного прохождения проверки (структура, типы, значения, версия).
//! Читатели всегда получают цельную копию: либо старую, либо новую.

use std::sync::RwLock;
use std::time::Instant;

use tracing::info;

use crate::config::AppConfig;

/// Хранилище текущей конфигурации с атомарной заменой.
#[derive(Debug)]
pub struct SettingsStore {
    current: RwLock<AppConfig>,
}

impl SettingsStore {
    /// Новое хранилище с начальной конфигурацией.
    pub fn new(initial: AppConfig) -> Self {
        Self {
            current: RwLock::new(initial),
        }
    }

    /// Цельный снапшот текущей конфигурации (атомарная точка согласованности).
    pub fn get(&self) -> AppConfig {
        self.current
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Атомарное обновление из TOML-текста.
    ///
    /// Прикладывается целиком или не прикладывается вовсе:
    /// повреждение/невалидность → отказ с возвращением прежнего состояния.
    /// `applied_at` возвращает время фактической замены для журнала.
    pub fn try_update_from_toml(&self, raw: &str) -> Result<(AppConfig, Instant), ApplyError> {
        let candidate: AppConfig = toml::from_str(raw).map_err(|e| ApplyError::Parse {
            detail: e.to_string(),
        })?;
        self.try_update(candidate)
    }

    /// Атомарное обновление готовой структурой (после своей миграции).
    ///
    /// # Errors
    /// [`ApplyError::Invalid`] — кандидат не прошёл валидацию.
    pub fn try_update(&self, candidate: AppConfig) -> Result<(AppConfig, Instant), ApplyError> {
        // Шаг 3.2: вся проверка до единственной замены.
        candidate
            .validate()
            .map_err(|reason| ApplyError::Invalid { reason })?;

        let mut lock = self
            .current
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let applied_at = Instant::now();
        *lock = candidate.clone();
        drop(lock);

        info!(target: "settings", "ConfigurationChanged: применена атомарно (schema {})", candidate.schema_version);
        Ok((candidate, applied_at))
    }
}

/// Ошибка применения изменений настроек.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApplyError {
    /// Повреждённый TOML-текст: изменения не применены.
    #[error("повреждённый конфигурационный текст: {detail}")]
    Parse {
        /// Деталь ошибки парсинга.
        detail: String,
    },
    /// Валидация не пройдена; прежняя конфигурация сохранена.
    #[error("изменение отклонено валидацией: {reason}")]
    Invalid {
        /// Список нарушений.
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn valid_update_applied_whole() {
        let store = SettingsStore::new(AppConfig::built_in());
        let (applied, _) = store
            .try_update_from_toml("schema_version = 1\nprofile = \"performance\"")
            .expect("валидное обновление");
        assert_eq!(applied.profile, "performance");
        assert_eq!(store.get().profile, "performance");
        // Остальные поля остаются из предыдущего состояния (нет "пустых дыр").
        assert_eq!(store.get().log.dir, "logs");
    }

    #[test]
    fn rejected_update_keeps_previous_state() {
        let store = SettingsStore::new(AppConfig::built_in());
        let before = store.get();

        // Невалидное значение — обновление целиком отвергнуто.
        let err = store
            .try_update_from_toml("schema_version = 1\nprofile = \"nonexistent\"")
            .unwrap_err();
        assert!(matches!(err, ApplyError::Invalid { .. }));
        assert_eq!(store.get(), before, "прежняя конфигурация сохранилась");

        // Повреждённый текст — то же правило.
        let err2 = store.try_update_from_toml("…|broken|…").unwrap_err();
        assert!(matches!(err2, ApplyError::Parse { .. }));
        assert_eq!(store.get(), before);
    }

    #[test]
    fn no_half_applied_mix_of_versions() {
        // Сценарий спеки: недопустимо, чтобы модули видели разные версии.
        let store = SettingsStore::new(AppConfig::built_in());
        let _ = store.try_update_from_toml(
            "schema_version = 1\nprofile = \"balanced\"\n[lifecycle]\ninit_timeout_sec = 9",
        );

        let a = store.get();
        let b = store.get();
        // Два снапшота идентичны целиком — читатели согласованы.
        assert_eq!(a, b);
        assert_eq!(a.lifecycle.init_timeout_sec, 9);
        assert_eq!(a.schema_version, 1);
    }

    #[test]
    fn version_mismatch_is_rejected_by_validation() {
        let store = SettingsStore::new(AppConfig::built_in());
        let err = store
            .try_update_from_toml("schema_version = 7")
            .unwrap_err();
        assert!(matches!(err, ApplyError::Invalid { .. }));
        assert_eq!(store.get().schema_version, 1);
    }

    #[tokio::test]
    async fn concurrent_readers_see_whole_states() {
        // Конкурентные читатели видят только целые состояния.
        let store = std::sync::Arc::new(SettingsStore::new(AppConfig::built_in()));
        let store2 = std::sync::Arc::clone(&store);
        let writer = tokio::task::spawn_blocking(move || {
            for _ in 0..50 {
                let _ = store2.try_update_from_toml("schema_version = 1\nprofile = \"eco\"");
                let _ = store2.try_update_from_toml("schema_version = 1\nprofile = \"balanced\"");
            }
        });
        let mut seen_profiles = Vec::new();
        for _ in 0..100 {
            let snap = store.get();
            seen_profiles.push(snap.profile);
        }
        writer.await.expect("писатель не паникует");
        // Каждый снапшот — валидное целое состояние (никаких "полусборок").
        for profile in seen_profiles {
            assert!(profile == "eco" || profile == "balanced");
        }
    }
}
