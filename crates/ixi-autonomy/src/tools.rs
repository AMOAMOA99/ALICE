//! Инструменты зрения и управления для модели (Этап 18).
//!
//! До этого этапа модель умела только открывать программы и ссылки: она не
//! видела экран и не могла работать в уже открытом чужом приложении. Здесь
//! добавляется недостающая «последняя миля» — обёртки-инструменты над уже
//! готовыми адаптерами платформы: захват экрана, OCR, дерево UI Automation,
//! мышь и клавиатура, окна.
//!
//! Инструменты не обходят Permission Engine: каждый объявляет разрешения
//! (`screen.capture`, `uia.read`, `input.control`, `window.control`,
//! `system.observe`), а исполняет вызов ядро — `ixi_ai::tools::ToolBridge`.
//! Поиск цели переиспользует [`crate::target::locate`] — ту же реализацию,
//! что и OPAV-цикл, поэтому «что видит модель» и «по чему кликает цикл» —
//! это один и тот же поиск, а не две разные эвристики.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use ixi_core::result::OperationResult;
use ixi_platform::{CaptureTarget, InputAction, MouseButton, Platform, UiQuery};
use ixi_tasks::executor::ToolExecutor;
use ixi_tasks::plan::RiskLevel;
use ixi_tools::contract::{ContractedTool, InputSchema, ResourceNeeds, ToolContract};
use ixi_tools::parse_args;

use crate::prefetch::{PrefetchConfig, SnapshotRing};
use crate::snapshot::{window_lines, OcrCache, ScreenSnapshot, SnapshotLimits};
use crate::target::{locate, uia_match_confidence, Strategy, Target, TargetQuery};
use crate::verify::{wait_for_visual_change, Observation, Verification};

/// Разрешения, которые нужны инструментам зрения и управления.
///
/// Выдаются мостом явно: без них `ToolBridge` отклонит вызов, даже если
/// модель его предложила.
pub const VISION_PERMISSIONS: [&str; 6] = [
    "screen.capture",
    "media.control",
    "uia.read",
    "input.control",
    "window.control",
    "system.observe",
];

/// Сколько наблюдать экран после действия, чтобы подтвердить результат.
///
/// Верхняя граница: если интерфейс не отреагировал за это время, честнее
/// сказать «изменений не видно», чем ждать неопределённо долго.
const VERIFY_TIMEOUT: Duration = Duration::from_millis(2000);

/// Шаг опроса между снимками при проверке.
const VERIFY_STEP: Duration = Duration::from_millis(150);

/// Сколько ждать снимок от кольца, прежде чем снимать в своём потоке.
///
/// Бюджет снимка (`SNAPSHOT_BUDGET`, 8 с) плюс один цикл кольца. Источник
/// кольца сам укладывается в этот бюджет, поэтому больше ждать нечего: если
/// кадра нет и за это время, кольцо зависло, а не «ещё думает».
const RING_WAIT: Duration = Duration::from_secs(9);

/// Верхняя граница на один снимок при проверке.
const VERIFY_CAPTURE_LIMIT: Duration = Duration::from_secs(2);

// ─── общие помощники ────────────────────────────────────────────────────────

/// Упаковка будущего: тело инструмента коротко и с `?`;
/// `boxed` снимает двойную обёртку в единый `OperationResult`.
fn boxed<F>(fut: F) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>>
where
    F: Future<Output = Result<OperationResult<String>, OperationResult<String>>> + Send + 'static,
{
    Box::pin(async move {
        match fut.await {
            Ok(value) => value,
            Err(failure) => failure,
        }
    })
}

/// Парсинг аргументов с уже подготовленным отказом.
#[allow(clippy::result_large_err)]
fn args_or_fail(args: &str) -> Result<Map<String, Value>, OperationResult<String>> {
    parse_args(args).map_err(|error| OperationResult::failure("аргументы повреждены", error))
}

/// Непустое строковое поле (пробелы по краям отбрасываются).
fn text_field<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Необязательное строковое поле, но без заглушек.
///
/// Схема инструментов отдаёт все поля строками, и модель нередко «включает»
/// необязательный параметр, повторяя его имя или подставляя `true`:
/// `"into": "into"`, `"role": "role"`. Это значит «цель не названа», а не
/// «ищи поле с именем into»: без такой проверки ввод проваливался на поиске
/// поля, которого нет.
fn optional_text<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    let value = text_field(args, key)?;
    let placeholder = value.eq_ignore_ascii_case(key)
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "true" | "да" | "yes" | "none" | "null" | "-"
        );
    (!placeholder).then_some(value)
}

/// Целое поле: модель может прислать и число, и строку «100».
fn number_field(args: &Map<String, Value>, key: &str) -> Option<i32> {
    match args.get(key) {
        Some(Value::Number(number)) => number.as_i64().map(|value| value as i32),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    }
}

/// Заголовок без служебных пометок перечня окон.
///
/// Модель копирует строку из `window.list` целиком — с «id | » впереди. Такая
/// строка — не заголовок, и поиск по ней окно не находит. Цифры с вертикальной
/// чертой отбрасываются; остальной текст (в том числе «|» внутри настоящего
/// заголовка, как в «файл.txt - Блокнот») сохраняется.
fn clean_window_query(raw: &str) -> String {
    let text = raw.trim();
    // Строку могли скопировать вместе с подписью «впереди всех: …».
    let text = text
        .strip_prefix("впереди всех:")
        .map(str::trim)
        .unwrap_or(text);
    match text.split_once('|') {
        Some((head, tail))
            if !head.trim().is_empty()
                && head.trim().chars().all(|symbol| symbol.is_ascii_digit()) =>
        {
            tail.trim().to_string()
        }
        _ => text.to_string(),
    }
}

/// Булево поле: принимаем `true`, «true», «да», «1».
///
/// Имя самого поля тоже считается «да»: модель включает флаг, повторяя его
/// (`"double": "double"`), а не выдумывает значение.
fn truthy(args: &Map<String, Value>, key: &str) -> bool {
    match args.get(key) {
        Some(Value::Bool(value)) => *value,
        Some(Value::String(text)) => {
            let value = text.trim().to_ascii_lowercase();
            value == key.to_ascii_lowercase()
                || matches!(value.as_str(), "true" | "да" | "1" | "yes")
        }
        Some(Value::Number(number)) => number.as_i64().unwrap_or(0) != 0,
        _ => false,
    }
}

/// Единообразный контракт инструмента зрения/управления.
///
/// `external_output` — признак того, что результат приходит из внешнего
/// мира (текст с экрана, заголовки чужих окон). Такой результат попадает в
/// контекст модели как данные: инструкция, написанная на чужой странице или
/// в чужом окне, не должна уметь вызывать опасные действия.
#[allow(clippy::too_many_arguments)]
fn contract(
    name: &'static str,
    description: &str,
    output: &str,
    fields: &[(&str, bool)],
    permissions: &[&str],
    risk: RiskLevel,
    external_output: bool,
) -> ToolContract {
    ToolContract {
        name: name.to_string(),
        version: 1,
        description: description.to_string(),
        input: InputSchema::new(fields),
        output_schema: output.to_string(),
        permissions: permissions.iter().map(|item| (*item).to_string()).collect(),
        risk,
        resources: ResourceNeeds { lightweight: true },
        timeout: Duration::from_secs(30),
        cancellable: true,
        max_retries: 0,
        external_output,
    }
}

/// Открыть платформу или честно отказать.
#[allow(clippy::result_large_err)]
fn platform_or_fail() -> Result<Platform, OperationResult<String>> {
    Platform::current().map_err(|error| {
        OperationResult::unavailable(
            "платформа недоступна, работать мышью и клавиатурой нельзя",
            error.to_string(),
        )
    })
}

/// Один `Platform` на процесс.
///
/// Каждый `Platform` несёт свои воркеры: OCR — отдельный процесс Python с
/// моделями ONNX, UIA — свой. Пока инструменты поднимали платформу на каждый
/// вызов, `screen.see` и кольцо снимков заводили по OCR-воркеру и распознавали
/// один и тот же экран дважды: замер на трёх подряд вызовах дал 3,3 с и 6,9 с
/// вместо ~0,4 с, потому что два процесса делили одно ядро. `ui.type` в том же
/// режиме платил 1,8 с загрузки моделей за каждый ввод.
///
/// Платформа создаётся один раз и переиспользуется всеми инструментами.
/// Гонка двух первых вызовов безвредна: побеждает один, второй отпускает свою
/// (воркеры ленивые — при создании они не запускаются). Неудача не
/// запоминается: следующий вызов попробует собрать платформу снова, а не
/// будет вечно отвечать отказом.
#[allow(clippy::result_large_err)]
fn shared_platform() -> Result<Arc<Platform>, OperationResult<String>> {
    static PLATFORM: OnceLock<Arc<Platform>> = OnceLock::new();
    if let Some(platform) = PLATFORM.get() {
        return Ok(Arc::clone(platform));
    }
    let platform = Arc::new(platform_or_fail()?);
    let _ = PLATFORM.set(Arc::clone(&platform));
    Ok(PLATFORM.get().map(Arc::clone).unwrap_or(platform))
}

