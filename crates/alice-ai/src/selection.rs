//! Выбор модели под требования и ресурсы (Шаги 12.2–12.3).
//!
//! Модель не загружается «просто потому что она есть»: сначала проверяются
//! возможности (инструменты, зрение, контекст) и доступные RAM/VRAM. Если
//! подходящей модели нет — это [`AiError::NoModel`] с перечнем причин, а не
//! тихая деградация до модели, которая не умеет нужное.

use crate::catalog::{ModelSpec, Rating};
use crate::error::{AiError, Result};
use alice_resources::{Profile, SystemSnapshot};

/// Что требуется от модели.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Requirements {
    /// Нужен вызов инструментов.
    pub needs_tools: bool,
    /// Нужно понимание изображений.
    pub needs_vision: bool,
    /// Минимальное контекстное окно.
    pub min_context: usize,
    /// Минимальное качество русского языка.
    pub min_russian: Rating,
}

impl Default for Requirements {
    fn default() -> Self {
        Self {
            needs_tools: false,
            needs_vision: false,
            min_context: 2048,
            min_russian: Rating::Fair,
        }
    }
}

/// Почему модель не подошла.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    /// Идентификатор модели.
    pub id: String,
    /// Причина отказа.
    pub reason: String,
}

/// Результат выбора.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    /// Выбранная модель.
    pub chosen: ModelSpec,
    /// Отклонённые модели с причинами.
    pub rejected: Vec<Rejection>,
    /// Объяснение выбора.
    pub rationale: String,
}

impl Selection {
    /// Текст для журнала и пользователя.
    pub fn explain(&self) -> String {
        if self.rejected.is_empty() {
            self.rationale.clone()
        } else {
            let rejected = self
                .rejected
                .iter()
                .map(|item| format!("{} — {}", item.id, item.reason))
                .collect::<Vec<_>>()
                .join("; ");
            format!("{}. Отклонены: {rejected}", self.rationale)
        }
    }
}

/// Выбрать модель, которая уже установлена на этой машине (Шаг 12.3).
///
/// Если подходящая по требованиям модель есть в каталоге, но не скачана, это
/// `Unavailable` с перечнем файлов — система не притворяется, что модель есть.
pub fn select_available(
    catalog: &[ModelSpec],
    requirements: &Requirements,
    snapshot: &SystemSnapshot,
    profile: Profile,
    is_installed: impl Fn(&ModelSpec) -> bool,
) -> Result<Selection> {
    let installed = catalog
        .iter()
        .filter(|model| is_installed(model))
        .cloned()
        .collect::<Vec<_>>();

    if installed.is_empty() {
        let expected = catalog
            .iter()
            .map(|model| model.file)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(AiError::unavailable(
            "локальная модель",
            format!("ни один файл модели не найден; ожидались: {expected}"),
        ));
    }

    select(&installed, requirements, snapshot, profile)
}

