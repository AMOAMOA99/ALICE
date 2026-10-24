//! Агентская часть runtime: инструкция модели и сборка инструментов.
//!
//! Здесь живёт всё, что отвечает на вопрос «что ALICE умеет делать»: текст
//! системной инструкции и мост к инструментам ядра. Модуль не зависит от
//! интерфейса: его можно проверить тестами и живой пробой.

use alice_ai::{ChatRequest, Message};
use std::sync::Arc;

/// Системная инструкция: когда действовать, а когда отвечать словами.
///
/// Кроме запуска программ модель умеет работать с тем, что видит: смотреть
/// на экран, искать элементы, кликать, печатать и нажимать клавиши. Это
/// позволяет выполнять просьбы в уже открытом чужом приложении, а не только
/// запускать новые.
pub const SYSTEM_PROMPT: &str = "Ты ALICE, локальный ассистент на Windows. \
Отвечай кратко, по-русски, без лишних пояснений. \
Ты действительно выполняешь действия инструментами, а не говоришь «не могу». \
Ядро: time.get (текущее время), sys.info (сведения о системе), proc.list (список процессов), \
app.open (запустить программу по имени: chrome, notepad, calc, explorer), \
url.open (открыть ссылку), file.find (найти файл), doc.read (прочитать документ по пути), \
note.create (записать заметку), volume.set (изменить громкость; подсистема может честно отказать). \
Экран и управление: window.list (список открытых окон: строка «впереди всех: id | заголовок», затем строки «id | заголовок»), \
window.focus (поднять окно по части заголовка или по 'id' и развернуть во весь экран), \
screen.see (посмотреть, что сейчас на экране: распознанный текст и окна), \
ui.find (найти элемент или текст на экране и получить координаты), \
ui.click (кликнуть: по 'text' найденного элемента или по 'x','y'), \
ui.type (ввести текст в активное поле; 'into' — только если поле нужно сначала найти и щёлкнуть), \
ui.keys (нажать клавиши: 'ctrl+l', 'enter', 'esc', 'tab', 'ctrl+v', 'f5'). \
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
        alice_autonomy::VISION_PERMISSIONS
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

impl alice_tools::base::AppLauncher for PlatformAppLauncher {
    fn launch(&self, program: &str) -> Result<alice_tools::base::Launched, String> {
        let mut platform =
            alice_platform::Platform::current().map_err(|error| error.to_string())?;
        let id = format!("app.open:{program}");
        platform
            .apps_mut()
            .register(alice_platform::AppEntry::new(
                id.clone(),
                program.to_string(),
                program.to_string(),
            ))
            .map_err(|error| error.to_string())?;
        let outcome = platform
            .apps()
            .launch(&alice_platform::LaunchRequest::new(id))
            .map_err(|error| error.to_string())?;
        Ok(alice_tools::base::Launched {
            pid: outcome.pid,
            reused: outcome.reused,
        })
    }
}

/// Собрать инструменты, доступные ассистенту.
///
/// Кроме базовых инструментов ядра выдаются инструменты зрения и управления
/// (`alice_autonomy::vision_contracted_tools`): без них модель не может
/// работать в уже открытом чужом приложении.
pub fn build_tool_bridge() -> Result<alice_ai::tools::ToolBridge, String> {
    build_tool_bridge_with(None)
}

/// Собрать инструменты с подтверждением рискованных действий.
///
/// Без `confirmer` мост вернёт `ConfirmRequired` и ничего не выполнит: молча
/// рисковать он не имеет права.
pub fn build_tool_bridge_with(
    confirmer: Option<Arc<dyn alice_ai::tools::Confirmer>>,
) -> Result<alice_ai::tools::ToolBridge, String> {
    let mut bridge = alice_ai::tools::ToolBridge::new(granted_permissions());
    if let Some(confirmer) = confirmer {
        bridge = bridge.with_confirmer(confirmer);
    }
    let base = alice_tools::base_contracted_tools_with_app_launcher(
        vec![std::env::temp_dir()],
        std::env::temp_dir(),
        Some(Arc::new(PlatformAppLauncher)),
    );
    for tool in base {
        bridge
            .register(tool)
            .map_err(|error| format!("инструмент: {error}"))?;
    }
    for tool in alice_autonomy::vision_contracted_tools() {
        bridge
            .register(tool)
            .map_err(|error| format!("инструмент зрения: {error}"))?;
    }
    Ok(bridge)
}

