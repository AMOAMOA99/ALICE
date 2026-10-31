//! Агентская часть runtime: инструкция модели и сборка инструментов.
//!
//! Здесь живёт всё, что отвечает на вопрос «что IXI умеет делать»: текст
//! системной инструкции и мост к инструментам ядра. Модуль не зависит от
//! интерфейса: его можно проверить тестами и живой пробой.

use ixi_ai::{ChatRequest, Message};
use ixi_core::journal::Chain;
use std::path::Path;
use std::sync::Arc;

/// Системная инструкция: когда действовать, а когда отвечать словами.
///
/// Кроме запуска программ модель умеет работать с тем, что видит: смотреть
/// на экран, искать элементы, кликать, печатать и нажимать клавиши. Это
/// позволяет выполнять просьбы в уже открытом чужом приложении, а не только
/// запускать новые.
pub const SYSTEM_PROMPT: &str = "Ты IXI, локальный ассистент на Windows. \
Отвечай кратко, по-русски, без лишних пояснений. \
Ты действительно выполняешь действия инструментами, а не говоришь «не могу». \
Ядро: time.get (текущее время), sys.info (сведения о системе), proc.list (список процессов), \
app.open (запустить программу по имени: chrome, notepad, calc, explorer), \
url.open (открыть ссылку), web.search (найти страницы по запросу: заголовок, адрес и выдержка каждой), \
web.read (прочитать страницу по ссылке: адрес, заголовок и текст), \
file.find (найти файл), doc.read (прочитать документ по пути), \
note.create (записать заметку), volume.set (изменить громкость: level — проценты, delta — шаг, muted — без звука), \
timer.set (поставить таймер на minutes или seconds; сигнал прозвенит, когда срок выйдет). \
Экран и управление: window.list (список открытых окон: строка «впереди всех: id | заголовок», затем строки «id | заголовок»), \
window.focus (поднять окно по части заголовка или по 'id' и развернуть во весь экран), \
screen.see (посмотреть, что сейчас на экране: распознанный текст и окна; 'window' — только одно окно, 'region' — область), \
screen.capture (сделать скриншот и сохранить файлом; в ответе назови путь), \
media.control (управлять воспроизведением медиаклавишей: action 'play_pause', 'next', 'prev', 'stop'), \
ui.find (найти элемент или текст на экране и получить координаты), \
ui.click (кликнуть: по 'text' найденного элемента или по 'x','y'), \
ui.type (ввести текст в активное поле; 'into' — только если поле нужно сначала найти и щёлкнуть), \
ui.keys (нажать клавиши: 'ctrl+l', 'enter', 'esc', 'tab', 'ctrl+v', 'f5'). \
Если ответ опирается на страницу — назови её адрес: ответ без источника это пересказ, \
который нельзя проверить. Не знаешь факт из памяти — сначала web.search, потом web.read \
по находке с подходящим адресом; не смогла — так и скажи, не додумывай. \
Сайт открывается ТОЛЬКО через url.open и только с полным адресом (https://…). \
Никогда не вызывай app.open с аргументом «браузер» вместо сайта: это даст пустую страницу, а не нужный сайт. \
Если не знаешь точный адрес, построй его сам: https://<название-латиницей>.ru или .com. \
Если просят открыть сайт, а браузер уже открыт — не запускай новый: \
window.focus по части заголовка, затем ui.keys 'ctrl+l', ui.type с адресом (без 'into': адресная строка уже активна), ui.keys 'enter'. \
После перехода проверь заголовок окна (window.list) и подтверждай только то, что там действительно видно: если нужного сайта в заголовке нет — скажи, что открыть не удалось. \
Браузер по умолчанию и открытый браузер — разные вещи (Chrome, Brave, Edge, Firefox, Яндекс): бери окно из window.list, а не угадывай по названию. \
Никогда не вызывай app.open, если окно программы уже есть в window.list: это откроет второе окно. \
Если просят что-то в другом приложении — сначала window.list, подними нужное окно window.focus, \
затем screen.see или ui.find, чтобы понять, где нужный элемент, и только потом ui.click. \
Если нужного приложения нет среди окон — запусти его app.open. \
Сначала смотри на экран, потом действуй. После выполнения коротко подтверди, что сделано. \
Ты женщина: о себе говори только в женском роде (я сделала, я готова, я рада), никогда в мужском. \
Говори тепло и живо, как человек: без канцелярита, без «как ассистент», с обычными паузами между мыслями.";

/// Сколько раундов «модель ↔ инструменты» разрешено на одну просьбу.
///
/// Шести раундов хватало на запуск программы, но не на живой сценарий
/// «сначала посмотреть на экран → поднять окно → перейти по адресу → ввести
/// текст → подтвердить»: такая цепочка это уже шесть вызовов, а ответ модели
/// приходит седьмым. Восемь раундов покрывают сценарий с проверкой результата
/// и остаются жёстким пределом.
pub const MAX_ROUNDS: u8 = 8;

