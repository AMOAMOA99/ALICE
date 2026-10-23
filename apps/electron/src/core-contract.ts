//! Контракт команд между Electron и ядром ALICE.
//!
//! Один список на оболочку: renderer не может вызвать ничего вне него, а main
//! проверяет имя до обращения к процессу ядра. Состав совпадает с
//! `alice-desktop-core::COMMANDS` (44 команды); расхождение ловится дымовым
//! прогоном `--smoke`.

/// Имена команд, разрешённых к вызову из renderer.
export const COMMANDS: ReadonlySet<string> = new Set([
  "system_state",
  "telemetry",
  "events",
  "tasks",
  "send_command",
  "synthesize_speech",
  "stop_speech",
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
  "guard_metrics",
  "guard_classify",
  "learning_sources",
  "learning_source_add",
  "learning_source_remove",
  "learning_source_set_status",
  "learning_index_source",
  "sentinel_history",
  "sentinel_integrity",
  "sentinel_defender",
  "sentinel_policy",
  "learning_skills",
  "learning_experiments",
  "learning_candidates",
  "learning_dataset",
  "learning_skill_transition",
  "learning_skill_rollback",
  "learning_rules",
  "learning_evaluate_rule",
  "performance_metrics",
  "learning_record_experiment",
  "media_now_playing",
  "weather",
]);