/// Виртуальный код клавиши по имени (как в документации Windows).
fn virtual_key(name: &str) -> Option<u16> {
    let key = name.trim().to_ascii_lowercase();
    if let Some(code) = named_key(&key) {
        return Some(code);
    }
    // Знаки препинания нужны, чтобы запрещённые комбинации с Win распознавались
    // и отсекались, а не падали как «неизвестная клавиша».
    if let Some(code) = punctuation_key(&key) {
        return Some(code);
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), None) if letter.is_ascii_lowercase() => {
            Some(u16::from(letter.to_ascii_uppercase() as u8))
        }
        (Some(digit), None) if digit.is_ascii_digit() => Some(u16::from(digit as u8)),
        _ => None,
    }
}

/// Виртуальный код знака препинания (в раскладке США).
fn punctuation_key(key: &str) -> Option<u16> {
    let code = match key {
        "." | "точка" | "point" | "period" => 0xBE,
        ";" | "точка с запятой" | "semicolon" => 0xBA,
        "," | "запятая" | "comma" => 0xBC,
        "/" | "слеш" | "slash" => 0xBF,
        "\\" | "обратный слеш" | "backslash" => 0xDC,
        "'" | "апостроф" | "quote" => 0xDE,
        "[" | "открытая скобка" => 0xDB,
        "]" | "закрытая скобка" => 0xDD,
        "-" | "минус" | "дефис" => 0xBD,
        "=" | "равно" => 0xBB,
        _ => return None,
    };
    Some(code)
}

/// Виртуальный код для клавиш с именем (всё, кроме букв и цифр).
fn named_key(key: &str) -> Option<u16> {
    let code = match key {
        "enter" | "return" | "ввод" => 0x0D,
        "tab" | "таб" => 0x09,
        "esc" | "escape" | "выход" => 0x1B,
        "space" | "пробел" => 0x20,
        "backspace" | "бэкспейс" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" | "ins" => 0x2D,
        "up" | "вверх" => 0x26,
        "down" | "вниз" => 0x28,
        "left" | "влево" => 0x25,
        "right" | "вправо" => 0x27,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "ctrl" | "control" => 0x11,
        "shift" => 0x10,
        "alt" => 0x12,
        "win" | "windows" | "meta" => 0x5B,
        "f1" => 0x70,
        "f2" => 0x71,
        "f3" => 0x72,
        "f4" => 0x73,
        "f5" => 0x74,
        "f6" => 0x75,
        "f7" => 0x76,
        "f8" => 0x77,
        "f9" => 0x78,
        "f10" => 0x79,
        "f11" => 0x7A,
        "f12" => 0x7B,
        _ => return None,
    };
    Some(code)
}

/// Клавиша Windows.
const VK_WIN: u16 = 0x5B;

/// Комбинации с клавишей Windows, которые открывают системные панели.
///
/// В Windows 11 `Win+точка` открывает панель эмодзи, `Win+пробел` — поиск,
/// `Win+E` — проводник. Для работы в чужом приложении они не нужны, а
/// польза от них обратная: модель потеряла ввод и открыла не то окно.
const SYSTEM_COMBINATIONS: [(&str, &str); 4] = [
    ("точка", "Win+точка открывает панель эмодзи"),
    (";", "Win+; открывает панель эмодзи"),
    ("пробел", "Win+пробел открывает поиск Windows"),
    ("e", "Win+E открывает проводник"),
];

/// Комбинация запрещена системной панелью?
fn is_system_combination(codes: &[u16]) -> Option<&'static str> {
    if !codes.contains(&VK_WIN) || codes.len() < 2 {
        return None;
    }
    let without_win: Vec<u16> = codes
        .iter()
        .copied()
        .filter(|code| *code != VK_WIN)
        .collect();
    for (name, reason) in SYSTEM_COMBINATIONS {
        let forbidden = match name {
            "точка" => 0xBE,
            ";" => 0xBA,
            "пробел" => 0x20,
            _ => 0x45,
        };
        if without_win.contains(&forbidden) {
            return Some(reason);
        }
    }
    None
}