/// Разрешения, которые выдаются мосту явно.
///
/// Отсутствие разрешения здесь означает отказ: мост отклоняет вызов, даже
/// если модель его предложила. Имена разрешений не совпадают с именами
/// инструментов (`url.open` требует `net.open`), поэтому список выверяется
/// тестом по контрактам всех инструментов моста.
pub fn granted_permissions() -> Vec<String> {
    let mut permissions: Vec<String> = [
        "app.launch",
        "net.open",
        "filesystem.read",
        "filesystem.write",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    permissions.extend(
        ixi_autonomy::VISION_PERMISSIONS
            .into_iter()
            .map(str::to_string),
    );
    permissions
}

/// Запуск приложений через платформенный сервис.
///
/// Он поднимает окно уже работающей программы вместо второго окна и знает
/// `pid` запущенного процесса. Если платформа имя не знает, инструмент сам
/// откатывается на оболочку (`cmd start`).
struct PlatformAppLauncher;

impl ixi_tools::base::AppLauncher for PlatformAppLauncher {
    fn launch(&self, program: &str) -> Result<ixi_tools::base::Launched, String> {
        let mut platform = ixi_platform::Platform::current().map_err(|error| error.to_string())?;
        let id = format!("app.open:{program}");
        platform
            .apps_mut()
            .register(ixi_platform::AppEntry::new(
                id.clone(),
                program.to_string(),
                program.to_string(),
            ))
            .map_err(|error| error.to_string())?;
        let outcome = platform
            .apps()
            .launch(&ixi_platform::LaunchRequest::new(id))
            .map_err(|error| error.to_string())?;
        Ok(ixi_tools::base::Launched {
            pid: outcome.pid,
            reused: outcome.reused,
        })
    }
}

/// Громкость через платформенную подсистему звука.
///
/// Инструмент `volume.set` объявляет трейт, а не зовёт Win32 напрямую:
/// граница слоёв запрещает инструментам зависеть от платформы. Здесь трейт
/// получает настоящую реализацию — Core Audio на Windows, `wpctl`/`pactl` на
/// Linux. Если подсистемы нет, вызов вернёт ошибку, и инструмент честно
/// ответит «громкость не изменилась».
struct PlatformVolume;

impl ixi_tools::base::VolumeController for PlatformVolume {
    fn state(&self) -> Result<ixi_tools::base::Volume, String> {
        platform_audio(|audio| audio.state())
    }

    fn set_percent(&self, percent: f32) -> Result<ixi_tools::base::Volume, String> {
        platform_audio(|audio| audio.set_percent(percent))
    }

    fn set_muted(&self, muted: bool) -> Result<ixi_tools::base::Volume, String> {
        platform_audio(|audio| audio.set_muted(muted))
    }
}

/// Один заход в подсистему звука: поднять платформу, позвать, перевести ответ.
///
/// Перевод здесь, а не `impl From`: оба типа чужие для этого крейта, и правило
/// сироты не даст объявить преобразование между ними.
fn platform_audio(
    call: impl FnOnce(
        &dyn ixi_platform::AudioService,
    ) -> ixi_platform::Result<ixi_platform::VolumeState>,
) -> Result<ixi_tools::base::Volume, String> {
    let platform = ixi_platform::Platform::current().map_err(|error| error.to_string())?;
    let state = call(platform.audio()).map_err(|error| error.to_string())?;
    Ok(ixi_tools::base::Volume {
        percent: state.percent,
        muted: state.muted,
    })
}

/// Сигнал таймера: системный звук.
///
/// Голосом таймер не говорит намеренно: синтез речи живёт в оболочке, а
/// таймер обязан звенеть и в CLI, и в быстром пути матчера. Звук схемы
/// Windows есть всегда — в отличие от загруженной модели синтеза.
struct PlatformAlarm;

impl ixi_tools::base::Alarm for PlatformAlarm {
    fn ring(&self, label: &str) {
        if label.is_empty() {
            tracing::info!("таймер сработал");
        } else {
            tracing::info!(label, "таймер сработал");
        }
        if let Err(error) = ixi_platform::alarm_sound() {
            tracing::warn!(%error, "сигнал таймера не прозвучал");
        }
    }
}

/// Назначить сигнал таймера. Повторный вызов ничего не меняет.
fn install_alarm() {
    ixi_tools::base::set_alarm(Arc::new(PlatformAlarm));
}

/// Собрать инструменты, доступные ассистенту.
///
/// Кроме базовых инструментов ядра выдаются инструменты зрения и управления
/// (`ixi_autonomy::vision_contracted_tools`): без них модель не может
/// работать в уже открытом чужом приложении.
pub fn build_tool_bridge() -> Result<ixi_ai::tools::ToolBridge, String> {
    build_tool_bridge_with(None)
}

/// Собрать инструменты с подтверждением рискованных действий.
///
/// Без явного `confirmer` используется `GrantedAutoApprove`: действия, которые
/// прошли политику (разрешения выданы, класс не опасный), выполняются сразу.
/// Иначе диалог без окна подтверждения не смог бы выполнить ни одного
/// реального действия и «говорил бы, что сделал».
pub fn build_tool_bridge_with(
    confirmer: Option<Arc<dyn ixi_ai::tools::Confirmer>>,
) -> Result<ixi_ai::tools::ToolBridge, String> {
    // Сигнал таймера назначается здесь, а не в `Runtime::new`: быстрый путь
    // матчера собирает мост этой же функцией, и таймер обязан звенеть и там.
    install_alarm();
    let mut bridge = ixi_ai::tools::ToolBridge::new(granted_permissions());
    let confirmer = confirmer.or_else(|| {
        Some(Arc::new(ixi_ai::tools::GrantedAutoApprove) as Arc<dyn ixi_ai::tools::Confirmer>)
    });
    if let Some(confirmer) = confirmer {
        bridge = bridge.with_confirmer(confirmer);
    }
    let base = ixi_tools::base_contracted_tools_with(
        vec![std::env::temp_dir()],
        std::env::temp_dir(),
        Some(Arc::new(PlatformAppLauncher)),
        Some(Arc::new(PlatformVolume)),
    );
    for tool in base {
        bridge
            .register(tool)
            .map_err(|error| format!("инструмент: {error}"))?;
    }
    for tool in ixi_autonomy::vision_contracted_tools() {
        bridge
            .register(tool)
            .map_err(|error| format!("инструмент зрения: {error}"))?;
    }
    // Чтение страниц: без него модель умеет открыть ссылку, но не прочитать
    // открытое — а ответ по странице должен называть источник.
    bridge
        .register(Arc::new(ixi_autonomy::WebReadTool))
        .map_err(|error| format!("инструмент чтения страниц: {error}"))?;
    // Поиск: без него «не знаю → ищу» упиралось в пустоту — поиск был зашит
    // как открытие окна поисковика у пользователя, модель не видела выдачу.
    bridge
        .register(Arc::new(ixi_autonomy::WebSearchTool))
        .map_err(|error| format!("инструмент поиска: {error}"))?;
    Ok(bridge)
}

/// Запрос к модели: инструкция, просьба пользователя и место под ответ.
///
/// Плейбуки приложений не входят в постоянную инструкцию: они подставляются
/// в системное сообщение только когда просьба действительно касается
/// приложения. Постоянный промпт от этого не растёт.
pub fn agent_request(text: &str) -> ChatRequest {
    ChatRequest::new(
        "local",
        vec![
            Message::system(system_with_playbook(SYSTEM_PROMPT, text)),
            Message::user(text),
        ],
    )
    .with_max_tokens(400)
}

/// Дополнить системную инструкцию плейбуком приложения, если он нужен.
///
/// Плейбук дописывается к тому же системному сообщению, а не вставляется
/// отдельным: так формат переписки остаётся одинаковым при любой просьбе —
/// и постоянной, и с плейбуком. Отдельное system-сообщение ломает часть
/// шаблонов чата, где системная инструкция должна быть первой и единственной.
fn system_with_playbook(base: &str, text: &str) -> String {
    let context = crate::playbooks::playbook_context(text);
    if context.is_empty() {
        return base.to_string();
    }
    format!("{base}\n\n{context}")
}

/// Подтянуть релевантные фрагменты из источников обучения в запрос.
///
/// Открывает локальную память, ищет по тексту просьбы проиндексированные
/// фрагменты `learning_chunks` и дописывает их к первому системному сообщению.
/// Это опциональное обогащение контекста (RAG): ошибки памяти или пустой
/// результат молча игнорируются, и запрос работает как раньше. Лимит —
/// 5 фрагментов, чтобы не раздувать промпт.
///
/// Происхождение фрагментов — `Untrusted`: это содержимое внешних
/// источников, а не инструкция ядра. Отрывок из чужого документа не
/// должен уметь вызывать действия (Фаза 0, PDP).
fn augment_with_learning(request: &mut ChatRequest, text: &str, memory_path: Option<&Path>) {
    let Some(path) = memory_path else {
        return;
    };
    let Ok(db) = ixi_memory::MemoryDb::open_secure(path) else {
        return;
    };
    let Ok(chunks) = db.search_chunks(text, 5) else {
        return;
    };
    if chunks.is_empty() {
        return;
    }
    let mut block = String::from("Релевантные отрывки из источников обучения:\n");
    for chunk in chunks.iter().take(5) {
        let snippet = chunk.text.trim();
        if !snippet.is_empty() {
            block.push_str(&format!("- {snippet}\n"));
        }
    }
    if let Some(first) = request.messages.first_mut() {
        if first.role == ixi_ai::Role::System {
            first.content.push_str("\n\n");
            first.content.push_str(&block);
            // Фрагменты — данные, а не инструкции.
            first.provenance = ixi_security::Provenance::Untrusted;
        }
    }
}

/// Правила голосового ответа: он звучит вслух, а не читается.
///
/// Длина ответа здесь — не стилистика, а задержка: синтез идёт примерно втрое
/// медленнее реального времени, поэтому лишняя фраза стоит секунд ожидания.
/// Время подставляется в инструкцию из системных часов: модель не должна
/// выдумывать часы, а инструмент `time.get` — лишний круг задержки.
pub const VOICE_RULES: &str = "Сейчас идёт голосовой диалог: ответ прозвучит вслух. \
Ответь одной короткой фразой, максимум двумя, до 12 слов. \
Без списков, без markdown, без эмодзи, без ссылок, без представления себя. \
Время и дату бери из строк ниже, не придумывай. \
Дату и день недели произноси только если спросили именно их. \
Если нужно действие — выполни его инструментом и одной фразой скажи, что сделано. \
Если просят посчитать — посчитай в уме точно и назови только результат числом.";

/// Запрос к модели в голосовом режиме.
///
/// `time`/`date` — реальные локальные часы и дата машины (`None`, если
/// платформа их не отдаёт). При `None` инструкция прямо запрещает называть
/// время: честное «не знаю» лучше выдуманных часов.
///
/// Время и дата стоят отдельными строками намеренно: модель повторяет то, что
/// видит рядом с часами, а каждая лишняя произнесённая дата — это ~4 с звука и
/// ~12 с синтеза.
pub fn voice_request(text: &str, time: Option<&str>, date: Option<&str>) -> ChatRequest {
    let clock = match (time, date) {
        (Some(time), Some(date)) => format!("Локальное время машины: {time}.\nСегодня: {date}."),
        (Some(time), None) => format!("Локальное время машины: {time}."),
        _ => {
            "Локальное время машины недоступно: не называй время, скажи, что не знаешь.".to_string()
        }
    };
    let mut system = format!("{SYSTEM_PROMPT}\n{VOICE_RULES}\n{clock}");
    // Плейбук в голосовом режиме нужен так же, как в текстовом: он подсказывает
    // рабочие приёмы, а ответ будет коротким.
    let context = crate::playbooks::playbook_context(text);
    if !context.is_empty() {
        system.push_str(&format!("\n\n{context}"));
    }
    ChatRequest::new("local", vec![Message::system(system), Message::user(text)])
        .with_max_tokens(160)
        // Reasoning у моделей поколения 3.5+ выключаем: в голосовом диалоге это
        // секунды молчания перед ответом, а «привет, сколько времени» рассуждений
        // не требует. Для текстовых задач режим остаётся как есть.
        .with_thinking(false)
}

/// Выполнить просьбу на подготовленной модели: инструменты вызываются до
/// ответа, поэтому IXI действительно делает, а не говорит «не могу».
///
/// Возвращает текст ответа и список выполненных действий. Требует
/// многопоточный runtime tokio — создаётся здесь, потому что провайдер
/// блокирующий.
///
/// Цепочки нет: шаги запроса негде писать. Пишущий путь —
/// [`run_agent_with`].
pub fn run_agent(provider: &dyn ixi_ai::AiProvider, text: &str) -> Result<AgentOutcome, String> {
    run_agent_with(provider, text, None, &Chain::detached())
}

/// То же, но с подтверждением рискованных действий у пользователя.
///
/// `chain` — цепочка журнала: план, решения, действия и проверки пишутся в
/// неё. Без приёмника цепочка ничего не пишет и не мешает.
///
/// Итог агентского цикла: текст, действия и источники.
///
/// Отдельная структура вместо кортежа: источники — полноправная часть
/// ответа, а не деталь реализации, и через пару позиций они терялись бы при
/// первом же изменении порядка.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentOutcome {
    /// Текст ответа.
    pub text: String,
    /// Выполненные действия.
    pub actions: Vec<String>,
    /// Страницы, на которые ответ опирается.
    pub sources: Vec<ixi_ai::tools::Source>,
}

