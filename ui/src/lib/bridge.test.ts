import { describe, expect, it } from "vitest";
import { BridgeError, bridge, hasCore, isElectron, isTauri } from "./bridge";
import type { AliceElectronBridge } from "./electron";

const TEST_TIMEOUT = 2000;

function electronBridge(
  invoke: AliceElectronBridge["invoke"],
): AliceElectronBridge {
  return {
    shell: "electron",
    invoke,
    coreStatus: async () => ({
      state: "unavailable",
      note: "ядро не подключено",
      commands: 34,
    }),
    version: async () => "0.12.0",
  };
}

describe("bridge", () => {
  it(
    "does not pretend to have a core outside the Tauri shell",
    async () => {
      expect(isTauri()).toBe(false);
      expect(isElectron()).toBe(false);
      expect(hasCore()).toBe(false);
      await expect(bridge.systemState()).rejects.toThrow(
        /Оболочка Tauri\/Electron не запущена/,
      );
    },
    TEST_TIMEOUT,
  );

  it(
    "rejects telemetry, events and commands with the same honest error",
    async () => {
      await expect(bridge.telemetry()).rejects.toThrow(/Tauri/);
      await expect(bridge.events()).rejects.toThrow(/Tauri/);
      await expect(bridge.tasks()).rejects.toThrow(/Tauri/);
      await expect(bridge.sendCommand("статус")).rejects.toThrow(/Tauri/);
      await expect(bridge.synthesizeSpeech("статус")).rejects.toThrow(/Tauri/);
    },
    TEST_TIMEOUT,
  );

  it(
    "routes commands through the Electron preload bridge",
    async () => {
      const calls: Array<[string, Record<string, unknown> | undefined]> = [];
      window.alice = electronBridge(async <T,>(
        command: string,
        args?: Record<string, unknown>,
      ) => {
        calls.push([command, args]);
        return { profile: "electron-test" } as T;
      });

      try {
        expect(isElectron()).toBe(true);
        expect(hasCore()).toBe(true);
        await expect(bridge.systemState()).resolves.toEqual({
          profile: "electron-test",
        });
        expect(calls).toEqual([["system_state", undefined]]);
      } finally {
        delete window.alice;
      }
    },
    TEST_TIMEOUT,
  );

  it(
    "wraps preload failures in BridgeError and keeps the honest reason",
    async () => {
      window.alice = electronBridge(async () => {
        throw new Error("Ядро ALICE не подключено: процесс ядра не запущен");
      });

      try {
        const failure = bridge.systemState();
        await expect(failure).rejects.toBeInstanceOf(BridgeError);
        await expect(failure).rejects.toThrow(/процесс ядра не запущен/);
      } finally {
        delete window.alice;
      }
    },
    TEST_TIMEOUT,
  );
});
