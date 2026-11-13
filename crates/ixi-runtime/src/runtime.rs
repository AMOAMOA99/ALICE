//! Сборка работающего runtime без интерфейса.
//!
//! Composition root: конфигурация и журнал (`ixi-core`), память
//! (`ixi-memory`), профиль ресурсов (`ixi-resources`) и инструменты
//! (`ixi-tools`, `ixi-autonomy`). Здесь же — единственное место, где
//! решается, какая локальная модель поднимается под профиль.
//!
//! Runtime ничего не знает про egui: его можно вызвать из CLI, из теста и из
//! окна. Модель поднимается по требованию и остаётся резидентной до
//! завершения runtime: диалог не должен платить загрузкой модели на каждом ходу.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::{info, warn};

use ixi_ai::tools::{Confirmer, ToolBridge};
use ixi_ai::AiProvider;
use ixi_core::journal::{Chain, JournalKind, JournalNote};
use ixi_core::CoreRuntime;
use ixi_resources::{Profile, Restart, SystemSnapshot, WorkerSupervisor};

use crate::agent;

/// Подтверждение, которое всегда соглашается. Используется только при явном
/// запросе (`Runtime::ask_confirmed` с `auto_confirm = true`); по умолчанию
/// рискованные действия возвращают `ConfirmRequired` и не выполняются.
struct AutoConfirm;

impl Confirmer for AutoConfirm {
    fn confirm(&self, _request: &ixi_security::PermissionRequest, _description: &str) -> bool {
        true
    }
}

/// Ответ IXI: текст и выполненные действия.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Текст ответа модели (или честное сообщение, если шагов не хватило).
    pub text: String,
    /// Выполненные действия в виде «инструмент: результат».
    pub actions: Vec<String>,
    /// Идентификатор цепочки журнала: по нему находится история запроса —
    /// что решили, что сделали и чем кончилось.
    pub chain_id: String,
    /// Страницы, на которые ответ опирается.
    ///
    /// Отдельным списком, а не строкой в тексте: источник должен оставаться
    /// источником, даже если модель не упомянула адрес.
    pub sources: Vec<ixi_ai::tools::Source>,
}

/// Что должно обслуживать запрос.
///
/// Два вида цели, и разница между ними — не в словах, а в том, кто решает:
/// профиль выбирает модель по доступной памяти, а точное имя выбирает её
/// безусловно. Второе нужно голосовому ходу: там модель задана требованием
/// (4B, чтобы поместиться рядом с синтезом речи), и профиль для этого
/// не годится — профиль умеет только «поменьше» и «побольше».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// Модель выбирается профилем: самая лёгкая или самая крупная подходящая.
    Profile(Profile),
    /// Конкретная модель каталога по идентификатору.
    Exact(&'static str),
}

impl Target {
    /// Профиль, под которым запускается сервер.
    ///
    /// Для точной модели профиль нужен только ради ограничений запуска
    /// (`ResourceManager` смотрит на профиль, а не на идентификатор модели):
    /// сколько тяжёлых задач можно держать одновременно. Сама модель при
    /// этом выбрана точно и профилю не подчиняется.
    fn launch_profile(self, configured: Profile) -> Profile {
        match self {
            Self::Profile(profile) => profile,
            Self::Exact(_) => configured,
        }
    }

    /// Куда откатываться, если цель не поднялась.
    ///
    /// Для профиля откат — профиль, заданный пользователем: тяжёлая модель
    /// могла не поместиться в память. Для точной модели откат — самый лёгкий
    /// профиль: точную модель выбрали именно потому, что тяжёлая рядом с
    /// синтезом речи не помещается, и откат на неё ничего бы не дал.
    fn fallback(self, configured: Profile) -> Target {
        match self {
            Self::Profile(profile) => {
                if profile == configured {
                    Self::Profile(profile)
                } else {
                    Self::Profile(configured)
                }
            }
            Self::Exact(id) => {
                if id == ixi_ai::HEAVY_MODEL_ID {
                    // Сорванная передача возвращает основную модель: сложный
                    // вопрос, отвеченный самой лёгкой моделью, хуже вопроса,
                    // отвеченного основной.
                    Self::Profile(configured)
                } else {
                    // Голос: рядом с синтезом речи помещается только лёгкая.
                    Self::Profile(Profile::Eco)
                }
            }
        }
    }
}

/// Настройки удалённого провайдера из `[modules.remote]` в `ixi.toml`.
///
/// Один OpenAI-совместимый endpoint: OpenRouter (бесплатные модели с суффиксом
/// `:free`), OpenCode Zen, Ollama на другой машине, любой агрегатор. Ключ API
/// здесь не задаётся — он секрет, а по правилу конфигурации (ADR-0007) секреты
/// живут в отдельном `secrets.toml` и попадают в модуль через
/// [`CoreRuntime::secret`]. Имя ключа — [`REMOTE_API_KEY`]; часть бесплатных
/// гейтвеев работает и без него. Запросы в облако — это передача текста
/// третьей стороне: секция включается только явно, и это решение
/// пользователя, а не IXI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSettings {
    /// Базовый URL OpenAI-совместимого API (без `/v1/chat/completions`).
    pub base_url: String,
    /// Имя модели у провайдера (`deepseek/deepseek-chat-v3.1:free` и т.п.).
    pub model: String,
}

/// Имя секрета с API-ключом удалённого провайдера в `secrets.toml`.
pub const REMOTE_API_KEY: &str = "remote_api_key";

impl RemoteSettings {
    /// Прочитать `[modules.remote]`; секции нет или она неполная — None.
    ///
    /// Не валидируем URL здесь: это делает [`OpenAiCompatProvider::with_options`],
    /// и его ошибка дойдёт до журнала, а не превратится в молчаливое отключение.
    fn from_modules(
        modules: &std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    ) -> Option<Self> {
        let section = modules.get("remote")?;
        let base_url = section.get("base_url")?.trim().to_string();
        let model = section.get("model")?.trim().to_string();
        if base_url.is_empty() || model.is_empty() {
            return None;
        }
        Some(Self { base_url, model })
    }
}

