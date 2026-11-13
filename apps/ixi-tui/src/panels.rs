//! Панели терминала: человекочитаемая подпись к ответу ядра.
//!
//! Ничего не додумывается: если поля нет — оно не печатается как ноль или
//! «нет данных» с выдуманным смыслом, а просто отсутствует. Незнакомая
//! команда показывается структурой JSON: лучше сырой ответ, чем красивая
//! выдумка.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

/// Сколько записей показывать в длинных списках.
const SHOW: usize = 40;

/// Подпись к ответу команды `method`.
pub(crate) fn format(method: &str, value: &Value) -> String {
    match method {
        "system_processes" => processes(value),
        "system_windows" => windows(value),
        "system_services" => services(value),
        "filesystem_roots" => roots(value),
        "filesystem_search" => files(value),
        "memory_entries" => memory(value),
        "events" => events(value),
        "errors_recent" => errors(value),
        "tasks" => tasks(value),
        "macro_list" => macros(value),
        "evolution_schedule_list" => schedules(value),
        "permission_pending" => permissions(value),
        "health" => health(value),
        "voice_settings" => flat_object("voice_settings", value),
        "guard_metrics" => flat_object("guard_metrics", value),
        "telemetry" => flat_object("telemetry", value),
        "system_state" => state(value),
        _ => generic(method, value),
    }
}

fn processes(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("system_processes", value);
    };
    let mut items: Vec<&Value> = items.iter().collect();
    // Тяжёлые процессы первыми: человек ищет виновника памяти, а не алфавит.
    items.sort_by_key(|item| std::cmp::Reverse(number(item, "memory_bytes").unwrap_or(0)));
    let mut lines = vec![format!(
        "процессы: {} (первые {} по памяти)",
        items.len(),
        items.len().min(SHOW)
    )];
    for item in items.iter().take(SHOW) {
        let pid = number(item, "pid").unwrap_or(0);
        let name = string(item, "name").unwrap_or_else(|| "без имени".to_string());
        let memory = number(item, "memory_bytes")
            .map(memory_label)
            .unwrap_or_else(|| "память неизвестна".to_string());
        lines.push(format!("{pid:>7}  {name}  {memory}"));
    }
    clipped(lines, items.len())
}

fn windows(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("system_windows", value);
    };
    let mut lines = vec![format!("окна: {}", items.len())];
    for item in items.iter().take(SHOW) {
        let mark = if flag(item, "active").unwrap_or(false) {
            "*"
        } else {
            " "
        };
        let id = number(item, "id").unwrap_or(0);
        let pid = number(item, "process_id")
            .map(|pid| format!(" · pid {pid}"))
            .unwrap_or_default();
        let title = string(item, "title").unwrap_or_else(|| "без заголовка".to_string());
        let visible = if flag(item, "visible").unwrap_or(true) {
            ""
        } else {
            " (скрыто)"
        };
        lines.push(format!("{mark} {id} · {title}{pid}{visible}"));
    }
    clipped(lines, items.len())
}

fn services(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("system_services", value);
    };
    let mut lines = vec![format!("службы: {}", items.len())];
    for item in items.iter().take(SHOW) {
        let state = string(item, "state").unwrap_or_else(|| "состояние неизвестно".to_string());
        let mark = if flag(item, "active").unwrap_or(false) {
            "работает"
        } else {
            "остановлена"
        };
        let unit = string(item, "unit").unwrap_or_else(|| "без имени".to_string());
        lines.push(format!("[{mark}] {unit} — {state}"));
    }
    clipped(lines, items.len())
}

fn roots(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("filesystem_roots", value);
    };
    if items.is_empty() {
        return "корни файлового индекса: ни одного не разрешено".to_string();
    }
    let mut lines = vec![format!("корни файлового индекса: {}", items.len())];
    for item in items.iter().take(SHOW) {
        let path = string(item, "path").unwrap_or_else(|| "путь не назван".to_string());
        let mark = if flag(item, "enabled").unwrap_or(false) {
            "включён"
        } else {
            "выключен"
        };
        lines.push(format!("{path} — {mark}"));
    }
    clipped(lines, items.len())
}