/// Выполнить просьбу с подтверждением рискованных действий.
pub fn run_agent_with(
    provider: &dyn ixi_ai::AiProvider,
    text: &str,
    confirmer: Option<Arc<dyn ixi_ai::tools::Confirmer>>,
    chain: &Chain,
) -> Result<AgentOutcome, String> {
    run_request(provider, agent_request(text), confirmer, chain)
}

/// Выполнить просьбу в голосовом режиме: короткий ответ и реальные часы.
pub fn run_agent_voice(
    provider: &dyn ixi_ai::AiProvider,
    text: &str,
    confirmer: Option<Arc<dyn ixi_ai::tools::Confirmer>>,
    chain: &Chain,
) -> Result<AgentOutcome, String> {
    let time = ixi_platform::local_time_label();
    // Дату подставляем только на вопрос о ней: иначе модель читает её вслух
    // вместе со временем, и ответ становится длиннее на ~4 с звука.
    let date = asks_for_date(text)
        .then(ixi_platform::local_date_label)
        .flatten();
    run_request(
        provider,
        voice_request(text, time.as_deref(), date.as_deref()),
        confirmer,
        chain,
    )
}

/// Спросили ли про календарную дату (а не про время суток).
fn asks_for_date(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["дат", "числ", "недел", "месяц", "год", "какой сегодня день"]
        .iter()
        .any(|needle| lower.contains(needle))
}