/// Обрезать текст до длины, не обрывая символ посередине.
///
/// Обрезка по границе символа: рваный UTF-8 в журнале читается как поломка.
fn truncate(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut cut = limit;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    &text[..cut]
}

/// Состояние перезапусков модели: почему запрос может не дождаться ответа.
///
/// Считается супервизором ([`ixi_resources::WorkerSupervisor`]) и показывается
/// человеку панелью состояния. Без этого признака единственным следом сбоя был
/// текст ошибки, и «попробовать снова» означало «нажми и жди» вместо «жди,
/// потому что рано».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelRetry {
    /// Неудачных запусков подряд.
    pub attempts: u32,
    /// Сколько ещё ждать до следующей попытки (ноль — можно пробовать).
    pub wait: Duration,
}

/// Собранные части IXI.
pub struct Runtime {
    core: CoreRuntime,
    guard: Option<tracing_appender::non_blocking::WorkerGuard>,
    bridge: ToolBridge,
    /// Память в общем владении: ею же пишется журнал запроса, а две
    /// отдельные выгрузки одного файла расходились бы во времени.
    memory: Arc<ixi_memory::MemoryDb>,
    /// Профиль ресурсов, под который поднимается модель.
    ///
    /// Отдельный мьютекс, а не поле: профиль меняют из мастера первого
    /// запуска, и ждать конца текущего ответа ради строки в настройках
    /// дороже, чем сама строка. Замок держится на чтение и запись — на
    /// микросекунды, а не на время генерации.
    profile: Arc<std::sync::Mutex<String>>,
    memory_path: PathBuf,
    /// Удалённый провайдер, если секция `[modules.remote]` заполнена.
    /// Текстовые запросы уходят туда; при любой ошибке — откат на локальную
    /// резидентную модель. Голос всегда локален: задержка сети в живом диалоге
    /// не приемлема, и рядом с синтезом речи облаку делать нечего.
    remote: Option<ixi_ai::OpenAiCompatProvider>,
    /// Резидентная модель: поднимается при первом запросе и переиспользуется
    /// следующими. Раньше сервер жил только на время одного `ask`, поэтому
    /// каждый ход диалога заново загружал модель с диска.
    model: std::sync::Mutex<Option<Resident>>,
    /// Учёт неудачных запусков модели: пауза между попытками растёт.
    ///
    /// Без него каждый запрос заново платил полную цену неудачного запуска —
    /// десятки секунд, — и человек, нажимая «ещё раз», ждал впустую.
    supervisor: std::sync::Mutex<WorkerSupervisor>,
}

