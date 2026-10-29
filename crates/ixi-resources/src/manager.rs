//! Диспетчер ресурсов (Шаг 6.4 спеки).
//!
//! Перед запуском тяжёлой задачи: 1) оценка доступных ресурсов, 2) минимальные
//! требования (валидация бюджета), 3) выбор подходящего варианта (в v1 — сам
//! компонент, тяжёлых моделей нет), 4) выгрузка неиспользуемых при недостатке,
//! 5) запуск (одобрение), 6) измерение фактического расхода, 7) обновление
//! статистики. Запрет спеки: НЕ выгружать компонент, который выполняет
//! критическую операцию или хранит незавершённое состояние.

use crate::budget::{ComponentBudget, Precision};
use crate::profile::Profile;
use crate::system::SystemSnapshot;

/// Решение диспетчера о запуске.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchPlan {
    /// Запуск одобрен; при необходимости перечислены выгрузки.
    Approved {
        /// Компоненты, которые следует выгрузить перед запуском
        /// (только безопасные: не критические, без незавершённого состояния).
        unload_first: Vec<String>,
    },
    /// Запуск отклонён (защита стабильности системы — критерий Этапа 6).
    Denied {
        /// Причина отказа (пользовательское сообщение).
        reason: String,
    },
}

/// Диспетчер ресурсов: решает, можно ли запустить тяжёлый компонент.
pub struct ResourceManager {
    /// Активный профиль (из конфигурации; Eco — по умолчанию, ADR-0006).
    profile: Profile,
    /// Число уже запущенных тяжёлых компонентов.
    heavy_running: usize,
}

impl ResourceManager {
    /// Новый менеджер с профилем.
    pub fn with_profile(profile: Profile) -> Self {
        Self {
            profile,
            heavy_running: 0,
        }
    }

    /// Менеджер с профилем Eco (по умолчанию).
    pub fn new() -> Self {
        Self::with_profile(Profile::Eco)
    }

    /// Текущий профиль.
    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// Сменить профиль на лету.
    ///
    /// Профиль — это политика тяжёлых задач, а не состояние компонента:
    /// смена профиля ничего не выгружает и ничего не запускает, она лишь
    /// меняет планку, за которой диспетчер отказывает в старте.
    pub fn set_profile(&mut self, profile: Profile) {
        self.profile = profile;
    }

    /// Регистрация фактического запуска (после одобрения).
    pub fn mark_running(&mut self) {
        self.heavy_running += 1;
    }

    /// Регистрация фактической выгрузки/остановки.
    pub fn mark_stopped(&mut self) {
        self.heavy_running = self.heavy_running.saturating_sub(1);
    }

    /// Число тяжёлых компонентов в работе.
    pub fn heavy_running(&self) -> usize {
        self.heavy_running
    }

