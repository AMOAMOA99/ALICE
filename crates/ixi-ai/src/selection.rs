//! Выбор модели под требования и ресурсы (Шаги 12.2–12.3).
//!
//! Модель не загружается «просто потому что она есть»: сначала проверяются
//! возможности (инструменты, зрение, контекст) и доступные RAM/VRAM. Если
//! подходящей модели нет — это [`AiError::NoModel`] с перечнем причин, а не
//! тихая деградация до модели, которая не умеет нужное.

use crate::catalog::{ModelRole, ModelSpec, Rating};
use crate::error::{AiError, Result};
use ixi_resources::{Profile, SystemSnapshot};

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

/// Требования к модели диалога.
///
/// Инструменты нужны всегда: агентский цикл — основной режим работы IXI.
/// Функция одна на всех, кто выбирает модель для диалога: ядро и мастер
/// первого запуска. Расхождение требований означало бы, что мастер
/// показывает человеку одну модель, а ядро поднимает другую.
pub fn dialogue_requirements() -> Requirements {
    Requirements {
        needs_tools: true,
        min_context: 4096,
        ..Default::default()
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

/// Выбрать конкретную установленную модель по идентификатору.
///
/// Как [`select_available`], но по точному идентификатору: профиль здесь
/// бесполезен — он выбирает «самую большую» или «самую маленькую», а голосовому
/// ходу нужна конкретная модель, которая помещается рядом с синтезом речи.
pub fn select_exact_available(
    catalog: &[ModelSpec],
    requirements: &Requirements,
    snapshot: &SystemSnapshot,
    id: &str,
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

    // Модель есть в каталоге, но не скачана. Это не «не подходит» — это
    // «не установлена», и лечится загрузкой, а не сменой требований. Разница
    // важна: одно сообщение зовёт пользователя скачать файл, другое — молча
    // отвечает другой моделью.
    if !installed.iter().any(|model| model.id == id) {
        let expected = catalog
            .iter()
            .find(|model| model.id == id)
            .map(|model| model.file)
            .unwrap_or("модели нет в каталоге");
        return Err(AiError::unavailable(
            format!("модель '{id}'"),
            format!("файл не найден: {expected}"),
        ));
    }

    select_exact(&installed, requirements, snapshot, id)
}

/// Выбрать локальную модель.
pub fn select(
    catalog: &[ModelSpec],
    requirements: &Requirements,
    snapshot: &SystemSnapshot,
    profile: Profile,
) -> Result<Selection> {
    let (mut candidates, rejected) = eligible(catalog, requirements, snapshot, false);

    if candidates.is_empty() {
        return Err(AiError::NoModel(rejection_reasons(&rejected)));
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

/// Выбрать конкретную модель по идентификатору.
///
/// Отдельный путь, а не профиль: голосовой ход требует именно 4B, а профиль
/// на машине с 12 ГиБ выбирает 9B — и рядом с синтезом речи 9B не помещается.
/// Профиль здесь был бы способом сказать «не то».
pub fn select_exact(
    catalog: &[ModelSpec],
    requirements: &Requirements,
    snapshot: &SystemSnapshot,
    id: &str,
) -> Result<Selection> {
    let (candidates, rejected) = eligible(catalog, requirements, snapshot, true);
    let chosen = match candidates.into_iter().find(|model| model.id == id) {
        Some(model) => model,
        None => {
            let reasons = rejection_reasons(&rejected);
            return Err(AiError::NoModel(format!(
                "{reasons}; запрошенная модель '{id}' не подходит"
            )));
        }
    };
    Ok(Selection {
        rationale: format!("запрошенная модель '{id}': {}", chosen.rationale()),
        chosen,
        rejected,
    })
}

/// Отделить подходящие модели от отклонённых.
///
/// Правила отказа одинаковы для любого выбора: способность, контекст,
/// качество русского языка и память. Различается только то, какую из
/// оставшихся моделей берут — и это делает вызывающий.
fn eligible(
    catalog: &[ModelSpec],
    requirements: &Requirements,
    snapshot: &SystemSnapshot,
    include_handoff: bool,
) -> (Vec<ModelSpec>, Vec<Rejection>) {
    let vram = snapshot.gpu.as_ref().and_then(|gpu| gpu.vram_bytes);
    let mut candidates = Vec::new();
    let mut rejected = Vec::new();

    for model in catalog {
        // Draft-модели не отвечают пользователю: они лишь предсказывают
        // токены, которые проверяет основная модель. В выбор диалога они
        // не попадают. Модели передачи выбираются только по точному
        // идентификатору (`select_exact`): профиль не должен поднимать
        // тяжёлую модель «повседневно».
        match model.role {
            // Молчаливый пропуск здесь давал `NoModel` с пустым объяснением:
            // когда установлена только Handoff-модель, человек видел
            // «нет подходящей модели: » и не понимал, чего не хватает.
            ModelRole::Draft => {
                rejected.push(Rejection {
                    id: model.id.to_string(),
                    reason: "draft-модель — предсказатель токенов для speculative decoding, \
                             диалог не ведёт"
                        .into(),
                });
                continue;
            }
            ModelRole::Handoff if !include_handoff => {
                rejected.push(Rejection {
                    id: model.id.to_string(),
                    reason: "модель передачи: поднимается только по точному идентификатору \
                             на сложный запрос, профильные выборки её не берут"
                        .into(),
                });
                continue;
            }
            _ => {}
        }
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

    (candidates, rejected)
}

/// Причины отказа одной строкой.
fn rejection_reasons(rejected: &[Rejection]) -> String {
    rejected
        .iter()
        .map(|item| format!("{}: {}", item.id, item.reason))
        .collect::<Vec<_>>()
        .join("; ")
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
    use ixi_resources::{GpuInfo, SystemSnapshot};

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
        assert_eq!(selection.chosen.id, "qwen2.5-0.5b-abliterated-q4");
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
        // Qwen3.5-9B (9 млрд) — крупнейшая диалоговая модель, что помещается
        // в 12 ГиБ VRAM. Замерено 2026-10-25 на RTX 3060.
        assert_eq!(selection.chosen.id, "qwen3.5-9b-abliterated-q4");
    }

    #[test]
    fn a_model_that_does_not_fit_anywhere_is_rejected() {
        // 512 МБ VRAM и 512 МБ RAM: даже самая маленькая модель (0,5B:
        // 600 МБ VRAM / 700 МБ RAM) не влезает никуда.
        let error = select(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(512 * 1024 * 1024), 512 * 1024 * 1024),
            Profile::Performance,
        )
        .expect_err("некуда запускать");
        match error {
            AiError::NoModel(reason) => {
                assert!(reason.contains("не помещается"));
                assert!(reason.contains("qwen2.5-0.5b-abliterated-q4"));
            }
            other => panic!("ожидался NoModel, получено {other:?}"),
        }
    }

    #[test]
    fn a_large_model_stays_selectable_when_only_ram_is_available() {
        // 6 ГиB VRAM, но 32 ГиБ RAM: 9B не влезает в видеокарту, зато влезает
        // в оперативную память — модель остаётся доступной (частично на CPU).
        let selection = select(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(6 * GIB), 32 * GIB),
            Profile::Performance,
        )
        .expect("выбор");
        assert_eq!(selection.chosen.id, "qwen3.5-9b-abliterated-q4");
    }

    #[test]
    fn draft_models_are_never_chosen_for_the_dialogue() {
        // 12 ГиБ VRAM: и 9B, и draft-4B влезают. Выбирать должна 9B —
        // draft-модель в диалог не выходит.
        let selection = select(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(12 * GIB), 32 * GIB),
            Profile::Eco,
        )
        .expect("выбор");
        assert_ne!(selection.chosen.id, "qwen3.5-4b-abliterated-q4");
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
        assert_ne!(selection.chosen.id, "qwen2.5-0.5b-abliterated-q4");
        assert!(selection
            .rejected
            .iter()
            .any(|item| item.id == "qwen2.5-0.5b-abliterated-q4"));
    }

    #[test]
    fn missing_capability_is_reported_as_limitation() {
        let requirements = Requirements {
            needs_vision: true,
            ..Requirements::default()
        };
        // Локальный рантайм не подключает `mmproj`, поэтому ни одна модель
        // каталога не умеет видеть. Требование обязано быть отклонено с
        // честным перечислением причин, а не удовлетворено «как-нибудь».
        let error = select(
            &builtin_catalog(),
            &requirements,
            &snapshot(Some(12 * GIB), 32 * GIB),
            Profile::Eco,
        )
        .expect_err("зрения нет ни у одной модели");
        match error {
            AiError::NoModel(reason) => {
                assert!(reason.contains("изображения"), "непонятно: {reason}");
                // Причина названа для каждой отклонённой модели, а не для одной.
                assert!(reason.contains("qwen3.5-9b-abliterated-q4"));
                assert!(reason.contains("qwen3-4b-abliterated-q4"));
            }
            other => panic!("ожидался NoModel, получено {other:?}"),
        }
    }

    /// Модель, заявляющая зрение, обязана уметь его и в рантайме.
    ///
    /// Это защита от «обещания возможности, которой нет»: пока `mmproj`
    /// не подключён, в каталоге не должно быть моделей с `vision: true`.
    #[test]
    fn no_model_claims_vision_without_a_runtime_capability() {
        for model in builtin_catalog() {
            assert!(
                !model.vision,
                "{} заявляет зрение, но локальный запуск не подключает mmproj",
                model.id
            );
        }
    }

    #[test]
    fn a_requirement_nobody_satisfies_is_an_error() {
        // В каталоге нет модели с контекстом 1 000 000 — это честная ошибка
        // с перечислением причин, а не молчаливая деградация.
        let requirements = Requirements {
            min_context: 1_000_000,
            ..Requirements::default()
        };
        let error = select(
            &builtin_catalog(),
            &requirements,
            &snapshot(Some(12 * GIB), 32 * GIB),
            Profile::Eco,
        )
        .expect_err("нет модели с таким контекстом");
        match error {
            AiError::NoModel(reason) => assert!(reason.contains("контекст")),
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
                assert!(reason.contains("qwen2.5-7b-abliterated-q4"));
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
            .any(|item| item.id == "qwen2.5-0.5b-abliterated-q4"));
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
        assert!(find("qwen2.5-0.5b-abliterated-q4").is_some());
    }

    /// Точный выбор берёт именно названную модель, а не «ту, что помещается».
    #[test]
    fn an_exact_choice_takes_the_named_model() {
        let selection = select_exact(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(12 * GIB), 32 * GIB),
            "qwen3-4b-abliterated-q4",
        )
        .expect("выбор");
        assert_eq!(selection.chosen.id, "qwen3-4b-abliterated-q4");
        assert!(selection.rationale.contains("qwen3-4b-abliterated-q4"));
    }

    /// Модель передачи не выбирается профилем — только по идентификатору.
    ///
    /// Она крупнейшая в каталоге: если бы профильная выборка её видела,
    /// `Performance` поднимал бы 27B «повседневно», и отклик упал бы
    /// с 40 до 11,5 ток/с на каждой реплике.
    #[test]
    fn a_handoff_model_is_exact_only() {
        let snap = snapshot(Some(12 * GIB), 32 * GIB);
        let profile_choice = select(
            &builtin_catalog(),
            &Requirements::default(),
            &snap,
            Profile::Performance,
        )
        .expect("выбор по профилю");
        assert_ne!(profile_choice.chosen.id, "qwen3.8-27b-ud-q2-xl");

        let exact = select_exact(
            &builtin_catalog(),
            &Requirements::default(),
            &snap,
            "qwen3.8-27b-ud-q2-xl",
        )
        .expect("точный выбор");
        assert_eq!(exact.chosen.id, "qwen3.8-27b-ud-q2-xl");
    }

    /// Профиль на той же машине выбрал бы 9B — и рядом с синтезом речи она
    /// не поместилась бы. Точный выбор — это способ сказать «именно 4B».
    #[test]
    fn an_exact_choice_ignores_the_profile() {
        let profile_choice = select(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(12 * GIB), 32 * GIB),
            Profile::Performance,
        )
        .expect("выбор по профилю");
        let exact_choice = select_exact(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(12 * GIB), 32 * GIB),
            "qwen3-4b-abliterated-q4",
        )
        .expect("точный выбор");
        assert_eq!(profile_choice.chosen.id, "qwen3.5-9b-abliterated-q4");
        assert_eq!(exact_choice.chosen.id, "qwen3-4b-abliterated-q4");
    }

    /// Несуществующее имя — ошибка с перечислением причин, а не тихая
    /// подмена другой моделью.
    #[test]
    fn an_unknown_model_name_is_an_error() {
        let error = select_exact(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(12 * GIB), 32 * GIB),
            "qwen9-nonexistent",
        )
        .expect_err("нет такой модели");
        match error {
            AiError::NoModel(reason) => {
                assert!(reason.contains("qwen9-nonexistent"), "непонятно: {reason}");
            }
            other => panic!("ожидался NoModel, получено {other:?}"),
        }
    }

    /// Draft-модель нельзя выбрать точно: она не отвечает пользователю.
    #[test]
    fn a_draft_model_cannot_be_chosen_exactly() {
        let error = select_exact(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(12 * GIB), 32 * GIB),
            "qwen3.5-4b-abliterated-q4",
        )
        .expect_err("draft не выбирается");
        match error {
            AiError::NoModel(reason) => {
                assert!(
                    reason.contains("qwen3.5-4b-abliterated-q4"),
                    "непонятно: {reason}"
                );
            }
            other => panic!("ожидался NoModel, получено {other:?}"),
        }
    }

    /// Точный выбор по установленным моделям: если на диске её нет — честная
    /// ошибка со списком ожидаемых файлов.
    #[test]
    fn an_exact_choice_requires_an_installed_model() {
        let error = select_exact_available(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(12 * GIB), 32 * GIB),
            "qwen3-4b-abliterated-q4",
            |_| false,
        )
        .expect_err("модель не установлена");
        assert!(matches!(error, AiError::Unavailable { .. }));
        assert!(error
            .to_string()
            .contains("huihui-ai.Qwen3-4B-abliterated.Q4_K_M.gguf"));
    }

    /// Установлена другая модель — а запрошенной нет.
    ///
    /// Сообщение должно звать скачать файл, а не говорить «модель не подходит»:
    /// лечение разное (загрузка против смены требований).
    #[test]
    fn a_missing_model_is_named_even_when_others_are_installed() {
        let error = select_exact_available(
            &builtin_catalog(),
            &Requirements::default(),
            &snapshot(Some(12 * GIB), 32 * GIB),
            "qwen3-4b-abliterated-q4",
            |model| model.id == "qwen3.5-9b-abliterated-q4",
        )
        .expect_err("модель не установлена");
        match error {
            AiError::Unavailable { what, why } => {
                assert!(
                    what.contains("qwen3-4b-abliterated-q4"),
                    "непонятно: {what}"
                );
                assert!(why.contains("huihui-ai.Qwen3-4B-abliterated.Q4_K_M.gguf"));
            }
            other => panic!("ожидалась недоступность, получено {other:?}"),
        }
    }
}
