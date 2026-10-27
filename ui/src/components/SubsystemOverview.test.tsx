import { describe, expect, it } from "vitest";
import type { SystemState } from "../lib/types";
import { modulesFor } from "./SubsystemOverview";

const state: SystemState = {
  schemaVersion: 1,
  version: "0.12.0",
  profile: "Balanced",
  uptimeSecs: 10,
  core: { status: "ready", degraded: false, diagnostics: null, message: null },
  ai: {
    status: "ready",
    provider: "llama.cpp",
    model: "Qwen3-4B",
    mode: "local",
    note: null,
    vramState: "loaded",
    vramMb: 3000,
  },
  voice: {
    tts: "ready",
    asr: "ready",
    speaker: "clone",
    autoSpeak: true,
    note: null,
    engine: "qwen3-tts",
    model: "Qwen3-TTS-12Hz-1.7B-Base",
    language: "ru",
    vramMb: 100,
    latencyMs: 10,
    rtf: 1,
    cached: false,
  },
  memory: {
    status: "ready",
    domains: 2,
    entries: 5,
    sizeBytes: 1024,
    breakdown: [],
    note: null,
  },
  planner: "ready",
  vision: { status: "ready", uia: true, ocr: true, note: null },
  pcControl: "ready",
  network: { status: "degraded", note: "проверка не завершена" },
  integrations: [
    { id: "media", name: "Медиа", status: "ready", note: "SMTC" },
  ],
  learning: { status: "unavailable", note: "этап не начат" },
  vram: {
    capacityMib: 12288,
    externalMib: 1600,
    reservedMib: 3000,
    availableMib: 7688,
    holders: [
      {
        owner: "llm:qwen3-4b-instruct-2507-q4",
        priority: "interactive",
        state: "loaded",
        mib: 3000,
      },
    ],
  },
  capturedAt: 1700000000000,
};

describe("modulesFor", () => {
  it("maps real subsystem states without inventing green statuses", () => {
    const rows = modulesFor(state, 3);
    expect(rows).toHaveLength(10);

    const tts = rows.find((row) => row.key === "tts");
    expect(tts?.status).toBe("ready");
    expect(tts?.note).toContain("Qwen3-TTS Base");
    expect(tts?.note).toContain("Qwen3-TTS-12Hz-1.7B-Base");

    const network = rows.find((row) => row.key === "network");
    expect(network?.status).toBe("degraded");
    expect(network?.note).toContain("Интеграций: 1");

    const learning = rows.find((row) => row.key === "learning");
    expect(learning?.status).toBe("unavailable");

    const planner = rows.find((row) => row.key === "planner");
    expect(planner?.note).toContain("3");
  });

  it("points every module at an existing section", () => {
    const rows = modulesFor(state, null);
    for (const row of rows) {
      expect(row.section.length).toBeGreaterThan(0);
    }
  });
});
