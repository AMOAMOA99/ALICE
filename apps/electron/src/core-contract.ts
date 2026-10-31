//! Контракт команд между Electron и ядром IXI.
//!
//! Файл СГЕНЕРИРОВАН из `crates/ixi-contract` — править вручную нельзя.
//! Источник правды: `ixi_contract::COMMANDS`.
//! Пересобрать: `cargo run -p ixi-contract --bin generate`.
//! Проверка расхождения: `cargo test -p ixi-contract`.
//!
//! Один список на оболочку: renderer не может вызвать ничего вне него, а main
//! проверяет имя до обращения к процессу ядра.

/// Версия схемы контракта (совпадает с `ixi_contract::SCHEMA_VERSION`).
export const SCHEMA_VERSION = 1;

/// Имена команд, разрешённых к вызову из renderer (75 команд).
export const COMMANDS: ReadonlySet<string> = new Set([
  "system_state",
  "telemetry",
  "events",
  "journal_recent",
  "journal_chain",
  "tasks",
  "health",
  "health_fix",
  "onboarding",
  "onboarding_profile",
  "onboarding_models",
  "knowledge_feed",
  "background_reading",
  "errors_recent",
  "error_help",
  "error_fix",
  "error_apply",
  "error_confirm",
  "components_report",
  "models_update",
  "send_command",
  "synthesize_speech",
  "transcribe_audio",
  "voice_stream",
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
  "feedback_record",
  "feedback_recent",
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
  "knowledge_graph",
  "knowledge_path",
  "media_now_playing",
  "weather",
  "update_check",
  "update_install",
]);

/// Тип аргумента команды: имя → тип TypeScript.
export type CommandArgTypes = Readonly<Record<string, Readonly<Record<string, string>>>>;
export const COMMAND_ARG_TYPES: CommandArgTypes = {
  events: {
    limit: "number",
  },
  journal_recent: {
    limit: "number",
  },
  journal_chain: {
    id: "string",
  },
  health_fix: {
    id: "string",
  },
  onboarding_profile: {
    name: "string",
  },
  onboarding_models: {
    model: "string",
  },
  knowledge_feed: {
    topic: "string",
    pages: "number",
  },
  background_reading: {
    enabled: "boolean",
  },
  errors_recent: {
    limit: "number",
  },
  error_help: {
    error: "string",
  },
  error_fix: {
    error: "string",
  },
  error_apply: {
    action: "string",
    error: "string",
  },
  error_confirm: {
    error: "string",
  },
  send_command: {
    text: "string",
    voice: "boolean",
  },
  synthesize_speech: {
    text: "string",
    voice: "string",
  },
  transcribe_audio: {
    pcm: "string",
  },
  voice_stream: {
    pcm: "string",
    final: "boolean",
    reset: "boolean",
  },
  set_voice_setting: {
    key: "string",
    value: "string",
  },
  memory_entries: {
    query: "string",
    category: "string",
    includeDisabled: "boolean",
    limit: "number",
  },
  memory_similar: {
    query: "string",
    limit: "number",
  },
  memory_remember: {
    category: "string",
    key: "string",
    value: "string",
  },
  memory_forget: {
    id: "number",
  },
  memory_set_entry_disabled: {
    id: "number",
    disabled: "boolean",
  },
  memory_set_domain: {
    domain: "string",
    enabled: "boolean",
  },
  memory_import_json: {
    json: "string",
    replace: "boolean",
    confirmReplace: "boolean",
  },
  memory_prune: {
    days: "number",
  },
  permission_answer: {
    id: "number",
    allow: "boolean",
  },
  guard_classify: {
    verdict: "string",
  },
  sentinel_history: {
    limit: "number",
  },
  learning_dataset: {
    limit: "number",
  },
  learning_skill_transition: {
    id: "string",
    action: "string",
  },
  learning_skill_rollback: {
    id: "string",
  },
  feedback_record: {
    chainId: "string",
    verdict: "string",
    comment: "string",
  },
  feedback_recent: {
    limit: "number",
  },
  learning_evaluate_rule: {
    name: "string",
  },
  learning_record_experiment: {
    hypothesis: "string",
    metric: "string",
    baseline: "number",
    candidate: "number",
    higherIsBetter: "boolean",
    minGain: "number",
  },
  learning_source_add: {
    uri: "string",
    kind: "string",
    title: "string",
    license: "string",
    trust: "string",
  },
  learning_source_remove: {
    id: "number",
  },
  learning_source_set_status: {
    id: "number",
    status: "string",
  },
  learning_index_source: {
    id: "number",
    maxBytes: "number",
  },
  learning_search: {
    query: "string",
    limit: "number",
  },
  learning_experience: {
    limit: "number",
  },
  knowledge_graph: {
    limit: "number",
  },
  knowledge_path: {
    from: "string",
    to: "string",
    depth: "number",
  },
  update_install: {
    version: "string",
  },
};

/// Обязательные аргументы команды: имя → список имён.
export const REQUIRED_ARGS: Readonly<Record<string, readonly string[]>> = {
  journal_chain: ["id"],
  health_fix: ["id"],
  onboarding_profile: ["name"],
  onboarding_models: ["model"],
  knowledge_feed: ["topic"],
  error_apply: ["action"],
  send_command: ["text"],
  synthesize_speech: ["text"],
  transcribe_audio: ["pcm"],
  voice_stream: ["pcm"],
  set_voice_setting: ["key", "value"],
  memory_similar: ["query"],
  memory_remember: ["category", "key", "value"],
  memory_forget: ["id"],
  memory_set_entry_disabled: ["id", "disabled"],
  memory_set_domain: ["domain", "enabled"],
  memory_import_json: ["json", "replace", "confirmReplace"],
  memory_prune: ["days"],
  permission_answer: ["id", "allow"],
  guard_classify: ["verdict"],
  learning_skill_transition: ["id", "action"],
  learning_skill_rollback: ["id"],
  feedback_record: ["chainId", "verdict"],
  learning_evaluate_rule: ["name"],
  learning_record_experiment: ["hypothesis", "metric", "baseline", "candidate"],
  learning_source_add: ["uri", "kind"],
  learning_source_remove: ["id"],
  learning_source_set_status: ["id", "status"],
  learning_index_source: ["id"],
  learning_search: ["query"],
  knowledge_path: ["from", "to"],
};

/// Команды, которые меняют состояние и потому требуют подтверждения.
export const MUTATING_COMMANDS: ReadonlySet<string> = new Set([
  "health_fix",
  "onboarding_profile",
  "onboarding_models",
  "knowledge_feed",
  "background_reading",
  "error_apply",
  "error_confirm",
  "set_voice_setting",
  "memory_remember",
  "memory_forget",
  "memory_set_entry_disabled",
  "memory_set_domain",
  "memory_import_json",
  "memory_prune",
  "permission_clear",
  "permission_answer",
  "guard_classify",
  "learning_skill_transition",
  "learning_skill_rollback",
  "feedback_record",
  "learning_record_experiment",
  "learning_source_add",
  "learning_source_remove",
  "learning_source_set_status",
  "learning_index_source",
  "learning_idle_maintenance",
  "update_install",
]);
