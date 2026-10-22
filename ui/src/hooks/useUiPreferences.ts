import { useCallback, useEffect, useState } from "react";
import {
  applyPreferences,
  DEFAULT_UI_PREFERENCES,
  loadPreferences,
  savePreferences,
  type UiPreferences,
} from "../lib/preferences";

export interface UiPreferencesController {
  preferences: UiPreferences;
  update: (patch: Partial<UiPreferences>) => void;
  reset: () => void;
}

/** Настройки оформления: применяются сразу и переживают перезапуск окна. */
export function useUiPreferences(): UiPreferencesController {
  const [preferences, setPreferences] = useState<UiPreferences>(() =>
    loadPreferences(),
  );

  useEffect(() => {
    applyPreferences(document.documentElement, preferences);
    savePreferences(preferences);
  }, [preferences]);

  const update = useCallback((patch: Partial<UiPreferences>) => {
    setPreferences((current) => ({ ...current, ...patch }));
  }, []);

  const reset = useCallback(() => {
    setPreferences({ ...DEFAULT_UI_PREFERENCES });
  }, []);

  return { preferences, update, reset };
}
