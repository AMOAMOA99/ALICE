//! Единая диспетчеризация команд ядра.
//!
//! Имена команд совпадают с контрактом интерфейса (34 команды). Аргументы —
//! `camelCase`, как их присылает React. Любая неизвестная команда — явная
//! ошибка: молчаливых заглушек нет.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;

use super::*;

/// Полный список команд, которые принимает ядро.
pub const COMMANDS: &[&str] = &[
    "system_state",
    "telemetry",
    "events",
    "tasks",
    "send_command",
    "synthesize_speech",
    "transcribe_audio",
    "stop_speech",
    "warm_voice",
    "voice_settings",
    "set_voice_setting",
    "memory_entries",
    "memory_similar",
    "memory_remember",
    "memory_forget",
    "memory_set_entry_disabled",
    "memory_set_domain",
    "memory_import_json",
    "memory_prune",
    "memory_export_json",
    "memory_duplicates",
    "permission_history",
    "permission_clear",
    "permission_pending",
    "permission_answer",
    "guard_metrics",
    "guard_classify",
    "sentinel_history",
    "sentinel_integrity",
    "sentinel_defender",
    "sentinel_policy",
    "learning_skills",
    "learning_experiments",
    "learning_candidates",
    "evolution_snapshot",
    "learning_dataset",
    "learning_skill_transition",
    "learning_skill_rollback",
    "learning_rules",
    "learning_evaluate_rule",
    "performance_metrics",
    "learning_record_experiment",
    "learning_sources",
    "learning_source_add",
    "learning_source_remove",
    "learning_source_set_status",
    "learning_index_source",
    "learning_search",
    "learning_experience",
    "learning_idle_maintenance",
    "media_now_playing",
    "weather",
    "update_check",
    "update_install",
];

fn to_json<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| format!("Ответ не сериализован: {error}"))
}

fn arg<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T, String> {
    let value = args
        .get(name)
        .ok_or_else(|| format!("Нет аргумента «{name}»"))?;
    serde_json::from_value(value.clone()).map_err(|error| format!("Аргумент «{name}»: {error}"))
}

fn opt<T: DeserializeOwned>(args: &Value, name: &str) -> Result<Option<T>, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|error| format!("Аргумент «{name}»: {error}")),
    }
}

