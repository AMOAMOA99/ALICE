//! Генерация артефактов контракта из реестра команд.
//!
//! TypeScript-whitelist и JSON Schema собираются из [`crate::COMMANDS`].
//! Ни один артефакт не пишется руками: иначе список разъезжается с ядром,
//! и ошибка всплывает в интерфейсе как «неизвестная команда».
//!
//! # Применение
//!
//! ```text
//! cargo run -p alice-contract --bin generate -- \
//!     --ts apps/electron/src/core-contract.ts \
//!     --schema docs/contract/schema.json
//! ```
//!
//! Флаг `--check` ничего не пишет, а только сравнивает: так тест сверки
//! (`tests/doc_lint.rs`) проверяет, что файлы в репозитории соответствуют
//! реестру.

use std::fmt::Write as _;

use crate::{ArgType, CommandSpec, COMMANDS, SCHEMA_VERSION};

/// Сгенерировать TypeScript-whitelist для Electron.
///
/// Файл содержит множество разрешённых имён и типизированные аргументы:
/// интерфейс получает подсказку компилятора вместо ручной проверки.
pub fn typescript_contract() -> String {
    let mut out = String::new();
    out.push_str(
        "//! Контракт команд между Electron и ядром ALICE.\n\
         //!\n\
         //! Файл СГЕНЕРИРОВАН из `crates/alice-contract` — править вручную нельзя.\n\
         //! Источник правды: `alice_contract::COMMANDS`.\n\
         //! Пересобрать: `cargo run -p alice-contract --bin generate`.\n\
         //! Проверка расхождения: `cargo test -p alice-contract`.\n\
         //!\n\
         //! Один список на оболочку: renderer не может вызвать ничего вне него, а main\n\
         //! проверяет имя до обращения к процессу ядра.\n\n",
    );

    let _ = writeln!(
        out,
        "/// Версия схемы контракта (совпадает с `alice_contract::SCHEMA_VERSION`)."
    );
    let _ = writeln!(out, "export const SCHEMA_VERSION = {SCHEMA_VERSION};\n");

    let _ = writeln!(
        out,
        "/// Имена команд, разрешённых к вызову из renderer ({} команд).",
        COMMANDS.len()
    );
    let _ = writeln!(
        out,
        "export const COMMANDS: ReadonlySet<string> = new Set(["
    );
    for command in COMMANDS {
        let _ = writeln!(out, "  \"{}\",", command.name);
    }
    let _ = writeln!(out, "]);\n");

    let _ = writeln!(out, "/// Тип аргумента команды: имя → тип TypeScript.");
    let _ = writeln!(
        out,
        "export type CommandArgTypes = Readonly<Record<string, Readonly<Record<string, string>>>>;"
    );
    let _ = writeln!(out, "export const COMMAND_ARG_TYPES: CommandArgTypes = {{");
    for command in COMMANDS {
        if command.args.is_empty() {
            continue;
        }
        let _ = writeln!(out, "  {}: {{", command.name);
        for arg in command.args {
            let _ = writeln!(out, "    {}: \"{}\",", arg.name, arg.arg_type.ts_type());
        }
        let _ = writeln!(out, "  }},");
    }
    let _ = writeln!(out, "}};\n");

    let _ = writeln!(
        out,
        "/// Обязательные аргументы команды: имя → список имён."
    );
    let _ = writeln!(
        out,
        "export const REQUIRED_ARGS: Readonly<Record<string, readonly string[]>> = {{"
    );
    for command in COMMANDS {
        let required: Vec<&str> = command.required_args().map(|arg| arg.name).collect();
        if required.is_empty() {
            continue;
        }
        let list = required
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "  {}: [{list}],", command.name);
    }
    let _ = writeln!(out, "}};\n");

    let _ = writeln!(
        out,
        "/// Команды, которые меняют состояние и потому требуют подтверждения."
    );
    let _ = writeln!(
        out,
        "export const MUTATING_COMMANDS: ReadonlySet<string> = new Set(["
    );
    for command in COMMANDS.iter().filter(|command| command.mutating) {
        let _ = writeln!(out, "  \"{}\",", command.name);
    }
    let _ = writeln!(out, "]);");

    out
}

