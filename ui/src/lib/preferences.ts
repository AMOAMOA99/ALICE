// Настройки оформления Command Center. Хранятся локально в renderer-е
// (localStorage) и применяются к <html> через data-атрибуты; никаких
// секретов и системных параметров здесь нет.

export type MotionPreference = "system" | "full" | "off";
export type GlowPreference = "soft" | "strong" | "off";
export type DensityPreference = "comfortable" | "compact";
export type AccentPreference = "violet" | "indigo" | "cyan";
export type RefreshPreference = 1000 | 2000 | 5000;

export interface UiPreferences {
  /** system — уважать prefers-reduced-motion, full — всегда, off — без анимаций. */
  motion: MotionPreference;
  /** Интенсивность свечения панелей и ядра. */
  glow: GlowPreference;
  /** Полупрозрачные поверхности и размытие фона. */
  transparency: boolean;
  /** Плотность главной панели. */
  density: DensityPreference;
  /** Цветовой профиль акцентов. */
  accent: AccentPreference;
  /** Частота обновления системной телеметрии, мс. */
  refreshMs: RefreshPreference;
}

export const UI_PREFERENCES_KEY = "alice.ui.preferences.v1";

export const DEFAULT_UI_PREFERENCES: UiPreferences = {
  motion: "system",
  glow: "soft",
  transparency: true,
  density: "comfortable",
  accent: "violet",
  refreshMs: 2000,
};

const MOTION: readonly MotionPreference[] = ["system", "full", "off"];
const GLOW: readonly GlowPreference[] = ["soft", "strong", "off"];
const DENSITY: readonly DensityPreference[] = ["comfortable", "compact"];
const ACCENT: readonly AccentPreference[] = ["violet", "indigo", "cyan"];
const REFRESH: readonly RefreshPreference[] = [1000, 2000, 5000];

/** Приводит произвольное значение (из localStorage) к допустимым настройкам. */
export function normalizePreferences(raw: unknown): UiPreferences {
  if (typeof raw !== "object" || raw === null) {
    return { ...DEFAULT_UI_PREFERENCES };
  }
  const source = raw as Record<string, unknown>;
  return {
    motion: pick(MOTION, source.motion, DEFAULT_UI_PREFERENCES.motion),
    glow: pick(GLOW, source.glow, DEFAULT_UI_PREFERENCES.glow),
    transparency:
      typeof source.transparency === "boolean"
        ? source.transparency
        : DEFAULT_UI_PREFERENCES.transparency,
    density: pick(DENSITY, source.density, DEFAULT_UI_PREFERENCES.density),
    accent: pick(ACCENT, source.accent, DEFAULT_UI_PREFERENCES.accent),
    refreshMs: pick(REFRESH, source.refreshMs, DEFAULT_UI_PREFERENCES.refreshMs),
  };
}

/** Читает настройки; повреждённое или недоступное хранилище не роняет UI. */
export function loadPreferences(storage?: Storage | null): UiPreferences {
  const target = storage ?? safeStorage();
  if (!target) {
    return { ...DEFAULT_UI_PREFERENCES };
  }
  try {
    const text = target.getItem(UI_PREFERENCES_KEY);
    if (!text) {
      return { ...DEFAULT_UI_PREFERENCES };
    }
    return normalizePreferences(JSON.parse(text) as unknown);
  } catch {
    return { ...DEFAULT_UI_PREFERENCES };
  }
}

/** Сохраняет настройки; недоступное хранилище — не ошибка интерфейса. */
export function savePreferences(
  preferences: UiPreferences,
  storage?: Storage | null,
): void {
  const target = storage ?? safeStorage();
  if (!target) {
    return;
  }
  try {
    target.setItem(UI_PREFERENCES_KEY, JSON.stringify(preferences));
  } catch {
    // Приватный режим или переполненное хранилище: настройки живут до выхода.
  }
}

/**
 * Применяет настройки к корню документа. CSS читает data-атрибуты и
 * переопределяет токены, поэтому изменения видны без перезапуска.
 */
export function applyPreferences(
  root: HTMLElement,
  preferences: UiPreferences,
): void {
  root.dataset.motion = preferences.motion;
  root.dataset.glow = preferences.glow;
  root.dataset.transparency = preferences.transparency ? "on" : "off";
  root.dataset.density = preferences.density;
  root.dataset.accent = preferences.accent;
}

function pick<T extends string | number>(
  allowed: readonly T[],
  value: unknown,
  fallback: T,
): T {
  return allowed.includes(value as T) ? (value as T) : fallback;
}

function safeStorage(): Storage | null {
  try {
    return typeof window === "undefined" ? null : window.localStorage;
  } catch {
    return null;
  }
}
