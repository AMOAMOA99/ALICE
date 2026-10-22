//! Preload-мост Electron.
//!
//! Renderer не получает Node: только `window.alice` с тремя операциями.
//! Контракт совпадает с Tauri-мостом (`ui/src/lib/bridge.ts`) — те же имена
//! команд и те же аргументы, поэтому React-код не переписывается.
//!
//! Файл собирается в CommonJS: при `sandbox: true` Electron требует именно
//! такой preload и не поддерживает ESM-импорты, кроме `electron`.

import { contextBridge, ipcRenderer } from "electron";

/// Ответ main на команду: ошибка передаётся строкой, а не сырым Error,
/// иначе renderer получает служебный префикс `Error invoking remote method`.
type CoreReply = { ok: true; value: unknown } | { ok: false; error: string };

const api = {
  /// Метка оболочки: renderer по ней отличает Electron от Tauri и браузера.
  shell: "electron" as const,

  /// Единственный путь к ядру: команда проверяется по белому списку в main.
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
    return ipcRenderer
      .invoke("alice:invoke", command, args ?? null)
      .then((reply: CoreReply) => {
        if (reply && reply.ok) {
          return reply.value as T;
        }
        throw new Error(
          reply && !reply.ok ? reply.error : "Неизвестный ответ IPC от оболочки",
        );
      });
  },

  /// Честный статус ядра (сейчас — `unavailable`).
  coreStatus(): Promise<unknown> {
    return ipcRenderer.invoke("alice:core-status");
  },

  /// Версия оболочки из `package.json`/установщика.
  version(): Promise<string> {
    return ipcRenderer.invoke("alice:app-version");
  },
};

contextBridge.exposeInMainWorld("alice", Object.freeze(api));