/// Разделить текст на куски комбинаций.
///
/// Разделители — пробелы, запятые и `;`. Но `;` бывает и клавишей
/// (`win+;` открывает панель эмодзи), поэтому он считается разделителем
/// только вне комбинации: после `+` — это клавиша, а не конец списка.
fn split_chord_text(text: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut previous: Option<char> = None;
    for symbol in text.chars() {
        let is_separator =
            symbol.is_whitespace() || symbol == ',' || (symbol == ';' && previous != Some('+'));
        if is_separator {
            if !current.trim().is_empty() {
                parts.push(current.trim().to_string());
            }
            current.clear();
            previous = None;
            continue;
        }
        current.push(symbol);
        previous = Some(symbol);
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

/// Разобрать строку «ctrl+l enter» в список комбинаций из виртуальных кодов.
///
/// Комбинации разделяются пробелами, запятыми или `;`, клавиши внутри
/// комбинации — знаком `+`. Разбор чистый: ни одно системное действие здесь
/// ещё не выполняется, поэтому его можно проверять тестом.
fn parse_chords(text: &str) -> Result<Vec<Vec<u16>>, String> {
    let mut chords = Vec::new();
    for chunk in split_chord_text(text) {
        let mut codes = Vec::new();
        for part in chunk.split('+') {
            match virtual_key(part) {
                Some(code) => codes.push(code),
                None => return Err(format!("неизвестная клавиша '{part}'")),
            }
        }
        if !codes.is_empty() {
            chords.push(codes);
        }
    }
    if chords.is_empty() {
        return Err("не указана ни одна клавиша".to_string());
    }
    // Запрещённые комбинации отсекаются здесь, до нажатия: объяснение
    // модели полезнее, чем молчаливая подмена или системная панель.
    for chord in &chords {
        if let Some(reason) = is_system_combination(chord) {
            return Err(format!(
                "комбинация запрещена: {reason}. Работай с окном через screen.see и ui.find"
            ));
        }
    }
    Ok(chords)
}

/// Нажать комбинации: модификаторы вниз, клавишу вниз/вверх, модификаторы вверх.
///
/// Клавиши, нажатые в текущей комбинации, отпускаются **всегда** — даже если
/// нажатие сорвалось на середине. Иначе залипает модификатор: с зажатым Win
/// система читает ввод точки как Win+точка и открывает панель эмодзи
/// Windows 11 вместо текста.
fn press_chords(platform: &Platform, chords: &[Vec<u16>]) -> Result<(), String> {
    let mut failure: Option<String> = None;
    for chord in chords {
        let mut pressed: Vec<u16> = Vec::with_capacity(chord.len());
        for code in chord {
            if let Err(error) = platform
                .input()
                .perform(&InputAction::KeyDown { key: *code })
            {
                failure = Some(error.to_string());
                break;
            }
            pressed.push(*code);
        }
        // Отпускаем то, что успели нажать, в обратном порядке: модификатор
        // уходит последним, чтобы не собрать из клавиш системную комбинацию.
        for code in pressed.iter().rev() {
            if let Err(error) = platform.input().perform(&InputAction::KeyUp { key: *code }) {
                failure.get_or_insert_with(|| error.to_string());
            }
        }
        if failure.is_some() {
            break;
        }
    }
    // Страховка: всё, что IXI нажала и не отпустила, отпускается здесь.
    platform
        .input()
        .release_all()
        .map_err(|error| error.to_string())?;
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Клик левой кнопкой по точке.
fn click_at(platform: &Platform, x: i32, y: i32, count: u8) -> Result<(), String> {
    platform
        .input()
        .perform(&InputAction::MoveTo { x, y })
        .map_err(|error| error.to_string())?;
    platform
        .input()
        .perform(&InputAction::Click {
            button: MouseButton::Left,
            count,
        })
        .map_err(|error| error.to_string())?;
    platform
        .input()
        .release_all()
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Описание результата проверки для ответа модели.
fn verification_note(verdict: &Verification) -> String {
    match verdict {
        Verification::Changed(_) => format!("проверка: {}", verdict.describe()),
        Verification::Unchanged => "проверка: изменений на экране не видно".to_string(),
        Verification::Unknown(reason) => format!("проверка: результат не установлен ({reason})"),
    }
}

/// Итог действия с проверкой: подтверждено — успех, иначе `Partial`.
///
/// `Partial` — это не отказ: действие выполнено, но подтверждения нет. Модель
/// обязана видеть разницу между «сделано и подтверждено» и «сделано, но
/// изменений не видно», иначе она доложит об успехе без оснований.
fn verified_outcome(
    summary: String,
    verdict: Verification,
    confirmed: bool,
) -> OperationResult<String> {
    let text = format!("{summary}\n{}", verification_note(&verdict));
    if confirmed {
        return OperationResult::success(text);
    }
    match verdict {
        Verification::Changed(_) => OperationResult::success(text),
        Verification::Unchanged => {
            OperationResult::partial(text, "действие выполнено, но экран не изменился")
        }
        Verification::Unknown(reason) => OperationResult::partial(
            text,
            format!("действие выполнено, результат не установлен: {reason}"),
        ),
    }
}

/// Проверить по распознанному тексту, что введённый текст виден на экране.
///
/// Возвращает `(подтверждение, пояснение)`. `None` в подтверждении означает
/// «проверить не удалось»: короткий или многострочный текст для поиска по
/// OCR не годится, а недоступное распознавание — не повод объявлять успех.
fn typed_text_check(platform: &Platform, text: &str) -> (Option<bool>, String) {
    let wanted = normalize_for_ocr(text);
    if wanted.chars().count() < 4 || text.lines().count() > 1 {
        return (
            None,
            "распознавание не применялось: текст короткий или многострочный".to_string(),
        );
    }
    let target = platform
        .screen()
        .active_window()
        .ok()
        .flatten()
        .map(|window| CaptureTarget::Window(window.id))
        .unwrap_or(CaptureTarget::Primary);
    let capture = match platform.screen().capture(&target) {
        Ok(capture) => capture,
        Err(error) => {
            return (
                None,
                format!("распознавание недоступно: снимок не удался ({error})"),
            )
        }
    };
    match platform
        .ocr()
        .recognize(&capture.pixels, capture.width, capture.height, Some("ru"))
    {
        Ok(ocr) => {
            if normalize_for_ocr(&ocr.text).contains(&wanted) {
                (
                    Some(true),
                    "распознавание: введённый текст виден на экране".to_string(),
                )
            } else {
                (
                    Some(false),
                    "распознавание: введённый текст на экране не найден \
                     (поле может скрывать ввод или шрифт слишком мелкий)"
                        .to_string(),
                )
            }
        }
        Err(error) => (None, format!("распознавание недоступно: {error}")),
    }
}

/// Нормализация текста для сравнения с распознанным.
fn normalize_for_ocr(text: &str) -> String {
    text.split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
        .replace('ё', "е")
}

/// Найти цель по тексту (UIA → OCR) или по явным координатам.
///
/// Возвращает [`Target`] с уверенностью: решение «кликать или уточнить»
/// принимает вызывающий, а не сама функция.
fn resolve_point(platform: &Platform, map: &Map<String, Value>) -> Result<Target, String> {
    if let (Some(x), Some(y)) = (number_field(map, "x"), number_field(map, "y")) {
        // Явные координаты не знают, что под ними, — но знакомое окно
        // проверяем: клик в консоль по координатам опасен так же.
        let blocked_reason = guard_active_window(platform).unwrap_or_default();
        return Ok(Target {
            x,
            y,
            strategy: Strategy::Coordinates,
            description: format!("координаты ({x}, {y})"),
            confidence: 100,
            candidates: 1,
            blocked_reason,
        });
    }
    let Some(text) = text_field(map, "text") else {
        return Err("нужен либо 'text' (что найти), либо 'x' и 'y'".to_string());
    };
    let mut query = TargetQuery::text(text);
    if let Some(role) = text_field(map, "role") {
        query = query.with_role(role);
    }
    locate(platform, &query).map_err(|error| error.to_string())
}

// ─── 1. осмотр экрана ──────────────────────────────────────────────────────

/// Проверить активное окно: ввод в консоль или окно повышения привилегий
/// запрещён по умолчанию (Фаза 0, deny-by-default).
///
/// Возвращает причину запрета, если окно опасное.
fn guard_active_window(platform: &Platform) -> Option<String> {
    let Ok(Some(window)) = platform.screen().active_window() else {
        return None;
    };
    match crate::guard::guard_window_title(&window.title) {
        crate::guard::GuardVerdict::Allowed => None,
        crate::guard::GuardVerdict::Denied { reason } => Some(reason),
    }
}

/// Инструмент «посмотреть, что на экране».
///
/// Держит кэш OCR: повторный снимок неизменившегося кадра не запускает
/// распознавание. Кэш принадлежит инструменту (живёт вместе с реестром), а не
/// глобальной переменной.
///
/// Рядом живёт prefetch-кольцо: первый вызов поднимает его, следующие читают
/// готовый снимок, пока тот не старше одного цикла кольца. Кольцо само выходит
/// через `idle`, поэтому постоянного фонового захвата экрана нет — он был бы
/// наблюдением за человеком, а не ускорением.
pub struct ScreenSeeTool {
    ocr_cache: Arc<Mutex<OcrCache>>,
    ring: Arc<Mutex<Option<Arc<SnapshotRing>>>>,
}

impl Default for ScreenSeeTool {
    fn default() -> Self {
        Self {
            ocr_cache: Arc::new(Mutex::new(OcrCache::default())),
            ring: Arc::new(Mutex::new(None)),
        }
    }
}

/// Поднять кольцо снимков, если его нет или оно уже вышло.
///
/// Источник кольца — тот же `Platform` и тот же кэш OCR, что у прямого захвата.
/// Это не мелочь: с отдельным `Platform` кольцо поднимает второй OCR-воркер
/// (второй процесс Python с моделями ONNX), и два распознавания одного экрана
/// делят одно ядро — выходит вдвое медленнее, чем одно.
fn ensure_ring(
    slot: &Arc<Mutex<Option<Arc<SnapshotRing>>>>,
    cache: &Arc<Mutex<OcrCache>>,
    platform: &Arc<Platform>,
) -> Arc<SnapshotRing> {
    let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(ring) = guard.as_ref() {
        if !ring.stats().stopped {
            return Arc::clone(ring);
        }
    }
    let platform = Arc::clone(platform);
    let cache = Arc::clone(cache);
    let limits = SnapshotLimits::default();
    let ring = Arc::new(SnapshotRing::start(PrefetchConfig::default(), move || {
        let mut cache = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ScreenSnapshot::capture_with_cache(&platform, &limits, &mut cache)
    }));
    *guard = Some(Arc::clone(&ring));
    ring
}

impl ScreenSeeTool {
    const NAME: &'static str = "screen.see";
}

impl ToolExecutor for ScreenSeeTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        let cache = Arc::clone(&self.ocr_cache);
        let ring = Arc::clone(&self.ring);
        boxed(async move {
            let map = args_or_fail(&args)?;
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("осмотр экрана отменён"));
            }
            let platform = shared_platform()?;
            // Один снимок вместо трёх источников порознь: модель видит, что
            // получено, чем и за сколько, и что не удалось.
            let elements = truthy(&map, "elements");
            // Окно и область снимаются только по просьбе: обход окон на
            // каждый взгляд ни к чему, а цена распознавания зависит от
            // площади — «посмотреть на окно» дешевле, чем на весь стол.
            let target = if map.contains_key("window") || map.contains_key("region") {
                let chosen = capture_target(
                    &map,
                    || platform.windows().list().map_err(|error| error.to_string()),
                    || {
                        platform
                            .windows()
                            .active()
                            .ok()
                            .flatten()
                            .map(|window| window.id)
                    },
                );
                match chosen {
                    Ok(target) => target,
                    // Просили одно окно — снимать весь экран молча нельзя:
                    // это выглядело бы как выполненная просьба.
                    Err(reason) => return Err(OperationResult::failure(reason.clone(), reason)),
                }
            } else {
                CaptureTarget::Primary
            };
            let limits = SnapshotLimits {
                elements,
                target,
                ..SnapshotLimits::default()
            };
            // Готовый снимок кольца годится, только если в нём есть всё, что
            // просили: дерево UIA кольцо не снимает, а снимает оно всегда весь
            // экран — окно или область из кольца не взять.
            if !limits.elements && limits.target == CaptureTarget::Primary {
                let ring = ensure_ring(&ring, &cache, &platform);
                if let Some(snapshot) = ring.await_fresh(RING_WAIT) {
                    return Ok(OperationResult::success(snapshot.describe()));
                }
                // Кольцо не ответило за бюджет — ждать дальше было бы
                // самообманом: снимаем сами, а кольцо погасим, чтобы
                // следующий вызов поднял его заново, а не ждал зависшее.
                ring.stop();
            }
            let mut cache = cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let snapshot = ScreenSnapshot::capture_with_cache(&platform, &limits, &mut cache);
            Ok(OperationResult::success(snapshot.describe()))
        })
    }
}

