//! Глобальная горячая клавиша окна (этап 13, подэтап 5).
//!
//! Голосовая клавиша `Ctrl+Alt+Space` принадлежит Rust-ядру (push-to-talk),
//! поэтому оболочка занимает отдельное сочетание — по умолчанию `Ctrl+Alt+A`:
//! показать/скрыть Command Center. Сочетание можно переопределить переменной
//! `ALICE_TOGGLE_SHORTCUT` (формат Electron accelerator).

import { globalShortcut } from "electron";

/// Результат регистрации: интерфейс показывает его честно, без обещаний.
export interface ShortcutState {
  accelerator: string;
  registered: boolean;
  note: string;
}

const DEFAULT_ACCELERATOR = "Control+Alt+A";

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/// Зарегистрировать переключение окна.
export function registerToggleShortcut(toggle: () => void): ShortcutState {
  const accelerator =
    process.env.ALICE_TOGGLE_SHORTCUT?.trim() || DEFAULT_ACCELERATOR;
  try {
    const registered = globalShortcut.register(accelerator, toggle);
    if (!registered) {
      return {
        accelerator,
        registered: false,
        note: "сочетание занято другой программой",
      };
    }
    return { accelerator, registered: true, note: "зарегистрирована" };
  } catch (error) {
    return {
      accelerator,
      registered: false,
      note: `некорректное сочетание: ${message(error)}`,
    };
  }
}

/// Освободить все сочетания при выходе.
export function releaseShortcuts(): void {
  globalShortcut.unregisterAll();
}
