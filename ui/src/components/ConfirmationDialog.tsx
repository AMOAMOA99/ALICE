import { ShieldAlert, ShieldCheck, ShieldX } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { bridge, hasCore } from "../lib/bridge";
import type { PendingConfirmation } from "../lib/types";

/**
 * Диалог подтверждения рискованного действия.
 *
 * Ядро останавливается на действии, которое политика не разрешила молча, и
 * ждёт ответа человека. Интерфейс показывает, что именно собираются сделать
 * и откуда это взялось: если действие выросло из содержимого страницы, об этом
 * сказано прямо — подтверждать внешний текст молча нельзя.
 *
 * Без ответа действие не выполняется: ядро само снимает запрос по таймауту.
 */
export function ConfirmationDialog() {
  const [pending, setPending] = useState<PendingConfirmation[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<number | null>(null);

  const load = useCallback(() => {
    if (!hasCore()) {
      return;
    }
    bridge
      .permissionPending()
      .then((next) => {
        setPending(next);
        setError(null);
      })
      .catch((cause: unknown) => {
        setError(
          cause instanceof Error ? cause.message : "Запрос подтверждения не прочитан",
        );
      });
  }, []);

  // Опрос короткий: ответ нужен сейчас, а не через полминуты.
  useEffect(() => {
    if (!hasCore()) {
      return;
    }
    load();
    const timer = window.setInterval(load, 1000);
    return () => window.clearInterval(timer);
  }, [load]);

  const answer = async (id: number, allow: boolean) => {
    setBusyId(id);
    setError(null);
    try {
      await bridge.permissionAnswer(id, allow);
    } catch (cause: unknown) {
      setError(
        cause instanceof Error ? cause.message : "Ответ не доставлен ядру",
      );
    } finally {
      setBusyId(null);
      load();
    }
  };

  if (pending.length === 0) {
    return error ? (
      <div className="confirm confirm--error" role="status">
        <ShieldX size={16} aria-hidden="true" />
        <span>{error}</span>
      </div>
    ) : null;
  }

  return (
    <div className="confirm" role="alertdialog" aria-label="Требуется подтверждение">
      {pending.map((request) => {
        const untrusted = request.provenance === "untrusted";
        return (
          <div
            key={request.id}
            className={`confirm__item${untrusted ? " confirm__item--untrusted" : ""}`}
          >
            <span className="confirm__icon" aria-hidden="true">
              {untrusted ? <ShieldAlert size={18} /> : <ShieldCheck size={18} />}
            </span>
            <div className="confirm__body">
              <strong className="confirm__title">
                {untrusted
                  ? "ALICE хочет выполнить действие, найденное в чужих данных"
                  : "ALICE просит подтвердить действие"}
              </strong>
              <p className="confirm__desc">
                {request.description || request.action}
              </p>
              <small className="confirm__meta">
                {request.action} · риск {request.risk} ·{" "}
                {untrusted
                  ? "источник: внешние данные (экран, страница, файл)"
                  : "источник: ваша просьба"}
                {request.reason ? ` · ${request.reason}` : ""}
              </small>
            </div>
            <div className="confirm__actions">
              <button
                type="button"
                className="button button--danger"
                disabled={busyId === request.id}
                onClick={() => void answer(request.id, false)}
              >
                Отклонить
              </button>
              <button
                type="button"
                className="button button--primary"
                disabled={busyId === request.id}
                onClick={() => void answer(request.id, true)}
              >
                Разрешить
              </button>
            </div>
          </div>
        );
      })}
      {error ? (
        <p className="confirm__error" role="alert">
          {error}
        </p>
      ) : null}
    </div>
  );
}
