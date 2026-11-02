//! План первого запуска (Фаза 6): что машина может и чего не хватает.
//!
//! Мастер первого запуска состоит из четырёх шагов: видеокарта → профиль →
//! модели → референс голоса. Правила выбора живут здесь, а не в оболочке:
//! «какой профиль подходит машине» и «какая модель ему помещается» —
//! решения предметной области, и их можно проверить тестом, не поднимая
//! ни интерфейса, ни ядра.
//!
//! Правило простое и проверяемое: рекомендация — это профиль, который
//! машина тянет, а не «что нравится автору». Видеокарта не определена —
//! значит работа идёт на процессоре, и крупная модель сделает диалог
//! непригодным, поэтому профиль экономный.

use crate::catalog::{builtin_catalog, find, ModelSpec, VOICE_MODEL_ID};
use crate::selection::{dialogue_requirements, select};
use ixi_resources::{Profile, SystemSnapshot};

/// Гибибайт.
const GIB: u64 = 1024 * 1024 * 1024;

/// Видеокарта от этого объёма VRAM считается сильной.
const STRONG_VRAM: u64 = 10 * GIB;

/// Видеокарта от этого объёма VRAM тянет модель среднего размера.
const MID_VRAM: u64 = 4 * GIB;

/// Профиль, рекомендованный машине, и причина.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recommendation {
    /// Профиль, который подходит машине.
    pub profile: Profile,
    /// Почему именно он: человек должен видеть основание, а не «выбрано
    /// автоматически».
    pub reason: String,
}

/// Профиль таким, каким его видит человек.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileView {
    /// Сам профиль.
    pub profile: Profile,
    /// Короткое имя для выбора.
    pub title: &'static str,
    /// Что профиль меняет: сколько тяжёлых задач, фоновая работа, ускорение.
    pub summary: &'static str,
    /// Модель, которую возьмёт профиль на этой машине.
    ///
    /// `None` — ни одна модель не помещается в память машины.
    pub model: Option<&'static str>,
    /// Почему профиль этой машине не подходит.
    pub note: Option<String>,
}

/// Модель, нужная для первого запуска.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelNeed {
    /// Идентификатор модели в каталоге.
    pub id: &'static str,
    /// Имя для человека.
    pub name: &'static str,
    /// Оценка памяти при работе (файл плюс накладные расходы) — из
    /// каталога. Это верхняя оценка: на диске модель занимает меньше.
    pub bytes: u64,
    /// Имя модели для установщика.
    ///
    /// `None` — установщик эту модель не качает: прямой ссылки нет, и файл
    /// нужно положить в каталог моделей руками.
    pub installer: Option<&'static str>,
}

/// Профили, которые мастер предлагает выбрать.
///
/// `Adaptive` не предлагается: в текущей версии он не отличается от соседей
/// (в выборе модели ведёт себя как «Экономный»), а четвёртое имя рядом с
/// тремя — это выбор без разницы, и человек бы спрашивал, в чём она.
pub const OFFERED: [Profile; 3] = [Profile::Eco, Profile::Balanced, Profile::Performance];

/// Имя профиля для настроек (`ui-state.txt`).
///
/// Написание фиксировано: `ixi_runtime::resources_profile` разбирает эти
/// имена, и другое написание молча превратило бы «Быстрый» в «Экономный».
pub fn settings_name(profile: Profile) -> &'static str {
    match profile {
        Profile::Eco => "Eco",
        Profile::Balanced => "Balanced",
        Profile::Performance => "Performance",
        Profile::Adaptive => "Adaptive",
    }
}