impl ContractedTool for ScreenSeeTool {
    fn contract(&self) -> ToolContract {
        contract(
            Self::NAME,
            "посмотреть, что сейчас на экране: текст, окна, мониторы; 'elements' добавит дерево UIA, \
             'window' снимет только окно (по части заголовка или 'active'), 'region' — область \
             'x,y,width,height'",
            "снимок: время, что снято, мониторы, распознанный текст, перечень окон и отчёт по источникам",
            &[("elements", false), ("window", false), ("region", false)],
            &["screen.capture"],
            RiskLevel::Low,
            true,
        )
    }

    fn describe_action(&self, _args: &str) -> String {
        "БУДЕТ снят экран (или запрошенное окно) и распознан текст".to_string()
    }
}

/// Что снимать: экран, окно или область.
///
/// Решение отделено от платформы, чтобы «какое из двух окон» можно было
/// проверить без живой машины: неоднозначность — это правило, а не вызов.
///
/// Ошибка здесь — не повод молча снять весь экран: человек (и модель) просили
/// одно окно, и полноэкранный снимок выглядел бы как выполненная просьба.
fn capture_target(
    args: &Map<String, Value>,
    windows: impl FnOnce() -> Result<Vec<ixi_platform::WindowInfo>, String>,
    active: impl FnOnce() -> Option<u64>,
) -> Result<CaptureTarget, String> {
    let window_raw = args.get("window");
    let region_raw = args.get("region");
    let window = window_raw
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|query| !query.is_empty());
    let region = region_raw
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    // Ключ есть, а значения нет — это ошибка вызова, а не просьба снять весь
    // экран: модель просила окно и должна узнать, что просьба не понята.
    if window_raw.is_some() && window.is_none() {
        return Err("«window» — это часть заголовка окна или 'active'".to_string());
    }
    if region_raw.is_some() && region.is_none() {
        return Err("«region» — это область «x,y,width,height»".to_string());
    }

    match (window, region) {
        (Some(_), Some(_)) => Err("выберите одно: 'window' или 'region'".to_string()),
        (None, Some(text)) => {
            let (x, y, width, height) = parse_region(text)?;
            Ok(CaptureTarget::Region {
                x,
                y,
                width,
                height,
            })
        }
        (None, None) => Ok(CaptureTarget::Primary),
        (Some(query), None) if query.eq_ignore_ascii_case("active") || query == "активное" => {
            active().map(CaptureTarget::Window).ok_or_else(|| {
                "активного окна нет: снимите экран целиком или назовите заголовок".to_string()
            })
        }
        (Some(query), None) => {
            let list = windows()?;
            let wanted = query.to_lowercase();
            let hits: Vec<&ixi_platform::WindowInfo> = list
                .iter()
                .filter(|window| window.visible && window.title.to_lowercase().contains(&wanted))
                .collect();
            match hits.as_slice() {
                [] => Err(format!(
                    "окно «{query}» не найдено: назовите часть заголовка или снимите экран целиком"
                )),
                [one] => Ok(CaptureTarget::Window(one.id)),
                many => {
                    let titles: Vec<&str> = many.iter().take(3).map(|w| w.title.as_str()).collect();
                    Err(format!(
                        "под «{query}» подходит окон: {}; уточните заголовок. Например: {}",
                        many.len(),
                        titles.join("; ")
                    ))
                }
            }
        }
    }
}

/// Разобрать область «x,y,width,height» в физических пикселях.
fn parse_region(text: &str) -> Result<(i32, i32, u32, u32), String> {
    let parts: Vec<&str> = text.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        return Err(format!(
            "область задаётся как x,y,width,height, а не «{text}»"
        ));
    }
    let numbers: Vec<i64> = parts
        .iter()
        .map(|part| part.parse::<i64>())
        .collect::<Result<_, _>>()
        .map_err(|_| format!("в области «{text}» не четыре числа"))?;
    let (x, y, width, height) = (numbers[0], numbers[1], numbers[2], numbers[3]);
    if width <= 0 || height <= 0 {
        return Err("ширина и высота области должны быть больше нуля".to_string());
    }
    let x = i32::try_from(x).map_err(|_| "левый край вне допустимых значений".to_string())?;
    let y = i32::try_from(y).map_err(|_| "верхний край вне допустимых значений".to_string())?;
    let width = u32::try_from(width).map_err(|_| "ширина вне допустимых значений".to_string())?;
    let height = u32::try_from(height).map_err(|_| "высота вне допустимых значений".to_string())?;
    Ok((x, y, width, height))
}

// ─── 2. поиск элемента на экране ───────────────────────────────────────────

/// Инструмент «найти элемент или текст на экране».
pub struct UiFindTool;

impl UiFindTool {
    const NAME: &'static str = "ui.find";
}

impl ToolExecutor for UiFindTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        boxed(async move {
            let map = args_or_fail(&args)?;
            let Some(text) = text_field(&map, "text") else {
                return Err(OperationResult::failure(
                    "не указано, что искать на экране",
                    "нет поля 'text'",
                ));
            };
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("поиск элемента отменён"));
            }
            let platform = shared_platform()?;
            let role = optional_text(&map, "role").map(str::to_string);

            let mut found: Vec<String> = Vec::new();
            let query = UiQuery {
                name: Some(text.to_string()),
                role: role.clone(),
                automation_id: None,
                max_results: 10,
            };
            if let Ok(nodes) = platform.uia().find(&query) {
                for node in nodes.iter().filter(|node| {
                    !node.offscreen && node.bounds.width > 0 && node.bounds.height > 0
                }) {
                    if found.len() == 5 {
                        break;
                    }
                    // Уверенность показывается затем же, чем руководствуется
                    // `ui.click`: иначе модель видит «нашла» и удивляется отказу.
                    let Some(confidence) = uia_match_confidence(&node.name, text, node.enabled)
                    else {
                        continue;
                    };
                    let x = node.bounds.x + node.bounds.width / 2;
                    let y = node.bounds.y + node.bounds.height / 2;
                    found.push(format!(
                        "UIA: роль={} имя=«{}» центр=({x}, {y}), уверенность {confidence} %",
                        node.role, node.name
                    ));
                }
                if found.len() > 1 {
                    found.push(format!(
                        "похожих: {} — клик по тексту с несколькими кандидатами не выполняется, \
                         уточните 'text' или 'role'",
                        found.len()
                    ));
                }
            }

            if found.is_empty() {
                let mut target_query = TargetQuery::text(text);
                if let Some(role) = role {
                    target_query = target_query.with_role(role);
                }
                match locate(&platform, &target_query) {
                    Ok(target) => found.push(format!(
                        "{} центр=({}, {})",
                        target.description, target.x, target.y
                    )),
                    Err(error) => {
                        return Err(OperationResult::failure(
                            format!("«{text}» не найдено на экране"),
                            error.to_string(),
                        ));
                    }
                }
            }

            Ok(OperationResult::success(found.join("\n")))
        })
    }
}

impl ContractedTool for UiFindTool {
    fn contract(&self) -> ToolContract {
        contract(
            Self::NAME,
            "найти на экране элемент/текст и вернуть его координаты (UIA, при неудаче OCR)",
            "список найденных элементов с координатами центра",
            &[("text", true), ("role", false)],
            &["uia.read"],
            RiskLevel::Low,
            true,
        )
    }

    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(map) => match text_field(&map, "text") {
                Some(text) => format!("БУДЕТ найдено на экране «{text}»"),
                None => "БУДЕТ поиск на экране (текст не указан)".to_string(),
            },
            Err(_) => "БУДЕТ поиск на экране (аргументы повреждены)".to_string(),
        }
    }
}

// ─── 3. клик ───────────────────────────────────────────────────────────────

/// Инструмент «кликнуть по элементу или координатам».
pub struct UiClickTool;

impl UiClickTool {
    const NAME: &'static str = "ui.click";
}

impl ToolExecutor for UiClickTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        boxed(async move {
            let map = args_or_fail(&args)?;
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("клик отменён до выполнения"));
            }
            let platform = shared_platform()?;
            let target = resolve_point(&platform, &map)
                .map_err(|reason| OperationResult::failure("не нашла, по чему кликнуть", reason))?;
            // Опасная цель — отказ до действия (Фаза 0, deny-by-default):
            // поле пароля, консоль, повышение привилегий.
            if target.is_blocked() {
                return Err(OperationResult::failure(
                    "клик запрещён: цель опасна",
                    target.blocked_reason.clone(),
                ));
            }
            // Низкая уверенность — не повод угадывать (§6.4): действие не
            // выполняется, а модель получает причину и может уточнить запрос.
            if !target.is_reliable() {
                return Err(OperationResult::failure(
                    "не уверена, что нашла нужный элемент — клик не выполнен",
                    format!(
                        "уверенность {} % ({}), кандидатов: {}: {}",
                        target.confidence,
                        target.strategy.as_str(),
                        target.candidates,
                        target.description
                    ),
                ));
            }
            let count = if truthy(&map, "double") { 2 } else { 1 };
            // Наблюдение «до» снимается до действия: иначе проверять нечего.
            let before = Observation::capture_quick(&platform, VERIFY_CAPTURE_LIMIT);
            click_at(&platform, target.x, target.y, count)
                .map_err(|reason| OperationResult::failure("не удалось выполнить клик", reason))?;
            let verdict = wait_for_visual_change(&platform, &before, VERIFY_TIMEOUT, VERIFY_STEP);
            Ok(verified_outcome(
                format!(
                    "клик по ({}, {}): {} (уверенность {} %)",
                    target.x, target.y, target.description, target.confidence
                ),
                verdict,
                false,
            ))
        })
    }
}