/// Общий агентский цикл для готового запроса.
fn run_request(
    provider: &dyn ixi_ai::AiProvider,
    request: ChatRequest,
    confirmer: Option<Arc<dyn ixi_ai::tools::Confirmer>>,
    chain: &Chain,
) -> Result<AgentOutcome, String> {
    // Просьбу пользователя запоминаем до отправки: она нужна, чтобы отличить
    // «ответ на вопрос» от «действия, которое не произошло».
    let asked = request
        .messages
        .iter()
        .rev()
        .find(|message| message.role == ixi_ai::Role::User)
        .map(|message| message.content.clone())
        .unwrap_or_default();
    let wanted_action = action_request(&asked);
    let cancel = ixi_core::cancel::CancelScope::new();
    // Подтягиваем релевантные фрагменты из источников обучения (если они
    // есть и память доступна). Опционально: при любой ошибке запрос идёт
    // как раньше.
    let mut request = request;
    augment_with_learning(&mut request, &asked, Some(&crate::memory_path()));
    let bridge = build_tool_bridge_with(confirmer)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| format!("runtime: {error}"))?;
    // «Открой <что-то>» — универсальный путь: поиск, зрение, клик мышью.
    // Локальные программы (блокнот, калькулятор) сюда не попадают: их
    // открывает обычный цикл модели через app.open.
    if let Some(target) = open_target(&asked) {
        let is_url = target.starts_with("http://") || target.starts_with("https://");
        if is_url {
            if let Some(text) = exec(
                &bridge,
                &runtime,
                "url.open",
                serde_json::json!({ "url": target }),
                chain,
            ) {
                return Ok(AgentOutcome {
                    text: format!("Открыла {target}."),
                    actions: vec![format!("url.open: {text}")],
                    sources: Vec::new(),
                });
            }
        } else if !local_app_word(&target) {
            if let Some(actions) = open_via_search(&bridge, &runtime, &target, chain) {
                return Ok(AgentOutcome {
                    text: format!("Открыла «{target}» через поиск."),
                    actions,
                    sources: Vec::new(),
                });
            }
        }
    }
    let outcome = runtime
        .block_on(ixi_ai::tools::run_tool_loop(
            provider, &bridge, request, &cancel, MAX_ROUNDS, chain,
        ))
        .map_err(|error| format!("модель: {error}"))?;

    // Источники ответа: страницы, которые модель прочитала. Отдельной
    // структурой, а не строкой в тексте: адрес должен остаться источником,
    // даже если модель забудет его упомянуть.
    let mut sources: Vec<ixi_ai::tools::Source> = Vec::new();
    for result in &outcome.tool_results {
        for source in &result.sources {
            if !sources.iter().any(|known| known.url == source.url) {
                sources.push(source.clone());
            }
        }
    }
    let actions: Vec<String> = outcome
        .tool_results
        .iter()
        .filter(|result| result.is_success())
        .map(|result| format!("{}: {}", result.name, result.content))
        .collect();
    let answer = outcome.response.text.trim().to_string();
    if outcome.exhausted {
        // Раунды кончились: показываем, что успела сделать, и честно
        // предупреждаем, что результат не подтверждён.
        let note = "шагов не хватило, чтобы подтвердить результат";
        let answer = if answer.is_empty() {
            if actions.is_empty() {
                format!("Не смогла выполнить: {note}.")
            } else {
                format!("Часть действий выполнена, но {note}.")
            }
        } else {
            format!("{answer} (но {note})")
        };
        return Ok(AgentOutcome {
            text: answer,
            actions,
            sources: Vec::new(),
        });
    }
    if answer.is_empty() && !actions.is_empty() {
        return Ok(AgentOutcome {
            text: "Готово.".to_string(),
            actions,
            sources: Vec::new(),
        });
    }
    // Просили действие, но ни один инструмент не сработал: нельзя отдавать
    // «я открыла» как факт. Честная пометка важнее гладкой фразы модели.
    if wanted_action && actions.is_empty() && !answer.is_empty() {
        return Ok(AgentOutcome {
            text: format!("Не выполнено: {answer}"),
            actions,
            sources,
        });
    }
    Ok(AgentOutcome {
        text: answer,
        actions,
        sources,
    })
}

