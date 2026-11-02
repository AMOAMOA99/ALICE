//! Клиент процесса ядра IXI (JSON-RPC 2.0 поверх stdio).
//!
//! Electron не запускает Rust внутри себя и не дублирует логику: он держит
//! отдельный процесс `ixi-core-daemon` и пересылает ему разрешённые команды.
//! Если процесса нет (бинарник не собран) — статус честно `unavailable`, а
//! каждая команда возвращает ошибку, а не выдуманные данные.

import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import * as readline from "node:readline";

import { app } from "electron";

import { COMMANDS } from "./core-contract";

/// Состояние процесса ядра.
export interface CoreStatus {
  /// `unavailable` — бинарника нет; `starting` — запускается; `ready` — отвечает.
  state: "unavailable" | "starting" | "ready" | "failed";
  /// Человеческое объяснение; пустая строка не используется.
  note: string;
  /// Сколько команд разрешено контрактом.
  commands: number;
  /// Версия ядра, если оно уже ответило.
  version: string | null;
  /// PID процесса, если он запущен.
  pid: number | null;
}

interface Pending {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  timer: NodeJS.Timeout;
}

/// Команды, которые могут законно выполняться долго.
const LONG_COMMANDS = new Set([
  "send_command",
  "synthesize_speech",
  "update_check",
  "update_install",
  "filesystem_index",
  "memory_graph_reindex",
]);
const DEFAULT_TIMEOUT_MS = 30_000;
const LONG_TIMEOUT_MS = 300_000;
const VOICE_TIMEOUT_MS = 120_000;

const ROOT = path.resolve(__dirname, "../../..");

let child: ChildProcessWithoutNullStreams | null = null;
let connecting: Promise<void> | null = null;
let stopped = false;
let blockedUntil = 0;
let nextId = 1;
let lastError: string | null = null;
let status: CoreStatus = {
  state: "unavailable",
  note: "Ядро ещё не запускалось",
  commands: COMMANDS.size,
  version: null,
  pid: null,
};

const pending = new Map<number, Pending>();

/// Подписчик на изменение состояния ядра (трей, уведомления).
export type CoreStatusListener = (status: CoreStatus) => void;
const listeners = new Set<CoreStatusListener>();