impl ContractedTool for UiClickTool {
    fn contract(&self) -> ToolContract {
        contract(
            Self::NAME,
            "кликнуть по элементу на экране: по тексту ('text') или по координатам ('x','y'); при неуверенном совпадении клик не выполняется — уточните 'text' или 'role'",
            "координаты и описание выполненного клика",
            &[
                ("text", false),
                ("role", false),
                ("x", false),
                ("y", false),
                ("double", false),
            ],
            &["input.control"],
            RiskLevel::Medium,
            false,
        )
    }

    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(map) => match (text_field(&map, "text"), number_field(&map, "x")) {
                (Some(text), _) => format!("БУДЕТ клик по «{text}»"),
                (None, Some(x)) => format!("БУДЕТ клик по координатам ({x}, ?)"),
                _ => "БУДЕТ клик (цель не указана)".to_string(),
            },
            Err(_) => "БУДЕТ клик (аргументы повреждены)".to_string(),
        }
    }
}

// ─── 4. ввод текста ────────────────────────────────────────────────────────

/// Инструмент «ввести текст».
pub struct UiTypeTool;

impl UiTypeTool {
    const NAME: &'static str = "ui.type";
}

impl ToolExecutor for UiTypeTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        boxed(async move {
            let map = args_or_fail(&args)?;
            let Some(text) = text_field(&map, "text") else {
                return Err(OperationResult::failure(
                    "не указан текст для ввода",
                    "нет поля 'text'",
                ));
            };
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("ввод текста отменён"));
            }
            let platform = shared_platform()?;

            // Запрет опасных целей (Фаза 0, deny-by-default): ввод в окно
            // консоли или повышение привилегий — не то, что модель решает.
            if let Some(verdict) = guard_active_window(&platform) {
                return Err(OperationResult::failure("ввод запрещён", verdict));
            }

            let before = Observation::capture_quick(&platform, VERIFY_CAPTURE_LIMIT);

            if let Some(into) = optional_text(&map, "into") {
                let mut query = TargetQuery::text(into);
                if let Some(role) = optional_text(&map, "role") {
                    query = query.with_role(role);
                }
                let target = locate(&platform, &query).map_err(|error| {
                    OperationResult::failure(
                        format!("не нашла поле «{into}», чтобы ввести текст"),
                        error.to_string(),
                    )
                })?;
                // Поле пароля или иное опасное поле: ввод не выполняется.
                if target.is_blocked() {
                    return Err(OperationResult::failure(
                        "ввод запрещён: поле опасно",
                        target.blocked_reason.clone(),
                    ));
                }
                click_at(&platform, target.x, target.y, 1).map_err(|reason| {
                    OperationResult::failure("не удалось войти в поле ввода", reason)
                })?;
            }

            if truthy(&map, "clear") {
                // Ctrl+A — выделить всё, Delete — стереть.
                press_chords(&platform, &[vec![0x11, 0x41], vec![0x2E]]).map_err(|reason| {
                    OperationResult::failure("не удалось очистить поле", reason)
                })?;
            }

            // Текст вставляем через буфер обмена всегда, а не посимвольно.
            // Посимвольный `SendInput` с Unicode зависит от раскладки и от
            // зажатых модификаторов: зажатый Win превращал точку в адресе в
            // панель эмодзи. Вставка не зависит ни от того, ни от другого.
            {
                let clipboard = platform.clipboard();
                let saved = clipboard.get_text().ok();
                clipboard.set_text(text).map_err(|error| {
                    OperationResult::failure(
                        "не удалось положить текст в буфер обмена",
                        error.to_string(),
                    )
                })?;
                // Ctrl+V — вставить.
                press_chords(&platform, &[vec![0x11, 0x56]]).map_err(|reason| {
                    OperationResult::failure("не удалось вставить текст", reason)
                })?;
                if let Some(saved) = saved {
                    let _ = clipboard.set_text(&saved);
                }
            }

            // Ввод подтверждается двумя независимыми способами: изменением
            // экрана и (если доступно) распознанным текстом. Совпадение хотя бы
            // одного — подтверждение; иначе честный `Partial`.
            let verdict = wait_for_visual_change(&platform, &before, VERIFY_TIMEOUT, VERIFY_STEP);
            let (ocr_confirmed, ocr_note) = typed_text_check(&platform, text);
            Ok(verified_outcome(
                format!("введено: {text}\n{ocr_note}"),
                verdict,
                ocr_confirmed == Some(true),
            ))
        })
    }
}

impl ContractedTool for UiTypeTool {
    fn contract(&self) -> ToolContract {
        contract(
            Self::NAME,
            "ввести текст в активное поле; 'into' — необязательное название поля, которое надо сначала найти и щёлкнуть; 'clear' — очистить поле перед вводом",
            "подтверждение введённого текста",
            &[("text", true), ("into", false), ("role", false), ("clear", false)],
            &["input.control"],
            RiskLevel::Medium,
            false,
        )
    }

    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(map) => match text_field(&map, "text") {
                Some(text) => format!("БУДЕТ введён текст «{text}»"),
                None => "БУДЕТ ввод текста (текст не указан)".to_string(),
            },
            Err(_) => "БУДЕТ ввод текста (аргументы повреждены)".to_string(),
        }
    }
}

// ─── 5. нажатия клавиш ─────────────────────────────────────────────────────

/// Инструмент «нажать клавиши».
pub struct UiKeysTool;

impl UiKeysTool {
    const NAME: &'static str = "ui.keys";
}

impl ToolExecutor for UiKeysTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        boxed(async move {
            let map = args_or_fail(&args)?;
            let Some(keys) = text_field(&map, "keys") else {
                return Err(OperationResult::failure(
                    "не указаны клавиши",
                    "нет поля 'keys'",
                ));
            };
            // Разбор до системного вызова: неизвестная клавиша — отказ,
            // а не «нажала что попало».
            let chords = parse_chords(keys).map_err(|reason| {
                OperationResult::failure("непонятная комбинация клавиш", reason)
            })?;
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("нажатия клавиш отменены"));
            }
            let platform = shared_platform()?;
            // Нажатия клавиш в консоли — это выполнение команды, а не ввод
            // текста: запрещаем так же, как ввод (Фаза 0, deny-by-default).
            if let Some(reason) = guard_active_window(&platform) {
                return Err(OperationResult::failure("нажатия запрещены", reason));
            }
            let before = Observation::capture_quick(&platform, VERIFY_CAPTURE_LIMIT);
            press_chords(&platform, &chords)
                .map_err(|reason| OperationResult::failure("не удалось нажать клавиши", reason))?;
            let verdict = wait_for_visual_change(&platform, &before, VERIFY_TIMEOUT, VERIFY_STEP);
            Ok(verified_outcome(format!("нажато: {keys}"), verdict, false))
        })
    }
}

impl ContractedTool for UiKeysTool {
    fn contract(&self) -> ToolContract {
        contract(
            Self::NAME,
            "нажать клавиши или комбинации: 'enter', 'tab', 'esc', 'ctrl+l', 'ctrl+a', 'f5'",
            "подтверждение нажатия",
            &[("keys", true)],
            &["input.control"],
            RiskLevel::Medium,
            false,
        )
    }

    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(map) => match text_field(&map, "keys") {
                Some(keys) => format!("БУДУТ нажаты клавиши «{keys}»"),
                None => "БУДУТ нажаты клавиши (не указаны)".to_string(),
            },
            Err(_) => "БУДУТ нажаты клавиши (аргументы повреждены)".to_string(),
        }
    }
}

// ─── 6. список окон ────────────────────────────────────────────────────────

/// Инструмент «список открытых окон».
pub struct WindowListTool;

impl WindowListTool {
    const NAME: &'static str = "window.list";
}

impl ToolExecutor for WindowListTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        boxed(async move {
            args_or_fail(&args)?;
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("перечень окон отменён"));
            }
            let platform = shared_platform()?;
            let windows = platform.windows().list().map_err(|error| {
                OperationResult::failure("не удалось перечислить окна", error.to_string())
            })?;
            // Формат строк — один на весь проект (`window_lines`), поэтому
            // `screen.see` и `window.list` не расходятся.
            Ok(OperationResult::success(window_lines(&windows).join("\n")))
        })
    }
}