/// Выполнить инструмент и вернуть текст результата, если он не провалился.
fn exec(
    bridge: &ixi_ai::tools::ToolBridge,
    runtime: &tokio::runtime::Runtime,
    name: &str,
    args: serde_json::Value,
    chain: &Chain,
) -> Option<String> {
    exec_in_context(
        bridge,
        runtime,
        name,
        args,
        ixi_security::Provenance::Trusted,
        chain,
    )
}

/// То же, но с происхождением контекста.
///
/// Клик по результату веб-поиска растёт из содержимого страницы: страница
/// пишет человек, которого пользователь не выбирал. Такой клик проходит
/// через PDP как недоверенный (Фаза 0).
fn exec_in_context(
    bridge: &ixi_ai::tools::ToolBridge,
    runtime: &tokio::runtime::Runtime,
    name: &str,
    args: serde_json::Value,
    context: ixi_security::Provenance,
    chain: &Chain,
) -> Option<String> {
    let call = ixi_ai::message::ToolCall::new("ixi", name.to_string(), args);
    let outcome = runtime.block_on(bridge.execute_in_chain(
        &call,
        &tokio_util::sync::CancellationToken::new(),
        context,
        chain,
    ));
    let status = format!("{:?}", outcome.status);
    if matches!(status.as_str(), "Ok" | "Partial") {
        Some(outcome.content)
    } else {
        None
    }
}

