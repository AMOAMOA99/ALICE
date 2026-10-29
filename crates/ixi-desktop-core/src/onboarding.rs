//! Мастер первого запуска (Фаза 6).
//!
//! Четыре шага: видеокарта → профиль → модели → референс голоса. Правила
//! выбора живут в `ixi_ai::onboarding` — там, где каталог моделей и правила
//! выбора; здесь только сборка: что видит машина, что уже стоит на диске и
//! что с этим можно сделать.
//!
//! Мастер не задаёт вопросов, на которые нельзя ответить честно. Видеокарта
//! не выбирается — она обнаруживается. Профиль выбирается, но с основанием:
//! рядом с каждым вариантом видно, какая модель ему достаётся на этой
//! машине. Модели докачиваются одним нажатием, и если установщик их не умеет —
//! сказано прямо, а не показана кнопка, которая ничего не сделает.

use std::sync::Arc;

use serde::Serialize;

use super::*;

/// Состояние мастера первого запуска.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardingState {
    /// Текущий шаг мастера: `models`, `voice` или `done`.
    pub step: &'static str,
    /// Всё на месте — мастер закончен.
    pub done: bool,
    /// Что видит машина.
    pub machine: MachineView,
    /// Профиль: текущий, рекомендованный и варианты на выбор.
    pub profile: ProfileState,
    /// Модели: чего не хватает и сколько это займёт.
    pub models: ModelsState,
    /// Референс голоса.
    pub voice: VoiceView,
    /// Идущая или недавняя загрузка компонентов. `None` — качать нечего и
    /// никто не начинал.
    pub download: Option<DownloadView>,
}

/// Машина: видеокарта, память, место на диске.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineView {
    /// Видеокарта определена?
    pub gpu: bool,
    /// Название видеокарты.
    pub gpu_name: String,
    /// VRAM, МиБ. `0` — неизвестно.
    pub vram_mib: u64,
    /// Всего оперативной памяти, МиБ.
    pub ram_total_mib: u64,
    /// Свободно оперативной памяти, МиБ.
    pub ram_free_mib: u64,
    /// Свободно на диске, где лежат компоненты, МиБ. `0` — неизвестно.
    pub disk_free_mib: u64,
}

/// Профиль: текущий, рекомендованный и варианты на выбор.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileState {
    /// Текущий профиль — как он записан в настройках.
    pub current: String,
    /// Рекомендованный машине.
    pub recommended: String,
    /// Почему рекомендован именно он.
    pub reason: String,
    /// Варианты на выбор.
    pub options: Vec<ProfileOption>,
}

/// Один профиль в списке выбора.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileOption {
    /// Имя профиля — его и отправляют ядру.
    pub id: String,
    /// Короткое имя для человека.
    pub title: String,
    /// Что профиль меняет.
    pub summary: String,
    /// Модель, которую возьмёт профиль на этой машине.
    pub model: Option<String>,
    /// Почему профиль этой машине не подходит.
    pub note: Option<String>,
}

/// Модели: что есть и чего не хватает.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsState {
    /// Движок (`llama-server`) на месте?
    pub engine: bool,
    /// Модель диалога.
    pub dialogue: ModelState,
    /// Модель голосового хода.
    pub voice: ModelState,
    /// Сколько надо скачать, МиБ.
    pub need_mib: u64,
    /// Хватает ли места на диске.
    pub disk_enough: bool,
}

/// Одна модель в плане.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelState {
    /// Идентификатор модели в каталоге.
    pub id: String,
    /// Имя для человека.
    pub name: String,
    /// Файл модели на месте?
    pub installed: bool,
    /// Оценка размера, МиБ: файл плюс память при работе.
    pub size_mib: u64,
    /// Имя для установщика. `None` — установщик эту модель не качает.
    pub installer: Option<String>,
}

/// Референс голоса.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceView {
    /// Куда ядро слушает референс.
    pub reference: String,
    /// Файл на месте?
    pub present: bool,
}

/// Что сделало действие мастера.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardingResult {
    /// Что именно изменили.
    pub id: String,
    /// Что произошло — человеку, а не в журнал.
    pub note: String,
}

