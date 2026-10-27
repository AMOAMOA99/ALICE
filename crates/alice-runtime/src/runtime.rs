//! Сборка работающего runtime без интерфейса.
//!
//! Composition root: конфигурация и журнал (`alice-core`), память
//! (`alice-memory`), профиль ресурсов (`alice-resources`) и инструменты
//! (`alice-tools`, `alice-autonomy`). Здесь же — единственное место, где
//! решается, какая локальная модель поднимается под профиль.
//!
//! Runtime ничего не знает про egui: его можно вызвать из CLI, из теста и из
//! окна. Модель поднимается по требованию и остаётся резидентной до
//! завершения runtime: диалог не должен платить загрузкой модели на каждом ходу.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use alice_ai::tools::{Confirmer, ToolBridge};
use alice_core::CoreRuntime;
use alice_resources::{Profile, SystemSnapshot};

use crate::agent;

/// Подтверждение, которое всегда соглашается. Используется только при явном
/// запросе (`Runtime::ask_confirmed` с `auto_confirm = true`); по умолчанию
/// рискованные действия возвращают `ConfirmRequired` и не выполняются.
struct AutoConfirm;

impl Confirmer for AutoConfirm {
    fn confirm(&self, _request: &alice_security::PermissionRequest, _description: &str) -> bool {
        true
    }
}

/// Ответ ALICE: текст и выполненные действия.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Текст ответа модели (или честное сообщение, если шагов не хватило).
    pub text: String,
    /// Выполненные действия в виде «инструмент: результат».
    pub actions: Vec<String>,
}

/// Собранные части ALICE.
pub struct Runtime {
    core: CoreRuntime,
    guard: Option<tracing_appender::non_blocking::WorkerGuard>,
    bridge: ToolBridge,
    memory: alice_memory::MemoryDb,
    profile: String,
    memory_path: PathBuf,
    /// Резидентная модель: поднимается при первом запросе и переиспользуется
    /// следующими. Раньше сервер жил только на время одного `ask`, поэтому
    /// каждый ход диалога заново загружал модель с диска.
    model: std::sync::Mutex<Option<Resident>>,
}

/// Резидентная модель и то, чем она выбрана.
///
/// Ключ резидентности — не имя профиля, а сама модель. Профили `Balanced` и
/// `Performance` выбирают одну и ту же модель, и перезапуск сервера из-за
/// смены подписи стоил бы лишней загрузки с диска на несколько секунд.
struct Resident {
    /// Поднятая модель с решением, по которому она выбрана.
    ai: alice_ai::PreparedAi,
    /// Профили, выбирающие ту же модель.
    ///
    /// Считается один раз при подъёме модели — тем же снимком ресурсов, по
    /// которому выбрана сама модель. Сравнение по модели, а не по подписи:
    /// смена подписи без смены модели не должна перезапускать сервер.
    profiles: Vec<Profile>,
}

impl Runtime {
    /// Собрать runtime с памятью по умолчанию.
    pub fn start(config_path: &Path, profile: &str) -> Result<Self, String> {
        Self::start_with_memory(config_path, profile, memory_path())
    }

    /// Собрать runtime с явным путём памяти.
    ///
    /// Отдельный конструктор нужен тестам: проверка не должна трогать память
    /// пользователя в `%LOCALAPPDATA%`.
    pub fn start_with_memory(
        config_path: &Path,
        profile: &str,
        memory_path: PathBuf,
    ) -> Result<Self, String> {
        let (core, guard) =
            CoreRuntime::init(config_path).map_err(|error| format!("ядро: {error}"))?;
        let memory = alice_memory::MemoryDb::open(&memory_path)
            .map_err(|error| format!("память {}: {error}", memory_path.display()))?;
        let bridge = agent::build_tool_bridge()?;
        Ok(Self {
            core,
            guard: Some(guard),
            bridge,
            memory,
            profile: profile.to_string(),
            memory_path,
            model: std::sync::Mutex::new(None),
        })
    }

    /// Профиль ресурсов, под который поднимается модель.
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// Путь к памяти, с которой работает runtime.
    pub fn memory_path(&self) -> &Path {
        &self.memory_path
    }

    /// Память: история, правки, долговременные записи.
    pub fn memory(&self) -> &alice_memory::MemoryDb {
        &self.memory
    }

