// Типы моста Electron: preload отдаёт ровно `window.alice`.
// Декларация отдельная, чтобы UI-код не зависел от Electron-пакета.

export interface AliceCoreStatus {
  state: "unavailable" | "ready" | "starting";
  note: string;
  commands: number;
}

export interface AliceElectronBridge {
  readonly shell: "electron";
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  coreStatus(): Promise<AliceCoreStatus>;
  version(): Promise<string>;
}

declare global {
  interface Window {
    /// Есть только в Electron-оболочке; в Tauri и браузере — undefined.
    alice?: AliceElectronBridge;
  }
}

export {};