fn files(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("filesystem_search", value);
    };
    if items.is_empty() {
        return "файлы: ничего не найдено в разрешённых корнях".to_string();
    }
    let mut lines = vec![format!("файлы: {}", items.len())];
    for item in items.iter().take(SHOW) {
        let name = string(item, "name").unwrap_or_else(|| "без имени".to_string());
        let size = number(item, "size_bytes")
            .map(memory_label)
            .unwrap_or_else(|| "размер неизвестен".to_string());
        let path = string(item, "path").unwrap_or_default();
        lines.push(format!("{name} · {size}\n{path}"));
    }
    clipped(lines, items.len())
}

fn memory(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("memory_entries", value);
    };
    if items.is_empty() {
        return "память: записей нет (или фильтр ничего не нашёл)".to_string();
    }
    let mut lines = vec![format!("память: записей {}", items.len())];
    for item in items.iter().take(SHOW) {
        let id = number(item, "id").unwrap_or(0);
        let category = string(item, "category").unwrap_or_else(|| "без категории".to_string());
        let key = string(item, "key").unwrap_or_default();
        let value = string(item, "value").unwrap_or_default();
        let disabled = if flag(item, "disabled").unwrap_or(false) {
            " (отключена)"
        } else {
            ""
        };
        lines.push(format!("[{id}] {category}: {key} = {value}{disabled}"));
    }
    clipped(lines, items.len())
}

fn events(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("events", value);
    };
    let mut lines = vec![format!("события: {}", items.len())];
    // Ядро отдаёт новые сверху; в ленте читаются сверху вниз по времени.
    let mut items: Vec<&Value> = items.iter().collect();
    items.sort_by_key(|item| number(item, "id").unwrap_or(0));
    for item in items.iter().take(SHOW) {
        let id = number(item, "id").unwrap_or(0);
        let level = string(item, "level").unwrap_or_else(|| "info".to_string());
        let source = string(item, "source").unwrap_or_default();
        let kind = string(item, "kind").unwrap_or_default();
        let message = string(item, "message").unwrap_or_default();
        let when = number(item, "timestamp_ms")
            .map(|ms| format!("{} · ", ago(ms)))
            .unwrap_or_default();
        lines.push(format!("#{id} {when}{level} {source}/{kind}: {message}"));
    }
    clipped(lines, items.len())
}

fn errors(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("errors_recent", value);
    };
    if items.is_empty() {
        return "ошибки запросов: записи нет".to_string();
    }
    let mut lines = vec![format!("ошибки запросов: {}", items.len())];
    for item in items.iter().take(SHOW) {
        let summary = string(item, "summary").unwrap_or_else(|| "без описания".to_string());
        let count = number(item, "count").unwrap_or(0);
        let last = number(item, "last_ms")
            .map(|ms| format!(", последний раз {}", ago(ms)))
            .unwrap_or_default();
        lines.push(format!("{summary} — раз: {count}{last}"));
    }
    clipped(lines, items.len())
}

fn tasks(value: &Value) -> String {
    let Some(object) = value.as_object() else {
        return generic("tasks", value);
    };
    let items = object
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut lines = vec![format!("задачи: {}", items.len())];
    for item in items.iter().take(SHOW) {
        let state = string(item, "state").unwrap_or_else(|| "статус неизвестен".to_string());
        let title = string(item, "title").unwrap_or_else(|| "без описания".to_string());
        let priority = string(item, "priority").unwrap_or_default();
        let priority = if priority.is_empty() {
            String::new()
        } else {
            format!(" · приоритет {priority}")
        };
        lines.push(format!("[{state}] {title}{priority}"));
    }
    if let Some(note) = object.get("note").and_then(Value::as_str) {
        if !note.trim().is_empty() {
            lines.push(note.to_string());
        }
    }
    clipped(lines, items.len())
}

