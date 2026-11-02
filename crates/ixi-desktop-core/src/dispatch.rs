//! Единая диспетчеризация команд ядра.
//!
//! Имена команд берутся из реестра [`ixi_contract::COMMANDS`] — источника
//! правды, из которого генерируются TypeScript-контракт Electron и JSON
//! Schema. Аргументы — `camelCase`, как их присылает React. Любая неизвестная
//! команда — явная ошибка: молчаливых заглушек нет.
//!
//! Состав реестра проверяется тестом паритета: команда, добавленная в
//! реестр, но не обработанная здесь, ломает сборку.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;

use super::*;

/// Полный список команд, которые принимает ядро.
///
/// Это тот же список, что в реестре контракта: рукописная копия здесь
/// разъезжалась бы с реестром, и ошибка всплывала бы в интерфейсе как
/// «неизвестная команда».
pub const COMMANDS: &[&str] = ixi_contract::COMMAND_NAMES;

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
        "journal_recent" => to_json(journal_recent(desktop, opt(&args, "limit")?)?),
        "journal_chain" => to_json(journal_chain(desktop, arg(&args, "id")?)?),
        "tasks" => to_json(tasks(desktop).await?),
        "health" => to_json(health(desktop)),
        "health_fix" => to_json(health_fix(desktop, arg(&args, "id")?)?),
        "onboarding" => to_json(onboarding(desktop)),
        "onboarding_profile" => to_json(onboarding_profile(desktop, arg(&args, "name")?)?),
        "onboarding_models" => to_json(onboarding_models(desktop, arg(&args, "model")?)?),
        "knowledge_feed" => to_json(knowledge_feed(
            desktop,
            arg(&args, "topic")?,
            opt(&args, "pages")?,
        )?),
        "background_reading" => to_json(match opt::<bool>(&args, "enabled")? {
            Some(enabled) => set_reading(desktop, enabled)?,
            None => reading_state(desktop)?,
        }),
        "errors_recent" => to_json(errors_recent(desktop, opt(&args, "limit")?)?),
        "components_report" => to_json(components_report(desktop)),
        "models_update" => to_json(models_update(desktop)),
        "error_help" => to_json(error_help(desktop, opt(&args, "error")?)?),
        "error_fix" => to_json(error_fix(desktop, opt(&args, "error")?)?),
        "error_apply" => to_json(error_apply(
            desktop,
            arg(&args, "action")?,
            opt(&args, "error")?,
        )?),
        "error_confirm" => to_json(error_confirm(desktop, opt(&args, "error")?)?),
        "send_command" => to_json(
            send_command(
                desktop,
                arg(&args, "text")?,
                opt(&args, "voice")?.unwrap_or(false),
                "chat",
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
        "voice_stream" => {
            let pcm: String = arg(&args, "pcm")?;
            let final_flag: bool = opt(&args, "final")?.unwrap_or(false);
            let reset: bool = opt(&args, "reset")?.unwrap_or(false);
            let desktop = Arc::clone(desktop);
            let state =
                tokio::task::spawn_blocking(move || voice_stream(&desktop, pcm, final_flag, reset))
                    .await
                    .map_err(|error| format!("Потоковое распознавание прервано: {error}"))??;
            to_json(state)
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
        "feedback_record" => to_json(feedback_record(
            desktop,
            arg(&args, "chainId")?,
            arg(&args, "verdict")?,
            opt(&args, "comment")?,
        )?),
        "feedback_recent" => to_json(feedback_recent(desktop, opt(&args, "limit")?)?),
        "knowledge_graph" => to_json(knowledge_graph(desktop, opt(&args, "limit")?)?),
        "knowledge_path" => to_json(knowledge_path(
            desktop,
            arg(&args, "from")?,
            arg(&args, "to")?,
            opt(&args, "depth")?,
        )?),
        "memory_entry_update" => to_json(memory_entry_update(
            desktop,
            arg(&args, "id")?,
            arg(&args, "value")?,
        )?),
        "memory_graph_query" => to_json(memory_graph_query(
            desktop,
            arg(&args, "subject")?,
            opt(&args, "predicate")?,
            opt(&args, "depth")?,
        )?),
        "memory_graph_alias" => to_json(memory_graph_alias(
            desktop,
            arg(&args, "canonicalName")?,
            arg(&args, "alias")?,
            opt(&args, "kind")?,
        )?),
        "memory_graph_coverage" => to_json(memory_graph_coverage(desktop)?),
        "memory_graph_remember" => to_json(memory_graph_remember(
            desktop,
            arg(&args, "subject")?,
            arg(&args, "predicate")?,
            arg(&args, "object")?,
            opt(&args, "objectIsEntity")?,
        )?),
        "memory_graph_forget" => to_json(memory_graph_forget(desktop, arg(&args, "relationId")?)?),
        "memory_graph_reindex" => to_json(memory_graph_reindex(desktop)?),
        "memory_history_search" => to_json(memory_history_search(
            desktop,
            arg(&args, "query")?,
            opt(&args, "sinceMs")?,
            opt(&args, "untilMs")?,
            opt(&args, "limit")?,
        )?),
        "memory_history_forget" => to_json(memory_history_forget(desktop, arg(&args, "id")?)?),
        "memory_history_settings" => {
            to_json(memory_history_settings(desktop, arg(&args, "enabled")?)?)
        }
        "memory_history_status" => to_json(memory_history_status(desktop)?),
        "memory_history_clear" => to_json(memory_history_clear(desktop)?),
        "memory_history_retention" => {
            to_json(memory_history_retention(desktop, arg(&args, "days")?)?)
        }
        "memory_wiki_search" => to_json(memory_wiki_search(
            desktop,
            arg(&args, "query")?,
            opt(&args, "limit")?,
        )?),
        "memory_wiki_page" => to_json(memory_wiki_page(desktop, arg(&args, "slug")?)?),
        "memory_wiki_save" => to_json(memory_wiki_save(
            desktop,
            arg(&args, "title")?,
            arg(&args, "body")?,
            opt(&args, "source")?,
        )?),
        "memory_wiki_delete" => to_json(memory_wiki_delete(desktop, arg(&args, "slug")?)?),
        "clipboard_history_status" => to_json(clipboard_history_status(desktop)?),
        "clipboard_history_settings" => to_json(clipboard_history_settings(
            desktop,
            arg(&args, "enabled")?,
            opt(&args, "retentionDays")?,
            opt(&args, "maxItems")?,
        )?),
        "clipboard_history_capture" => to_json(clipboard_history_capture(desktop)?),
        "clipboard_history_search" => to_json(clipboard_history_search(
            desktop,
            arg(&args, "query")?,
            opt(&args, "limit")?,
        )?),
        "clipboard_history_pin" => to_json(clipboard_history_pin(
            desktop,
            arg(&args, "id")?,
            arg(&args, "pinned")?,
        )?),
        "clipboard_history_forget" => {
            to_json(clipboard_history_forget(desktop, arg(&args, "id")?)?)
        }
        "clipboard_history_clear" => to_json(clipboard_history_clear(desktop)?),
        "clipboard_history_exclude" => to_json(clipboard_history_exclude(
            desktop,
            arg(&args, "executable")?,
            arg(&args, "excluded")?,
        )?),
        "clipboard_history_exclusions" => to_json(clipboard_history_exclusions(desktop)?),
        "clipboard_history_auto_capture" => to_json(clipboard_history_auto_capture(
            desktop,
            arg(&args, "enabled")?,
            opt(&args, "pollMs")?,
        )?),
        "clipboard_history_auto_status" => to_json(clipboard_history_auto_status(desktop)?),
        "system_processes" => to_json(system_processes(desktop, opt(&args, "query")?)?),
        "system_windows" => to_json(system_windows(desktop)?),
        "system_services" => to_json(system_services(desktop)?),
        "system_process_terminate" => to_json(system_process_terminate(
            desktop,
            arg(&args, "pid")?,
            arg(&args, "confirm")?,
            opt(&args, "force")?,
        )?),
        "filesystem_roots" => to_json(filesystem_roots(desktop)?),
        "filesystem_root_set" => to_json(filesystem_root_set(
            desktop,
            arg(&args, "path")?,
            arg(&args, "enabled")?,
        )?),
        "filesystem_index" => to_json(filesystem_index(
            desktop,
            arg(&args, "root")?,
            opt(&args, "maxFiles")?,
        )?),
        "filesystem_search" => to_json(filesystem_search(
            desktop,
            arg(&args, "query")?,
            opt(&args, "extension")?,
            opt(&args, "modifiedAfterMs")?,
            opt(&args, "limit")?,
        )?),
        "filesystem_move_preview" => to_json(filesystem_move_preview(
            desktop,
            arg(&args, "paths")?,
            arg(&args, "target")?,
        )?),
        "filesystem_move_commit" => to_json(filesystem_move_commit(
            desktop,
            arg(&args, "token")?,
            arg(&args, "confirm")?,
        )?),
        "file_recover" => to_json(file_recover(desktop, arg(&args, "token")?)?),
        "window_layouts" => to_json(window_layouts(desktop)?),
        "window_layout_save" => to_json(window_layout_save(desktop, arg(&args, "name")?)?),
        "window_layout_apply" => to_json(window_layout_apply(desktop, arg(&args, "name")?)?),
        "power_schedule_list" => to_json(power_schedule_list(desktop)?),
        "power_schedule_add" => to_json(power_schedule_add(
            desktop,
            arg(&args, "action")?,
            arg(&args, "atMs")?,
        )?),
        "power_schedule_remove" => to_json(power_schedule_remove(desktop, arg(&args, "id")?)?),
        "system_temperature" => to_json(system_temperature(desktop)?),
        "macro_save" => to_json(macro_save(
            desktop,
            arg(&args, "name")?,
            arg(&args, "stepsJson")?,
        )?),
        "macro_list" => to_json(macro_list(desktop)?),
        "macro_set_enabled" => to_json(macro_set_enabled(
            desktop,
            arg(&args, "id")?,
            arg(&args, "enabled")?,
        )?),
        "macro_preview" => to_json(macro_preview(desktop, arg(&args, "id")?)?),
        "macro_run" => to_json(macro_run(
            desktop,
            arg(&args, "id")?,
            arg(&args, "confirm")?,
        )?),
        "macro_delete" => to_json(macro_delete(desktop, arg(&args, "id")?)?),
        "prompt_eval_runs" => to_json(prompt_eval_runs(desktop, opt(&args, "limit")?)?),
        "prompt_eval_save" => to_json(prompt_eval_save(
            desktop,
            arg(&args, "datasetId")?,
            arg(&args, "candidateA")?,
            arg(&args, "candidateB")?,
            arg(&args, "metricsJson")?,
            arg(&args, "seed")?,
        )?),
        "evolution_schedule" => to_json(evolution_schedule(
            desktop,
            arg(&args, "name")?,
            arg(&args, "specification")?,
        )?),
        "evolution_schedule_list" => to_json(evolution_schedule_list(desktop)?),
        "evolution_schedule_set" => to_json(evolution_schedule_set(
            desktop,
            arg(&args, "id")?,
            arg(&args, "enabled")?,
        )?),
        "evolution_schedule_delete" => {
            to_json(evolution_schedule_delete(desktop, arg(&args, "id")?)?)
        }
        "smarthome_devices" => to_json(smarthome_devices(desktop)?),
        "smarthome_state" => to_json(smarthome_state(desktop, arg(&args, "deviceId")?)?),
        "smarthome_command" => to_json(smarthome_command(
            desktop,
            arg(&args, "deviceId")?,
            arg(&args, "action")?,
            arg(&args, "confirm")?,
        )?),
        "mobile_pairing_status" => to_json(mobile_pairing_status(desktop)?),
        "mobile_pairing_revoke" => to_json(mobile_pairing_revoke(desktop, arg(&args, "id")?)?),
        "mobile_pairing_enable" => to_json(mobile_pairing_enable(desktop, arg(&args, "port")?)?),
        "mobile_pairing_disable" => to_json(mobile_pairing_disable(desktop)?),
        "calendar_events" => to_json(calendar_events(
            desktop,
            arg(&args, "fromMs")?,
            arg(&args, "toMs")?,
        )?),
        "mail_search" => to_json(mail_search(desktop, arg(&args, "query")?)?),
        "mail_draft" => to_json(mail_draft(
            desktop,
            arg(&args, "messageId")?,
            arg(&args, "body")?,
        )?),
        "mail_draft_list" => to_json(mail_draft_list(desktop)?),
        "media_playlist" => to_json(media_playlist(desktop)?),
        "media_queue_add" => to_json(media_queue_add(desktop, arg(&args, "itemId")?)?),
        "media_queue_remove" => to_json(media_queue_remove(desktop, arg(&args, "position")?)?),
        "media_queue_play_next" => to_json(media_queue_play_next(desktop)?),
        "media_library_add" => to_json(media_library_add(
            desktop,
            arg(&args, "uri")?,
            arg(&args, "title")?,
            arg(&args, "kind")?,
        )?),
        "media_queue_list" => to_json(media_queue_list(desktop)?),
        "integration_list" => to_json(integration_list(desktop)?),
        "integration_configure" => to_json(integration_configure(
            desktop,
            arg(&args, "kind")?,
            arg(&args, "endpoint")?,
            opt(&args, "enabled")?,
        )?),
        "integration_test" => to_json(integration_test(desktop, arg(&args, "id")?)?),
        "integration_remove" => to_json(integration_remove(desktop, arg(&args, "id")?)?),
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
    use std::collections::{BTreeMap, BTreeSet, HashSet};

    /// Исходник самого диспетчера.
    ///
    /// Тест сверяет текст `match` с реестром контракта. Это единственный
    /// способ проверить, что команда из реестра действительно обработана:
    /// вызвать её нельзя — половина команд ходит в сеть, пишет на диск или
    /// трогает голос, а тест должен быть быстрым и безопасным.
    const SOURCE: &str = include_str!("dispatch.rs");

    /// Имена команд, обработанных в `match`.
    ///
    /// Берутся по шаблону `"имя" =>` — такой стиль задан вручную в коде выше,
    /// и любой другой формат просто не найдётся (тест упадёт).
    fn handled_commands() -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        for line in SOURCE.lines() {
            let trimmed = line.trim_start();
            let Some(rest) = trimmed.strip_prefix('"') else {
                continue;
            };
            let Some((name, tail)) = rest.split_once('"') else {
                continue;
            };
            if tail.trim_start().starts_with("=>") {
                found.insert(name.to_string());
            }
        }
        found
    }

    /// Текст ветки `match` для одной команды.
    fn arm_of(command: &str) -> String {
        let marker = format!("\"{command}\" =>");
        let start = SOURCE
            .find(&marker)
            .unwrap_or_else(|| panic!("в диспетчере нет ветки для команды {command}"));
        let rest = &SOURCE[start + marker.len()..];
        // Ветка заканчивается либо на следующей ветке, либо на закрывающей
        // скобке `match`.
        let end = rest
            .find("\n        \"")
            .or_else(|| rest.find("\n    }"))
            .unwrap_or(rest.len());
        rest[..end].to_string()
    }

    /// Аргументы, читаемые веткой: имя → обязателен ли.
    ///
    /// Читаются оба вызова — `arg(&args, "x")` и `opt::<T>(&args, "x")`:
    /// явный тип параметра в общем случае нужен, чтобы вывести `T`.
    fn read_arguments(arm: &str) -> BTreeMap<String, bool> {
        const MARKER: &str = "(&args, \"";
        let mut result = BTreeMap::new();
        let mut cursor = 0;
        while let Some(position) = arm[cursor..].find(MARKER) {
            let start = cursor + position;
            let after = &arm[start + MARKER.len()..];
            let Some((name, tail)) = after.split_once('"') else {
                break;
            };
            // Перед `(&args,` стоит либо `arg(`, либо `opt(`/`opt::<T>(`.
            // Имя вызова ищется по тексту слева: у `arg` оно стоит вплотную
            // к скобке, у `opt` — возможно, через turbofish `::<T>`.
            let head = &arm[..start];
            let required = head.ends_with("arg") || head.ends_with("arg::");
            result.insert(name.to_string(), required);
            cursor = start + MARKER.len() + name.len() + 1;
            let _ = tail;
        }
        result
    }

    #[test]
    fn every_registry_command_is_handled() {
        let handled = handled_commands();
        for command in ixi_contract::COMMANDS {
            assert!(
                handled.contains(command.name),
                "команда «{}» есть в реестре контракта, но не обработана диспетчером",
                command.name
            );
        }
    }

    #[test]
    fn no_command_is_handled_outside_the_registry() {
        let registry: HashSet<&str> = ixi_contract::COMMANDS
            .iter()
            .map(|command| command.name)
            .collect();
        for name in handled_commands() {
            assert!(
                registry.contains(name.as_str()),
                "диспетчер обрабатывает «{name}», которой нет в реестре контракта"
            );
        }
    }

    #[test]
    fn command_arguments_match_the_registry() {
        // Ключевая сверка: реестр обещает интерфейсу набор аргументов.
        // Если диспетчер читает другой набор, интерфейс либо не передаст
        // нужное, либо передаст лишнее — и ошибка всплывёт в рантайме.
        for command in ixi_contract::COMMANDS {
            let arm = arm_of(command.name);
            let read = read_arguments(&arm);
            let declared: BTreeMap<String, bool> = command
                .args
                .iter()
                .map(|arg| (arg.name.to_string(), arg.required))
                .collect();

            for (name, required) in &declared {
                match read.get(name) {
                    Some(read_required) => assert_eq!(
                        read_required,
                        required,
                        "аргумент «{}.{name}»: реестр говорит {}",
                        command.name,
                        if *required {
                            "обязательный"
                        } else {
                            "необязательный"
                        }
                    ),
                    None => panic!(
                        "диспетчер не читает аргумент «{}.{name}», который есть в реестре",
                        command.name
                    ),
                }
            }
            for name in read.keys() {
                assert!(
                    declared.contains_key(name),
                    "диспетчер читает аргумент «{}.{name}», которого нет в реестре",
                    command.name
                );
            }
        }
    }

    #[test]
    fn commands_match_the_interface_contract() {
        let unique: HashSet<&str> = COMMANDS.iter().copied().collect();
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
