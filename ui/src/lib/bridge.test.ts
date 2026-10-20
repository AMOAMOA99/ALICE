import { describe, expect, it } from "vitest";
import { bridge, isTauri } from "./bridge";

const TEST_TIMEOUT = 2000;

describe("bridge", () => {
  it(
    "does not pretend to have a core outside the Tauri shell",
    async () => {
      expect(isTauri()).toBe(false);
      await expect(bridge.systemState()).rejects.toThrow(
        /Оболочка Tauri не запущена/,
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
});