fn macros(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("macro_list", value);
    };
    if items.is_empty() {
        return "макросы: ни одного не сохранено".to_string();
    }
    let mut lines = vec![format!("макросы: {}", items.len())];
    for item in items.iter().take(SHOW) {
        let id = string(item, "id").unwrap_or_default();
        let name = string(item, "name").unwrap_or_else(|| "без названия".to_string());
        let enabled = if flag(item, "enabled").unwrap_or(false) {
            "включён"
        } else {
            "выключен"
        };
        let steps = item
            .get("steps")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        lines.push(format!("[{id}] {name} — {enabled}, шагов: {steps}"));
    }
    clipped(lines, items.len())
}

fn schedules(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("evolution_schedule_list", value);
    };
    if items.is_empty() {
        return "расписания: черновиков нет".to_string();
    }
    let mut lines = vec![format!("расписания: {}", items.len())];
    for item in items.iter().take(SHOW) {
        let id = string(item, "id").unwrap_or_default();
        let name = string(item, "name").unwrap_or_else(|| "без названия".to_string());
        let enabled = if flag(item, "enabled").unwrap_or(false) {
            "включено"
        } else {
            "выключено"
        };
        let next = number(item, "nextRunMs")
            .map(|ms| format!(", следующее {}", ago(ms).replace(" назад", "")))
            .unwrap_or_else(|| ", следующее не назначено".to_string());
        let runs = number(item, "runCount").unwrap_or(0);
        let failed = number(item, "failCount").unwrap_or(0);
        let paused = string(item, "pausedReason")
            .map(|reason| format!(" · пауза: {reason}"))
            .unwrap_or_default();
        lines.push(format!(
            "[{id}] {name} — {enabled}{next}, запусков: {runs}, ошибок: {failed}{paused}"
        ));
    }
    clipped(lines, items.len())
}

/// Строка одного запроса подтверждения: номер, действие, риск, источник.
///
/// Общая для панели `/permissions` и для живой подсказки во время диалога:
/// один формат — одно прочтение.
pub(crate) fn confirmation_line(item: &Value) -> Option<(i64, String)> {
    let id = number(item, "id")?;
    let action = string(item, "action").unwrap_or_else(|| "действие не названо".to_string());
    let risk = string(item, "risk").unwrap_or_else(|| "риск неизвестен".to_string());
    let description = string(item, "description").unwrap_or_default();
    let provenance = string(item, "provenance").unwrap_or_default();
    let mut line = format!("подтверждение #{id}: {action} · риск {risk}");
    if !provenance.is_empty() {
        line.push_str(&format!(" · источник {provenance}"));
    }
    if !description.is_empty() {
        line.push('\n');
        line.push_str(&description);
    }
    Some((id, line))
}

fn permissions(value: &Value) -> String {
    let Some(items) = value.as_array() else {
        return generic("permission_pending", value);
    };
    if items.is_empty() {
        return "подтверждений не ждёт: очередь пуста".to_string();
    }
    let mut lines = vec![format!("ждут подтверждения: {}", items.len())];
    for item in items.iter().take(SHOW) {
        let id = number(item, "id").unwrap_or(0);
        let action = string(item, "action").unwrap_or_else(|| "действие не названо".to_string());
        let risk = string(item, "risk").unwrap_or_default();
        let provenance = string(item, "provenance").unwrap_or_default();
        let description = string(item, "description").unwrap_or_default();
        lines.push(format!(
            "[{id}] {action} · риск {risk} · источник {provenance}\n{description}"
        ));
    }
    clipped(lines, items.len())
}

fn health(value: &Value) -> String {
    let Some(components) = value.get("components").and_then(Value::as_array) else {
        return generic("health", value);
    };
    let mut lines = vec![format!("компоненты: {}", components.len())];
    for component in components.iter().take(SHOW) {
        let name = string(component, "name").unwrap_or_else(|| "без имени".to_string());
        let verdict =
            string(component, "verdict").unwrap_or_else(|| "вердикт неизвестен".to_string());
        let detail = string(component, "detail").unwrap_or_default();
        let fix = string(component, "fix")
            .map(|fix| format!("\n  что сделать: {fix}"))
            .unwrap_or_default();
        lines.push(format!("[{verdict}] {name}: {detail}{fix}"));
    }
    clipped(lines, components.len())
}