/// Подписаться на изменения. Возвращает функцию отписки.
export function onCoreStatusChange(listener: CoreStatusListener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function executableCandidates(): string[] {
  const name =
    process.platform === "win32"
      ? "ixi-core-daemon.exe"
      : "ixi-core-daemon";
  const candidates: string[] = [];
  const fromEnv = process.env.IXI_CORE_BIN;
  if (fromEnv && fromEnv.trim()) {
    candidates.push(fromEnv.trim());
  }
  if (app.isPackaged) {
    candidates.push(path.join(process.resourcesPath, "core", name));
    candidates.push(path.join(ROOT, "target", "release", name));
    candidates.push(path.join(ROOT, "target", "debug", name));
  } else {
    // In dev/smoke, prefer the daemon just built for the current checkout.
    // A stale release binary may have a different command contract and must
    // not shadow the matching debug daemon.
    candidates.push(path.join(ROOT, "target", "debug", name));
    candidates.push(path.join(ROOT, "target", "release", name));
  }
  return candidates;
}

function findExecutable(): string | null {
  for (const candidate of executableCandidates()) {
    try {
      if (fs.statSync(candidate).isFile()) {
        return candidate;
      }
    } catch {
      // Кандидата нет — это нормально, проверяем следующий.
    }
  }
  return null;
}

function setStatus(
  next: Partial<CoreStatus> & Pick<CoreStatus, "state" | "note">,
): void {
  const before = `${status.state}|${status.note}|${status.version}|${status.pid}`;
  status = { ...status, ...next, commands: COMMANDS.size };
  const after = `${status.state}|${status.note}|${status.version}|${status.pid}`;
  if (before === after) {
    return;
  }
  for (const listener of listeners) {
    try {
      listener(status);
    } catch {
      // Подписчик не должен ломать ядро.
    }
  }
}

function rejectAll(reason: string): void {
  for (const [id, entry] of pending) {
    clearTimeout(entry.timer);
    entry.reject(new Error(reason));
    pending.delete(id);
  }
}

function handleMessage(line: string): void {
  let message: unknown;
  try {
    message = JSON.parse(line);
  } catch {
    return;
  }
  if (typeof message !== "object" || message === null) {
    return;
  }
  const record = message as Record<string, unknown>;

  if (record.method === "core_ready") {
    const params = (record.params ?? {}) as Record<string, unknown>;
    setStatus({
      state: "ready",
      note: "Ядро отвечает",
      version: typeof params.version === "string" ? params.version : null,
      pid: typeof params.pid === "number" ? params.pid : null,
    });
    return;
  }

  const id = typeof record.id === "number" ? record.id : null;
  if (id === null) {
    return;
  }
  const entry = pending.get(id);
  if (!entry) {
    return;
  }
  pending.delete(id);
  clearTimeout(entry.timer);

  if (record.error && typeof record.error === "object") {
    const error = record.error as Record<string, unknown>;
    entry.reject(
      new Error(
        typeof error.message === "string"
          ? error.message
          : "Ядро вернуло ошибку без описания",
      ),
    );
    return;
  }
  entry.resolve(record.result ?? null);
}

function spawnCore(binary: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const processHandle = spawn(binary, [], {
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    child = processHandle;
    setStatus({
      state: "starting",
      note: `Запуск ядра: ${path.basename(binary)}`,
      pid: processHandle.pid ?? null,
    });

    let settled = false;
    const settleOk = () => {
      if (!settled) {
        settled = true;
        resolve();
      }
    };
    const settleErr = (error: Error) => {
      if (!settled) {
        settled = true;
        reject(error);
      }
    };

    readline.createInterface({ input: processHandle.stdout }).on("line", (line) => {
      handleMessage(line);
      if (status.state === "ready") {
        settleOk();
      }
    });

    readline
      .createInterface({ input: processHandle.stderr })
      .on("line", (line) => {
        const text = line.trim();
        if (text) {
          lastError = text;
        }
      });

    processHandle.once("error", (error) => {
      setStatus({
        state: "failed",
        note: `Ядро не запустилось: ${error.message}`,
      });
      settleErr(error);
      rejectAll(`Ядро не запустилось: ${error.message}`);
    });

    processHandle.once("exit", (code, signal) => {
      child = null;
      const reason = lastError ?? "без вывода";
      setStatus({
        state: "failed",
        note: `Процесс ядра завершился (код ${code ?? "—"}, сигнал ${
          signal ?? "—"
        }): ${reason}`,
        pid: null,
      });
      rejectAll(`Процесс ядра завершился: ${reason}`);
      settleErr(new Error(reason));
    });
  });
}

async function ensureCore(): Promise<void> {
  if (status.state === "ready" && child) {
    return;
  }
  if (connecting) {
    return connecting;
  }
  if (stopped) {
    throw new Error("Ядро остановлено: оболочка завершает работу");
  }
  if (Date.now() < blockedUntil) {
    throw new Error(
      status.note || "Ядро недоступно после недавней ошибки запуска",
    );
  }

  const binary = findExecutable();
  if (!binary) {
    setStatus({
      state: "unavailable",
      note:
        "Ядро не собрано: нет ixi-core-daemon. Соберите: " +
        "cargo build -p ixi-core-daemon (или задайте IXI_CORE_BIN).",
      version: null,
      pid: null,
    });
    throw new Error(status.note);
  }

  lastError = null;
  connecting = spawnCore(binary)
    .catch((error: unknown) => {
      const message = error instanceof Error ? error.message : String(error);
      blockedUntil = Date.now() + 5_000;
      setStatus({ state: "failed", note: `Ядро не запустилось: ${message}` });
      throw new Error(status.note);
    })
    .finally(() => {
      connecting = null;
    });
  return connecting;
}

/// Запустить ядро заранее (не блокирует окно).
export function startCore(): void {
  void ensureCore().catch(() => {
    // Причина уже в статусе; окно покажет её честно.
  });
}

/// Текущий статус ядра.
export function coreStatus(): CoreStatus {
  return { ...status };
}

/// Выполнить команду в процессе ядра.
export async function coreRequest(
  command: string,
  args: unknown,
): Promise<unknown> {
  if (!COMMANDS.has(command)) {
    throw new Error(`Команда IPC не разрешена: ${command}`);
  }
  await ensureCore();

  const processHandle = child;
  if (!processHandle) {
    throw new Error(status.note || "Ядро недоступно");
  }

  const id = nextId++;
  const timeoutMs =
    command === "voice_stream" || command === "transcribe_audio"
      ? VOICE_TIMEOUT_MS
      : LONG_COMMANDS.has(command)
        ? LONG_TIMEOUT_MS
        : DEFAULT_TIMEOUT_MS;

  return new Promise<unknown>((resolve, reject) => {
    const timer = setTimeout(() => {
      pending.delete(id);
      reject(
        new Error(
          `Ядро не ответило за ${Math.round(timeoutMs / 1000)} с: ${command}`,
        ),
      );
    }, timeoutMs);

    pending.set(id, { resolve, reject, timer });

    const payload = JSON.stringify({
      jsonrpc: "2.0",
      id,
      method: command,
      params: args ?? {},
    });

    processHandle.stdin.write(`${payload}\n`, (error) => {
      if (!error) {
        return;
      }
      pending.delete(id);
      clearTimeout(timer);
      reject(new Error(`Запись в ядро не удалась: ${error.message}`));
    });
  });
}

/// Корректно остановить ядро при выходе оболочки.
export function shutdownCore(): void {
  if (stopped) {
    return;
  }
  stopped = true;
  const processHandle = child;
  if (!processHandle) {
    return;
  }
  try {
    processHandle.stdin.write(
      `${JSON.stringify({
        jsonrpc: "2.0",
        id: nextId++,
        method: "core_shutdown",
      })}\n`,
    );
  } catch {
    // Процесс уже мог закрыть stdin — тогда просто убиваем его ниже.
  }
  const killer = setTimeout(() => {
    try {
      processHandle.kill();
    } catch {
      // Процесс уже завершился.
    }
  }, 1_000);
  killer.unref();
}