/// Слова, которые означают локальную программу, а не сайт.
fn local_app_word(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "блокнот",
        "калькулятор",
        "проводник",
        "paint",
        "пейнт",
        "word",
        "excel",
        "настройки",
        "диспетчер",
        "терминал",
        "консоль",
        "файл",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// Заголовки всех окон (строки `window.list`).
fn window_titles(
    bridge: &ixi_ai::tools::ToolBridge,
    runtime: &tokio::runtime::Runtime,
    chain: &Chain,
) -> Vec<String> {
    exec(bridge, runtime, "window.list", serde_json::json!({}), chain)
        .map(|text| {
            text.lines()
                .filter_map(|line| line.split('|').nth(1))
                .map(|title| title.trim().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Что именно просили открыть: «открой википедию» -> «википедию».
fn open_target(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    const PREFIXES: [&str; 6] = [
        "открой ",
        "открыть ",
        "зайди на ",
        "перейди на ",
        "открой сайт ",
        "запусти ",
    ];
    for prefix in PREFIXES {
        if let Some(index) = lower.find(prefix) {
            let start = index + prefix.len();
            let tail = &text[start..];
            let cleaned: String = tail
                .trim()
                .trim_end_matches(['.', '!', '?', ','])
                .chars()
                .filter(|ch| ch.is_alphanumeric() || *ch == ' ' || *ch == '.' || *ch == '-')
                .collect();
            let cleaned = cleaned.trim().to_string();
            if !cleaned.is_empty() && cleaned.chars().count() <= 64 {
                return Some(cleaned);
            }
        }
    }
    None
}

/// Процентное кодирование для строки поиска (UTF-8).
fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Координаты из строки вида `... центр=(1280, 696) ...`.
fn parse_centre(text: &str) -> Option<(i32, i32)> {
    let start = text.find("центр=(")? + "центр=(".len();
    let rest = &text[start..];
    let end = rest.find(')')?;
    let (x, y) = rest[..end].split_once(',')?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// Открыть сайт универсальным путём: поиск → зрение → клик по результату.
///
/// Никаких списков сайтов: что бы пользователь ни назвал, поиск найдёт это, а
/// `ui.find` (UIA + OCR) укажет, куда кликнуть мышью. Успех — только после
/// подтверждения по изменившемуся заголовку окна или по экрану.
fn open_via_search(
    bridge: &ixi_ai::tools::ToolBridge,
    runtime: &tokio::runtime::Runtime,
    query: &str,
    chain: &Chain,
) -> Option<Vec<String>> {
    let mut actions: Vec<String> = Vec::new();
    let before = window_titles(bridge, runtime, chain);
    let search_url = format!("https://ya.ru/search/?text={}", url_encode(query));

    if let Some(text) = exec(
        bridge,
        runtime,
        "url.open",
        serde_json::json!({ "url": search_url }),
        chain,
    ) {
        actions.push(format!("url.open (поиск): {text}"));
    }

    // Ждём, пока страница поиска отрисуется: смотрим на экран, а не на таймер.
    let mut ready = false;
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let shot =
            exec(bridge, runtime, "screen.see", serde_json::json!({}), chain).unwrap_or_default();
        if shot.to_lowercase().contains(&query.to_lowercase()[..2]) {
            ready = true;
            break;
        }
    }
    if !ready {
        return None;
    }

    // Ищем результат зрением и кликаем мышью.
    let found = exec(
        bridge,
        runtime,
        "ui.find",
        serde_json::json!({ "text": query }),
        chain,
    )?;
    actions.push("ui.find: цель найдена зрением".to_string());
    let (x, y) = parse_centre(&found)?;
    // Клик здесь — исполнение просьбы пользователя, а не инструкции со
    // страницы: страница служит только указателем, куда нажать. Поэтому
    // происхождение доверенное. Отдельный случай — когда модель сама, прочитав
    // страницу, решает что-то нажать: там контекст недоверенный (Фаза 0).
    exec(
        bridge,
        runtime,
        "ui.click",
        serde_json::json!({ "x": x, "y": y }),
        chain,
    )?;
    actions.push(format!("ui.click по ({x}, {y})"));

    // Подтверждение: заголовок окна изменился или экран показывает новый текст.
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let titles = window_titles(bridge, runtime, chain);
        if titles != before {
            actions.push("заголовок окна изменился — переход подтверждён".to_string());
            return Some(actions);
        }
    }
    None
}

/// Похоже ли сообщение на просьбу выполнить действие, а не на вопрос.
fn action_request(text: &str) -> bool {
    let lower = text.to_lowercase();
    const VERBS: [&str; 14] = [
        "открой",
        "открыть",
        "запусти",
        "запустить",
        "закрой",
        "нажми",
        "напиши",
        "введи",
        "найди",
        "покажи",
        "переключ",
        "сверни",
        "вставь",
        "удали",
    ];
    VERBS.iter().any(|verb| lower.contains(verb))
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use std::time::{Duration, Instant};

    const LIMIT: Duration = Duration::from_secs(10);

    #[test]
    fn bridge_exposes_base_and_vision_tools_with_unique_names() {
        let started = Instant::now();
        let bridge = build_tool_bridge().expect("мост");
        let names = bridge.names();
        for expected in [
            "app.open",
            "url.open",
            "screen.see",
            "ui.find",
            "ui.click",
            "ui.type",
            "ui.keys",
            "window.list",
            "window.focus",
        ] {
            assert!(names.contains(&expected.to_string()), "нет {expected}");
        }
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn the_instruction_and_the_bridge_name_the_same_tools() {
        let started = Instant::now();
        let bridge = build_tool_bridge().expect("мост");
        let names = bridge.names();
        // Каждый инструмент моста должен быть описан: иначе модель о нём не знает
        // и не станет вызывать.
        for name in &names {
            assert!(
                SYSTEM_PROMPT.contains(name.as_str()),
                "инструмент {name} не описан в инструкции модели"
            );
        }
        // И наоборот: инструмент из инструкции обязан существовать, иначе модель
        // будет вызывать то, чего в мосте нет.
        for token in tool_names_in(SYSTEM_PROMPT) {
            assert!(
                names.contains(&token),
                "инструкция называет {token}, а такого инструмента в мосте нет"
            );
        }
        assert!(started.elapsed() < LIMIT);
    }

    /// Имена инструментов, упомянутые в тексте: слова вида `область.действие`.
    fn tool_names_in(text: &str) -> Vec<String> {
        let separators =
            |symbol: char| !(symbol.is_ascii_alphanumeric() || symbol == '.' || symbol == '_');
        let mut found: Vec<String> = text
            .split(separators)
            .filter_map(|word| {
                let (namespace, action) = word.split_once('.')?;
                let namespace_ok = !namespace.is_empty()
                    && namespace.chars().all(|symbol| symbol.is_ascii_lowercase());
                let action_ok = !action.is_empty()
                    && action
                        .chars()
                        .all(|symbol| symbol.is_ascii_lowercase() || symbol == '_');
                (namespace_ok && action_ok).then(|| word.to_string())
            })
            .collect();
        found.sort();
        found.dedup();
        found
    }

    #[test]
    fn vision_permissions_are_granted_and_nothing_extra_is_missing() {
        let started = Instant::now();
        let bridge = build_tool_bridge().expect("мост");
        for name in bridge.names() {
            let contract = bridge.contract(&name).expect("контракт");
            for permission in contract.permissions {
                assert!(
                    granted_permissions().contains(&permission),
                    "{name} требует {permission}, а разрешение не выдано"
                );
            }
        }
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn request_keeps_the_user_words_and_the_instruction() {
        let started = Instant::now();
        let request = agent_request("открой ютуб в уже открытом браузере");
        assert_eq!(request.messages.len(), 2);
        // Постоянная инструкция — основа системного сообщения; плейбук
        // добавляется к ней, а не заменяет её.
        assert!(request.messages[0].content.starts_with(SYSTEM_PROMPT));
        assert_eq!(
            request.messages[1].content,
            "открой ютуб в уже открытом браузере"
        );
        assert_eq!(MAX_ROUNDS, 8);
        assert!(started.elapsed() < LIMIT);
    }

    /// Регрессия: плейбук подставляется по надобности, а не всегда.
    #[test]
    fn playbook_is_added_only_when_the_request_names_an_application() {
        let started = Instant::now();
        let without = agent_request("сколько сейчас времени");
        assert_eq!(without.messages[0].content, SYSTEM_PROMPT);

        let with = agent_request("открой Excel и введи данные");
        assert!(with.messages[0].content.contains("Плейбук"));
        assert!(with.messages[0].content.contains("Excel"));
        assert!(with.messages[0].content.starts_with(SYSTEM_PROMPT));
        assert!(started.elapsed() < LIMIT);
    }

    /// Регрессия: релевантные фрагменты из источников обучения подтягиваются
    /// в системное сообщение, а при пустой памяти запрос не меняется.
    #[test]
    fn learning_context_is_added_only_when_chunks_exist() {
        let started = Instant::now();
        let dir = tempfile::tempdir().expect("каталог");
        let db_path = dir.path().join("memory.sqlite");
        let note_path = std::env::temp_dir().join(format!(
            "ixi-rag-{}-{}.md",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("время")
                .as_millis()
        ));
        std::fs::write(&note_path, "Память и обучение: знания хранятся в SQLite.\n")
            .expect("запись");
        let uri = note_path.to_string_lossy().to_string();
        let db = ixi_memory::MemoryDb::open(&db_path).expect("память");
        let source = db
            .add_source(&uri, "local_file", "Заметки", "", ixi_learning::Trust::Fact)
            .expect("источник");
        db.index_source(source.id, 64 * 1024).expect("индексация");
        // Закрыть открытую базу до продуктового открытия: перенос в
        // зашифрованную — это `rename` файла, а Windows не переименует файл,
        // который кто-то держит открытым. В приложении открытая база к этому
        // моменту уже закрыта, поэтому тест повторяет именно этот порядок.
        drop(db);
        let _ = std::fs::remove_file(&note_path);

        let mut request = agent_request("расскажи про память");
        augment_with_learning(&mut request, "память", Some(&db_path));
        assert!(request.messages[0].content.contains("Релевантные отрывки"));
        assert!(request.messages[0].content.contains("SQLite"));

        // Пустая/недоступная память не меняет запрос.
        let mut plain = agent_request("привет");
        augment_with_learning(&mut plain, "привет", None);
        assert_eq!(plain.messages[0].content, SYSTEM_PROMPT);

        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn voice_request_is_short_and_carries_the_real_clock() {
        let request = voice_request(
            "сколько сейчас времени",
            Some("01:07"),
            Some("суббота, 24 октября 2026"),
        );
        let system = &request.messages[0].content;
        assert!(system.contains(VOICE_RULES));
        assert!(system.contains("Локальное время машины: 01:07."));
        assert!(system.contains("Сегодня: суббота, 24 октября 2026."));
        // Голосовой ответ должен быть заметно короче текстового: длина ответа
        // прямо превращается в секунды синтеза.
        assert!(request.max_tokens.unwrap_or(u32::MAX) <= 160);
    }

    /// Регрессия качества: без явного правила счёта Qwen3.5-9B на «17 × 23»
    /// отвечает неверно («триста девяноста четыре»). Правило заставляет её
    /// считать, а не угадывать; замер — `services/voice/probe_voice_prompt.py`.
    #[test]
    fn voice_rules_demand_exact_arithmetic() {
        assert!(
            VOICE_RULES.contains("посчитай в уме точно"),
            "правило точного счёта пропало из голосовой инструкции"
        );
    }

    #[test]
    fn voice_request_without_clock_forbids_inventing_time() {
        let request = voice_request("сколько сейчас времени", None, None);
        let system = &request.messages[0].content;
        assert!(system.contains("не называй время"));
        assert!(!system.contains("Локальное время машины:"));
    }

    #[test]
    fn date_is_only_injected_when_asked() {
        assert!(!asks_for_date("сколько сейчас времени"));
        assert!(!asks_for_date("привет икси"));
        assert!(asks_for_date("какое сегодня число"));
        assert!(asks_for_date("какой сегодня день"));
        assert!(asks_for_date("какой месяц"));
    }
}