fn state(value: &Value) -> String {
    let core = string(value, "status").or_else(|| value.pointer("/core/status").and_then(as_text));
    let core = core.unwrap_or_else(|| "неизвестно".to_string());
    let profile = string(value, "profile").unwrap_or_else(|| "неизвестен".to_string());
    let model = value
        .pointer("/ai/model")
        .and_then(as_text)
        .unwrap_or_else(|| "не названа".to_string());
    let vram = value
        .pointer("/ai/vramState")
        .and_then(as_text)
        .unwrap_or_else(|| "неизвестно".to_string());
    let vram_mb = value.pointer("/ai/vramMb").and_then(Value::as_u64);
    let vram = match vram_mb {
        Some(mb) => format!("{vram}, {mb} МиБ"),
        None => vram,
    };
    format!("ядро: {core}\nпрофиль: {profile}\nмодель: {model}\nVRAM: {vram}")
}

/// Плоский объект: настройки и метрики без вложенных структур.
///
/// Строки обрезаются: длинная подсказка голоса не должна занимать весь экран.
fn flat_object(label: &str, value: &Value) -> String {
    let Some(object) = value.as_object() else {
        return generic(label, value);
    };
    let lines: Vec<String> = object
        .iter()
        .filter_map(|(key, value)| match value {
            Value::Null => None,
            Value::String(text) if text.trim().is_empty() => None,
            Value::Array(items) => Some(format!("{key}: {} элементов", items.len())),
            Value::Object(_) => None,
            Value::String(text) => Some(format!("{key}: {}", clip(text, 90))),
            other => Some(format!("{key}: {}", scalar(other))),
        })
        .collect();
    if lines.is_empty() {
        format!("{label}: пустой ответ")
    } else {
        lines.join("\n")
    }
}

/// Незнакомая команда: честная структура вместо выдуманной подписи.
fn generic(method: &str, value: &Value) -> String {
    let head = if method.is_empty() {
        String::new()
    } else {
        format!("{method}: ")
    };
    match value {
        Value::Null => format!("{head}пусто"),
        Value::Array(items) => {
            if items.is_empty() {
                return format!("{head}пусто");
            }
            let mut lines = vec![format!("{head}{} записей", items.len())];
            for item in items.iter().take(SHOW) {
                lines.push(match item {
                    Value::Object(object) => object_line(object),
                    other => scalar(other),
                });
            }
            clipped(lines, items.len())
        }
        Value::Object(object) => {
            let mut lines = Vec::new();
            for (key, value) in object {
                match value {
                    Value::Array(items) => lines.push(format!("{key}: {} записей", items.len())),
                    Value::Object(nested) => lines.push(format!("{key}: {}", object_line(nested))),
                    other => lines.push(format!("{key}: {}", scalar(other))),
                }
            }
            if lines.is_empty() {
                format!("{head}пусто")
            } else {
                let mut text = format!("{head}\n");
                text.push_str(&lines.join("\n"));
                text
            }
        }
        other => format!("{head}{}", scalar(other)),
    }
}

fn object_line(object: &Map<String, Value>) -> String {
    let mut parts = Vec::new();
    for (key, value) in object {
        if value.is_null() {
            continue;
        }
        let rendered = match value {
            Value::Array(items) => format!("{} элементов", items.len()),
            Value::Object(nested) => format!("{{{} полей}}", nested.len()),
            other => clip(&scalar(other), 80),
        };
        parts.push(format!("{key}={rendered}"));
    }
    if parts.is_empty() {
        "{}".to_string()
    } else {
        parts.join(" · ")
    }
}

