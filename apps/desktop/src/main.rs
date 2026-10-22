// Консольное окно не должно появляться ни в release, ни в debug-сборке.
#![cfg_attr(windows, windows_subsystem = "windows")]

//! Настольная оболочка Command Center (Tauri).
//!
//! Логика команд больше не живёт здесь: она вынесена в `alice-desktop-core` и
//! используется двумя оболочками — Tauri и Electron (`alice-core-daemon`).
//! Этот файл — только адаптер: типизированные параметры Tauri превращаются в
//! JSON-аргументы и уходят в общий `dispatch`. Второго источника поведения нет.

use std::sync::Arc;

use alice_desktop_core::{dispatch, start, Desktop};
use serde_json::{json, Value};
use tauri::{Manager, State};

/// Вызвать общее ядро. Ошибки возвращаются строкой, как и раньше.
async fn call(state: State<'_, Arc<Desktop>>, command: &str, args: Value) -> Result<Value, String> {
    dispatch(state.inner(), command, args).await
}

#[tauri::command]
async fn system_state(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "system_state", json!({})).await
}

#[tauri::command]
async fn telemetry(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "telemetry", json!({})).await
}

#[tauri::command]
async fn events(state: State<'_, Arc<Desktop>>, limit: Option<usize>) -> Result<Value, String> {
    call(state, "events", json!({ "limit": limit })).await
}

#[tauri::command]
async fn tasks(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "tasks", json!({})).await
}

#[tauri::command]
async fn send_command(state: State<'_, Arc<Desktop>>, text: String) -> Result<Value, String> {
    call(state, "send_command", json!({ "text": text })).await
}

#[tauri::command]
async fn synthesize_speech(
    state: State<'_, Arc<Desktop>>,
    text: String,
    voice: Option<String>,
) -> Result<Value, String> {
    call(
        state,
        "synthesize_speech",
        json!({ "text": text, "voice": voice }),
    )
    .await
}

#[tauri::command]
async fn stop_speech(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "stop_speech", json!({})).await
}

#[tauri::command]
async fn voice_settings(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "voice_settings", json!({})).await
}

#[tauri::command]
async fn set_voice_setting(
    state: State<'_, Arc<Desktop>>,
    key: String,
    value: String,
) -> Result<Value, String> {
    call(
        state,
        "set_voice_setting",
        json!({ "key": key, "value": value }),
    )
    .await
}

#[tauri::command]
async fn memory_entries(
    state: State<'_, Arc<Desktop>>,
    query: Option<String>,
    category: Option<String>,
    include_disabled: Option<bool>,
    limit: Option<usize>,
) -> Result<Value, String> {
    call(
        state,
        "memory_entries",
        json!({
            "query": query,
            "category": category,
            "includeDisabled": include_disabled,
            "limit": limit,
        }),
    )
    .await
}

#[tauri::command]
async fn memory_similar(
    state: State<'_, Arc<Desktop>>,
    query: String,
    limit: Option<usize>,
) -> Result<Value, String> {
    call(
        state,
        "memory_similar",
        json!({ "query": query, "limit": limit }),
    )
    .await
}

#[tauri::command]
async fn memory_remember(
    state: State<'_, Arc<Desktop>>,
    category: String,
    key: String,
    value: String,
) -> Result<Value, String> {
    call(
        state,
        "memory_remember",
        json!({ "category": category, "key": key, "value": value }),
    )
    .await
}

#[tauri::command]
async fn memory_forget(state: State<'_, Arc<Desktop>>, id: i64) -> Result<Value, String> {
    call(state, "memory_forget", json!({ "id": id })).await
}

#[tauri::command]
async fn memory_set_entry_disabled(
    state: State<'_, Arc<Desktop>>,
    id: i64,
    disabled: bool,
) -> Result<Value, String> {
    call(
        state,
        "memory_set_entry_disabled",
        json!({ "id": id, "disabled": disabled }),
    )
    .await
}

#[tauri::command]
async fn memory_set_domain(
    state: State<'_, Arc<Desktop>>,
    domain: String,
    enabled: bool,
) -> Result<Value, String> {
    call(
        state,
        "memory_set_domain",
        json!({ "domain": domain, "enabled": enabled }),
    )
    .await
}

#[tauri::command]
async fn memory_import_json(
    state: State<'_, Arc<Desktop>>,
    json: String,
    replace: bool,
    confirm_replace: bool,
) -> Result<Value, String> {
    call(
        state,
        "memory_import_json",
        json!({
            "json": json,
            "replace": replace,
            "confirmReplace": confirm_replace,
        }),
    )
    .await
}