    /// Решение о запуске тяжёлого компонента (шаги 6.4.1–6.4.5).
    pub fn decide_launch(
        &self,
        budget: &ComponentBudget,
        snapshot: &SystemSnapshot,
        unload_candidates: &[ComponentBudget],
    ) -> LaunchPlan {
        // Шаг 6.4.2 — минимальные требования согласованы?
        if let Err(e) = budget.validate() {
            return LaunchPlan::Denied {
                reason: format!("бюджет объявлен некорректно: {e}"),
            };
        }

        // Позиция профиля: лимит параллельных тяжёлых задач (Шаг 6.3).
        if self.heavy_running >= self.profile.max_heavy_tasks() {
            return LaunchPlan::Denied {
                reason: format!(
                    "профиль '{}' разрешает не более {} тяжёлых задач одновременно (активно: {})",
                    match self.profile {
                        Profile::Eco => "eco",
                        Profile::Balanced => "balanced",
                        Profile::Performance => "performance",
                        Profile::Adaptive => "adaptive",
                    },
                    self.profile.max_heavy_tasks(),
                    self.heavy_running
                ),
            };
        }

        // Шаг 6.4.1 — оценка доступных ресурсов.
        // Приблизительный бюджет - запас 20% (защита стабильности).
        let ram_need = match budget.ram_precision {
            Precision::Measured => budget.ram_bytes,
            Precision::Approximate => budget.ram_bytes + budget.ram_bytes / 5,
        };

        if !snapshot.ram_available(ram_need) {
            // Шаг 6.4.4 — при недостатке выгрузить безопасный неиспользуемый.
            let deficit = ram_need.saturating_sub(snapshot.available_ram_bytes);
            let mut unload_first: Vec<String> = Vec::new();
            let mut freed = 0u64;
            for candidate in unload_candidates {
                if !candidate.safe_to_unload() {
                    // Запрет спеки 6.4: незавершённое состояние / критическая
                    // операция = выгрузка запрещена, даже если памяти мало.
                    continue;
                }
                if candidate.name == budget.name {
                    continue; // сам себя не выгружаем
                }
                unload_first.push(candidate.name.clone());
                freed += candidate.ram_bytes;
                if freed >= deficit {
                    break;
                }
            }
            if freed < deficit {
                return LaunchPlan::Denied {
                    reason: format!(
                        "недостаточно RAM: доступно {} МБ, требуется {} МБ (безопасные выгрузки освободят только {} МБ) — запуск отклонён ради стабильности",
                        snapshot.available_ram_bytes / (1024 * 1024),
                        ram_need / (1024 * 1024),
                        freed / (1024 * 1024)
                    ),
                };
            }
            return LaunchPlan::Approved { unload_first };
        }

        // VRAM: если компонент требует GPU, он должен быть и вмещать модель
        // в оставшуюся память (общая минус уже занятая). Иначе «одобрено»
        // означало бы падение при загрузке.
        if budget.vram_bytes > 0 {
            let gpu = snapshot.gpu.as_ref();
            let total = gpu.and_then(|gpu| gpu.vram_bytes);
            let used = gpu.and_then(|gpu| gpu.used_vram_bytes).unwrap_or(0);
            match total {
                None => {
                    return LaunchPlan::Denied {
                        reason: "компонент требует VRAM, а GPU не определён".to_string(),
                    };
                }
                Some(vram) => {
                    let available = vram.saturating_sub(used);
                    if budget.vram_bytes > available {
                        return LaunchPlan::Denied {
                            reason: format!(
                                "недостаточно VRAM: требуется {} МБ, свободно {} МБ из {} МБ",
                                budget.vram_bytes / (1024 * 1024),
                                available / (1024 * 1024),
                                vram / (1024 * 1024)
                            ),
                        };
                    }
                }
            }
        }

        // Диск не должен быть критически заполнен.
        if !snapshot.disk_healthy() {
            return LaunchPlan::Denied {
                reason: "диск заполнен критически (<5% свободно) — запуск отклонён".to_string(),
            };
        }

        // Шаг 6.4.5 — запуск разрешён (измерения 6/7 делает MetricsLedger).
        LaunchPlan::Approved {
            unload_first: Vec::new(),
        }
    }
}