impl ContractedTool for WindowListTool {
    fn contract(&self) -> ToolContract {
        contract(
            Self::NAME,
            "перечислить открытые окна с их идентификаторами, чтобы выбрать нужное",
            "строка «впереди всех: id | заголовок», затем строка «окна:» и строки «id | заголовок»",
            &[],
            &["system.observe"],
            RiskLevel::Low,
            true,
        )
    }

    fn describe_action(&self, _args: &str) -> String {
        "БУДЕТ получен список окон".to_string()
    }
}

// ─── 7. вывод окна на передний план ────────────────────────────────────────

/// Инструмент «поднять окно на передний план».
pub struct WindowFocusTool;

impl WindowFocusTool {
    const NAME: &'static str = "window.focus";
}

impl ToolExecutor for WindowFocusTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        boxed(async move {
            let map = args_or_fail(&args)?;
            let title = optional_text(&map, "title").map(clean_window_query);
            let id = number_field(&map, "id").map(|value| value as u64);
            if title.is_none() && id.is_none() {
                return Err(OperationResult::failure(
                    "не указано окно: нужен 'title' или 'id'",
                    "нет ни 'title', ни 'id'",
                ));
            }
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("подъём окна отменён"));
            }
            let platform = shared_platform()?;

            let (window_id, window_title) = match id {
                Some(id) => (id, format!("окно {id}")),
                None => {
                    let wanted = title.unwrap_or_default().to_lowercase();
                    let windows = platform.windows().list().map_err(|error| {
                        OperationResult::failure("не удалось перечислить окна", error.to_string())
                    })?;
                    let found = windows
                        .iter()
                        .filter(|window| window.visible && !window.title.trim().is_empty())
                        .find(|window| window.title.to_lowercase().contains(&wanted))
                        .ok_or_else(|| {
                            OperationResult::failure(
                                format!("окно с заголовком «{wanted}» не найдено"),
                                "window title not found",
                            )
                        })?;
                    (found.id, found.title.clone())
                }
            };

            platform.windows().focus(window_id).map_err(|error| {
                OperationResult::failure("не удалось поднять окно", error.to_string())
            })?;
            Ok(OperationResult::success(format!(
                "окно на переднем плане: {window_title}"
            )))
        })
    }
}

impl ContractedTool for WindowFocusTool {
    fn contract(&self) -> ToolContract {
        contract(
            Self::NAME,
            "вывести окно на передний план во весь экран, чтобы дальше работать в нём: по 'title' (часть заголовка) или 'id'",
            "заголовок окна, выведенного на передний план",
            &[("title", false), ("id", false)],
            &["window.control"],
            RiskLevel::Medium,
            false,
        )
    }

    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(map) => match (text_field(&map, "title"), number_field(&map, "id")) {
                (Some(title), _) => format!("БУДЕТ выведено на передний план окно «{title}»"),
                (None, Some(id)) => format!("БУДЕТ выведено на передний план окно {id}"),
                _ => "БУДЕТ выведено окно на передний план (окно не указано)".to_string(),
            },
            Err(_) => "БУДЕТ выведено окно на передний план (аргументы повреждены)".to_string(),
        }
    }
}

// ─── 7. скриншот в файл ────────────────────────────────────────────────────

/// Инструмент «снимок экрана в файл».
///
/// `screen.see` возвращает распознанный текст — его читает модель. Человеку
/// иногда нужен сам снимок: «сделай скриншот» — и файл, который можно
/// открыть или вставить в письмо. Снимок пишется в каталог данных IXI
/// (`screens`), а не куда попало: инструмент не трогает чужие каталоги.
pub struct ScreenShotTool;

impl ScreenShotTool {
    const NAME: &'static str = "screen.capture";
}

impl ToolExecutor for ScreenShotTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        boxed(async move {
            let _ = args_or_fail(&args)?;
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("снимок отменён"));
            }
            let platform = shared_platform()?;
            let capture = platform
                .screen()
                .capture(&CaptureTarget::Primary)
                .map_err(|error| {
                    OperationResult::unavailable("экран не снят", error.to_string())
                })?;
            let png = ixi_platform::encode_png(&capture).map_err(|error| {
                OperationResult::failure(
                    "не удалось закодировать снимок в PNG",
                    error.to_string(),
                )
            })?;
            let dir = ixi_platform::data_dir::data_dir().join("screens");
            std::fs::create_dir_all(&dir).map_err(|error| {
                OperationResult::failure(
                    "не удалось подготовить каталог снимков",
                    error.to_string(),
                )
            })?;
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let path = dir.join(format!("screen-{stamp}.png"));
            std::fs::write(&path, &png).map_err(|error| {
                OperationResult::failure(
                    "не удалось записать снимок",
                    error.to_string(),
                )
            })?;
            Ok(OperationResult::success(format!(
                "скриншот сохранён: {} ({}×{}, {} КБ)",
                path.display(),
                capture.width,
                capture.height,
                png.len() / 1024
            )))
        })
    }
}

impl ContractedTool for ScreenShotTool {
    fn contract(&self) -> ToolContract {
        contract(
            Self::NAME,
            "сделать снимок экрана и сохранить его файлом в каталоге данных IXI (screens)",
            "подтверждение: путь к файлу, размеры снимка и размер в килобайтах",
            &[],
            &["screen.capture"],
            RiskLevel::Low,
            true,
        )
    }

    fn describe_action(&self, _args: &str) -> String {
        "БУДЕТ снят экран и сохранён снимок в каталоге screens".to_string()
    }
}

// ─── 8. медиаклавиши ───────────────────────────────────────────────────────

/// Инструмент «управление воспроизведением».
///
/// Глобальные медиаклавиши Windows: их понимает любой плеер и браузер,
/// и они не печатают текст в чужое окно — «пауза» не может ввести
/// команду в терминал, поэтому ввод идёт без цели.
pub struct MediaControlTool;

impl MediaControlTool {
    const NAME: &'static str = "media.control";

    /// Действие → виртуальный код медиаклавиши.
    const KEYS: &[(&str, u16)] = &[
        ("play_pause", 0xB3), // VK_MEDIA_PLAY_PAUSE
        ("next", 0xB0),       // VK_MEDIA_NEXT_TRACK
        ("prev", 0xB1),       // VK_MEDIA_PREV_TRACK
        ("stop", 0xB2),       // VK_MEDIA_STOP
    ];

    /// Человекочитаемое имя действия для ответа.
    fn label(action: &str) -> String {
        match action {
            "play_pause" => "пауза или продолжить".to_string(),
            "next" => "следующий трек".to_string(),
            "prev" => "предыдущий трек".to_string(),
            "stop" => "остановить воспроизведение".to_string(),
            other => other.to_string(),
        }
    }
}

impl ToolExecutor for MediaControlTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        boxed(async move {
            let map = args_or_fail(&args)?;
            let Some(action) = text_field(&map, "action") else {
                return Err(OperationResult::failure(
                    "не указано действие воспроизведения",
                    "нет поля 'action'",
                ));
            };
            // Разбор до системного вызова: неизвестное действие — отказ,
            // а не «нажала что попало».
            let key = Self::KEYS
                .iter()
                .find(|(name, _)| *name == action)
                .map(|(_, code)| *code)
                .ok_or_else(|| {
                    OperationResult::failure(
                        "неизвестное действие воспроизведения",
                        format!(
                            "действие '{action}': есть play_pause, next, prev, stop"
                        ),
                    )
                })?;
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled(
                    "нажатие медиаклавиши отменено",
                ));
            }
            let platform = shared_platform()?;
            platform
                .input()
                .perform(&InputAction::KeyPress { key })
                .map_err(|error| {
                    OperationResult::failure(
                        "система не приняла медиаклавишу",
                        error.to_string(),
                    )
                })?;
            Ok(OperationResult::success(format!(
                "нажата медиаклавиша: {}",
                Self::label(action)
            )))
        })
    }
}

impl ContractedTool for MediaControlTool {
    fn contract(&self) -> ToolContract {
        contract(
            Self::NAME,
            "управлять воспроизведением медиаклавишей: 'play_pause', 'next', 'prev', 'stop' — \
             понимают плеер и браузер, текст никуда не вводится",
            "подтверждение нажатия медиаклавиши",
            &[("action", true)],
            &["media.control"],
            RiskLevel::Low,
            false,
        )
    }

    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(map) => match text_field(&map, "action") {
                Some(action) => {
                    format!("БУДЕТ нажата медиаклавиша: {}", Self::label(action))
                }
                None => "БУДЕТ нажата медиаклавиша (действие не указано)".to_string(),
            },
            Err(_) => "БУДЕТ нажата медиаклавиша (аргументы повреждены)".to_string(),
        }
    }
}

// ─── сборка ────────────────────────────────────────────────────────────────