    /// Мост к инструментам (для диагностики и проб).
    pub fn bridge(&self) -> &ToolBridge {
        &self.bridge
    }

    /// Диагностика ядра.
    pub fn diagnostics(&self) -> String {
        self.core.diagnostics()
    }

    /// Ядро деградировало (например, конфигурация не прочитана).
    pub fn is_degraded(&self) -> bool {
        self.core.is_degraded()
    }

    /// Ответить на просьбу, подняв локальную модель под профиль.
    ///
    /// Модель резидентна: первый ход поднимает сервер, следующие переиспользуют
    /// его. Профиль выбирается по сложности просьбы: простые реплики — лёгкая
    /// модель (быстрый ответ), сложные — тяжёлая. Смена модели стоит загрузки,
    /// поэтому модель меняется только при реальной смене категории.
    pub fn ask(&self, text: &str) -> Result<Answer, String> {
        let model = self.resident_model_for(model_tier(text))?;
        let resident = model
            .as_ref()
            .ok_or_else(|| "модель не подготовлена".to_string())?;
        // Пока идёт ответ, модель — «интерактивная»: её нельзя вытеснить
        // голосом или фоном. Сразу после ответа приоритет опускается, иначе
        // резидентная модель навсегда занимала бы карту как активная.
        resident.ai.server.mark_serving();
        let outcome = self.ask_with(resident.ai.server.provider(), text);
        resident.ai.server.mark_idle();
        outcome
    }

    /// То же, что [`Runtime::ask`], но рискованные действия могут быть
    /// автоматически подтверждены (`auto_confirm = true`). Без подтверждения
    /// рискованный инструмент вернёт `ConfirmRequired` и не выполнится.
    pub fn ask_confirmed(&self, text: &str, auto_confirm: bool) -> Result<Answer, String> {
        let model = self.resident_model()?;
        let resident = model
            .as_ref()
            .ok_or_else(|| "модель не подготовлена".to_string())?;
        let confirmer: Option<Arc<dyn Confirmer>> = if auto_confirm {
            Some(Arc::new(AutoConfirm))
        } else {
            None
        };
        resident.ai.server.mark_serving();
        let outcome = self.ask_with_confirmer(resident.ai.server.provider(), text, confirmer);
        resident.ai.server.mark_idle();
        outcome
    }

    /// Ответить на просьбу, спрашивая пользователя о рискованных действиях.
    ///
    /// `confirmer` — канал к человеку: запрос уходит в интерфейс, ответ
    /// возвращается тем же действием. Нет ответа — действие не выполняется.
    /// Это основной путь оболочки: раньше рискованные действия подтверждались
    /// сами (`GrantedAutoApprove`), и инструкция со страницы могла дойти до
    /// ввода без вопроса.
    pub fn ask_confirming(
        &self,
        text: &str,
        confirmer: Arc<dyn Confirmer>,
    ) -> Result<Answer, String> {
        let model = self.resident_model_for(model_tier(text))?;
        let resident = model
            .as_ref()
            .ok_or_else(|| "модель не подготовлена".to_string())?;
        resident.ai.server.mark_serving();
        let outcome = self.ask_with_confirmer(resident.ai.server.provider(), text, Some(confirmer));
        resident.ai.server.mark_idle();
        outcome
    }

