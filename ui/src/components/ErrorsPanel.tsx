import { LifeBuoy, Search, ThumbsUp, Wrench } from "lucide-react";
import { useCallback, useState } from "react";
import { bridge } from "../lib/bridge";
import { usePolled } from "../hooks/usePolled";
import { messageOf } from "../lib/format";
import type { ErrorHelp, FixProposal, RequestError } from "../lib/types";
import { Panel } from "./Panel";

// Ошибки копятся медленно, а человек смотрит на панель изредка: чаще —
// значит лишний раз читать базу.
const POLL_MS = 30_000;

/**
 * Панель ошибок: что IXI запомнила, где искать решение и что можно сделать.
 *
 * Три шага на каждую ошибку, и каждый — отдельным действием, а не одной
 * кнопкой «починить». Поиск решения уходит в сеть (по явному нажатию и без
 * локальных путей в запросе), а исправление предлагает модель — но выполнять
 * предложенное человек решает сам, отдельным нажатием.
 *
 * Пустой список — не ошибка панели, а отсутствие ошибок: тогда панель молчит
 * одной строкой.
 */
export function ErrorsPanel() {
  const { data, refresh } = usePolled(() => bridge.errorsRecent(5), POLL_MS);
  const [busy, setBusy] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [help, setHelp] = useState<ErrorHelp | null>(null);
  const [proposal, setProposal] = useState<FixProposal | null>(null);
  const [outcome, setOutcome] = useState<string | null>(null);
  const [applied, setApplied] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);

  const errors = data ?? [];

  const choose = useCallback((error: RequestError) => {
    setSelected(error.summary);
    setHelp(null);
    setProposal(null);
    setOutcome(null);
    setFailure(null);
  }, []);

  const findSolution = useCallback(async () => {
    setBusy("help");
    setFailure(null);
    try {
      setHelp(await bridge.errorHelp(selected ?? undefined));
    } catch (cause) {
      setFailure(messageOf(cause));
    } finally {
      setBusy(null);
    }
  }, [selected]);

  const propose = useCallback(async () => {
    setBusy("fix");
    setFailure(null);
    try {
      setProposal(await bridge.errorFix(selected ?? undefined));
    } catch (cause) {
      setFailure(messageOf(cause));
    } finally {
      setBusy(null);
    }
  }, [selected]);

  const apply = useCallback(async () => {
    if (!proposal || proposal.action === "none") {
      return;
    }
    setBusy("apply");
    setFailure(null);
    try {
      // Текст ошибки идёт вместе с действием: без него ядро не сможет связать
      // применённое исправление с ошибкой, а значит — и подтвердить улучшение.
      const result = await bridge.errorApply(
        proposal.action,
        selected ?? undefined,
      );
      setOutcome(result.note);
      setProposal(null);
      setApplied(true);
      refresh();
    } catch (cause) {
      setFailure(messageOf(cause));
    } finally {
      setBusy(null);
    }
  }, [proposal, refresh, selected]);

  const confirm = useCallback(async () => {
    setBusy("confirm");
    setFailure(null);
    try {
      const result = await bridge.errorConfirm(selected ?? undefined);
      setOutcome(result.note);
      setApplied(false);
      refresh();
    } catch (cause) {
      setFailure(messageOf(cause));
    } finally {
      setBusy(null);
    }
  }, [refresh, selected]);

  return (
    <Panel
      title="Ошибки"
      icon={<LifeBuoy size={16} />}
      className="span-2"
      aside={
        errors.length > 0 ? (
          <span className="pill pill--warn pill--compact">
            <span className="pill__dot" aria-hidden="true" />
            {errors.length}
          </span>
        ) : null
      }
    >
      {failure ? <p className="notice notice--error">{failure}</p> : null}
      {outcome ? <p className="notice notice--ok">{outcome}</p> : null}

      {errors.length === 0 ? (
        <p className="knowledge__hint">Ошибок не было — и незачем их искать.</p>
      ) : (
        <ul className="knowledge__pages">
          {errors.map((error) => (
            <li key={error.key} className="knowledge__page">
              <span className="knowledge__title">{error.summary}</span>
              <span className="knowledge__meta">
                повторов: {error.count} · {when(error.lastMs)}
              </span>
              <button
                type="button"
                className="link"
                onClick={() => choose(error)}
              >
                выбрать
              </button>
            </li>
          ))}
        </ul>
      )}

      {selected ? (
        <div className="knowledge__report">
          <p className="knowledge__note">{selected}</p>
          <div className="knowledge__form">
            <button
              type="button"
              className="button button--tiny"
              disabled={busy !== null}
              onClick={() => void findSolution()}
            >
              <Search size={12} aria-hidden="true" />
              {busy === "help" ? "Ищу…" : "Найти решение"}
            </button>
            <button
              type="button"
              className="button button--tiny"
              disabled={busy !== null}
              onClick={() => void propose()}
            >
              <Wrench size={12} aria-hidden="true" />
              {busy === "fix" ? "Спрашиваю…" : "Предложить исправление"}
            </button>
          </div>

          {help ? (
            <ul className="knowledge__pages">
              {help.hits.map((hit) => (
                <li key={hit.url} className="knowledge__page">
                  <span className="knowledge__title">{hit.title || hit.url}</span>
                  <a
                    className="knowledge__url"
                    href={hit.url}
                    target="_blank"
                    rel="noreferrer"
                  >
                    {hit.url}
                  </a>
                </li>
              ))}
            </ul>
          ) : null}

          {applied ? (
            <button
              type="button"
              className="button button--tiny"
              disabled={busy !== null}
              onClick={() => void confirm()}
            >
              <ThumbsUp size={12} aria-hidden="true" />
              {busy === "confirm" ? "Подтверждаю…" : "Помогло"}
            </button>
          ) : null}

          {proposal ? (
            <div className="knowledge__report">
              <p className="knowledge__note">
                {proposal.action === "none"
                  ? "Предложить нечего"
                  : `Предложено: ${proposal.action}`}
                {proposal.reason ? ` — ${proposal.reason}` : ""}
              </p>
              {proposal.action !== "none" ? (
                <button
                  type="button"
                  className="button button--tiny"
                  disabled={busy !== null}
                  onClick={() => void apply()}
                >
                  <Wrench size={12} aria-hidden="true" />
                  {busy === "apply" ? "Выполняю…" : "Выполнить"}
                </button>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}
    </Panel>
  );
}

/** «3 мин назад» — человеку, а не миллисекунды с эпохи. */
function when(ms: number): string {
  const minutes = Math.round((Date.now() - ms) / 60_000);
  if (minutes < 1) {
    return "только что";
  }
  if (minutes < 60) {
    return `${minutes} мин назад`;
  }
  const hours = Math.round(minutes / 60);
  if (hours < 24) {
    return `${hours} ч назад`;
  }
  return `${Math.round(hours / 24)} дн назад`;
}