/// Резидентная модель и то, чем она выбрана.
///
/// Ключ резидентности — не имя профиля, а сама модель. Профили `Balanced` и
/// `Performance` выбирают одну и ту же модель, и перезапуск сервера из-за
/// смены подписи стоил бы лишней загрузки с диска на несколько секунд.
struct Resident {
    /// Поднятая модель с решением, по которому она выбрана.
    ai: ixi_ai::PreparedAi,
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
        let remote = RemoteSettings::from_modules(&core.config.modules).and_then(|settings| {
            // Ключ — секрет и живёт в `secrets.toml`, не в `ixi.toml`
            // (ADR-0007): значение здесь единственный раз достаётся по имени
            // и сразу уходит провайдеру, не попадая в журнал.
            let api_key = core.secret(REMOTE_API_KEY).map(str::to_string);
            match ixi_ai::OpenAiCompatProvider::with_options(
                &settings.base_url,
                &settings.model,
                api_key,
                // Удалённая модель думает дольше локальной: 3 минуты.
                std::time::Duration::from_secs(180),
                8192,
            ) {
                Ok(provider) => {
                    info!(
                        "удалённый провайдер включён: {} ({}); текстовые запросы уходят в облако",
                        settings.model, settings.base_url
                    );
                    Some(provider)
                }
                Err(error) => {
                    warn!("удалённый провайдер не собран ({error}); работаем только локально");
                    None
                }
            }
        });
        let memory = Arc::new(
            ixi_memory::MemoryDb::open_secure(&memory_path)
                .map_err(|error| format!("память {}: {error}", memory_path.display()))?,
        );
        let bridge = agent::build_tool_bridge()?;
        Ok(Self {
            core,
            guard: Some(guard),
            bridge,
            memory,
            profile: Arc::new(std::sync::Mutex::new(profile.to_string())),
            memory_path,
            remote,
            model: std::sync::Mutex::new(None),
            supervisor: std::sync::Mutex::new(WorkerSupervisor::new()),
        })
    }

    /// Профиль ресурсов, под который поднимается модель.
    pub fn profile(&self) -> String {
        self.profile
            .lock()
            .map(|profile| profile.clone())
            .unwrap_or_default()
    }

    /// Сменить профиль на лету.
    ///
    /// Ядро перезапускать не нужно: резидентная модель выбирается по
    /// профилю при каждом обращении, поэтому смена профиля означает другой
    /// выбор модели — прежняя гасится, новая поднимается. Меняется сама
    /// строка профиля: её читает `configured_profile`, из неё же берётся
    /// имя воркера супервизора.
    pub fn set_profile(&self, profile: &str) {
        if let Ok(mut slot) = self.profile.lock() {
            *slot = profile.to_string();
        }
    }

    /// Путь к памяти, с которой работает runtime.
    pub fn memory_path(&self) -> &Path {
        &self.memory_path
    }

    /// Память: история, правки, долговременные записи.
    pub fn memory(&self) -> &ixi_memory::MemoryDb {
        &self.memory
    }

    /// Новая цепочка журнала для запроса.
    ///
    /// Цепочка одна на просьбу: в неё пишутся план, решения, действия и
    /// проверки, и по её идентификатору находится вся история запроса. Откат
    /// с облака на локальную модель цепочку не меняет — иначе одна просьба
    /// выглядела бы в журнале как две.
    fn new_chain(&self, text: &str) -> Chain {
        let chain = Chain::new(ixi_memory::new_correlation_id(), self.memory.clone());
        // Запрос — первый шаг цепочки: без него в истории не видно, о чём
        // вообще была речь.
        let _ = chain.record(
            &JournalNote::new(JournalKind::Request, "user", "запрос", "ok", "trusted")
                .with_payload(serde_json::json!({"text": truncate(text, 500)})),
        );
        chain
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
        // Удалённый провайдер первый, если включён: локальная резидентная
        // модель — запасной путь. Любая ошибка облака (сеть, ключ, лимит
        // бесплатного тарифа) не должна ронять ответ.
        if let Some(remote) = &self.remote {
            match self.ask_with(remote, text) {
                Ok(answer) => return Ok(answer),
                Err(error) => {
                    warn!("удалённый провайдер не ответил ({error}); откат на локальную модель");
                }
            }
        }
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

    /// Ответ модели без инструментов и без цепочки: узкий служебный вопрос.
    ///
    /// Нужен там, где модели задают не просьбу человека, а служебный вопрос
    /// («выпиши темы из текста»): цикл инструментов и запись в журнал были бы
    /// здесь шумом, а инструменты — лишним риском.
    ///
    /// # Errors
    /// Модель не поднята или генерация не удалась.
    pub fn plain_answer(&self, system: &str, user: &str) -> Result<String, String> {
        let model = self.resident_model_for(Target::Profile(self.configured_profile()))?;
        let resident = model
            .as_ref()
            .ok_or_else(|| "модель не подготовлена".to_string())?;
        resident.ai.server.mark_serving();
        let request = ixi_ai::ChatRequest::new(
            "local",
            vec![ixi_ai::Message::system(system), ixi_ai::Message::user(user)],
        )
        .with_temperature(0.2);
        let cancel = ixi_core::cancel::CancelScope::new();
        let outcome = resident
            .ai
            .server
            .provider()
            .generate(&request, &cancel)
            .map(|response| response.text)
            .map_err(|error| error.to_string());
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
        self.ask_confirming_with_context(text, confirmer, "")
    }

    /// То же с недавним диалогом: без контекста модель не помнит предыдущие
    /// реплики. `context` — справка для системной инструкции, не команды.
    pub fn ask_confirming_with_context(
        &self,
        text: &str,
        confirmer: Arc<dyn Confirmer>,
        context: &str,
    ) -> Result<Answer, String> {
        self.ask_confirming_with_context_cancel(
            text,
            confirmer,
            context,
            &ixi_core::cancel::CancelScope::new(),
        )
    }

    /// То же, но отмена приходит снаружи: оболочка держит область у себя и
    /// может прервать генерацию, не дожидаясь конца ответа.
    pub fn ask_confirming_with_context_cancel(
        &self,
        text: &str,
        confirmer: Arc<dyn Confirmer>,
        context: &str,
        cancel: &ixi_core::cancel::CancelScope,
    ) -> Result<Answer, String> {
        // Цепочка одна на просьбу: откат с облака на локальную модель не должен
        // выглядеть как два разных запроса.
        let chain = self.new_chain(text);
        if let Some(remote) = &self.remote {
            match self.ask_in_chain(
                remote,
                text,
                Some(confirmer.clone()),
                &chain,
                context,
                cancel,
            ) {
                Ok(answer) => return Ok(answer),
                Err(error) => {
                    warn!("удалённый провайдер не ответил ({error}); откат на локальную модель");
                }
            }
        }
        let model = self.resident_model_for(model_tier(text))?;
        let resident = model
            .as_ref()
            .ok_or_else(|| "модель не подготовлена".to_string())?;
        resident.ai.server.mark_serving();
        let outcome = self.ask_in_chain(
            resident.ai.server.provider(),
            text,
            Some(confirmer),
            &chain,
            context,
            cancel,
        );
        resident.ai.server.mark_idle();
        outcome
    }

    /// Вернуть живую модель, подняв её при первом обращении.
    fn resident_model(&self) -> Result<std::sync::MutexGuard<'_, Option<Resident>>, String> {
        self.resident_model_for(Target::Profile(self.configured_profile()))
    }

    /// Модель под нужную цель: при смене модели старый сервер гасится,
    /// иначе две модели делили бы VRAM.
    ///
    /// Резидентность сравнивается по модели, а не по подписи профиля. Если
    /// тяжёлая модель не поднимается (нет места рядом с TTS), честно
    /// откатываемся на запасной вариант.
    fn resident_model_for(
        &self,
        target: Target,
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
                .map(|resident| serves(resident.ai.selection.chosen.id, &resident.profiles, target))
                .unwrap_or(false);
            if serves {
                return Ok(slot);
            }
        }

        if let Some(mut resident) = slot.take() {
            resident.ai.server.stop();
        }
        // Пауза после неудачного запуска: пока она не истекла, запуск не
        // начинается. Проверка стоит после остановки вытесненной модели, а не
        // до неё, — иначе «пауза» оставляла бы в памяти мёртвый процесс.
        let worker = worker_name(target);
        if let Restart::Wait { delay, attempt } = self.restart_allow(&worker) {
            return Err(format!(
                "{}\n\nЧто сделать: дождаться паузы и повторить запрос.",
                restart_hint(delay, attempt)
            ));
        }
        match self.start_model(target) {
            Ok(resident) => {
                self.restart_succeeded(&worker);
                *slot = Some(resident);
            }
            Err(error) => {
                let (delay, attempt) = self.restart_failed(&worker);
                // Тяжёлая модель не влезла — работаем на запасном варианте.
                let fallback = target.fallback(self.configured_profile());
                if fallback == target {
                    return Err(format!("{error}\n\n{}", restart_hint(delay, attempt)));
                }
                // Откат не молчит: голос, ушедший на лёгкую модель, звучит
                // заметно хуже, и пользователь должен узнать об этом из
                // журнала, а не гадать, почему IXI говорит ерундой.
                tracing::warn!(
                    "модель не поднялась ({error}); откат на {fallback:?}: качество ответа ниже"
                );
                let fallback_worker = worker_name(fallback);
                match self.start_model(fallback) {
                    Ok(resident) => {
                        self.restart_succeeded(&fallback_worker);
                        *slot = Some(resident);
                    }
                    Err(fallback_error) => {
                        self.restart_failed(&fallback_worker);
                        return Err(format!("{error}; откат не удался: {fallback_error}"));
                    }
                }
            }
        }
        Ok(slot)
    }

    /// Сколько раз подряд модель не поднималась и сколько ждать.
    ///
    /// `None` — неудач нет: модель либо поднималась, либо её ещё не просили.
    /// Это ответ на вопрос «почему запрос падает сразу, без попытки» — тот
    /// самый признак, которого не хватало панели состояния.
    pub fn model_retry(&self) -> Option<ModelRetry> {
        let worker = worker_name(Target::Profile(self.configured_profile()));
        let supervisor = self.supervisor.lock().ok()?;
        let attempts = supervisor.attempts(&worker);
        if attempts == 0 {
            return None;
        }
        let wait = match supervisor.allow(&worker, Instant::now()) {
            Restart::Now => Duration::ZERO,
            Restart::Wait { delay, .. } => delay,
        };
        Some(ModelRetry { attempts, wait })
    }

    /// Снять паузу после неудачных запусков.
    ///
    /// За этим стоит кнопка «попробовать снова» в панели состояния: без неё
    /// человек, починивший причину (освободил VRAM, скачал модель), ждал бы
    /// паузу, которую назначил супервизор.
    pub fn retry_model(&self) {
        let worker = worker_name(Target::Profile(self.configured_profile()));
        if let Ok(mut supervisor) = self.supervisor.lock() {
            supervisor.record_success(&worker);
        }
    }

    /// Можно ли начинать запуск воркера прямо сейчас.
    fn restart_allow(&self, worker: &str) -> Restart {
        match self.supervisor.lock() {
            Ok(supervisor) => supervisor.allow(worker, Instant::now()),
            // Отравленный замок не повод отказывать в запуске: сбой учёта
            // перезапусков не должен делать модель недоступной.
            Err(_) => Restart::Now,
        }
    }

    /// Записать неудачу и узнать, когда следующая попытка.
    fn restart_failed(&self, worker: &str) -> (Duration, u32) {
        let Ok(mut supervisor) = self.supervisor.lock() else {
            return (Duration::ZERO, 0);
        };
        match supervisor.record_failure(worker, Instant::now()) {
            Restart::Wait { delay, attempt } => (delay, attempt),
            // `record_failure` всегда отвечает `Wait`: ветка нужна только
            // затем, чтобы не разворачивать наружу тип решения.
            Restart::Now => (Duration::ZERO, supervisor.attempts(worker)),
        }
    }

    /// Запуск удался: история неудач стирается.
    fn restart_succeeded(&self, worker: &str) {
        if let Ok(mut supervisor) = self.supervisor.lock() {
            supervisor.record_success(worker);
        }
    }

    /// Поднять модель под цель: выбрать, запустить сервер, запомнить, какие
    /// профили выбирают ту же модель.
    fn start_model(&self, target: Target) -> Result<Resident, String> {
        let runtime = ixi_ai::LocalRuntime::discover().map_err(|error| {
            format!(
                "движок llama.cpp не найден ({error}).\n\n\
                 Что сделать: меню «Пуск» → IXI → «Загрузить компоненты ИИ».\n\
                 Скрипт скачает llama.cpp и модель в {}.",
                ixi_ai::default_root().display()
            )
        })?;
        // Подчищаем серверы, оставшиеся от прошлых запусков: они держат VRAM, а
        // иногда и каналы вывода родителя. Живые (у кого родитель жив) не трогаем.
        ixi_ai::stop_stale_servers(&runtime);
        let installed = ixi_ai::builtin_catalog()
            .into_iter()
            .filter(|spec| runtime.is_installed(spec))
            .count();
        if installed == 0 {
            return Err(format!(
                "модель ИИ не установлена.\n\n\
                 Что сделать: меню «Пуск» → IXI → «Загрузить компоненты ИИ».\n\
                 Модель скачается в {}.",
                runtime.models().display()
            ));
        }

        let requirements = model_requirements();
        let snapshot = SystemSnapshot::capture();
        let ai = ixi_ai::LocalAi::new(runtime, target.launch_profile(self.configured_profile()));
        let selection = match target {
            Target::Profile(profile) => ai.model_for(profile, &requirements, &snapshot),
            Target::Exact(id) => ai.select_exact_in(&requirements, &snapshot, id),
        }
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
        resources_profile(&self.profile())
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
    ///
    /// Голос обслуживает **заданная модель**, а не профиль: `VOICE_MODEL_ID`
    /// — 4B. Причина в памяти: синтез речи занимает ≈4,8 ГиБ, и 9B (6,2 ГиБ)
    /// рядом с ним на карте 12 ГиБ не помещается — голосовой ход заканчивался
    /// текстом без звука. 4B (3,0 ГиБ) помещается и отвечает втрое быстрее.
    ///
    /// Модель одна и та же для всех фраз, а не «лёгкая для простых, тяжёлая
    /// для сложных»: смена модели означает перезапуск сервера, и чередование
    /// «простая → сложная» превратилось бы в постоянную перезагрузку.
    pub fn ask_voice_with(
        &self,
        text: &str,
        confirmer: Option<Arc<dyn Confirmer>>,
    ) -> Result<Answer, String> {
        self.ask_voice_with_cancel(text, confirmer, &ixi_core::cancel::CancelScope::new())
    }

    /// Голосовой путь с внешней отменой: прервать ответ можно и здесь.
    pub fn ask_voice_with_cancel(
        &self,
        text: &str,
        confirmer: Option<Arc<dyn Confirmer>>,
        cancel: &ixi_core::cancel::CancelScope,
    ) -> Result<Answer, String> {
        let chain = self.new_chain(text);
        // Быстрый путь — до всего, что трогает модель. «Который час» не должен
        // стоить загрузки 3 ГиБ с диска и места в VRAM рядом с синтезом речи.
        // Матчер отвечает только на уверенное совпадение и только безопасным
        // действием; любой отказ возвращает `None`, и дальше всё как раньше.
        if let Some((text, actions)) = crate::fastpath::answer(text, confirmer.clone(), &chain) {
            return Ok(Answer {
                text,
                actions,
                chain_id: chain.correlation_id().to_string(),
                sources: Vec::new(),
            });
        }
        let model = self.resident_model_for(Target::Exact(ixi_ai::VOICE_MODEL_ID))?;
        let resident = model
            .as_ref()
            .ok_or_else(|| "модель не подготовлена".to_string())?;
        resident.ai.server.mark_serving();
        let outcome = agent::run_agent_voice_cancel(
            resident.ai.server.provider(),
            text,
            confirmer,
            &chain,
            cancel,
        );
        resident.ai.server.mark_idle();
        let outcome = outcome?;
        Ok(Answer {
            text: outcome.text,
            actions: outcome.actions,
            chain_id: chain.correlation_id().to_string(),
            sources: outcome.sources,
        })
    }

    /// Ответить на просьбу на готовом провайдере.
    ///
    /// Нужен тестам и встроенным хостам: проверка агентского цикла не должна
    /// требовать установленной модели.
    pub fn ask_with(
        &self,
        provider: &dyn ixi_ai::AiProvider,
        text: &str,
    ) -> Result<Answer, String> {
        self.ask_with_confirmer(provider, text, None)
    }

    /// Ответить на просьбу на готовом провайдере с подтверждением риска.
    pub fn ask_with_confirmer(
        &self,
        provider: &dyn ixi_ai::AiProvider,
        text: &str,
        confirmer: Option<Arc<dyn Confirmer>>,
    ) -> Result<Answer, String> {
        let chain = self.new_chain(text);
        self.ask_in_chain(
            provider,
            text,
            confirmer,
            &chain,
            "",
            &ixi_core::cancel::CancelScope::new(),
        )
    }

    /// То же, но в заданной цепочке: откат с облака на локальную модель не
    /// должен плодить цепочки. `context` — недавний диалог для связности
    /// (справка в системной инструкции); пустая строка — контекста нет.
    fn ask_in_chain(
        &self,
        provider: &dyn ixi_ai::AiProvider,
        text: &str,
        confirmer: Option<Arc<dyn Confirmer>>,
        chain: &Chain,
        context: &str,
        cancel: &ixi_core::cancel::CancelScope,
    ) -> Result<Answer, String> {
        let outcome = agent::run_agent_with_context_cancel(
            provider, text, confirmer, chain, context, cancel,
        )?;
        Ok(Answer {
            text: outcome.text,
            actions: outcome.actions,
            chain_id: chain.correlation_id().to_string(),
            sources: outcome.sources,
        })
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

/// Обслуживает ли поднятая модель запрошенную цель.
///
/// Сравнение идёт по модели. Подпись профиля — это способ выбрать модель,
/// а не сама модель: `Balanced` и `Performance` выбирают одну и ту же, и
/// перезапуск сервера из-за смены подписи стоил бы лишней загрузки с диска.
/// Поэтому у резидентной модели хранится список профилей, ведущих к ней же,
/// а точная цель сравнивается с идентификатором модели напрямую.
fn serves(resident_id: &str, resident_profiles: &[Profile], target: Target) -> bool {
    match target {
        Target::Exact(id) => resident_id == id,
        Target::Profile(profile) => resident_profiles.contains(&profile),
    }
}

/// Имя воркера модели в супервизоре.
///
/// Считается по цели, а не по процессу: тяжёлая модель, не влезающая в
/// память, и лёгкая — разные воркеры. Иначе откат на запасную модель упирался
/// бы в паузу, заработанную чужой неудачей, и откат не срабатывал бы вовсе.
fn worker_name(target: Target) -> String {
    match target {
        // Подпись профиля — внутренний ключ учёта, человеку она не видна.
        Target::Profile(profile) => format!("model:profile:{profile:?}"),
        Target::Exact(id) => format!("model:{id}"),
    }
}

/// «Модель не поднимается: неудач подряд — 3; следующая попытка не раньше чем
/// через 4 с».
///
/// Формулировка без склонений: «неудач подряд — 3» верно при любом числе, а
/// «3 неудачи» через месяц превратилось бы в «3 неудач».
fn restart_hint(delay: Duration, attempt: u32) -> String {
    format!(
        "модель не поднимается: неудач подряд — {attempt}; \
         следующая попытка не раньше чем через {} с",
        delay.as_secs().max(1)
    )
}

/// Что есть на диске из локальных компонентов ИИ.
///
/// Отвечает на вопрос «запускать есть что?» без запуска. Панель состояния
/// показывает это человеку, а [`Runtime::start_model`] решает то же самое, но
/// своими сообщениями об ошибке: панель не должна поднимать модель, чтобы
/// узнать, что её нет.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReadiness {
    /// Движок найден, моделей каталога установлено: `installed`.
    Ready {
        /// Сколько моделей каталога лежит на диске.
        installed: usize,
    },
    /// Движка llama.cpp нет — запускать нечем.
    NoEngine,
    /// Движок есть, но ни одной модели каталога нет.
    NoModel,
}

/// Проверить, что из локальных компонентов ИИ установлено.
pub fn ai_readiness() -> AiReadiness {
    let Ok(runtime) = ixi_ai::LocalRuntime::discover() else {
        return AiReadiness::NoEngine;
    };
    let installed = ixi_ai::builtin_catalog()
        .into_iter()
        .filter(|spec| runtime.is_installed(spec))
        .count();
    if installed == 0 {
        AiReadiness::NoModel
    } else {
        AiReadiness::Ready { installed }
    }
}

/// Требования к модели диалога.
///
/// Инструменты нужны всегда: агентский цикл — основной режим работы IXI.
/// Функция одна на всех, кто выбирает модель для диалога: ядро и мастер
/// первого запуска. Расхождение требований означало бы, что мастер
/// показывает человеку одну модель, а ядро поднимает другую.
fn model_requirements() -> ixi_ai::Requirements {
    ixi_ai::dialogue_requirements()
}

/// Путь к пользовательской памяти.
///
/// Живёт вне репозитория: `%LOCALAPPDATA%\IXI\memory.sqlite`. Если переменная
/// окружения недоступна, используется временный каталог — приложение не должно
/// падать из-за отсутствия профиля.
pub fn memory_path() -> PathBuf {
    ixi_platform::data_dir::data_dir().join("memory.sqlite")
}

/// Профиль ресурсов по имени из интерфейса.
///
/// Ключи (`Eco`, `Balanced`, `Performance`, `Adaptive`) не зависят от языка
/// интерфейса: в состояние они пишутся именно так. Разбор общий с
/// `ixi_resources::Profile` — раньше здесь был свой список из трёх имён, и
/// «Adaptive» молча превращался в «Eco»: человек выбирал одно, а ядро
/// делало другое, и узнать об этом можно было только по отклику.
pub fn resources_profile(name: &str) -> Profile {
    Profile::parse(name).unwrap_or(Profile::Eco)
}

/// Цель для текстового запроса.
///
/// Классификация живёт в `ixi_ai::routing`: там же каталог моделей и решение
/// о маршрутизации, поэтому знание о «простых», «сложных» и «тяжёлых» просьбах
/// записано в одном месте и покрыто тестами. Здесь остаётся отображение в цель:
/// простая реплика — самая лёгкая модель, обычный вопрос — самая крупная, а
/// многошаговая работа — тяжёлая модель по точному идентификатору.
///
/// У профилей четыре имени на два исхода: `Eco` и `Adaptive` дают самую
/// лёгкую модель, `Balanced` и `Performance` — самую крупную (`Balanced` просто
/// не переворачивает сортировку). Держать здесь третье профильное имя значило
/// бы перезапускать сервер при переходе между двумя одинаковыми исходами.
/// Тяжёлая модель — не третий профиль, а точный идентификатор: она поднимается
/// только для передачи и гасится первым же профильным запросом.
fn model_tier(text: &str) -> Target {
    let shape = ixi_ai::routing::Shape::new(text);
    if ixi_ai::routing::wants_heavy(&shape) {
        return Target::Exact(ixi_ai::HEAVY_MODEL_ID);
    }
    match ixi_ai::routing::classify(&shape).tier {
        ixi_ai::routing::Tier::Fast => Target::Profile(Profile::Eco),
        ixi_ai::routing::Tier::Main => Target::Profile(Profile::Performance),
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

    impl ixi_ai::AiProvider for FixedProvider {
        fn id(&self) -> &str {
            "fixed"
        }

        fn capabilities(&self) -> ixi_ai::ProviderCapabilities {
            // 8192 — реальное окно резидентной модели (каталог 32768 под капой
            // малых моделей): тест обязан моделировать продакшн, иначе полный
            // арсенал инструментов не помещается в бюджет и тесты лгут.
            ixi_ai::ProviderCapabilities::text_only(8192)
        }

        fn probe(&self) -> ixi_ai::Result<ixi_ai::Availability> {
            Ok(ixi_ai::Availability::Ready {
                latency: Duration::ZERO,
            })
        }

        fn generate(
            &self,
            request: &ixi_ai::ChatRequest,
            _cancel: &ixi_core::cancel::CancelScope,
        ) -> ixi_ai::Result<ixi_ai::ChatResponse> {
            Ok(ixi_ai::ChatResponse::empty("fixed", &request.model))
        }
    }

    #[test]
    fn runtime_assembles_without_a_window() {
        let started = Instant::now();
        let dir = tempfile::tempdir().expect("каталог");
        let runtime = Runtime::start_with_memory(
            &dir.path().join("ixi.toml"),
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

    /// Неудачный запуск не повторяется на каждом запросе: сначала пауза, и у
    /// каждой цели своя.
    #[test]
    fn a_failed_launch_waits_before_the_next_attempt() {
        let dir = tempfile::tempdir().expect("каталог");
        let runtime = Runtime::start_with_memory(
            &dir.path().join("ixi.toml"),
            "Eco",
            dir.path().join("memory.sqlite"),
        )
        .expect("runtime");

        let heavy = worker_name(Target::Exact("heavy"));
        let light = worker_name(Target::Exact("light"));
        assert_eq!(runtime.restart_allow(&heavy), Restart::Now);

        let (delay, attempt) = runtime.restart_failed(&heavy);
        assert_eq!(attempt, 1);
        assert!(delay > Duration::ZERO, "пауза не нулевая");
        assert!(
            matches!(
                runtime.restart_allow(&heavy),
                Restart::Wait { attempt: 1, .. }
            ),
            "после неудачи запуск ждёт паузы"
        );
        assert_eq!(
            runtime.restart_allow(&light),
            Restart::Now,
            "чужая неудача не задерживает другую модель"
        );

        runtime.restart_succeeded(&heavy);
        assert_eq!(runtime.restart_allow(&heavy), Restart::Now);
    }

    /// Панель состояния видит паузу и умеет её снять: иначе кнопка
    /// «попробовать снова» ничего бы не делала.
    #[test]
    fn the_retry_state_is_visible_and_can_be_cleared() {
        let dir = tempfile::tempdir().expect("каталог");
        let runtime = Runtime::start_with_memory(
            &dir.path().join("ixi.toml"),
            "Eco",
            dir.path().join("memory.sqlite"),
        )
        .expect("runtime");

        assert!(
            runtime.model_retry().is_none(),
            "пока неудач не было, паузы нет"
        );

        let worker = worker_name(Target::Profile(runtime.configured_profile()));
        runtime.restart_failed(&worker);
        let retry = runtime.model_retry().expect("состояние перезапуска");
        assert_eq!(retry.attempts, 1);
        assert!(retry.wait > Duration::ZERO, "пауза ещё идёт");

        runtime.retry_model();
        assert!(runtime.model_retry().is_none(), "пауза снята");
        assert_eq!(runtime.restart_allow(&worker), Restart::Now);
    }

    #[test]
    fn a_fixed_provider_answers_without_tools() {
        let started = Instant::now();
        let dir = tempfile::tempdir().expect("каталог");
        let runtime = Runtime::start_with_memory(
            &dir.path().join("ixi.toml"),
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
    fn a_request_leaves_a_chain_in_the_journal() {
        // Цепочка сквозная: идентификатор из ответа находится в базе, и первым
        // шагом в ней — сам запрос. Без этого «что произошло» не начинается
        // ни с чего.
        let started = Instant::now();
        let dir = tempfile::tempdir().expect("каталог");
        let runtime = Runtime::start_with_memory(
            &dir.path().join("ixi.toml"),
            "Eco",
            dir.path().join("memory.sqlite"),
        )
        .expect("runtime");
        let answer = runtime.ask_with(&FixedProvider, "привет").expect("ответ");
        assert!(!answer.chain_id.is_empty(), "у ответа есть цепочка");

        let chain = runtime
            .memory()
            .journal_chain(&answer.chain_id)
            .expect("цепочка прочитана");
        assert_eq!(chain.entries.len(), 1, "{chain:?}");
        assert_eq!(chain.entries[0].kind, JournalKind::Request);
        assert_eq!(chain.entries[0].payload["text"], "привет");
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn two_requests_get_two_chains() {
        // Цепочки не должны смешиваться: иначе в истории нельзя отделить
        // один запрос от другого.
        let dir = tempfile::tempdir().expect("каталог");
        let runtime = Runtime::start_with_memory(
            &dir.path().join("ixi.toml"),
            "Eco",
            dir.path().join("memory.sqlite"),
        )
        .expect("runtime");
        let first = runtime.ask_with(&FixedProvider, "первый").expect("ответ");
        let second = runtime.ask_with(&FixedProvider, "второй").expect("ответ");
        assert_ne!(first.chain_id, second.chain_id);
        assert_eq!(
            runtime
                .memory()
                .journal_chain(&first.chain_id)
                .expect("цепочка")
                .entries
                .len(),
            1
        );
        assert_eq!(
            runtime
                .memory()
                .journal_chain(&second.chain_id)
                .expect("цепочка")
                .entries
                .len(),
            1
        );
    }

    #[test]
    fn paths_and_profiles_are_stable() {
        let started = Instant::now();
        assert!(memory_path().ends_with("IXI/memory.sqlite"));
        assert_eq!(resources_profile("Performance"), Profile::Performance);
        assert_eq!(resources_profile("Balanced"), Profile::Balanced);
        assert_eq!(resources_profile("Eco"), Profile::Eco);
        assert_eq!(resources_profile("что-то"), Profile::Eco);
        assert!(started.elapsed() < LIMIT);
    }

    /// Профиль из настроек читается тем же разбором, что и в каталоге
    /// профилей. Раньше здесь был свой список из трёх имён, и «Adaptive»
    /// молча превращался в «Eco»: человек выбирал одно, а ядро делало
    /// другое, и узнать об этом можно было только по отклику.
    #[test]
    fn every_profile_name_is_read_as_itself() {
        assert_eq!(resources_profile("Adaptive"), Profile::Adaptive);
        assert_eq!(resources_profile("adaptive"), Profile::Adaptive);
        // Написание не важно — важно, чтобы профиль не подменялся.
        assert_eq!(resources_profile("performance"), Profile::Performance);
    }

    /// Резидентность сравнивается по модели, а не по подписи профиля.
    ///
    /// Два профиля могут выбрать одну и ту же модель (`Balanced` и
    /// `Performance` переворачивают сортировку одинаково) — и тогда смена
    /// подписи не должна перезапускать сервер.
    #[test]
    fn a_profile_change_without_a_model_change_keeps_the_model() {
        // Резидентна 9B: её выбирают и `Balanced`, и `Performance`.
        let resident_id = "qwen3.5-9b-abliterated-q4";
        let resident_profiles = vec![Profile::Balanced, Profile::Performance];
        assert!(serves(
            resident_id,
            &resident_profiles,
            Target::Profile(Profile::Performance)
        ));
        assert!(serves(
            resident_id,
            &resident_profiles,
            Target::Profile(Profile::Balanced)
        ));
        // Другая модель — перезапуск нужен.
        assert!(!serves(
            resident_id,
            &resident_profiles,
            Target::Profile(Profile::Eco)
        ));
    }

    /// Точная модель сравнивается по имени, а не по профилю.
    ///
    /// Голосовая модель не совпадает ни с одним профилем: она выбрана
    /// требованием (поместиться рядом с синтезом речи), а не размером.
    #[test]
    fn an_exact_target_matches_only_its_own_model() {
        let resident_id = "qwen3-4b-abliterated-q4";
        assert!(serves(
            resident_id,
            &[],
            Target::Exact("qwen3-4b-abliterated-q4")
        ));
        assert!(!serves(
            resident_id,
            &[Profile::Performance],
            Target::Exact("qwen3.5-9b-abliterated-q4")
        ));
    }

    /// Голосовая модель помещается рядом с синтезом речи, а 9B — нет.
    ///
    /// Проверка по каталогу, а не по памяти автора: цифры VRAM берутся из
    /// спецификации модели, резерв под синтез — из того же места. Про занятые
    /// другими процессами 1,6 ГиБ — замер на эталонной машине
    /// (`docs/MASTER_PLAN.md` §14.1): без них 9B + TTS формально влезают в
    /// 12 ГиБ, и требование к 4B выглядело бы пустым.
    #[test]
    fn the_voice_model_fits_beside_the_speech_synthesizer() {
        const MIB: u64 = 1024 * 1024;
        /// Занято другими процессами на эталонной машине (замер 2026-10-25).
        const EXTERNAL_MIB: u64 = 1638;
        /// Ёмкость карты эталонной машины — RTX 3060 12 ГиБ.
        const CARD_MIB: u64 = 12 * 1024;

        let voice = ixi_ai::find_model(ixi_ai::VOICE_MODEL_ID).expect("голосовая модель");
        let reserve = ixi_ai::tts_vram_reserve() / MIB;
        let card = CARD_MIB;

        assert!(
            voice.vram_bytes / MIB + reserve + EXTERNAL_MIB < card,
            "голосовая модель ({} МиБ) и синтез ({} МиБ) не помещаются в карту",
            voice.vram_bytes / MIB,
            reserve
        );
        // 9B в такую компанию не входит: это и была причина требования.
        let main = ixi_ai::find_model("qwen3.5-9b-abliterated-q4").expect("основная модель");
        assert!(
            main.vram_bytes / MIB + reserve + EXTERNAL_MIB > card,
            "9B помещается рядом с синтезом — тогда требование к 4B не нужно"
        );
    }

    /// Точная цель откатывается на самый лёгкий профиль.
    ///
    /// Откат на тяжёлую модель не помог бы: её выбрали именно потому, что
    /// рядом с синтезом она не помещается.
    #[test]
    fn an_exact_target_falls_back_to_the_lightest_profile() {
        assert_eq!(
            Target::Exact(ixi_ai::VOICE_MODEL_ID).fallback(Profile::Performance),
            Target::Profile(Profile::Eco)
        );
    }

    /// Классификатор и профиль остаются на двух исходах, передача — на третьем.
    #[test]
    fn the_tier_maps_to_two_profiles() {
        assert_eq!(model_tier("привет"), Target::Profile(Profile::Eco));
        assert_eq!(
            model_tier("объясни, как работает DNS-резолвинг, подробно"),
            Target::Profile(Profile::Performance)
        );
    }

    /// Многошаговая работа на длинной просьбе уходит на тяжёлую модель,
    /// а то же слово на короткой реплике — нет: подъём 27B стоит десятков
    /// секунд, ложные срабатывания дороже выигрыша.
    #[test]
    fn heavy_handoff_needs_a_marker_and_length() {
        let long = "Докажи корректность алгоритма Дейкстры для произвольных \
                    неотрицательных весов и объясни, почему он ломается на отрицательных \
                    рёбрах, с пошаговым разбором контрпримера.";
        assert_eq!(model_tier(long), Target::Exact(ixi_ai::HEAVY_MODEL_ID));
        assert_eq!(
            model_tier("докажи, что 2+2=4"),
            Target::Profile(Profile::Performance)
        );
        // Длинная просьба без маркеров многошаговой работы — основная модель.
        let long_plain = "объясни, как работает DNS-резолвинг, подробно ".repeat(3);
        assert_eq!(
            model_tier(&long_plain),
            Target::Profile(Profile::Performance)
        );
    }

    /// Сорванная передача возвращается на настроенный профиль (основную
    /// модель), а не на самую лёгкую: сложный вопрос, отвеченный 0.5B, хуже
    /// вопроса, отвеченного основной моделью.
    #[test]
    fn a_failed_heavy_handoff_falls_back_to_the_main_model() {
        assert_eq!(
            Target::Exact(ixi_ai::HEAVY_MODEL_ID).fallback(Profile::Performance),
            Target::Profile(Profile::Performance)
        );
        // Голос при срыве остаётся на лёгкой: рядом с TTS помещается только она.
        assert_eq!(
            Target::Exact(ixi_ai::VOICE_MODEL_ID).fallback(Profile::Performance),
            Target::Profile(Profile::Eco)
        );
    }

    /// Секция `[modules.remote]` разбирается по полям. Ключа API здесь нет и
    /// быть не может: он секрет и живёт в `secrets.toml` (ADR-0007). Пустые
    /// значения и пробелы отбрасываются.
    #[test]
    fn remote_settings_parse_from_modules() {
        use std::collections::BTreeMap;

        let section = |pairs: &[(&str, &str)]| {
            let mut map = BTreeMap::new();
            map.insert(
                "remote".to_string(),
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            );
            map
        };

        // Нет секции — провайдера нет.
        assert!(RemoteSettings::from_modules(&BTreeMap::new()).is_none());

        // Секция без обязательных полей — провайдера нет.
        assert!(RemoteSettings::from_modules(&section(&[("model", "a/b:free")])).is_none());
        assert!(RemoteSettings::from_modules(&section(&[("base_url", "https://x")])).is_none());

        // Пустые значения после обрезки — как отсутствие поля.
        assert!(RemoteSettings::from_modules(&section(&[
            ("base_url", "   "),
            ("model", "a/b:free")
        ]))
        .is_none());

        // Полная секция: пробелы по краям обрезаются.
        let parsed = RemoteSettings::from_modules(&section(&[
            ("base_url", " https://openrouter.ai/api/ "),
            ("model", "deepseek/deepseek-chat-v3.1:free"),
        ]))
        .expect("разбор");
        assert_eq!(parsed.base_url, "https://openrouter.ai/api/");
        assert_eq!(parsed.model, "deepseek/deepseek-chat-v3.1:free");

        // Ключ в секции игнорируется: даже если пользователь его туда
        // вписал, секрет читается только из `secrets.toml`.
        let parsed = RemoteSettings::from_modules(&section(&[
            ("base_url", "https://api.opencode.com/"),
            ("model", "qwen/qwen3-coder"),
            ("api_key", "sk-should-be-ignored"),
        ]))
        .expect("разбор");
        assert_eq!(parsed.model, "qwen/qwen3-coder");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_is_clean() {
        let started = Instant::now();
        let dir = tempfile::tempdir().expect("каталог");
        let runtime = Runtime::start_with_memory(
            &dir.path().join("ixi.toml"),
            "Eco",
            dir.path().join("memory.sqlite"),
        )
        .expect("runtime");
        runtime.shutdown().await.expect("завершение");
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