/// Собрать состояние мастера.
pub fn onboarding(desktop: &Arc<Desktop>) -> OnboardingState {
    let snapshot = machine_snapshot(desktop);
    let settings = read_ui_settings();
    let current = profile_for(&settings.profile);
    let recommendation = ixi_ai::onboarding::recommend(&snapshot);

    let options = ixi_ai::onboarding::OFFERED
        .iter()
        .map(|profile| {
            let view = ixi_ai::onboarding::profile_view(&snapshot, *profile);
            ProfileOption {
                id: ixi_ai::onboarding::settings_name(*profile).to_string(),
                title: view.title.to_string(),
                summary: view.summary.to_string(),
                model: view.model.map(|id| id.to_string()),
                note: view.note,
            }
        })
        .collect();

    let runtime = ixi_ai::LocalRuntime::discover().ok();
    let dialogue = ixi_ai::onboarding::dialogue_need(&snapshot, current)
        .map(|need| model_state(runtime.as_ref(), &need))
        .unwrap_or_else(missing_model);
    let voice = ixi_ai::onboarding::voice_need()
        .map(|need| model_state(runtime.as_ref(), &need))
        .unwrap_or_else(missing_model);

    let need_mib = [dialogue.clone(), voice.clone()]
        .iter()
        .filter(|model| !model.installed)
        .map(|model| model.size_mib)
        .sum();
    let disk_free_mib = ixi_resources::disk_free_at(&runtime_root())
        .map(|free| free / MIB)
        .unwrap_or(0);

    let reference = settings.voice_clone_reference.trim().to_string();
    let voice_view = VoiceView {
        present: !reference.is_empty() && std::path::Path::new(&reference).is_file(),
        reference,
    };

    let engine = runtime.is_some();
    let done = engine && dialogue.installed && voice.installed && voice_view.present;

    OnboardingState {
        step: if done {
            "done"
        } else if !engine || !dialogue.installed || !voice.installed {
            "models"
        } else {
            "voice"
        },
        done,
        machine: MachineView {
            gpu: snapshot.gpu.is_some(),
            gpu_name: snapshot
                .gpu
                .as_ref()
                .map(|gpu| gpu.name.clone())
                .unwrap_or_default(),
            vram_mib: snapshot
                .gpu
                .as_ref()
                .and_then(|gpu| gpu.vram_bytes)
                .map(|vram| vram / MIB)
                .unwrap_or(0),
            ram_total_mib: snapshot.total_ram_bytes / MIB,
            ram_free_mib: snapshot.available_ram_bytes / MIB,
            disk_free_mib,
        },
        profile: ProfileState {
            current: ixi_ai::onboarding::settings_name(current).to_string(),
            recommended: ixi_ai::onboarding::settings_name(recommendation.profile).to_string(),
            reason: recommendation.reason,
            options,
        },
        models: ModelsState {
            engine,
            dialogue,
            voice,
            need_mib,
            disk_enough: disk_free_mib == 0 || disk_free_mib >= need_mib,
        },
        voice: voice_view,
        download: crate::install::download(&runtime_root()),
    }
}

/// Сменить профиль.
///
/// Профиль записывается в настройки, применяется к диспетчеру ресурсов
/// (планка тяжёлых задач) и к ядру (какая модель поднимется). Ядро
/// перезапускать не нужно: резидентная модель выбирается по профилю при
/// каждом обращении, поэтому следующий запрос поднимет модель нового
/// профиля сам.
pub fn onboarding_profile(
    desktop: &Arc<Desktop>,
    name: String,
) -> Result<OnboardingResult, String> {
    let profile = ixi_resources::Profile::parse(&name)
        .map_err(|error| format!("Профиль не выбран: {error}"))?;
    let written = ixi_ai::onboarding::settings_name(profile);

    update_ui_state("profile", written)?;

    if let Ok(mut resources) = desktop.resources.lock() {
        resources.set_profile(profile);
    }

    let mut applied = false;
    if let Ok(guard) = desktop.runtime.lock() {
        if let Some(runtime) = guard.as_ref() {
            runtime.set_profile(written);
            applied = true;
        }
    }

    let snapshot = machine_snapshot(desktop);
    let model = ixi_ai::onboarding::dialogue_need(&snapshot, profile)
        .map(|need| need.name.to_string())
        .unwrap_or_else(|| "ни одна модель не помещается".to_string());

    let note = format!(
        "Профиль «{written}»: ядро поднимет модель {model}.{}{}",
        if applied {
            ""
        } else {
            " Ядро ещё не готово — профиль применится, как только оно поднимется."
        },
        " Диспетчер ресурсов переведён на этот профиль сразу."
    );

    desktop.event(
        "onboarding_profile",
        "onboarding",
        format!("Профиль изменён на {written}"),
        "info",
    );

    Ok(OnboardingResult {
        id: written.to_string(),
        note,
    })
}

/// Скачать модели одним нажатием.
///
/// Загрузку ведёт тот же скрипт, что и ярлык в «Пуске», и он умеет
/// докачивать с места обрыва. Голосовая модель тянется вместе с основной:
/// без неё голос молчит, а «скачать позже» человек забудет.
pub fn onboarding_models(
    desktop: &Arc<Desktop>,
    model: String,
) -> Result<OnboardingResult, String> {
    let spec = ixi_ai::find_model(&model)
        .ok_or_else(|| format!("Модели «{model}» нет в каталоге: выбрать нечего"))?;
    let installer = ixi_ai::installer_name(spec.id).ok_or_else(|| {
        format!(
            "Установщик не качает модель «{}»: положите файл {} в каталог моделей",
            ixi_ai::human_name(spec.id),
            spec.file
        )
    })?;

    let voice_installer = ixi_ai::onboarding::voice_need()
        .and_then(|need| need.installer)
        .unwrap_or("none");

    start_ai_install(Some(installer), Some(voice_installer))?;

    desktop.event(
        "onboarding_models",
        "onboarding",
        format!("Загрузка моделей запущена: {installer}"),
        "info",
    );

    Ok(OnboardingResult {
        id: spec.id.to_string(),
        note: format!(
            "Загрузка запущена: {} и модель голоса. Ход виден здесь же, в шаге «Модели»; \
             обрыв связи не теряет скачанное.",
            ixi_ai::human_name(spec.id)
        ),
    })
}