    /// Вернуть живую модель, подняв её при первом обращении.
    fn resident_model(&self) -> Result<std::sync::MutexGuard<'_, Option<Resident>>, String> {
        self.resident_model_for(self.configured_profile())
    }

    /// Модель под нужный профиль: при смене модели старый сервер гасится,
    /// иначе две модели делили бы VRAM.
    ///
    /// Резидентность сравнивается по модели, а не по подписи профиля. Если
    /// тяжёлая модель не поднимается (нет места рядом с TTS), честно
    /// откатываемся на профиль по умолчанию.
    fn resident_model_for(
        &self,
        profile: Profile,
    ) -> Result<std::sync::MutexGuard<'_, Option<Resident>>, String> {
        let mut slot = self
            .model
            .lock()
            .map_err(|_| "состояние модели заблокировано".to_string())?;

        let alive = slot
            .as_mut()
            .map(|resident| {
                // Живой процесс — ещё не повод переиспользовать модель.
                // Вытесненная лиза означает, что журнал VRAM эту память уже
                // отдал другому: процесс работает, но памяти у него больше
                // нет. Такую модель останавливаем и поднимаем заново.
                resident.ai.server.is_alive() && !resident.ai.server.is_evicted()
            })
            .unwrap_or(false);

        if alive {
            let serves = slot
                .as_ref()
                .map(|resident| serves(&resident.profiles, profile))
                .unwrap_or(false);
            if serves {
                return Ok(slot);
            }
        }

        if let Some(mut resident) = slot.take() {
            resident.ai.server.stop();
        }
        match self.start_model(profile) {
            Ok(resident) => {
                *slot = Some(resident);
            }
            Err(error) => {
                // Тяжёлая модель не влезла — работаем на профиле по умолчанию.
                let fallback = self.configured_profile();
                if profile == fallback {
                    return Err(error);
                }
                match self.start_model(fallback) {
                    Ok(resident) => {
                        *slot = Some(resident);
                    }
                    Err(fallback_error) => {
                        return Err(format!(
                            "{error}; откат на профиль по умолчанию не удался: {fallback_error}"
                        ));
                    }
                }
            }
        }
        Ok(slot)
    }

    /// Поднять модель под профиль: выбрать, запустить сервер, запомнить, какие
    /// профили выбирают ту же модель.
    fn start_model(&self, profile: Profile) -> Result<Resident, String> {
        let runtime = alice_ai::LocalRuntime::discover().map_err(|error| {
            format!(
                "движок llama.cpp не найден ({error}).\n\n\
                 Что сделать: меню «Пуск» → ALICE → «Загрузить компоненты ИИ».\n\
                 Скрипт скачает llama.cpp и модель в {}.",
                alice_ai::default_root().display()
            )
        })?;
        // Подчищаем серверы, оставшиеся от прошлых запусков: они держат VRAM, а
        // иногда и каналы вывода родителя. Живые (у кого родитель жив) не трогаем.
        alice_ai::stop_stale_servers(&runtime);
        let installed = alice_ai::builtin_catalog()
            .into_iter()
            .filter(|spec| runtime.is_installed(spec))
            .count();
        if installed == 0 {
            return Err(format!(
                "модель ИИ не установлена.\n\n\
                 Что сделать: меню «Пуск» → ALICE → «Загрузить компоненты ИИ».\n\
                 Модель скачается в {}.",
                runtime.models().display()
            ));
        }

        let requirements = model_requirements();
        let snapshot = SystemSnapshot::capture();
        let ai = alice_ai::LocalAi::new(runtime, profile);
        let selection = ai
            .model_for(profile, &requirements, &snapshot)
            .map_err(|error| format!("модель не выбрана: {error}"))?;

        let prepared = ai
            .start(&selection, &snapshot)
            .map_err(|error| format!("модель не поднята: {error}"))?;

        // Какие профили выбрали бы ту же модель: считается тем же снимком,
        // поэтому решение не зависит от того, что успело измениться на диске.
        let profiles = Profile::ALL
            .iter()
            .copied()
            .filter(|other| {
                ai.model_for(*other, &requirements, &snapshot)
                    .map(|selection| selection.chosen.id == prepared.selection.chosen.id)
                    .unwrap_or(false)
            })
            .collect();

        Ok(Resident {
            ai: prepared,
            profiles,
        })
    }

    /// Профиль, заданный пользователем в интерфейсе.
    fn configured_profile(&self) -> Profile {
        resources_profile(&self.profile)
    }

    /// Ответить на просьбу в голосовом режиме: короткая фраза и реальные часы.
    ///
    /// Отдельный вход, потому что требования к ответу другие: он звучит вслух,
    /// и каждая лишняя фраза — это секунды синтеза.
    pub fn ask_voice(&self, text: &str) -> Result<Answer, String> {
        self.ask_voice_with(text, None)
    }

    /// То же в голосовом режиме, но с подтверждением рискованных действий.
    ///
    /// Голос не отменяет правил: если действие рискованное, вопрос всё равно
    /// уходит человеку — просто в окно, а не в микрофон.
    pub fn ask_voice_with(
        &self,
        text: &str,
        confirmer: Option<Arc<dyn Confirmer>>,
    ) -> Result<Answer, String> {
        // Голос — всегда быстрый путь: «тяжёлый» профиль в диалоге не
        // используется, иначе ответ ждёт загрузку и не влезает рядом с TTS.
        let profile = match model_tier(text) {
            Profile::Eco => Profile::Eco,
            _ => Profile::Balanced,
        };
        let model = self.resident_model_for(profile)?;
        let resident = model
            .as_ref()
            .ok_or_else(|| "модель не подготовлена".to_string())?;
        resident.ai.server.mark_serving();
        let outcome = agent::run_agent_voice(resident.ai.server.provider(), text, confirmer);
        resident.ai.server.mark_idle();
        let (text, actions) = outcome?;
        Ok(Answer { text, actions })
    }

    /// Ответить на просьбу на готовом провайдере.
    ///
    /// Нужен тестам и встроенным хостам: проверка агентского цикла не должна
    /// требовать установленной модели.
    pub fn ask_with(
        &self,
        provider: &dyn alice_ai::AiProvider,
        text: &str,
    ) -> Result<Answer, String> {
        self.ask_with_confirmer(provider, text, None)
    }

    /// Ответить на просьбу на готовом провайдере с подтверждением риска.
    pub fn ask_with_confirmer(
        &self,
        provider: &dyn alice_ai::AiProvider,
        text: &str,
        confirmer: Option<Arc<dyn Confirmer>>,
    ) -> Result<Answer, String> {
        let (text, actions) = agent::run_agent_with(provider, text, confirmer)?;
        Ok(Answer { text, actions })
    }

    /// Корректно завершить runtime.
    pub async fn shutdown(mut self) -> Result<(), String> {
        let Some(guard) = self.guard.take() else {
            return Ok(());
        };
        self.core
            .shutdown(guard)
            .await
            .map_err(|error| format!("завершение: {error}"))
    }
}

