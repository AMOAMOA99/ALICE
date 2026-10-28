// Типы моста Electron: preload отдаёт ровно `window.ixi`.
// Декларация отдельная, чтобы UI-код не зависел от Electron-пакета.

export interface IxiCoreStatus {
  state: "unavailable" | "ready" | "starting";
  note: string;
  commands: number;
}

export interface IxiElectronBridge {
  readonly shell: "electron";
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  coreStatus(): Promise<IxiCoreStatus>;
  version(): Promise<string>;
}

declare global {
  interface Window {
    /// Есть только в Electron-оболочке; в другом окружении — undefined.
    ixi?: IxiElectronBridge;
  }
}

export {};