/// Модель в плане: на месте ли она и умеет ли её качать установщик.
fn model_state(runtime: Option<&ixi_ai::LocalRuntime>, need: &ixi_ai::ModelNeed) -> ModelState {
    let installed = ixi_ai::find_model(need.id)
        .map(|spec| runtime.is_some_and(|runtime| runtime.is_installed(&spec)))
        .unwrap_or(false);
    ModelState {
        id: need.id.to_string(),
        name: need.name.to_string(),
        installed,
        size_mib: need.bytes / MIB,
        installer: need.installer.map(|name| name.to_string()),
    }
}

/// Модель, которой в каталоге нет.
///
/// Такое бывает, когда профилю не подошла ни одна модель: показывать вместо
/// неё пустую строку — значит потерять сам факт проблемы.
fn missing_model() -> ModelState {
    ModelState {
        id: String::new(),
        name: "ни одна модель не подходит".to_string(),
        installed: false,
        size_mib: 0,
        installer: None,
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    /// Каталог моделей в отдельном каталоге: проверка не должна видеть
    /// модели настоящей машины.
    fn runtime_in(dir: &std::path::Path) -> ixi_ai::LocalRuntime {
        ixi_ai::LocalRuntime::with_paths(dir.join("llama-server.exe"), dir.join("models"))
    }

    /// Модель, которой нет на диске, видна как отсутствующая — и установщик
    /// знает, умеет ли её качать.
    #[test]
    fn a_model_that_is_not_on_disk_is_not_installed() {
        let temp = tempfile::tempdir().expect("временный каталог");
        let runtime = runtime_in(temp.path());
        let need = ixi_ai::onboarding::dialogue_need(
            &ixi_resources::SystemSnapshot::capture(),
            ixi_resources::Profile::Performance,
        )
        .expect("модель");
        let state = model_state(Some(&runtime), &need);
        assert!(!state.installed);
        assert!(state.size_mib > 0, "размер модели должен быть известен");
        assert_eq!(state.installer.as_deref(), Some("qwen3.5-9b"));
    }

    /// Файл модели на месте — модель установлена.
    #[test]
    fn a_model_file_on_disk_counts_as_installed() {
        let temp = tempfile::tempdir().expect("временный каталог");
        let models = temp.path().join("models");
        std::fs::create_dir_all(&models).expect("каталог моделей");
        let spec = ixi_ai::find_model("qwen3.5-9b-instruct-q4").expect("модель");
        std::fs::write(models.join(spec.file), b"gguf").expect("файл модели");
        let runtime = runtime_in(temp.path());
        let need = ixi_ai::onboarding::dialogue_need(
            &ixi_resources::SystemSnapshot::capture(),
            ixi_resources::Profile::Performance,
        )
        .expect("модель");
        let state = model_state(Some(&runtime), &need);
        assert!(state.installed);
    }

    /// Модели нет в каталоге — выбор нечего, и это не ошибка молчания:
    /// строка называет проблему.
    #[test]
    fn a_missing_model_says_that_nothing_fits() {
        let state = missing_model();
        assert_eq!(state.name, "ни одна модель не подходит");
        assert!(!state.installed);
        assert!(state.installer.is_none());
    }

    /// Неизвестное имя модели — ошибка до всего остального: нечего качать.
    #[test]
    fn an_unknown_model_is_refused() {
        let desktop = Arc::new(Desktop::new());
        let error = onboarding_models(&desktop, "qwen9-нет-такой".to_string())
            .expect_err("модели нет в каталоге");
        assert!(error.contains("каталоге"), "непонятно: {error}");
    }

    /// Модель, которую установщик не качает, — честный отказ с указанием,
    /// куда положить файл. Не молчание и не кнопка, которая ничего не сделает.
    #[test]
    fn a_model_the_installer_cannot_fetch_is_refused_honestly() {
        let desktop = Arc::new(Desktop::new());
        let error = onboarding_models(&desktop, "qwen2.5-1.5b-instruct-q4".to_string())
            .expect_err("установщик её не качает");
        assert!(error.contains("Установщик не качает"), "непонятно: {error}");
        assert!(
            error.contains("qwen2.5-1.5b-instruct-q4_k_m.gguf"),
            "{error}"
        );
    }

    /// Неизвестный профиль — ошибка до записи в настройки.
    #[test]
    fn an_unknown_profile_is_refused() {
        let desktop = Arc::new(Desktop::new());
        let error = onboarding_profile(&desktop, "Турбо".to_string()).expect_err("профиля нет");
        assert!(error.contains("Профиль не выбран"), "непонятно: {error}");
    }
}
