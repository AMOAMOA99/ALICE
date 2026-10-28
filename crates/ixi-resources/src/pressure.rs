//! Защита от нехватки памяти (Шаг 6.5 спеки).
//!
//! При давлении на память:
//! 1. прекратить необязательные фоновые задачи;
//! 2. освободить безопасно выгружаемые ресурсы;
//! 3. выбрать облегчённую модель (если зарегистрирована);
//! 4. ограничить число параллельных операций;
//! 5. сообщить пользователю о деградации.
//!
//! Жёсткий запрет спеки: НЕ допускать бесконечного перезапуска тяжёлой
//! модели, которая не помещается в память. Реализация: счётчик отказов и
//! период охлаждения — попытки блокируются, счётчик не растёт бесконечно.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::budget::ComponentBudget;
use crate::system::SystemSnapshot;

/// Порог давления: доступно < 15% RAM.
pub const PRESSURE_THRESHOLD_PCT: u64 = 15;

/// После скольких отказов подряд включается охлаждение.
pub const FAILED_ATTEMPTS_LIMIT: u32 = 3;

/// Длительность охлаждения после серийных отказов.
pub const COOLDOWN: Duration = Duration::from_secs(60);

/// Сводка мер деградации (по пунктам спеки 6.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DegradationAction {
    /// Фоновые задачи, предложенные к остановке.
    pub stop_background: Vec<String>,
    /// Безопасно выгружаемые ресурсы.
    pub unload: Vec<String>,
    /// Облегчённая модель, если зарегистрирована.
    pub lighter_model: Option<String>,
    /// Новый лимит параллельных операций (если снижен).
    pub parallel_limit_reduced_to: Option<usize>,
    /// Сообщение пользователю о деградации.
    pub user_notice: String,
}

/// Регулятор давления памяти и перезапусков.
#[derive(Debug, Default)]
pub struct PressureController {
    restart_counts: HashMap<String, u32>,
    cooldown_until: HashMap<String, Instant>,
}

impl PressureController {
    /// Новый контроллер.
    pub fn new() -> Self {
        Self::default()
    }

    /// Определяет давление на память по снимку.
    pub fn is_pressure(snapshot: &SystemSnapshot) -> bool {
        if snapshot.total_ram_bytes == 0 {
            return false;
        }
        let free_pct = (snapshot.available_ram_bytes * 100) / snapshot.total_ram_bytes;
        free_pct < PRESSURE_THRESHOLD_PCT
    }

    /// Состав мер деградации под текущее давление (Шаг 6.5).
    pub fn mitigation(
        _snapshot: &SystemSnapshot,
        candidates: &[ComponentBudget],
        lighter: Option<&str>,
    ) -> DegradationAction {
        let action = DegradationAction {
            // Фоновые задачи исключаются первыми (eco-правило: их и так нет).
            stop_background: candidates
                .iter()
                .filter(|c| !c.safe_to_unload() && c.recoverable)
                .map(|c| format!("фоновая: {}", c.name))
                .collect(),
            // Затем безопасно выгружаемые ресурсы.
            unload: candidates
                .iter()
                .filter(|c| c.safe_to_unload())
                .map(|c| c.name.clone())
                .collect(),
            // Облегчённая модель — по регистрации.
            lighter_model: lighter.map(|s| s.to_string()),
            // Ограничение параллельных операций (жёсткое: одна).
            parallel_limit_reduced_to: Some(1),
            user_notice: "Обнаружено давление на память: система переходит в \
                облегчённый режим — фоновые задачи остановлены, лишние ресурсы \
                выгружены, параллельность ограничена. Ожидается снижение \
                скорости отклика."
                .to_string(),
        };
        // Ничего лишнего не подтверждаем: мера — предложение, исполнение
        // остаётся за компонентами (критические не выгружаются — см. менеджер).
        action
    }

