//! Иконка в системном трее (этап 13, подэтап 5).
//!
//! Трей живёт отдельно от окна: Command Center можно свернуть в трей и открыть
//! снова, не завершая ядро. Пункты меню честно показывают состояние ядра и
//! зарегистрированную горячую клавишу.

import { Menu, Tray, nativeImage } from "electron";
import * as fs from "node:fs";
import * as path from "node:path";

/// Действия, которые окно предоставляет трею.
export interface TrayActions {
  onShow: () => void;
  onHide: () => void;
  onQuit: () => void;
}

/// Управление треем из main.
export interface TrayController {
  /// Обновить подпись состояния ядра.
  setCoreStatus(state: string, note: string): void;
  /// Показать зарегистрированную горячую клавишу.
  setShortcut(accelerator: string, registered: boolean, note: string): void;
  /// Убрать иконку (при выходе).
  destroy(): void;
}

const CORE_LABELS: Readonly<Record<string, string>> = {
  ready: "готово",
  starting: "запускается",
  unavailable: "нет процесса",
  failed: "ошибка",
};

function iconPath(): string {
  return path.resolve(__dirname, "../../../assets/alice.ico");
}

/// Создать трей. `null` — иконка недоступна: тогда честно нет трея, а не
/// пустая иконка-заглушка.
export function createTray(actions: TrayActions): TrayController | null {
  const file = iconPath();
  if (!fs.existsSync(file)) {
    return null;
  }
  const icon = nativeImage.createFromPath(file);
  if (icon.isEmpty()) {
    return null;
  }

  const tray = new Tray(icon);
  tray.setToolTip("A.L.I.C.E. — Command Center");

  let coreState = "starting";
  let coreNote = "";
  let shortcut = {
    accelerator: "",
    registered: false,
    note: "не зарегистрирована",
  };

  const rebuild = () => {
    const coreLabel = CORE_LABELS[coreState] ?? coreState;
    const menu = Menu.buildFromTemplate([
      {
        label: "Открыть Command Center",
        click: () => actions.onShow(),
      },
      {
        label: "Свернуть в трей",
        click: () => actions.onHide(),
      },
      { type: "separator" },
      {
        label: coreNote
          ? `Ядро: ${coreLabel} — ${coreNote}`
          : `Ядро: ${coreLabel}`,
        enabled: false,
      },
      {
        label: shortcut.registered
          ? `Окно: ${shortcut.accelerator}`
          : `Горячая клавиша: ${shortcut.note}`,
        enabled: false,
      },
      { type: "separator" },
      {
        label: "Выход",
        click: () => actions.onQuit(),
      },
    ]);
    tray.setContextMenu(menu);
    tray.setToolTip(
      coreState === "failed"
        ? "A.L.I.C.E. — ядро недоступно"
        : "A.L.I.C.E. — Command Center",
    );
  };

  tray.on("double-click", () => actions.onShow());
  rebuild();

  return {
    setCoreStatus(state: string, note: string): void {
      coreState = state;
      coreNote = note;
      rebuild();
    },
    setShortcut(accelerator: string, registered: boolean, note: string): void {
      shortcut = { accelerator, registered, note };
      rebuild();
    },
    destroy(): void {
      tray.destroy();
    },
  };
}