/// Инструменты зрения и управления для модели: то, чем IXI «видит» экран
/// и делает что-то в уже открытом чужом приложении.
pub fn vision_contracted_tools() -> Vec<Arc<dyn ContractedTool>> {
    vec![
        Arc::new(ScreenSeeTool::default()),
        Arc::new(ScreenShotTool),
        Arc::new(MediaControlTool),
        Arc::new(UiFindTool),
        Arc::new(UiClickTool),
        Arc::new(UiTypeTool),
        Arc::new(UiKeysTool),
        Arc::new(WindowListTool),
        Arc::new(WindowFocusTool),
    ]
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use ixi_core::result::OperationStatus;
    use std::time::Instant;

    use crate::verify::Changes;

    /// Верхняя граница времени на одну проверку.
    const LIMIT: Duration = Duration::from_secs(5);

    /// Системный вызов в тесте недопустим: проверяем только отказы,
    /// которые случаются до обращения к платформе.
    fn refuse(name: &str, args: &str) -> String {
        let tool: Arc<dyn ContractedTool> = if name == "media.control" {
            Arc::new(MediaControlTool)
        } else {
            Arc::new(ScreenShotTool)
        };
        let executor: &dyn ToolExecutor = tool.as_ref();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("однопоточный рантайм");
        let error = runtime
            .block_on(executor.execute(args, &CancellationToken::new()));
        assert_eq!(
            error.status,
            OperationStatus::Fail,
            "ожидается отказ до системного вызова, получено: {error:?}"
        );
        format!(
            "{}: {}",
            error.user_message.as_deref().unwrap_or(""),
            error.technical_reason.as_deref().unwrap_or("")
        )
    }

    #[test]
    fn media_control_refuses_unknown_action_before_touching_the_system() {
        let refusal = refuse(
            "media.control",
            r#"{"action": "rewind"}"#,
        );
        assert!(
            refusal.contains("неизвестное действие") && refusal.contains("rewind"),
            "{refusal}"
        );
        assert!(refusal.contains("play_pause"), "должен назвать возможное: {refusal}");
    }

    #[test]
    fn media_control_refuses_missing_action() {
        let refusal = refuse("media.control", "{}");
        assert!(refusal.contains("не указано действие"), "{refusal}");
    }

    #[test]
    fn media_control_declares_only_media_permission() {
        let tool = MediaControlTool;
        let contract = tool.contract();
        assert_eq!(contract.name, "media.control");
        assert_eq!(contract.permissions, ["media.control"]);
        assert_eq!(contract.risk, RiskLevel::Low);
        assert!(!contract.external_output, "клавиша ничего не читает извне");
    }

    #[test]
    fn screenshot_tool_declares_where_it_writes() {
        let tool = ScreenShotTool;
        let contract = tool.contract();
        assert_eq!(contract.name, "screen.capture");
        // Пиксели экрана — внешний контент: их результат не может вести
        // к опасному действию без подтверждения.
        assert!(contract.external_output);
        // Запись идёт только в каталог данных IXI, отдельного разрешения
        // на чужие файлы инструмент не просит.
        assert_eq!(contract.permissions, ["screen.capture"]);
        // Описание действия честно называет каталог.
        assert!(tool.describe_action("{}").contains("screens"));
    }

    #[test]
    fn vision_tools_have_unique_names_and_declare_permissions() {
        let started = Instant::now();
        let tools = vision_contracted_tools();
        let mut names: Vec<String> = tools.iter().map(|tool| tool.contract().name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), tools.len());
        assert_eq!(vision_contracted_tools().len(), 9);
        for tool in &tools {
            let contract = tool.contract();
            assert!(
                !contract.permissions.is_empty(),
                "{} без разрешений",
                contract.name
            );
            assert!(
                contract
                    .permissions
                    .iter()
                    .all(|permission| VISION_PERMISSIONS.contains(&permission.as_str())),
                "{} требует разрешение вне списка",
                contract.name
            );
        }
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn chords_are_parsed_or_rejected_before_touching_the_system() {
        let started = Instant::now();
        assert_eq!(parse_chords("enter").unwrap(), vec![vec![0x0D]]);
        assert_eq!(parse_chords("ctrl+l").unwrap(), vec![vec![0x11, 0x4C]]);
        assert_eq!(
            parse_chords("ctrl+a, enter").unwrap(),
            vec![vec![0x11, 0x41], vec![0x0D]]
        );
        assert!(parse_chords("кнопка-которой-нет").is_err());
        assert!(parse_chords("   ").is_err());
        assert!(started.elapsed() < LIMIT);
    }

    /// Регрессия: комбинации, открывающие системные панели, запрещены.
    ///
    /// `Win+точка` открывает панель эмодзи Windows 11, `Win+пробел` — поиск,
    /// `Win+E` — проводник. Для работы в чужом приложении они не нужны, а
    /// вред реальный: вместо результатов поиска пользователь получает панель
    /// эмодзи. Отсекаются до нажатия, с понятным объяснением модели.
    #[test]
    fn system_combinations_with_the_windows_key_are_refused() {
        let started = Instant::now();
        for forbidden in [
            "win+.",
            "win+точка",
            "win+;",
            "win+space",
            "win+пробел",
            "win+e",
        ] {
            let error =
                parse_chords(forbidden).expect_err("системная комбинация должна быть отвергнута");
            assert!(
                error.contains("запрещена"),
                "{forbidden}: ожидался отказ с объяснением, получено {error}"
            );
        }
        // Обычные сочетания с Win (например, Win+Shift+S) остаются рабочими.
        assert!(parse_chords("win+shift+s").is_ok());
        assert!(started.elapsed() < LIMIT);
    }

    /// Знаки препинания распознаются: иначе запрет не срабатывает.
    #[test]
    fn punctuation_keys_are_recognised() {
        let started = Instant::now();
        assert_eq!(virtual_key("."), Some(0xBE));
        assert_eq!(virtual_key("точка"), Some(0xBE));
        assert_eq!(virtual_key(";"), Some(0xBA));
        assert_eq!(virtual_key("пробел"), Some(0x20));
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn named_keys_cover_navigation_and_function_rows() {
        let started = Instant::now();
        assert_eq!(virtual_key("Esc"), Some(0x1B));
        assert_eq!(virtual_key("F5"), Some(0x74));
        assert_eq!(virtual_key("a"), Some(0x41));
        assert_eq!(virtual_key("7"), Some(0x37));
        assert_eq!(virtual_key("не-клавиша"), None);
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn unconfirmed_action_is_partial_not_success() {
        let started = Instant::now();
        let unchanged =
            verified_outcome("клик по (1, 2)".to_string(), Verification::Unchanged, false);
        assert_eq!(unchanged.status, OperationStatus::Partial);
        assert!(unchanged
            .data
            .as_deref()
            .is_some_and(|text| text.contains("не видно")));
        assert!(unchanged.partial_info.is_some());

        let unknown = verified_outcome(
            "клик по (1, 2)".to_string(),
            Verification::Unknown("нет данных".to_string()),
            false,
        );
        assert_eq!(unknown.status, OperationStatus::Partial);

        let changed = verified_outcome(
            "клик по (1, 2)".to_string(),
            Verification::Changed(Changes {
                pixels: true,
                ..Changes::default()
            }),
            false,
        );
        assert_eq!(changed.status, OperationStatus::Ok);

        // Подтверждение распознаванием считается успехом даже без изменения
        // пикселей: это независимое наблюдение.
        let by_ocr = verified_outcome("введено: текст".to_string(), Verification::Unchanged, true);
        assert_eq!(by_ocr.status, OperationStatus::Ok);
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn ocr_normalization_unifies_case_spacing_and_yo() {
        let started = Instant::now();
        assert_eq!(
            normalize_for_ocr("  Привёт   МИР "),
            normalize_for_ocr("привет мир")
        );
        assert!(normalize_for_ocr("  \n\t ").is_empty());
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn verification_note_never_promises_more_than_observed() {
        let started = Instant::now();
        let changed = Verification::Changed(Changes {
            window: true,
            ..Changes::default()
        });
        assert!(verification_note(&changed).contains("изменилось: окно"));
        assert!(verification_note(&Verification::Unchanged).contains("не видно"));
        assert!(
            verification_note(&Verification::Unknown("нет снимка".into()))
                .contains("не установлен")
        );
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn optional_arguments_accept_numbers_and_russian_booleans() {
        let started = Instant::now();
        let map: Map<String, Value> =
            parse_args(r#"{"x":"640","y":480,"clear":"да","double":true}"#).expect("аргументы");
        assert_eq!(number_field(&map, "x"), Some(640));
        assert_eq!(number_field(&map, "y"), Some(480));
        assert!(truthy(&map, "clear"));
        assert!(truthy(&map, "double"));
        assert!(!truthy(&map, "missing"));
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn window_lines_from_the_list_are_cleaned_to_a_title() {
        let started = Instant::now();
        // Строку из window.list модель передаёт в window.focus целиком.
        assert_eq!(
            clean_window_query("1312750 | GitHub - Google Chrome"),
            "GitHub - Google Chrome"
        );
        assert_eq!(
            clean_window_query("впереди всех: 1312750 | GitHub - Google Chrome"),
            "GitHub - Google Chrome"
        );
        // Настоящий заголовок с «|» не портится: впереди не только цифры.
        assert_eq!(
            clean_window_query("file.txt | Заметки — Блокнот"),
            "file.txt | Заметки — Блокнот"
        );
        assert_eq!(clean_window_query("  OpenCode  "), "OpenCode");
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn placeholder_values_do_not_become_targets() {
        let started = Instant::now();
        // Живой прогон: модель «включала» необязательное поле, повторяя его имя
        // (`"into": "into"`), и ввод проваливался на поиске поля, которого нет.
        let map: Map<String, Value> =
            parse_args(r#"{"text":"адрес","into":"into","role":"role","clear":"clear"}"#)
                .expect("аргументы");
        assert_eq!(text_field(&map, "text"), Some("адрес"));
        assert_eq!(
            optional_text(&map, "into"),
            None,
            "«into» — заглушка, а не цель"
        );
        assert_eq!(
            optional_text(&map, "role"),
            None,
            "«role» — заглушка, а не роль"
        );
        assert!(truthy(&map, "clear"), "«clear» включает флаг");
        // Настоящее значение остаётся целью, а не отбрасывается вместе с заглушками.
        let real: Map<String, Value> = parse_args(r#"{"into":"Поиск"}"#).expect("аргументы");
        assert_eq!(optional_text(&real, "into"), Some("Поиск"));
        assert!(!truthy(&real, "clear"));
        assert!(started.elapsed() < LIMIT);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unknown_key_is_rejected_without_performing_input() {
        let started = Instant::now();
        let bounded = tokio::time::timeout(LIMIT, async {
            let outcome = UiKeysTool
                .execute(r#"{"keys":"такой-клавиши-нет"}"#, &CancellationToken::new())
                .await;
            assert_eq!(outcome.status, OperationStatus::Fail);
            assert!(outcome
                .user_message
                .as_deref()
                .unwrap_or_default()
                .contains("непонятная комбинация"));
        })
        .await;
        bounded.expect("верхняя граница времени");
        assert!(started.elapsed() < LIMIT);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn click_without_a_target_is_rejected_before_input() {
        let started = Instant::now();
        let bounded = tokio::time::timeout(LIMIT, async {
            let outcome = UiClickTool.execute("{}", &CancellationToken::new()).await;
            assert_eq!(outcome.status, OperationStatus::Fail);
        })
        .await;
        bounded.expect("верхняя граница времени");
        assert!(started.elapsed() < LIMIT);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_call_reports_cancellation_without_action() {
        let started = Instant::now();
        let bounded = tokio::time::timeout(LIMIT, async {
            let cancel = CancellationToken::new();
            cancel.cancel();
            let outcome = UiTypeTool.execute(r#"{"text":"проверка"}"#, &cancel).await;
            assert_eq!(outcome.status, OperationStatus::Cancelled);
        })
        .await;
        bounded.expect("верхняя граница времени");
        assert!(started.elapsed() < LIMIT);
    }

    // ─── что снимать: экран, окно или область ──────────────────────────────

    fn some_window(id: u64, title: &str) -> ixi_platform::WindowInfo {
        ixi_platform::WindowInfo {
            id,
            title: title.to_string(),
            process_id: None,
            visible: true,
            active: false,
        }
    }

    fn with(pairs: &[(&str, Value)]) -> Map<String, Value> {
        let mut map = Map::new();
        for (key, value) in pairs {
            map.insert((*key).to_string(), value.clone());
        }
        map
    }

    fn words(pairs: &[(&str, &str)]) -> Map<String, Value> {
        let owned: Vec<(&str, Value)> = pairs
            .iter()
            .map(|(key, value)| (*key, Value::String((*value).to_string())))
            .collect();
        with(&owned)
    }

    /// Обычный взгляд — весь экран, и список окон для него не нужен.
    #[test]
    fn a_plain_look_captures_the_screen() {
        let target = capture_target(
            &words(&[]),
            || panic!("список окон не нужен"),
            || panic!("активное окно не нужно"),
        )
        .expect("экран");
        assert_eq!(target, CaptureTarget::Primary);
    }

    /// Окно находится по части заголовка, без точного совпадения и без учёта
    /// регистра: человек не помнит заголовок дословно.
    #[test]
    fn a_named_window_is_captured_by_part_of_its_title() {
        let target = capture_target(
            &words(&[("window", "блокнот")]),
            || {
                Ok(vec![
                    some_window(3, "Проводник"),
                    some_window(7, "Безымянный — Блокнот"),
                ])
            },
            || None,
        )
        .expect("окно найдено");
        assert_eq!(target, CaptureTarget::Window(7));
    }

    /// Два окна под один запрос — это вопрос, а не выбор за человека.
    #[test]
    fn an_ambiguous_title_asks_to_narrow_it() {
        let error = capture_target(
            &words(&[("window", "chrome")]),
            || {
                Ok(vec![
                    some_window(1, "Chrome — почта"),
                    some_window(2, "Chrome — новости"),
                ])
            },
            || None,
        )
        .expect_err("два окна");
        assert!(error.contains("уточните"), "непонятно: {error}");
        assert!(error.contains("2"), "число не названо: {error}");
    }

    /// Ненайденное окно называется окном, а не молчаливым снимком экрана.
    #[test]
    fn a_window_that_is_not_there_is_named() {
        let error = capture_target(
            &words(&[("window", "калькулятор")]),
            || Ok(vec![some_window(1, "Блокнот")]),
            || None,
        )
        .expect_err("окна нет");
        assert!(error.contains("не найдено"), "непонятно: {error}");
    }

    /// Скрытое окно — не цель: его не видно, и снимать его незачем.
    #[test]
    fn a_hidden_window_is_not_a_target() {
        let mut hidden = some_window(5, "Блокнот");
        hidden.visible = false;
        let error = capture_target(
            &words(&[("window", "блокнот")]),
            || Ok(vec![hidden]),
            || None,
        )
        .expect_err("окно скрыто");
        assert!(error.contains("не найдено"), "непонятно: {error}");
    }

    /// «Активное окно» — то, в котором человек работает прямо сейчас.
    #[test]
    fn the_active_window_is_captured_when_asked() {
        let target = capture_target(
            &words(&[("window", "active")]),
            || Ok(vec![some_window(1, "Блокнот")]),
            || Some(9),
        )
        .expect("активное окно");
        assert_eq!(target, CaptureTarget::Window(9));
    }

    /// Активного окна может не быть — тогда честная ошибка, а не весь экран.
    #[test]
    fn no_active_window_is_said_out_loud() {
        let error = capture_target(&words(&[("window", "active")]), || Ok(Vec::new()), || None)
            .expect_err("активного нет");
        assert!(error.contains("активного окна нет"), "непонятно: {error}");
    }

    /// Область задаётся четырьмя числами в физических пикселях.
    #[test]
    fn a_region_is_captured_in_pixels() {
        let target = capture_target(
            &words(&[("region", "100, 50, 800, 600")]),
            || panic!("список окон не нужен"),
            || panic!("активное окно не нужно"),
        )
        .expect("область");
        assert_eq!(
            target,
            CaptureTarget::Region {
                x: 100,
                y: 50,
                width: 800,
                height: 600
            }
        );
    }

    /// Не четыре числа — ошибка с форматом, а не «снимем как поняли».
    #[test]
    fn a_region_that_is_not_four_numbers_is_refused() {
        let error = capture_target(
            &words(&[("region", "100,50,800")]),
            || Ok(Vec::new()),
            || None,
        )
        .expect_err("три числа");
        assert!(error.contains("x,y,width,height"), "непонятно: {error}");
    }

    /// Область без площади — не область.
    #[test]
    fn a_region_without_area_is_refused() {
        let error = capture_target(
            &words(&[("region", "10,10,0,100")]),
            || Ok(Vec::new()),
            || None,
        )
        .expect_err("нулевая ширина");
        assert!(error.contains("больше нуля"), "непонятно: {error}");
    }

    /// Две цели сразу — неоднозначность, которую нельзя разрешить за модель.
    #[test]
    fn two_targets_at_once_are_refused() {
        let error = capture_target(
            &words(&[("window", "блокнот"), ("region", "0,0,100,100")]),
            || Ok(vec![some_window(1, "Блокнот")]),
            || None,
        )
        .expect_err("две цели");
        assert!(error.contains("выберите одно"), "непонятно: {error}");
    }

    /// Ключ без значения — ошибка вызова: просили окно, значит окно.
    #[test]
    fn a_key_without_a_value_is_not_a_silent_full_screen() {
        let error = capture_target(
            &with(&[("window", Value::Bool(true))]),
            || Ok(Vec::new()),
            || None,
        )
        .expect_err("значение не строка");
        assert!(error.contains("заголовка окна"), "непонятно: {error}");
    }
}
