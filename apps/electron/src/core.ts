//! Контракт IPC между Electron-оболочкой и ядром ALICE.
//!
//! Список команд — это ровно тот набор, который сегодня отдают Tauri-команды
//! `apps/desktop`. Renderer не может вызвать ничего вне списка: main проверяет
//! имя до обращения к ядру (ADR-0023, «Безопасность»).

/// Имена команд, разрешённых к вызову из renderer.
///
/// Порядок и состав совпадают с `tauri::generate_handler!` в `apps/desktop`.
/// При добавлении команды в ядро её нужно добавить и сюда, иначе вызов честно
/// получит отказ «команда не разрешена».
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

/// Состояние связи с ядром.
export interface CoreStatus {
  /// `unavailable` — процесса ядра нет; `ready` — ядро отвечает.
  state: "unavailable" | "ready" | "starting";
  /// Человеческое объяснение; пустая строка не используется.
  note: string;
  /// Сколько команд разрешено контрактом.
  commands: number;
}

/// Ядро ещё не подключено к Electron (подэтап 4 ADR-0023).
export class CoreUnavailableError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "CoreUnavailableError";
  }
}

/// Честный статус: оболочка запущена, ядро — нет.
export function coreStatus(): CoreStatus {
  return {
    state: "unavailable",
    note:
      "Ядро ALICE не подключено: Electron-оболочка работает без процесса ядра " +
      "(подэтап 4 ADR-0023). Фиктивные данные не подставляются.",
    commands: COMMANDS.size,
  };
}

/// Запрос к ядру. Пока процесса ядра нет — только честная ошибка.
export async function coreRequest(
  _command: string,
  _args: unknown,
): Promise<unknown> {
  throw new CoreUnavailableError(
    "Ядро ALICE не подключено: процесс ядра ещё не запущен " +
      "(подэтап 4 ADR-0023). Интерфейс не подставляет выдуманные данные.",
  );
}
