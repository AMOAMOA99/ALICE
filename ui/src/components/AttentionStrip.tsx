import { HeartPulse, Rocket, Wrench } from "lucide-react";
import { useCallback, useState } from "react";
import { bridge } from "../lib/bridge";
import { usePolled } from "../hooks/usePolled";
import { messageOf, verdictLabel, verdictTone } from "../lib/format";
import type { ComponentHealth } from "../lib/types";
import { SetupWizard } from "./SetupWizard";

// Состояние меняется медленно (модель упала, компонент не установлен):
// редкий опрос не жжёт ядро. После действия — обновление сразу.
const HEALTH_POLL_MS = 10_000;
const ONBOARDING_POLL_MS = 15_000;

/**
 * Полоса внимания на сцене: что нужно починить или настроить.
 *
 * Правило концепта — «панель молчит, когда всё в порядке»: полоса не
 * рисуется вовсе, пока мастеру есть чем заняться и у компонентов нет
 * проблем. Каждая проблема — одна строка; мастер первого запуска
 * раскрывается в компактные шаги, компонент чинится кнопкой, которую
 * назвало само состояние.
 */
export function AttentionStrip() {
  const health = usePolled(() => bridge.health(), HEALTH_POLL_MS);
  const onboarding = usePolled(() => bridge.onboarding(), ONBOARDING_POLL_MS);
  const [open, setOpen] = useState<"wizard" | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  const problems = (health.data?.components ?? []).filter(
    (item) => item.verdict !== "ok",
  );
  const needsSetup = onboarding.data?.done === false;

  const fix = useCallback(
    async (component: ComponentHealth) => {
      const action = component.action;
      if (!action) {
        return;
      }
      setBusy(action);
      setNote(null);
      setFailure(null);
      try {
        const answer = await bridge.healthFix(action);
        setNote(answer.note);
        health.refresh();
      } catch (cause) {
        setFailure(messageOf(cause));
      } finally {
        setBusy(null);
      }
    },
    [health],
  );

  // Нет данных или всё в порядке — полосы нет: тишина и есть «всё хорошо».
  if (!health.data && !onboarding.data) {
    return null;
  }
  if (problems.length === 0 && !needsSetup) {
    return null;
  }

  return (
    <div className="strip" aria-label="Требует внимания">
      {needsSetup ? (
        <div className="strip__item">
          <button
            type="button"
            className="strip__row"
            aria-expanded={open === "wizard"}
            onClick={() => setOpen(open === "wizard" ? null : "wizard")}
          >
            <span className="strip__icon strip__icon--warn" aria-hidden="true">
              <Rocket size={14} />
            </span>
            <span className="strip__text">
              <strong>Первый запуск не завершён</strong>
              <small>
                {onboarding.data?.download?.state === "running"
                  ? "идёт загрузка компонентов"
                  : "профиль, модели и голос — по шагам"}
              </small>
            </span>
            <span className="strip__hint">
              {open === "wizard" ? "свернуть" : "настроить"}
            </span>
          </button>
          {open === "wizard" ? (
            <div className="strip__expand">
              <SetupWizard bare />
            </div>
          ) : null}
        </div>
      ) : null}

      {problems.map((component) => (
        <div className="strip__item" key={component.id}>
          <div className="strip__row strip__row--static">
            <span
              className={`strip__icon strip__icon--${verdictTone(component.verdict)}`}
              aria-hidden="true"
            >
              <HeartPulse size={14} />
            </span>
            <span className="strip__text">
              <strong>{component.name}</strong>
              <small>{component.detail}</small>
            </span>
            <span className={`pill pill--${verdictTone(component.verdict)} pill--compact`}>
              <span className="pill__dot" aria-hidden="true" />
              {verdictLabel(component.verdict)}
            </span>
            {component.action ? (
              <button
                type="button"
                className="button button--tiny"
                disabled={busy === component.action}
                onClick={() => void fix(component)}
              >
                <Wrench size={12} aria-hidden="true" />
                {busy === component.action ? "Выполняется…" : "Исправить"}
              </button>
            ) : null}
          </div>
        </div>
      ))}

      {note ? (
        <p className="strip__note strip__note--ok" role="status">
          {note}
        </p>
      ) : null}
      {failure ? (
        <p className="strip__note strip__note--err" role="alert">
          {failure}
        </p>
      ) : null}
    </div>
  );
}