/// Выполнить команду и вернуть JSON-результат.
///
/// Возвращает `Err(String)` только для настоящих ошибок: интерфейс показывает
/// их как есть, без подмены демонстрационными данными.
pub async fn dispatch(desktop: &Arc<Desktop>, command: &str, args: Value) -> Result<Value, String> {
    let args = if args.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        args
    };

    match command {
        "system_state" => to_json(system_state(desktop)),
        "telemetry" => to_json(telemetry(desktop)),
        "events" => to_json(events(desktop, opt(&args, "limit")?)),
        "tasks" => to_json(tasks(desktop).await?),
        "send_command" => to_json(
            send_command(
                desktop,
                arg(&args, "text")?,
                opt(&args, "voice")?.unwrap_or(false),
            )
            .await?,
        ),
        "synthesize_speech" => {
            to_json(synthesize_speech(desktop, arg(&args, "text")?, opt(&args, "voice")?).await?)
        }
        "transcribe_audio" => {
            let pcm: String = arg(&args, "pcm")?;
            let desktop = Arc::clone(desktop);
            let transcription =
                tokio::task::spawn_blocking(move || transcribe_audio(&desktop, pcm))
                    .await
                    .map_err(|error| format!("Распознавание прервано: {error}"))??;
            to_json(transcription)
        }
        "stop_speech" => {
            stop_speech(desktop)?;
            Ok(Value::Null)
        }
        "warm_voice" => to_json(warm_voice(desktop)?),
        "voice_settings" => to_json(voice_settings(desktop)),
        "set_voice_setting" => to_json(set_voice_setting(
            desktop,
            arg(&args, "key")?,
            arg(&args, "value")?,
        )?),
        "memory_entries" => to_json(memory_entries(
            desktop,
            opt(&args, "query")?,
            opt(&args, "category")?,
            opt(&args, "includeDisabled")?,
            opt(&args, "limit")?,
        )?),
        "memory_similar" => to_json(memory_similar(
            desktop,
            arg(&args, "query")?,
            opt(&args, "limit")?,
        )?),
        "memory_remember" => to_json(memory_remember(
            desktop,
            arg(&args, "category")?,
            arg(&args, "key")?,
            arg(&args, "value")?,
        )?),
        "memory_forget" => to_json(memory_forget(desktop, arg(&args, "id")?)?),
        "memory_set_entry_disabled" => to_json(memory_set_entry_disabled(
            desktop,
            arg(&args, "id")?,
            arg(&args, "disabled")?,
        )?),
        "memory_set_domain" => to_json(memory_set_domain(
            desktop,
            arg(&args, "domain")?,
            arg(&args, "enabled")?,
        )?),
        "memory_import_json" => to_json(memory_import_json(
            desktop,
            arg(&args, "json")?,
            arg(&args, "replace")?,
            arg(&args, "confirmReplace")?,
        )?),
        "memory_prune" => to_json(memory_prune(desktop, arg(&args, "days")?)?),
        "memory_export_json" => to_json(memory_export_json(desktop)?),
        "memory_duplicates" => to_json(memory_duplicates(desktop)?),
        "permission_history" => to_json(permission_history(desktop)),
        "permission_clear" => {
            permission_clear(desktop);
            Ok(Value::Null)
        }
        "permission_pending" => to_json(permission_pending(desktop)),
        "permission_answer" => {
            let id: u64 = arg(&args, "id")?;
            let allow: bool = arg(&args, "allow")?;
            permission_answer(desktop, id, allow)?;
            Ok(Value::Null)
        }
        "guard_metrics" => to_json(guard_metrics(desktop)),
        "guard_classify" => {
            let verdict: String = arg(&args, "verdict")?;
            guard_classify(desktop, &verdict)?;
            Ok(Value::Null)
        }
        "sentinel_history" => to_json(sentinel_history(desktop, opt(&args, "limit")?)),
        "sentinel_integrity" => to_json(sentinel_integrity(desktop)),
        "sentinel_defender" => Ok(sentinel_defender().await),
        "sentinel_policy" => Ok(sentinel_policy()),
        "learning_skills" => to_json(learning_skills(desktop)?),
        "learning_experiments" => to_json(learning_experiments(desktop)?),
        "learning_candidates" => to_json(learning_candidates(desktop)?),
        "evolution_snapshot" => to_json(evolution_snapshot(desktop)?),
        "learning_dataset" => to_json(learning_dataset(desktop, opt(&args, "limit")?)?),
        "learning_skill_transition" => to_json(learning_skill_transition(
            desktop,
            arg(&args, "id")?,
            arg(&args, "action")?,
        )?),
        "learning_skill_rollback" => to_json(learning_skill_rollback(desktop, arg(&args, "id")?)?),
        "learning_rules" => to_json(learning_rules(desktop)?),
        "learning_evaluate_rule" => to_json(learning_evaluate_rule(desktop, arg(&args, "name")?)?),
        "performance_metrics" => Ok(performance_metrics(desktop)),
        "learning_record_experiment" => to_json(learning_record_experiment(
            desktop,
            arg(&args, "hypothesis")?,
            arg(&args, "metric")?,
            arg(&args, "baseline")?,
            arg(&args, "candidate")?,
            opt(&args, "higherIsBetter")?,
            opt(&args, "minGain")?,
        )?),
        "learning_sources" => to_json(learning_sources(desktop)?),
        "learning_source_add" => to_json(learning_source_add(
            desktop,
            arg(&args, "uri")?,
            arg(&args, "kind")?,
            opt(&args, "title")?.unwrap_or_default(),
            opt(&args, "license")?.unwrap_or_default(),
            opt(&args, "trust")?.unwrap_or_else(|| "fact".to_string()),
        )?),
        "learning_source_remove" => to_json(learning_source_remove(desktop, arg(&args, "id")?)?),
        "learning_source_set_status" => to_json(learning_source_set_status(
            desktop,
            arg(&args, "id")?,
            arg(&args, "status")?,
        )?),
        "learning_index_source" => to_json(learning_index_source(
            desktop,
            arg(&args, "id")?,
            opt(&args, "maxBytes")?,
        )?),
        "learning_search" => to_json(learning_search(
            desktop,
            arg(&args, "query")?,
            opt(&args, "limit")?,
        )?),
        "learning_experience" => to_json(learning_experience(desktop, opt(&args, "limit")?)?),
        "learning_idle_maintenance" => to_json(learning_idle_maintenance(desktop)?),
        "media_now_playing" => to_json(media_now_playing()),
        "weather" => to_json(weather()),
        "update_check" => {
            // Проверка ходит в сеть и может занять время — уводим её с пула
            // асинхронных задач, чтобы не блокировать приём команд.
            let result = tokio::task::spawn_blocking(super::updates::check)
                .await
                .map_err(|error| format!("Проверка обновлений прервана: {error}"))?;
            to_json(result)
        }
        "update_install" => {
            let requested = opt::<String>(&args, "version")?;
            let result = tokio::task::spawn_blocking(move || super::updates::install(requested))
                .await
                .map_err(|error| format!("Установка обновления прервана: {error}"))?;
            to_json(result)
        }
        other => Err(format!("Неизвестная команда ядра: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn commands_match_the_interface_contract() {
        let unique: HashSet<&str> = COMMANDS.iter().copied().collect();
        assert_eq!(COMMANDS.len(), 54, "контракт — 54 команды");
        assert_eq!(unique.len(), COMMANDS.len(), "имена не повторяются");
        for name in [
            "system_state",
            "send_command",
            "synthesize_speech",
            "memory_export_json",
            "learning_record_experiment",
            "evolution_snapshot",
            "media_now_playing",
            "weather",
            "update_check",
            "update_install",
            "learning_search",
            "learning_experience",
            "learning_idle_maintenance",
        ] {
            assert!(COMMANDS.contains(&name), "нет команды {name}");
        }
    }

    #[test]
    fn missing_argument_names_the_field() {
        let args = serde_json::json!({});
        let result = arg::<String>(&args, "text");
        assert!(
            result.is_err(),
            "обязательный аргумент должен требовать значение"
        );
        if let Err(error) = result {
            assert!(error.contains("text"), "{error}");
        }
    }

    #[test]
    fn optional_argument_accepts_absence_and_null() {
        let args = serde_json::json!({ "limit": null });
        let present = opt::<usize>(&args, "limit");
        assert!(matches!(present, Ok(None)), "null — это отсутствие");
        let absent = opt::<usize>(&args, "missing");
        assert!(matches!(absent, Ok(None)), "нет ключа — тоже отсутствие");
        let number = opt::<usize>(&serde_json::json!({ "limit": 5 }), "limit");
        assert!(matches!(number, Ok(Some(5))), "число читается");
    }

    #[test]
    fn wrong_argument_type_is_explained() {
        let args = serde_json::json!({ "limit": "много" });
        let result = opt::<usize>(&args, "limit");
        assert!(result.is_err(), "строка не должна приниматься за число");
        if let Err(error) = result {
            assert!(error.contains("limit"), "{error}");
        }
    }
}