/// Запрос к модели: инструкция, просьба пользователя и место под ответ.
pub fn agent_request(text: &str) -> ChatRequest {
    ChatRequest::new(
        "local",
        vec![Message::system(SYSTEM_PROMPT), Message::user(text)],
    )
    .with_max_tokens(400)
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
Если нужно действие — выполни его инструментом и одной фразой скажи, что сделано.";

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
    ChatRequest::new(
        "local",
        vec![
            Message::system(format!("{SYSTEM_PROMPT}\n{VOICE_RULES}\n{clock}")),
            Message::user(text),
        ],
    )
    .with_max_tokens(160)
}

/// Выполнить просьбу на подготовленной модели: инструменты вызываются до
/// ответа, поэтому ALICE действительно делает, а не говорит «не могу».
///
/// Возвращает текст ответа и список выполненных действий. Требует
/// многопоточный runtime tokio — создаётся здесь, потому что провайдер
/// блокирующий.
pub fn run_agent(
    provider: &dyn alice_ai::AiProvider,
    text: &str,
) -> Result<(String, Vec<String>), String> {
    run_agent_with(provider, text, None)
}

/// То же, но с подтверждением рискованных действий у пользователя.
pub fn run_agent_with(
    provider: &dyn alice_ai::AiProvider,
    text: &str,
    confirmer: Option<Arc<dyn alice_ai::tools::Confirmer>>,
) -> Result<(String, Vec<String>), String> {
    run_request(provider, agent_request(text), confirmer)
}

/// Выполнить просьбу в голосовом режиме: короткий ответ и реальные часы.
pub fn run_agent_voice(
    provider: &dyn alice_ai::AiProvider,
    text: &str,
    confirmer: Option<Arc<dyn alice_ai::tools::Confirmer>>,
) -> Result<(String, Vec<String>), String> {
    let time = alice_platform::local_time_label();
    // Дату подставляем только на вопрос о ней: иначе модель читает её вслух
    // вместе со временем, и ответ становится длиннее на ~4 с звука.
    let date = asks_for_date(text)
        .then(alice_platform::local_date_label)
        .flatten();
    run_request(
        provider,
        voice_request(text, time.as_deref(), date.as_deref()),
        confirmer,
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
    provider: &dyn alice_ai::AiProvider,
    request: ChatRequest,
    confirmer: Option<Arc<dyn alice_ai::tools::Confirmer>>,
) -> Result<(String, Vec<String>), String> {
    let cancel = alice_core::cancel::CancelScope::new();
    let bridge = build_tool_bridge_with(confirmer)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| format!("runtime: {error}"))?;
    let outcome = runtime
        .block_on(alice_ai::tools::run_tool_loop(
            provider, &bridge, request, &cancel, MAX_ROUNDS,
        ))
        .map_err(|error| format!("модель: {error}"))?;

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
        return Ok((answer, actions));
    }
    if answer.is_empty() && !actions.is_empty() {
        return Ok(("Готово.".to_string(), actions));
    }
    Ok((answer, actions))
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
        assert_eq!(request.messages[0].content, SYSTEM_PROMPT);
        assert_eq!(
            request.messages[1].content,
            "открой ютуб в уже открытом браузере"
        );
        assert_eq!(MAX_ROUNDS, 8);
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
        assert!(!asks_for_date("привет алиса"));
        assert!(asks_for_date("какое сегодня число"));
        assert!(asks_for_date("какой сегодня день"));
        assert!(asks_for_date("какой месяц"));
    }
}
