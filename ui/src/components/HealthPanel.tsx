import { HeartPulse, RefreshCw, Wrench } from "lucide-react";
import { useCallback, useState } from "react";
import { bridge } from "../lib/bridge";
import { usePolled } from "../hooks/usePolled";
import { messageOf, verdictLabel, verdictTone } from "../lib/format";
import type { ComponentHealth } from "../lib/types";
import { Panel } from "./Panel";

// Панель спрашивает раз в десять секунд: состояние меняется медленно (модель
// упала, компонент не установлен), а частая проверка только жгла бы ядро.
const POLL_MS = 10_000;

/**
 * Панель состояния: что работает, что отвалилось, чего не хватает.
 *
 * Панель молчит, когда всё в порядке: появление зелёного списка пяти строк
 * ради самого списка — шум. При поломке показываются только проблемные
 * компоненты, а исправные перечислены одной строкой внизу.
 *
 * Кнопка «исправить» вызывает действие, которое назвала сама строка
 * состояния: ядро знает, что именно делать, и незнакомое действие — ошибка,
 * а не «ничего не произошло».
 */
export function HealthPanel() {
  const { data, error, loading, refresh } = usePolled(() => bridge.health(), POLL_MS);
  const [busy, setBusy] = useState<string | null>(null);
  const [result, setResult] = useState<{ id: string; text: string } | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  const fix = useCallback(
    async (component: ComponentHealth) => {
      const action = component.action;
      if (!action) {
        return;
      }
      setBusy(action);
      setResult(null);
      setFailure(null);
      try {
        const answer = await bridge.healthFix(action);
        setResult({ id: component.id, text: answer.note });
        // Состояние после починки показываем сразу: ждать следующего опроса
        // человек будет зря.
        refresh();
      } catch (cause) {
        setFailure(messageOf(cause));
      } finally {
        setBusy(null);
      }
    },
    [refresh],
  );

  const problems = (data?.components ?? []).filter((item) => item.verdict !== "ok");
  const healthy = (data?.components ?? []).filter((item) => item.verdict === "ok");

  return (
    <Panel
      title="Что работает, а что требует внимания"
      icon={<HeartPulse size={16} />}
      className="span-2"
      aside={
        data ? (
          <span className={`pill pill--${verdictTone(data.verdict)} pill--compact`}>
            <span className="pill__dot" aria-hidden="true" />
            {data.ok} из {data.total} в порядке
          </span>
        ) : (
          <button type="button" className="link" onClick={refresh}>
            проверить
          </button>
        )
      }
    >
      {data ? (
        problems.length === 0 ? (
          <p className="health__calm">
            <HeartPulse size={14} aria-hidden="true" />
            Всё в порядке: {healthy.map((item) => item.name).join(", ")}.
          </p>
        ) : (
          <ul className="health">
            {problems.map((component) => (
              <li
                key={component.id}
                className={`health__row health__row--${verdictTone(component.verdict)}`}
              >
                <div className="health__text">
                  <strong>{component.name}</strong>
                  <small>{component.detail}</small>
                  {component.fix ? <small className="health__fix">{component.fix}</small> : null}
                </div>
                <span
                  className={`pill pill--${verdictTone(component.verdict)} pill--compact`}
                  data-verdict={component.verdict}
                >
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
              </li>
            ))}
          </ul>
        )
      ) : (
        <div className="empty">
          <HeartPulse size={22} />
          <strong>{loading ? "Проверяем компоненты" : "Состояние недоступно"}</strong>
          <span>{error ?? "Ядро ещё не ответило на запрос состояния."}</span>
        </div>
      )}

      {result ? (
        <p className="notice notice--ok" role="status">
          {result.text}
        </p>
      ) : null}
      {failure ? (
        <p className="notice notice--error" role="alert">
          {failure}
        </p>
      ) : null}

      {data && healthy.length > 0 && problems.length > 0 ? (
        <p className="note">В порядке: {healthy.map((item) => item.name).join(", ")}.</p>
      ) : null}
      {data ? (
        <button type="button" className="link" onClick={refresh}>
          <RefreshCw size={12} aria-hidden="true" /> обновить
        </button>
      ) : null}
    </Panel>
  );
}