/// Выбрать локальную модель.
pub fn select(
    catalog: &[ModelSpec],
    requirements: &Requirements,
    snapshot: &SystemSnapshot,
    profile: Profile,
) -> Result<Selection> {
    let vram = snapshot.gpu.as_ref().and_then(|gpu| gpu.vram_bytes);
    let mut candidates = Vec::new();
    let mut rejected = Vec::new();

    for model in catalog {
        if requirements.needs_tools && model.tool_calls < Rating::Good {
            rejected.push(Rejection {
                id: model.id.to_string(),
                reason: "не умеет надёжно вызывать инструменты".into(),
            });
            continue;
        }
        if requirements.needs_vision && !model.vision {
            rejected.push(Rejection {
                id: model.id.to_string(),
                reason: "не понимает изображения".into(),
            });
            continue;
        }
        if model.context < requirements.min_context {
            rejected.push(Rejection {
                id: model.id.to_string(),
                reason: format!(
                    "контекст {} меньше требуемого {}",
                    model.context, requirements.min_context
                ),
            });
            continue;
        }
        if model.russian < requirements.min_russian {
            rejected.push(Rejection {
                id: model.id.to_string(),
                reason: format!(
                    "качество русского {} ниже требуемого {}",
                    model.russian.as_str(),
                    requirements.min_russian.as_str()
                ),
            });
            continue;
        }
        if !model.fits(vram, snapshot.available_ram_bytes) {
            rejected.push(Rejection {
                id: model.id.to_string(),
                reason: format!(
                    "не помещается в память (нужно ≈{:.1} ГиБ RAM или ≈{:.1} ГиБ VRAM, доступно {:.1} ГиБ RAM)",
                    model.ram_bytes as f64 / 1024.0 / 1024.0 / 1024.0,
                    model.vram_bytes as f64 / 1024.0 / 1024.0 / 1024.0,
                    snapshot.available_ram_bytes as f64 / 1024.0 / 1024.0 / 1024.0,
                ),
            });
            continue;
        }
        candidates.push(model.clone());
    }

    if candidates.is_empty() {
        let reasons = rejected
            .iter()
            .map(|item| format!("{}: {}", item.id, item.reason))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(AiError::NoModel(reasons));
    }

    // Eco/Adaptive — минимальная достаточная модель; Performance — максимальная.
    let smallest_first = matches!(profile, Profile::Eco | Profile::Adaptive);
    candidates.sort_by(|left, right| {
        left.parameters_b
            .partial_cmp(&right.parameters_b)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if !smallest_first {
        candidates.reverse();
    }

    let chosen = candidates.remove(0);
    let rationale = format!(
        "профиль '{}' ({}): {}",
        profile_name(profile),
        if smallest_first {
            "минимальная достаточно качественная модель"
        } else {
            "максимальная модель, которая помещается в память"
        },
        chosen.rationale()
    );

    Ok(Selection {
        chosen,
        rejected,
        rationale,
    })
}

fn profile_name(profile: Profile) -> &'static str {
    match profile {
        Profile::Eco => "eco",
        Profile::Balanced => "balanced",
        Profile::Performance => "performance",
        Profile::Adaptive => "adaptive",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{builtin_catalog, find};
    use alice_resources::{GpuInfo, SystemSnapshot};

    fn snapshot(vram: Option<u64>, ram: u64) -> SystemSnapshot {
        SystemSnapshot {
            os: "windows".into(),
            arch: "x86_64".into(),
            logical_cpus: 12,
            total_ram_bytes: ram * 2,
            available_ram_bytes: ram,
            disk_total_bytes: 0,
            disk_available_bytes: 0,
            gpu: vram.map(|vram_bytes| GpuInfo {
                name: "GPU".into(),
                vram_bytes: Some(vram_bytes),
                used_vram_bytes: None,
                utilization_pct: None,
            }),
            captured_at_millis: 0,
        }
    }

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn eco_picks_the_smallest_sufficient_model() {
        let selection = select(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(12 * GIB), 32 * GIB),
            Profile::Eco,
        )
        .expect("выбор");
        assert_eq!(selection.chosen.id, "qwen2.5-0.5b-instruct-q4");
        assert!(selection.rationale.contains("eco"));
    }

    #[test]
    fn performance_picks_the_largest_model_that_fits() {
        let selection = select(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(12 * GIB), 32 * GIB),
            Profile::Performance,
        )
        .expect("выбор");
        assert_eq!(selection.chosen.id, "qwen2.5-7b-instruct-q4");
    }

    #[test]
    fn tool_calling_requirement_filters_weak_models() {
        let requirements = Requirements {
            needs_tools: true,
            ..Requirements::default()
        };
        let selection = select(
            &builtin_catalog(),
            &requirements,
            &snapshot(Some(12 * GIB), 32 * GIB),
            Profile::Eco,
        )
        .expect("выбор");
        assert_ne!(selection.chosen.id, "qwen2.5-0.5b-instruct-q4");
        assert!(selection
            .rejected
            .iter()
            .any(|item| item.id == "qwen2.5-0.5b-instruct-q4"));
    }

    #[test]
    fn missing_capability_is_reported_as_limitation() {
        let requirements = Requirements {
            needs_vision: true,
            ..Requirements::default()
        };
        let error = select(
            &builtin_catalog(),
            &requirements,
            &snapshot(Some(12 * GIB), 32 * GIB),
            Profile::Eco,
        )
        .expect_err("нет модели со зрением");
        match error {
            AiError::NoModel(reason) => assert!(reason.contains("изображения")),
            other => panic!("ожидался NoModel, получено {other:?}"),
        }
    }

    #[test]
    fn insufficient_memory_reports_every_reason() {
        let error = select(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(256 * 1024 * 1024), 256 * 1024 * 1024),
            Profile::Eco,
        )
        .expect_err("нет места");
        match error {
            AiError::NoModel(reason) => {
                assert!(reason.contains("не помещается"));
                assert!(reason.contains("qwen2.5-7b-instruct-q4"));
            }
            other => panic!("ожидался NoModel, получено {other:?}"),
        }
    }

    #[test]
    fn context_requirement_is_respected() {
        let requirements = Requirements {
            min_context: 8192,
            ..Requirements::default()
        };
        let selection = select(
            &builtin_catalog(),
            &requirements,
            &snapshot(Some(12 * GIB), 32 * GIB),
            Profile::Eco,
        )
        .expect("выбор");
        assert!(selection.chosen.context >= 8192);
        assert!(selection
            .rejected
            .iter()
            .any(|item| item.id == "qwen2.5-0.5b-instruct-q4"));
    }

    #[test]
    fn explain_lists_rejections() {
        let requirements = Requirements {
            needs_tools: true,
            ..Requirements::default()
        };
        let selection = select(
            &builtin_catalog(),
            &requirements,
            &snapshot(Some(12 * GIB), 32 * GIB),
            Profile::Eco,
        )
        .expect("выбор");
        let text = selection.explain();
        assert!(text.contains("Отклонены"));
        assert!(find("qwen2.5-0.5b-instruct-q4").is_some());
    }
}