/// Строковое поле; имена проверяются в camelCase и snake_case.
fn string(value: &Value, name: &str) -> Option<String> {
    field(value, name).and_then(as_text)
}

fn number(value: &Value, name: &str) -> Option<i64> {
    field(value, name).and_then(|value| match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_u64().map(|n| n as i64)),
        Value::String(text) => text.parse().ok(),
        _ => None,
    })
}

fn flag(value: &Value, name: &str) -> Option<bool> {
    field(value, name).and_then(Value::as_bool)
}

fn field<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    let object = value.as_object()?;
    object
        .get(name)
        .or_else(|| object.get(&camel_to_snake(name)))
        .or_else(|| object.get(&snake_to_camel(name)))
}

fn as_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
        Value::String(_) | Value::Null => None,
        other => Some(scalar(other)),
    }
}

fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn camel_to_snake(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for character in name.chars() {
        if character.is_ascii_uppercase() {
            out.push('_');
            out.push(character.to_ascii_lowercase());
        } else {
            out.push(character);
        }
    }
    out
}

fn snake_to_camel(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for character in name.chars() {
        if character == '_' {
            upper = true;
        } else if upper {
            out.push(character.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(character);
        }
    }
    out
}

fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(limit).collect();
    clipped.push('…');
    clipped
}

fn clipped(mut lines: Vec<String>, total: usize) -> String {
    if total > SHOW {
        lines.push(format!("… ещё {}", total - SHOW));
    }
    lines.join("\n")
}