#[tauri::command]
async fn memory_prune(state: State<'_, Arc<Desktop>>, days: u32) -> Result<Value, String> {
    call(state, "memory_prune", json!({ "days": days })).await
}

#[tauri::command]
async fn memory_export_json(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "memory_export_json", json!({})).await
}

#[tauri::command]
async fn sentinel_history(
    state: State<'_, Arc<Desktop>>,
    limit: Option<usize>,
) -> Result<Value, String> {
    call(state, "sentinel_history", json!({ "limit": limit })).await
}

#[tauri::command]
async fn sentinel_integrity(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "sentinel_integrity", json!({})).await
}

#[tauri::command]
async fn sentinel_defender(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "sentinel_defender", json!({})).await
}

#[tauri::command]
async fn sentinel_policy(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "sentinel_policy", json!({})).await
}

#[tauri::command]
async fn learning_skills(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "learning_skills", json!({})).await
}

#[tauri::command]
async fn learning_experiments(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "learning_experiments", json!({})).await
}

#[tauri::command]
async fn learning_candidates(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "learning_candidates", json!({})).await
}

#[tauri::command]
async fn learning_dataset(
    state: State<'_, Arc<Desktop>>,
    limit: Option<usize>,
) -> Result<Value, String> {
    call(state, "learning_dataset", json!({ "limit": limit })).await
}

#[tauri::command]
async fn learning_skill_transition(
    state: State<'_, Arc<Desktop>>,
    id: String,
    action: String,
) -> Result<Value, String> {
    call(
        state,
        "learning_skill_transition",
        json!({ "id": id, "action": action }),
    )
    .await
}

#[tauri::command]
async fn learning_skill_rollback(
    state: State<'_, Arc<Desktop>>,
    id: String,
) -> Result<Value, String> {
    call(state, "learning_skill_rollback", json!({ "id": id })).await
}

#[tauri::command]
async fn learning_rules(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "learning_rules", json!({})).await
}

#[tauri::command]
async fn learning_evaluate_rule(
    state: State<'_, Arc<Desktop>>,
    name: String,
) -> Result<Value, String> {
    call(state, "learning_evaluate_rule", json!({ "name": name })).await
}

#[tauri::command]
async fn performance_metrics(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "performance_metrics", json!({})).await
}

#[tauri::command]
async fn learning_record_experiment(
    state: State<'_, Arc<Desktop>>,
    hypothesis: String,
    metric: String,
    baseline: f64,
    candidate: f64,
    higher_is_better: Option<bool>,
    min_gain: Option<f64>,
) -> Result<Value, String> {
    call(
        state,
        "learning_record_experiment",
        json!({
            "hypothesis": hypothesis,
            "metric": metric,
            "baseline": baseline,
            "candidate": candidate,
            "higherIsBetter": higher_is_better,
            "minGain": min_gain,
        }),
    )
    .await
}

#[tauri::command]
async fn media_now_playing(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "media_now_playing", json!({})).await
}

#[tauri::command]
async fn weather(state: State<'_, Arc<Desktop>>) -> Result<Value, String> {
    call(state, "weather", json!({})).await
}

fn main() {
    let result = tauri::Builder::default()
        .setup(|app| {
            app.manage(start());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            system_state,
            telemetry,
            events,
            tasks,
            send_command,
            synthesize_speech,
            stop_speech,
            voice_settings,
            set_voice_setting,
            memory_entries,
            memory_similar,
            memory_remember,
            memory_forget,
            memory_set_entry_disabled,
            memory_set_domain,
            memory_import_json,
            memory_prune,
            memory_export_json,
            sentinel_history,
            sentinel_integrity,
            sentinel_defender,
            sentinel_policy,
            learning_skills,
            learning_experiments,
            learning_candidates,
            learning_dataset,
            learning_skill_transition,
            learning_skill_rollback,
            learning_rules,
            learning_evaluate_rule,
            performance_metrics,
            learning_record_experiment,
            media_now_playing,
            weather
        ])
        .run(tauri::generate_context!());

    if let Err(error) = result {
        // Консольного окна нет, поэтому причину старта пишем в runtime.
        let path = std::env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("ALICE")
            .join("runtime")
            .join("desktop-startup-error.log");
        let _ = std::fs::write(path, format!("не удалось запустить окно: {error}\n"));
        std::process::exit(1);
    }
}