/// Сгенерировать JSON Schema для вызовов ядра.
///
/// Схема описывает один вызов: имя команды и её аргументы. Обёртка
/// (маршрут, id, результат) в неё не входит — она живёт в протоколе.
pub fn json_schema() -> serde_json::Value {
    let commands: Vec<serde_json::Value> = COMMANDS
        .iter()
        .map(|command| {
            let mut properties = serde_json::Map::new();
            let mut required: Vec<String> = Vec::new();
            for arg in command.args {
                properties.insert(
                    arg.name.to_string(),
                    serde_json::json!({
                        "type": arg.arg_type.json_schema_type(),
                        "description": arg.doc,
                    }),
                );
                if arg.required {
                    required.push(arg.name.to_string());
                }
            }
            let mut object = serde_json::Map::new();
            object.insert("type".to_string(), serde_json::json!("object"));
            object.insert(
                "properties".to_string(),
                serde_json::Value::Object(properties),
            );
            if !required.is_empty() {
                object.insert("required".to_string(), serde_json::json!(required));
            }
            object.insert("additionalProperties".to_string(), serde_json::json!(false));

            serde_json::json!({
                "name": command.name,
                "group": command.group.as_str(),
                "doc": command.doc,
                "mutating": command.mutating,
                "args": serde_json::Value::Object(object),
            })
        })
        .collect();

    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://alice.local/contract/core-commands.schema.json",
        "title": "ALICE: контракт команд ядра",
        "description": "Сгенерирован из crates/alice-contract. Правьте реестр, а не этот файл.",
        "x-schema-version": SCHEMA_VERSION,
        "type": "object",
        "required": ["method"],
        "properties": {
            "method": {
                "type": "string",
                "enum": COMMANDS.iter().map(|command| command.name).collect::<Vec<_>>(),
                "description": "Имя команды ядра.",
            },
            "params": {
                "type": "object",
                "description": "Аргументы команды — по схеме конкретной команды.",
            },
        },
        "x-commands": commands,
    })
}

/// JSON Schema одной команды — для точечных проверок.
pub fn command_schema(name: &str) -> Option<serde_json::Value> {
    let command: &CommandSpec = crate::find(name)?;
    let mut properties = serde_json::Map::new();
    let mut required: Vec<String> = Vec::new();
    for arg in command.args {
        properties.insert(
            arg.name.to_string(),
            serde_json::json!({
                "type": arg.arg_type.json_schema_type(),
                "description": arg.doc,
            }),
        );
        if arg.required {
            required.push(arg.name.to_string());
        }
    }
    let mut object = serde_json::Map::new();
    object.insert("type".to_string(), serde_json::json!("object"));
    object.insert(
        "properties".to_string(),
        serde_json::Value::Object(properties),
    );
    if !required.is_empty() {
        object.insert("required".to_string(), serde_json::json!(required));
    }
    object.insert("additionalProperties".to_string(), serde_json::json!(false));
    Some(serde_json::Value::Object(object))
}

/// Типы `ArgType`, которые приходят числом, — для проверок на границе.
pub fn numeric_types() -> [ArgType; 2] {
    [ArgType::Integer, ArgType::Number]
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

    use super::*;

    #[test]
    fn typescript_contains_every_command() {
        let ts = typescript_contract();
        for command in COMMANDS {
            assert!(
                ts.contains(&format!("\"{}\"", command.name)),
                "в TS-контракте нет команды {}",
                command.name
            );
        }
    }

    #[test]
    fn typescript_contains_every_argument() {
        let ts = typescript_contract();
        for command in COMMANDS {
            for arg in command.args {
                assert!(
                    ts.contains(&format!("{}: \"", arg.name)),
                    "в TS-контракте нет аргумента {}.{}",
                    command.name,
                    arg.name
                );
            }
        }
    }

    #[test]
    fn schema_lists_every_command() {
        let schema = json_schema();
        let methods = schema["properties"]["method"]["enum"]
            .as_array()
            .expect("перечисление методов");
        assert_eq!(methods.len(), COMMANDS.len());
        for command in COMMANDS {
            assert!(
                methods.iter().any(|value| value == command.name),
                "в схеме нет команды {}",
                command.name
            );
        }
    }

    #[test]
    fn schema_marks_required_arguments() {
        let schema = json_schema();
        let commands = schema["x-commands"].as_array().expect("список команд");
        let entry = commands
            .iter()
            .find(|entry| entry["name"] == "memory_remember")
            .expect("команда memory_remember");
        let required = entry["args"]["required"].as_array().expect("required");
        assert_eq!(
            required.len(),
            3,
            "у memory_remember три обязательных аргумента"
        );
    }

    #[test]
    fn schema_forbidden_extra_arguments() {
        // Лишний аргумент — опечатка или попытка протащить лишнее: молча
        // проигнорировать его нельзя.
        let schema = command_schema("system_state").expect("схема команды");
        assert_eq!(schema["additionalProperties"], serde_json::json!(false));
    }
}