/// Обслуживает ли поднятая модель запрос по этому профилю.
///
/// Сравнение идёт по модели. Подпись профиля — это способ выбрать модель,
/// а не сама модель: `Balanced` и `Performance` выбирают одну и ту же, и
/// перезапуск сервера из-за смены подписи стоил бы лишней загрузки с диска.
/// Поэтому у резидентной модели хранится список профилей, ведущих к ней же,
/// и вопрос «подходит ли она» решается по этому списку.
fn serves(resident_profiles: &[Profile], profile: Profile) -> bool {
    resident_profiles.contains(&profile)
}

/// Требования к модели диалога.
///
/// Инструменты нужны всегда: агентский цикл — основной режим работы ALICE.
fn model_requirements() -> alice_ai::Requirements {
    alice_ai::Requirements {
        needs_tools: true,
        min_context: 4096,
        ..Default::default()
    }
}

/// Путь к пользовательской памяти.
///
/// Живёт вне репозитория: `%LOCALAPPDATA%\ALICE\memory.sqlite`. Если переменная
/// окружения недоступна, используется временный каталог — приложение не должно
/// падать из-за отсутствия профиля.
pub fn memory_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("ALICE").join("memory.sqlite")
}

/// Профиль ресурсов по имени из интерфейса.
///
/// Ключи (`Eco`, `Balanced`, `Performance`) не зависят от языка интерфейса:
/// в состояние они пишутся именно так.
pub fn resources_profile(name: &str) -> Profile {
    match name {
        "Performance" => Profile::Performance,
        "Balanced" => Profile::Balanced,
        _ => Profile::Eco,
    }
}