    /// Регистрация очередного отказа перезапуска тяжёлого компонента.
    /// Возвращает `Err`, если попытки заблокированы пока действует cooldown.
    pub fn register_restart_attempt(&mut self, name: &str) -> Result<(), String> {
        if let Some(until) = self.cooldown_until.get(name) {
            if Instant::now() < *until {
                return Err(format!(
                    "компонент '{name}' заблокирован до исчерпания охлаждения после серийных отказов — бесконечный перезапуск запрещён"
                ));
            }
            // Cooldown истёк: разрешаем новый цикл попыток.
            self.restart_counts.insert(name.to_string(), 0);
        }
        let count = self.restart_counts.entry(name.to_string()).or_insert(0);
        *count += 1;
        if *count >= FAILED_ATTEMPTS_LIMIT {
            self.cooldown_until
                .insert(name.to_string(), Instant::now() + COOLDOWN);
        }
        Ok(())
    }

    /// Успешный запуск сбрасывает счётчик отказов.
    pub fn register_success(&mut self, name: &str) {
        self.restart_counts.remove(name);
        self.cooldown_until.remove(name);
    }

    /// Заблокирован ли компонент сейчас.
    pub fn is_blocked(&self, name: &str) -> bool {
        self.cooldown_until
            .get(name)
            .map(|until| Instant::now() < *until)
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use crate::budget::Precision;

    fn snapshot_with_free_pct(free_pct: u64, total: u64) -> SystemSnapshot {
        let mut snap = SystemSnapshot::capture();
        snap.total_ram_bytes = total;
        snap.available_ram_bytes = total * free_pct / 100;
        snap
    }

    #[test]
    fn pressure_detected_under_15_percent() {
        // 1 триллион байт: делится на 100 нацело, процентовка точная.
        let total = 1_000_000_000_000;
        assert!(!PressureController::is_pressure(&snapshot_with_free_pct(
            50, total
        )));
        assert!(PressureController::is_pressure(&snapshot_with_free_pct(
            10, total
        )));
        assert!(!PressureController::is_pressure(&snapshot_with_free_pct(
            15, total
        )));
        assert!(PressureController::is_pressure(&snapshot_with_free_pct(
            1, total
        )));
    }

    #[test]
    fn mitigation_respects_unload_rules() {
        let snap = snapshot_with_free_pct(5, 8 * 1024 * 1024 * 1024);
        let mut cache = ComponentBudget::light("cache");
        cache.unloadable = true;
        cache.recoverable = true;
        cache.holds_state = false;
        let mut critical = ComponentBudget::light("storage");
        critical.executing_critical = true;
        critical.unloadable = false;
        let mut holding = ComponentBudget::light("memory.kernel");
        holding.holds_state = true;
        holding.unloadable = true;

        let mut heavy = ComponentBudget::light("model.big");
        heavy.ram_bytes = 100 * 1024 * 1024;
        heavy.ram_precision = Precision::Measured;

        let action = PressureController::mitigation(
            &snap,
            &[cache, critical, holding, heavy],
            Some("model.tiny"),
        );
        // Выгружаем только безопасные: cache, heavy; critical/holding — нет.
        assert!(action.unload.contains(&"cache".to_string()));
        assert!(action.unload.contains(&"model.big".to_string()));
        assert!(!action.unload.contains(&"storage".to_string()));
        assert!(!action.unload.contains(&"memory.kernel".to_string()));
        assert_eq!(action.lighter_model, Some("model.tiny".to_string()));
        assert_eq!(action.parallel_limit_reduced_to, Some(1));
        assert!(
            action.user_notice.contains("деградации") || action.user_notice.contains("облегчённый")
        );
    }

    #[test]
    fn infinite_restarts_are_blocked_after_limit() {
        let mut pc = PressureController::new();
        assert!(pc.register_restart_attempt("model.big").is_ok());
        assert!(pc.register_restart_attempt("model.big").is_ok());
        assert!(pc.register_restart_attempt("model.big").is_ok());
        // Третий отказ включает охлаждение; сразу после — блокировка.
        assert!(pc.is_blocked("model.big"));
        assert!(pc.register_restart_attempt("model.big").is_err());

        // Другой компонент не заблокирован.
        assert!(!pc.is_blocked("model.tiny"));
        assert!(pc.register_restart_attempt("model.tiny").is_ok());
    }

    #[test]
    fn success_resets_counters() {
        let mut pc = PressureController::new();
        for _ in 0..3 {
            let _ = pc.register_restart_attempt("model.big");
        }
        assert!(pc.is_blocked("model.big"));
        pc.register_success("model.big");
        assert!(!pc.is_blocked("model.big"));
        assert!(pc.register_restart_attempt("model.big").is_ok());
    }
}
