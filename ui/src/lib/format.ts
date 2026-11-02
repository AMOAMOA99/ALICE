import type { AiMode, HealthVerdict, Status } from "./types";

export const STATUS_LABEL: Record<Status, string> = {
  ready: "Готово",
  available: "Доступно",
  degraded: "Ограничено",
  initializing: "Запуск",
  paused: "Пауза",
  unavailable: "Недоступно",
  failed: "Ошибка",
};

const TASK_STATE_LABELS: Record<string, string> = {
  created: "Создана",
  awaitingplanning: "Ожидает начала",
  running: "Выполняется",
  awaitingconfirmation: "Ждёт подтверждения",
  suspended: "Приостановлена",
  cancelling: "Останавливается",
  completed: "Завершена",
  partiallycompleted: "Завершена частично",
  failed: "Не выполнена",
};

const EVENT_SOURCE_LABELS: Record<string, string> = {
  core: "IXI",
  agent: "Помощник",
  planner: "Планирование",
  memory: "Память",
  voice: "Голос",
  vision: "Экран",
  telemetry: "Компьютер",
  sentinel: "Безопасность",
  learning: "Обучение",
};

export function statusLabel(status: Status): string {
  return STATUS_LABEL[status];
}

// Единственный TTS проекта — Qwen3-TTS Base (ADR-0019). Не подменяем
// фактический движок демонстрационным названием.
export const ENGINE_LABEL: Record<string, string> = {
  "qwen3-tts": "Qwen3-TTS Base",
};

export function engineLabel(engine: string | null | undefined): string {
  if (!engine) {
    return "движок не сообщён";
  }
  return ENGINE_LABEL[engine] ?? engine;
}

export function taskStateLabel(state: string): string {
  const normalized = state.replace(/[_\s-]/g, "").toLowerCase();
  return TASK_STATE_LABELS[normalized] ?? state;
}

export function eventSourceLabel(source: string): string {
  const normalized = source.trim().toLowerCase();
  return EVENT_SOURCE_LABELS[normalized] ?? source;
}

export function aiModeLabel(mode: AiMode | null | undefined): string {
  switch (mode) {
    case "local":
      return "локально";
    case "remote":
      return "удалённо";
    case "unavailable":
      return "недоступно";
    default:
      return "режим не сообщён";
  }
}

export function statusTone(status: Status): "ok" | "warn" | "err" | "idle" {
  switch (status) {
    case "ready":
    case "available":
      return "ok";
    case "degraded":
    case "initializing":
    case "paused":
      return "warn";
    case "failed":
      return "err";
    case "unavailable":
      return "idle";
  }
}

/**
 * Вердикт компонента по-русски.
 *
 * Подписи живут здесь, а не в ядре: ядро отвечает за состояние, человек — за
 * язык. Дублировать подписи в ядре и в интерфейсе значило бы получить две
 * правды об одном и том же.
 */
export const VERDICT_LABEL: Record<HealthVerdict, string> = {
  ok: "В порядке",
  degraded: "С ограничениями",
  failed: "Не работает",
  missing: "Не установлен",
};

export function verdictLabel(verdict: HealthVerdict): string {
  return VERDICT_LABEL[verdict];
}

export function verdictTone(verdict: HealthVerdict): "ok" | "warn" | "err" | "idle" {
  switch (verdict) {
    case "ok":
      return "ok";
    case "degraded":
      return "warn";
    case "failed":
      return "err";
    case "missing":
      return "idle";
  }
}

export function pct(ratio: number | null | undefined): string {
  if (ratio === null || ratio === undefined || Number.isNaN(ratio)) {
    return "—";
  }
  return `${Math.round(Math.max(0, Math.min(1, ratio)) * 100)} %`;
}

export function gib(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return "—";
  }
  return `${value.toFixed(1)} ГиБ`;
}

export function formatBytes(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return "—";
  }
  if (value < 1024) {
    return `${Math.round(value)} Б`;
  }
  const units = ["КиБ", "МиБ", "ГиБ"];
  let size = value / 1024;
  let index = 0;
  while (size >= 1024 && index < units.length - 1) {
    size /= 1024;
    index += 1;
  }
  return `${size.toFixed(size >= 10 ? 0 : 1)} ${units[index]}`;
}

export function ratio(used: number, total: number): number {
  if (!Number.isFinite(used) || !Number.isFinite(total) || total <= 0) {
    return 0;
  }
  return Math.max(0, Math.min(1, used / total));
}

export function uptime(seconds: number): string {
  const safe = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(safe / 3600);
  const minutes = Math.floor((safe % 3600) / 60);
  const secs = safe % 60;
  if (hours > 0) {
    return `${hours} ч ${minutes.toString().padStart(2, "0")} мин`;
  }
  if (minutes > 0) {
    return `${minutes} мин ${secs.toString().padStart(2, "0")} с`;
  }
  return `${secs} с`;
}

export function clockTime(timestampMs: number | null | undefined): string {
  if (!timestampMs) {
    return "—";
  }
  return new Date(timestampMs).toLocaleTimeString("ru-RU", {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function shortDate(timestampMs: number | null | undefined): string {
  if (!timestampMs) {
    return "—";
  }
  return new Date(timestampMs).toLocaleTimeString("ru-RU", {
    hour: "2-digit",
    minute: "2-digit",
  });
}

/**
 * Текст ошибки для показа человеку.
 *
 * Одна копия на весь интерфейс: пока их было две, третья появилась бы вместе
 * с первым новым экраном, и сообщения об одной и той же ошибке разошлись бы.
 */
export function messageOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}