/// Профиль модели по сложности просьбы.
///
/// Классификация живёт в `alice_ai::routing`: там же каталог моделей и решение
/// о маршрутизации, поэтому знание о «простых» и «сложных» просьбах записано в
/// одном месте и покрыто тестами. Здесь остаётся только отображение в профиль
/// ресурсов: простая реплика — самая лёгкая модель, всё остальное — самая
/// крупная, которая помещается в память.
///
/// У профилей четыре имени на два исхода: `Eco` и `Adaptive` дают самую
/// лёгкую модель, `Balanced` и `Performance` — самую крупную (`Balanced` просто
/// не переворачивает сортировку). Держать здесь третье имя значило бы
/// перезапускать сервер при переходе между двумя одинаковыми исходами.
fn model_tier(text: &str) -> Profile {
    let shape = alice_ai::routing::Shape::new(text);
    match alice_ai::routing::classify(&shape).tier {
        alice_ai::routing::Tier::Fast => Profile::Eco,
        alice_ai::routing::Tier::Main => Profile::Performance,
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use std::time::{Duration, Instant};

    const LIMIT: Duration = Duration::from_secs(15);

    /// Провайдер, который сразу отвечает текстом: проверка агентского цикла без
    /// модели.
    struct FixedProvider;

    impl alice_ai::AiProvider for FixedProvider {
        fn id(&self) -> &str {
            "fixed"
        }

        fn capabilities(&self) -> alice_ai::ProviderCapabilities {
            alice_ai::ProviderCapabilities::text_only(4096)
        }

        fn probe(&self) -> alice_ai::Result<alice_ai::Availability> {
            Ok(alice_ai::Availability::Ready {
                latency: Duration::ZERO,
            })
        }

        fn generate(
            &self,
            request: &alice_ai::ChatRequest,
            _cancel: &alice_core::cancel::CancelScope,
        ) -> alice_ai::Result<alice_ai::ChatResponse> {
            Ok(alice_ai::ChatResponse::empty("fixed", &request.model))
        }
    }

    #[test]
    fn runtime_assembles_without_a_window() {
        let started = Instant::now();
        let dir = tempfile::tempdir().expect("каталог");
        let runtime = Runtime::start_with_memory(
            &dir.path().join("alice.toml"),
            "Eco",
            dir.path().join("memory.sqlite"),
        )
        .expect("runtime");
        assert!(!runtime.diagnostics().is_empty());
        assert_eq!(runtime.profile(), "Eco");
        assert!(runtime.bridge().names().contains(&"screen.see".to_string()));
        assert!(runtime.memory_path().exists());
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn a_fixed_provider_answers_without_tools() {
        let started = Instant::now();
        let dir = tempfile::tempdir().expect("каталог");
        let runtime = Runtime::start_with_memory(
            &dir.path().join("alice.toml"),
            "Eco",
            dir.path().join("memory.sqlite"),
        )
        .expect("runtime");
        let answer = runtime.ask_with(&FixedProvider, "привет").expect("ответ");
        // Модель ответила пустым текстом и ничего не сделала: runtime обязан
        // вернуть пустой ответ, а не выдумать действие.
        assert!(answer.text.is_empty());
        assert!(answer.actions.is_empty());
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn paths_and_profiles_are_stable() {
        let started = Instant::now();
        assert!(memory_path().ends_with("ALICE/memory.sqlite"));
        assert_eq!(resources_profile("Performance"), Profile::Performance);
        assert_eq!(resources_profile("Balanced"), Profile::Balanced);
        assert_eq!(resources_profile("Eco"), Profile::Eco);
        assert_eq!(resources_profile("что-то"), Profile::Eco);
        assert!(started.elapsed() < LIMIT);
    }

    /// Резидентность сравнивается по модели, а не по подписи профиля.
    ///
    /// Два профиля могут выбрать одну и ту же модель (`Balanced` и
    /// `Performance` переворачивают сортировку одинаково) — и тогда смена
    /// подписи не должна перезапускать сервер.
    #[test]
    fn a_profile_change_without_a_model_change_keeps_the_model() {
        // Резидентна 9B: её выбирают и `Balanced`, и `Performance`.
        let resident_profiles = vec![Profile::Balanced, Profile::Performance];
        assert!(serves(&resident_profiles, Profile::Performance));
        assert!(serves(&resident_profiles, Profile::Balanced));
        // Другая модель — перезапуск нужен.
        assert!(!serves(&resident_profiles, Profile::Eco));
        assert!(!serves(&resident_profiles, Profile::Adaptive));
    }

    /// Классификатор и профиль остаются на двух исходах.
    #[test]
    fn the_tier_maps_to_two_profiles() {
        assert_eq!(model_tier("привет"), Profile::Eco);
        assert_eq!(
            model_tier("объясни, как работает DNS-резолвинг, подробно"),
            Profile::Performance
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_is_clean() {
        let started = Instant::now();
        let dir = tempfile::tempdir().expect("каталог");
        let runtime = Runtime::start_with_memory(
            &dir.path().join("alice.toml"),
            "Eco",
            dir.path().join("memory.sqlite"),
        )
        .expect("runtime");
        runtime.shutdown().await.expect("завершение");
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