/// Какой профиль подходит этой машине.
///
/// Основание — реальные ресурсы, а не вкус:
///
/// * видеокарта не определена → экономный профиль: работа пойдёт на
///   процессоре, и крупная модель сделает диалог непригодным;
/// * VRAM от 10 ГиБ → быстрый профиль: можно держать фоновые задачи и
///   ускорять на видеокарте;
/// * VRAM от 4 ГиБ → обычный профиль;
/// * меньше → экономный.
///
/// Рекомендация проверяется выбором модели: если профилю нечего выбрать,
/// он не подходит машине, и это говорится прямо.
pub fn recommend(snapshot: &SystemSnapshot) -> Recommendation {
    let vram = snapshot
        .gpu
        .as_ref()
        .and_then(|gpu| gpu.vram_bytes)
        .unwrap_or(0);

    let (profile, reason) = if vram == 0 {
        (
            Profile::Eco,
            "видеокарта не определена: работа пойдёт на процессоре, поэтому берём лёгкую модель"
                .to_string(),
        )
    } else if vram >= STRONG_VRAM {
        (
            Profile::Performance,
            format!(
                "видеокарта на {} ГиБ: можно держать фоновые задачи и ускорять на ней",
                gib(vram)
            ),
        )
    } else if vram >= MID_VRAM {
        (
            Profile::Balanced,
            format!(
                "видеокарта на {} ГиБ: хватает на модель среднего размера, но не на самую крупную",
                gib(vram)
            ),
        )
    } else {
        (
            Profile::Eco,
            format!(
                "видеокарта на {} ГиБ: помещается только лёгкая модель",
                gib(vram)
            ),
        )
    };

    // Профиль, которому нечего выбрать, машине не подходит: на этом месте
    // рекомендация обязана спуститься к экономному или сказать, что не
    // подходит ни один.
    if profile_view(snapshot, profile).model.is_none() {
        return Recommendation {
            profile: Profile::Eco,
            reason: format!(
                "{reason}; ни одна модель в память не помещается — берём экономный профиль"
            ),
        };
    }

    Recommendation { profile, reason }
}

/// Профиль глазами человека: что он меняет и какая модель ему достаётся.
pub fn profile_view(snapshot: &SystemSnapshot, profile: Profile) -> ProfileView {
    let (title, summary) = describe(profile);
    match select(
        &builtin_catalog(),
        &dialogue_requirements(),
        snapshot,
        profile,
    ) {
        Ok(selection) => ProfileView {
            profile,
            title,
            summary,
            model: Some(selection.chosen.id),
            note: None,
        },
        Err(error) => ProfileView {
            profile,
            title,
            summary,
            model: None,
            note: Some(error.to_string()),
        },
    }
}

/// Что модель меняет в работе ядра.
fn describe(profile: Profile) -> (&'static str, &'static str) {
    match profile {
        Profile::Eco => (
            "Экономный",
            "одна тяжёлая задача, лёгкая модель, никакой фоновой работы",
        ),
        Profile::Balanced => ("Обычный", "до двух тяжёлых задач и одной фоновой операции"),
        Profile::Performance => (
            "Быстрый",
            "до четырёх тяжёлых задач, ускорение на видеокарте, фоновая работа",
        ),
        Profile::Adaptive => ("Гибкий", "как обычный, пока нет давления на память"),
    }
}

/// Модель диалога, которую возьмёт профиль на этой машине.
pub fn dialogue_need(snapshot: &SystemSnapshot, profile: Profile) -> Option<ModelNeed> {
    let selection = select(
        &builtin_catalog(),
        &dialogue_requirements(),
        snapshot,
        profile,
    )
    .ok()?;
    Some(need_of(&selection.chosen))
}

/// Модель голосового хода.
///
/// Отдельная от диалоговой: синтез речи занимает своё место на карте, и на
/// 12 ГиБ рядом с 9B крупная модель уже не помещается — голос идёт на 4B.
pub fn voice_need() -> Option<ModelNeed> {
    find(VOICE_MODEL_ID).as_ref().map(need_of)
}

/// Описание модели для плана.
fn need_of(spec: &ModelSpec) -> ModelNeed {
    ModelNeed {
        id: spec.id,
        name: human_name(spec.id),
        bytes: spec.ram_bytes,
        installer: installer_name(spec.id),
    }
}

/// Имя модели для установщика (`scripts/fetch_runtime.ps1`).
///
/// Для моделей каталога задаёт alias, по которому shell-скрипт выбирает GGUF.
pub fn installer_name(model_id: &str) -> Option<&'static str> {
    match model_id {
        "qwen2.5-0.5b-abliterated-q4" => Some("qwen2.5-0.5b-abliterated"),
        "qwen2.5-1.5b-abliterated-q4" => Some("qwen2.5-1.5b-abliterated"),
        "qwen2.5-3b-abliterated-q4" => Some("qwen2.5-3b-abliterated"),
        "qwen3-1.7b-abliterated-q4" => Some("qwen3-1.7b-abliterated"),
        "qwen3-4b-abliterated-q4" => Some("qwen3-4b-abliterated"),
        "qwen2.5-7b-abliterated-q4" => Some("qwen2.5-7b-abliterated"),
        "qwen3.5-4b-abliterated-q4" => Some("qwen3.5-4b-abliterated"),
        "qwen3.5-9b-abliterated-q4" => Some("qwen3.5-9b-abliterated"),
        "qwen3.8-27b-ud-q2-xl" => Some("qwen3.8-27b"),
        _ => None,
    }
}