impl Default for ResourceManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use crate::system::GpuInfo;

    fn snapshot(available_ram: u64) -> SystemSnapshot {
        let mut snap = SystemSnapshot::capture();
        snap.available_ram_bytes = available_ram;
        snap
    }

    fn budget(name: &str, ram: u64) -> ComponentBudget {
        let mut b = ComponentBudget::light(name);
        b.ram_bytes = ram;
        b.ram_precision = Precision::Measured;
        b
    }

    #[test]
    fn light_task_approved_when_ram_is_enough() {
        let rm = ResourceManager::new();
        let snap = snapshot(u64::MAX / 2);
        let plan = rm.decide_launch(&budget("nlp.light", 64), &snap, &[]);
        assert!(matches!(plan, LaunchPlan::Approved { unload_first } if unload_first.is_empty()));
    }

    #[test]
    fn denied_when_insufficient_ram_and_no_unloadables() {
        let rm = ResourceManager::new();
        let snap = snapshot(64 * 1024 * 1024);
        let plan = rm.decide_launch(&budget("nlp.big", 512 * 1024 * 1024), &snap, &[]);
        match plan {
            LaunchPlan::Denied { reason } => {
                assert!(reason.contains("недостаточно RAM"), "{reason}");
            }
            other => panic!("ожидался отказ, получено {other:?}"),
        }
    }

    #[test]
    fn safe_unloads_proposed_but_critical_protected() {
        // Критерий спеки: критический компонент с состоянием НЕ выгружается.
        let rm = ResourceManager::new();
        let snap = snapshot(100 * 1024 * 1024);
        let want = budget("model.big", 512 * 1024 * 1024);

        let mut safe = ComponentBudget::light("cache");
        safe.ram_bytes = 800 * 1024 * 1024;
        safe.ram_precision = Precision::Measured;

        let mut critical = ComponentBudget::light("storage");
        critical.ram_bytes = 800 * 1024 * 1024;
        critical.ram_precision = Precision::Measured;
        critical.executing_critical = true;
        critical.unloadable = false;

        let plan = rm.decide_launch(&want, &snap, &[critical, safe]);
        match plan {
            LaunchPlan::Approved { unload_first } => {
                assert_eq!(unload_first, vec!["cache".to_string()]);
                assert!(!unload_first.contains(&"storage".to_string()));
            }
            other => panic!("ожидалось одобрение с выгрузкой, получено {other:?}"),
        }
    }

    #[test]
    fn profile_caps_parallel_heavy_tasks() {
        let mut rm = ResourceManager::with_profile(Profile::Eco);
        let snap = snapshot(u64::MAX / 2);
        rm.decide_launch(&budget("a", 1), &snap, &[]);
        rm.mark_running();
        let plan = rm.decide_launch(&budget("b", 1), &snap, &[]);
        match plan {
            LaunchPlan::Denied { reason } => {
                assert!(reason.contains("не более 1"), "{reason}");
            }
            other => panic!("Eco должен ограничивать одной задачей: {other:?}"),
        }
    }

    #[test]
    fn vram_requirement_denied_without_gpu() {
        let rm = ResourceManager::new();
        let mut snap = snapshot(u64::MAX / 2);
        snap.gpu = None;
        let mut b = budget("model.gpu", 128);
        b.vram_bytes = 4 * 1024 * 1024 * 1024;
        let plan = rm.decide_launch(&b, &snap, &[]);
        assert!(matches!(plan, LaunchPlan::Denied { .. }), "{plan:?}");
    }

    #[test]
    fn vram_is_checked_against_detected_capacity() {
        let rm = ResourceManager::new();
        let mut snap = snapshot(u64::MAX / 2);
        snap.gpu = Some(GpuInfo {
            name: "GPU".into(),
            vram_bytes: Some(2 * 1024 * 1024 * 1024),
            used_vram_bytes: None,
            utilization_pct: None,
        });

        let mut fits = budget("model.small", 128);
        fits.vram_bytes = 1024 * 1024 * 1024;
        assert!(matches!(
            rm.decide_launch(&fits, &snap, &[]),
            LaunchPlan::Approved { .. }
        ));

        let mut too_big = budget("model.big", 128);
        too_big.vram_bytes = 8 * 1024 * 1024 * 1024;
        match rm.decide_launch(&too_big, &snap, &[]) {
            LaunchPlan::Denied { reason } => {
                assert!(reason.contains("недостаточно VRAM"), "{reason}");
                assert!(reason.contains("8192"), "{reason}");
            }
            other => panic!("ожидался отказ по VRAM: {other:?}"),
        }
    }

    #[test]
    fn full_disk_is_protective_rejection() {
        let rm = ResourceManager::new();
        let mut snap = snapshot(u64::MAX / 2);
        snap.disk_total_bytes = 1000;
        snap.disk_available_bytes = 20;
        let plan = rm.decide_launch(&budget("a", 1), &snap, &[]);
        assert!(matches!(plan, LaunchPlan::Denied { .. }));
    }

    #[test]
    fn tracked_state_is_balanced() {
        let mut rm = ResourceManager::new();
        rm.mark_running();
        rm.mark_running();
        assert_eq!(rm.heavy_running(), 2);
        rm.mark_stopped();
        assert_eq!(rm.heavy_running(), 1);
        // Не уходит в минус.
        rm.mark_stopped();
        rm.mark_stopped();
        assert_eq!(rm.heavy_running(), 0);
    }

    #[test]
    fn tts_denied_when_most_vram_is_occupied() {
        // RTX 3060 12 ГБ, всё ещё занято LLM (8 ГБ): свободно 4 ГБ, а
        // TTS требует 4,9 ГБ → отказ, а не падение при загрузке.
        let rm = ResourceManager::new();
        let mut snap = snapshot(u64::MAX / 2);
        snap.gpu = Some(GpuInfo {
            name: "RTX 3060".into(),
            vram_bytes: Some(12 * 1024 * 1024 * 1024),
            used_vram_bytes: Some(8 * 1024 * 1024 * 1024),
            utilization_pct: None,
        });
        let plan = rm.decide_launch(&ComponentBudget::tts(), &snap, &[]);
        assert!(
            matches!(plan, LaunchPlan::Denied { .. }),
            "ожидался отказ по VRAM: {plan:?}"
        );
    }

    #[test]
    fn tts_allowed_when_vram_is_free() {
        // Свободная карта: 12 ГБ ≥ 4,9 ГБ → одобрено.
        let rm = ResourceManager::new();
        let mut snap = snapshot(u64::MAX / 2);
        snap.gpu = Some(GpuInfo {
            name: "RTX 3060".into(),
            vram_bytes: Some(12 * 1024 * 1024 * 1024),
            used_vram_bytes: Some(0),
            utilization_pct: None,
        });
        let plan = rm.decide_launch(&ComponentBudget::tts(), &snap, &[]);
        assert!(
            matches!(plan, LaunchPlan::Approved { .. }),
            "ожидалось одобрение: {plan:?}"
        );
    }
}