fn memory_label(bytes: i64) -> String {
    const MIB: i64 = 1024 * 1024;
    const GIB: i64 = 1024 * MIB;
    if bytes >= GIB {
        format!("{:.1} ГиБ", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{} МиБ", bytes / MIB)
    } else if bytes > 0 {
        format!("{bytes} Б")
    } else {
        "0 МиБ".to_string()
    }
}

/// Время Unix ms относительно «сейчас» — без часового пояса, честно.
pub(crate) fn ago(ms: i64) -> String {
    if ms <= 0 {
        return "время неизвестно".to_string();
    }
    let now = now_ms();
    let delta = now.saturating_sub(ms);
    if delta < 0 {
        // Время в будущем: не выдаём «−5 с назад», называем как есть.
        return format!("через {} с", (-delta) / 1000);
    }
    let seconds = delta / 1000;
    if seconds < 5 {
        "только что".to_string()
    } else if seconds < 60 {
        format!("{seconds} с назад")
    } else if seconds < 3600 {
        format!("{} мин назад", seconds / 60)
    } else if seconds < 86_400 {
        format!("{} ч назад", seconds / 3600)
    } else {
        format!("{} дн назад", seconds / 86_400)
    }
}

/// Текущее время в Unix ms.
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Разобрать одно событие ядра для живой ленты.
///
/// Возвращает `id`, время в Unix ms, признак ошибки и готовую строку.
/// Событие без `id` пропускается: без него нельзя понять, что уже показано,
/// а что новое, и лента начала бы повторяться.
pub(crate) fn event_fields(event: &Value) -> Option<(i64, i64, bool, String)> {
    let id = number(event, "id")?;
    let timestamp = number(event, "timestamp_ms").unwrap_or(0);
    let level = string(event, "level").unwrap_or_else(|| "info".to_string());
    let source = string(event, "source").unwrap_or_default();
    let kind = string(event, "kind").unwrap_or_default();
    let message = string(event, "message").unwrap_or_default();
    let is_error = level.eq_ignore_ascii_case("error");
    let when = if timestamp > 0 {
        format!(" · {}", ago(timestamp))
    } else {
        String::new()
    };
    let origin = match (source.is_empty(), kind.is_empty()) {
        (false, false) => format!("{source}/{kind}: "),
        (false, true) => format!("{source}: "),
        (true, false) => format!("{kind}: "),
        (true, true) => String::new(),
    };
    Some((
        id,
        timestamp,
        is_error,
        format!("#{id}{when} {level} {origin}{message}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn processes_are_sorted_by_memory_and_labelled() {
        let value = json!([
            {"pid": 2, "name": "small.exe", "memory_bytes": 2 * 1024 * 1024},
            {"pid": 1, "name": "big.exe", "memory_bytes": 3 * 1024 * 1024 * 1024u64},
        ]);
        let text = format("system_processes", &value);
        let (Some(big), Some(small)) = (text.find("big.exe"), text.find("small.exe")) else {
            panic!("в подписи нет обоих процессов: {text}");
        };
        assert!(big < small, "тяжёлый процесс должен быть первым: {text}");
        assert!(text.contains("3.0 ГиБ"), "размер в ГиБ: {text}");
    }

    #[test]
    fn window_line_marks_the_active_one() {
        let value = json!([
            {"id": 10, "title": "Терминал", "process_id": 4, "visible": true, "active": true},
            {"id": 11, "title": "Фон", "process_id": 5, "visible": false, "active": false},
        ]);
        let text = format("system_windows", &value);
        assert!(text.contains("* 10 · Терминал"), "{text}");
        assert!(text.contains("(скрыто)"), "{text}");
    }

    #[test]
    fn empty_lists_are_named_honestly() {
        assert!(format("memory_entries", &json!([])).contains("записей нет"));
        assert!(format("macro_list", &json!([])).contains("ни одного"));
        assert!(format("filesystem_roots", &json!([])).contains("ни одного"));
        assert!(format("permission_pending", &json!([])).contains("пуста"));
    }

    #[test]
    fn memory_entries_show_id_and_disabled_state() {
        let value = json!([
            {"id": 7, "category": "profile", "key": "имя", "value": "Алиса", "disabled": true},
        ]);
        let text = format("memory_entries", &value);
        assert!(
            text.contains("[7] profile: имя = Алиса (отключена)"),
            "{text}"
        );
    }

    #[test]
    fn missing_fields_do_not_become_zeroes() {
        let text = format("system_processes", &json!([{"pid": 1}]));
        assert!(text.contains("без имени"), "{text}");
        assert!(text.contains("память неизвестна"), "{text}");
    }

    #[test]
    fn unknown_shape_falls_back_to_json_not_invention() {
        let text = format("knowledge_graph", &json!([{"id": 1, "label": "IXI"}]));
        assert!(text.contains("1 записей"), "{text}");
        assert!(text.contains("label=IXI"), "{text}");
    }

    #[test]
    fn long_lists_are_clipped_with_the_remainder_counted() {
        let items: Vec<Value> = (0..SHOW + 5)
            .map(|index| json!({"pid": index, "name": "p"}))
            .collect();
        let text = format("system_processes", &json!(items));
        assert!(text.contains("… ещё 5"), "{text}");
    }

    #[test]
    fn relative_time_is_honest_about_bad_values() {
        assert_eq!(ago(0), "время неизвестно");
        assert_eq!(ago(now_ms() + 60_000), "через 60 с");
    }

    #[test]
    fn event_without_id_is_skipped() {
        assert!(event_fields(&json!({"message": "без номера"})).is_none());
        let Some((id, _, is_error, line)) = event_fields(
            &json!({"id": 4, "level": "error", "source": "ai", "kind": "failed", "message": "нет модели", "timestampMs": now_ms()}),
        ) else {
            panic!("событие с id должно разбираться");
        };
        assert_eq!(id, 4);
        assert!(is_error);
        assert!(line.contains("ai/failed: нет модели"), "{line}");
    }

    #[test]
    fn confirmation_line_names_action_risk_and_id() {
        let Some((id, line)) = confirmation_line(&json!({
            "id": 3,
            "action": "fs.delete",
            "risk": "high",
            "provenance": "user"
        })) else {
            panic!("запрос подтверждения должен разбираться");
        };
        assert_eq!(id, 3);
        assert!(
            line.contains("подтверждение #3: fs.delete · риск high · источник user"),
            "{line}"
        );
    }
}
