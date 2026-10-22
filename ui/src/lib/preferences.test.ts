import { describe, expect, it } from "vitest";
import {
  applyPreferences,
  DEFAULT_UI_PREFERENCES,
  loadPreferences,
  normalizePreferences,
  savePreferences,
  UI_PREFERENCES_KEY,
  type UiPreferences,
} from "./preferences";

class MemoryStorage implements Storage {
  private readonly data = new Map<string, string>();

  get length(): number {
    return this.data.size;
  }

  clear(): void {
    this.data.clear();
  }

  getItem(key: string): string | null {
    return this.data.get(key) ?? null;
  }

  key(index: number): string | null {
    return [...this.data.keys()][index] ?? null;
  }

  removeItem(key: string): void {
    this.data.delete(key);
  }

  setItem(key: string, value: string): void {
    this.data.set(key, value);
  }
}

describe("preferences", () => {
  it("falls back to defaults for unknown or broken values", () => {
    expect(normalizePreferences(null)).toEqual(DEFAULT_UI_PREFERENCES);
    expect(
      normalizePreferences({
        motion: "warp",
        glow: 42,
        transparency: "yes",
        density: "tiny",
        accent: "pink",
        refreshMs: 7,
      }),
    ).toEqual(DEFAULT_UI_PREFERENCES);
  });

  it("keeps valid fields and repairs only the rest", () => {
    const preferences = normalizePreferences({
      motion: "off",
      glow: "strong",
      transparency: false,
      density: "compact",
      accent: "cyan",
      refreshMs: 5000,
    });
    expect(preferences).toEqual({
      motion: "off",
      glow: "strong",
      transparency: false,
      density: "compact",
      accent: "cyan",
      refreshMs: 5000,
    });
  });

  it("saves and restores preferences", () => {
    const storage = new MemoryStorage();
    const custom: UiPreferences = {
      ...DEFAULT_UI_PREFERENCES,
      density: "compact",
      refreshMs: 5000,
    };
    savePreferences(custom, storage);
    expect(storage.getItem(UI_PREFERENCES_KEY)).toContain("compact");
    expect(loadPreferences(storage)).toEqual(custom);
  });

  it("returns defaults for corrupted storage instead of throwing", () => {
    const storage = new MemoryStorage();
    storage.setItem(UI_PREFERENCES_KEY, "{ not json");
    expect(loadPreferences(storage)).toEqual(DEFAULT_UI_PREFERENCES);
  });

  it("applies preferences as data attributes", () => {
    const root = document.createElement("html");
    applyPreferences(root, {
      ...DEFAULT_UI_PREFERENCES,
      motion: "off",
      glow: "strong",
      transparency: false,
      density: "compact",
      accent: "indigo",
    });
    expect(root.dataset.motion).toBe("off");
    expect(root.dataset.glow).toBe("strong");
    expect(root.dataset.transparency).toBe("off");
    expect(root.dataset.density).toBe("compact");
    expect(root.dataset.accent).toBe("indigo");
  });
});