/// Имя модели для человека.
///
/// `None` — модели нет в каталоге: тогда показывают её идентификатор, а не
/// выдуманное название.
pub fn human_name(model_id: &str) -> &'static str {
    match model_id {
        "qwen2.5-0.5b-abliterated-q4" => "Qwen2.5 0.5B",
        "qwen2.5-1.5b-abliterated-q4" => "Qwen2.5 1.5B",
        "qwen2.5-3b-abliterated-q4" => "Qwen2.5 3B",
        "qwen2.5-7b-abliterated-q4" => "Qwen2.5 7B",
        "qwen3-1.7b-abliterated-q4" => "Qwen3 1.7B",
        "qwen3-4b-abliterated-q4" => "Qwen3 4B",
        "qwen3.5-4b-abliterated-q4" => "Qwen3.5 4B",
        "qwen3.5-9b-abliterated-q4" => "Qwen3.5 9B",
        "qwen3.8-27b-ud-q2-xl" => "Qwen3.8 27B",
        _ => "неизвестная модель",
    }
}

/// Гибибайты целым числом: человек думает о «12 ГиБ», а не о байтах.
fn gib(bytes: u64) -> u64 {
    bytes / GIB
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use ixi_resources::GpuInfo;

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

    #[test]
    fn a_machine_without_a_gpu_gets_the_eco_profile() {
        let recommendation = recommend(&snapshot(None, 64 * GIB));
        assert_eq!(recommendation.profile, Profile::Eco);
        assert!(
            recommendation.reason.contains("видеокарта не определена"),
            "непонятно: {}",
            recommendation.reason
        );
    }

    #[test]
    fn a_strong_gpu_gets_the_performance_profile() {
        let recommendation = recommend(&snapshot(Some(12 * GIB), 32 * GIB));
        assert_eq!(recommendation.profile, Profile::Performance);
        assert!(recommendation.reason.contains("12"));
    }

    #[test]
    fn a_middling_gpu_gets_the_balanced_profile() {
        let recommendation = recommend(&snapshot(Some(6 * GIB), 16 * GIB));
        assert_eq!(recommendation.profile, Profile::Balanced);
    }

    #[test]
    fn a_weak_gpu_gets_the_eco_profile() {
        let recommendation = recommend(&snapshot(Some(2 * GIB), 8 * GIB));
        assert_eq!(recommendation.profile, Profile::Eco);
        assert!(recommendation.reason.contains("2"));
    }

    /// Рекомендация не должна обещать профиль, которому нечего выбрать.
    #[test]
    fn a_profile_that_fits_nothing_is_not_recommended() {
        // 512 МиБ VRAM и 512 МиБ RAM: ни одна модель не помещается.
        let recommendation = recommend(&snapshot(Some(512 * 1024 * 1024), 512 * 1024 * 1024));
        assert_eq!(recommendation.profile, Profile::Eco);
        assert!(
            recommendation.reason.contains("не помещается"),
            "непонятно: {}",
            recommendation.reason
        );
    }

    /// Профиль виден со всеми последствиями: что меняет и какая модель
    /// ему достаётся именно на этой машине.
    #[test]
    fn a_profile_view_names_the_model_it_would_pick() {
        let snap = snapshot(Some(12 * GIB), 32 * GIB);
        let eco = profile_view(&snap, Profile::Eco);
        let performance = profile_view(&snap, Profile::Performance);
        assert_eq!(eco.model, Some("qwen2.5-1.5b-abliterated-q4"));
        assert_eq!(performance.model, Some("qwen3.5-9b-abliterated-q4"));
        assert!(eco.title.contains("Экономный"));
        assert!(performance.summary.contains("ускорение"));
        assert!(eco.note.is_none());
    }

    /// На слабой машине профиль, которому нечего выбрать, говорит об этом
    /// прямо, а не показывает пустую строку.
    #[test]
    fn a_profile_without_a_model_says_why() {
        let view = profile_view(
            &snapshot(Some(256 * 1024 * 1024), 256 * 1024 * 1024),
            Profile::Performance,
        );
        assert!(view.model.is_none());
        let note = view.note.expect("причина");
        assert!(note.contains("не помещается"), "непонятно: {note}");
    }

    /// План модели обязан совпадать с тем, что выберет ядро: иначе мастер
    /// покажет одну модель, а работать будет другая.
    #[test]
    fn the_dialogue_need_matches_the_profile_choice() {
        let snap = snapshot(Some(12 * GIB), 32 * GIB);
        let need = dialogue_need(&snap, Profile::Performance).expect("модель");
        assert_eq!(need.id, "qwen3.5-9b-abliterated-q4");
        assert_eq!(need.name, "Qwen3.5 9B");
        assert_eq!(need.installer, Some("qwen3.5-9b-abliterated"));
        assert!(need.bytes > 0);
    }

    /// Голосовая модель — отдельная от диалоговой, и установщик её качает.
    #[test]
    fn the_voice_need_is_a_separate_downloadable_model() {
        let need = voice_need().expect("голосовая модель");
        assert_eq!(need.id, "qwen3-4b-abliterated-q4");
        assert_eq!(need.installer, Some("qwen3-4b-abliterated"));
    }

    /// Малые модели также доступны установщику, чтобы профиль Eco не
    /// показывал кнопку загрузки, которая ничего не делает.
    #[test]
    fn eco_model_is_available_from_the_installer() {
        assert_eq!(
            installer_name("qwen2.5-1.5b-abliterated-q4"),
            Some("qwen2.5-1.5b-abliterated")
        );
        let need =
            dialogue_need(&snapshot(Some(12 * GIB), 32 * GIB), Profile::Eco).expect("модель");
        assert_eq!(need.id, "qwen2.5-1.5b-abliterated-q4");
        assert_eq!(need.installer, Some("qwen2.5-1.5b-abliterated"));
    }

    /// Каталог и установщик не должны разойтись: у каждой модели, которую
    /// установщик качает, есть имя в его списке.
    #[test]
    fn every_installable_model_is_named_by_the_installer() {
        const RUNTIME_INSTALLER: &str = include_str!("../../../scripts/fetch_runtime.ps1");
        const MODEL_INSTALLER: &str = include_str!("../../../scripts/fetch_model.ps1");
        const INSTALLER_NAMES: [&str; 9] = [
            "qwen2.5-0.5b-abliterated",
            "qwen2.5-1.5b-abliterated",
            "qwen2.5-3b-abliterated",
            "qwen3-1.7b-abliterated",
            "qwen3-4b-abliterated",
            "qwen2.5-7b-abliterated",
            "qwen3.5-4b-abliterated",
            "qwen3.5-9b-abliterated",
            "qwen3.8-27b",
        ];
        for spec in builtin_catalog() {
            match installer_name(spec.id) {
                Some(name) => {
                    assert!(
                        INSTALLER_NAMES.contains(&name),
                        "установщик не знает модели {name}"
                    );
                    assert!(
                        RUNTIME_INSTALLER.contains(&format!("\"{name}\"")),
                        "runtime installer не знает alias {name}"
                    );
                    assert!(
                        RUNTIME_INSTALLER.contains(spec.file),
                        "runtime installer не скачивает каталоговый файл {}",
                        spec.file
                    );
                    // Отдельный fetch_model.ps1 не содержит handoff 27B — он
                    // устанавливается runtime-скриптом вместе с окружением.
                    if name != "qwen3.8-27b" {
                        assert!(
                            MODEL_INSTALLER.contains(&format!("\"{name}\"")),
                            "model installer не знает alias {name}"
                        );
                        assert!(
                            MODEL_INSTALLER.contains(spec.file),
                            "model installer не скачивает каталоговый файл {}",
                            spec.file
                        );
                    }
                }
                None => continue,
            }
        }
    }

    /// Профили, которые мастер предлагает, — ровно те, что разбираются
    /// одинаково в ядре и в настройках.
    #[test]
    fn the_offered_profiles_are_written_the_way_the_core_reads_them() {
        assert_eq!(OFFERED.len(), 3);
        for profile in OFFERED {
            let name = settings_name(profile);
            assert_eq!(
                Profile::parse(name),
                Ok(profile),
                "имя {name} читается иначе"
            );
        }
        assert!(!OFFERED.contains(&Profile::Adaptive));
    }
}
