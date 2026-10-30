import { BookOpen, Download, Power } from "lucide-react";
import { useCallback, useState } from "react";
import type { FormEvent } from "react";
import { bridge } from "../lib/bridge";
import { usePolled } from "../hooks/usePolled";
import { messageOf } from "../lib/format";
import type { FeedReport, ReadingState } from "../lib/types";
import { Panel } from "./Panel";

// Состояние фона меняется медленно (раз в шесть часов), а опрос раз в полминуты
// не жжёт ядро. После действия состояние обновляется сразу.
const POLL_MS = 30_000;

/**
 * Панель знаний: пополнить граф по теме и включить фоновое чтение.
 *
 * Две вещи рядом намеренно: ручное пополнение и фон — это одна тема с двух
 * сторон. Пока фон выключен, он так и говорит, а не молчит: молчание читалось
 * бы как «включено».
 *
 * Тема — то, о чём IXI уже знает (узлы графа), но ввести новую можно: первая
 * страница по новой теме и заводит узел. Ничего личного в запрос не уходит —
 * только формулировка темы.
 */
export function KnowledgePanel() {
  const reading = usePolled(() => bridge.backgroundReading(), POLL_MS);
  const [topic, setTopic] = useState("");
  const [busy, setBusy] = useState(false);
  const [report, setReport] = useState<FeedReport | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  const read = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      const wanted = topic.trim();
      if (!wanted) {
        setFailure("Сначала назовите тему");
        return;
      }
      setBusy(true);
      setFailure(null);
      setReport(null);
      try {
        setReport(await bridge.knowledgeFeed(wanted, 2));
      } catch (cause) {
        setFailure(messageOf(cause));
      } finally {
        setBusy(false);
      }
    },
    [topic],
  );

  const toggle = useCallback(async () => {
    const current = reading.data;
    if (!current) {
      return;
    }
    setFailure(null);
    try {
      await bridge.backgroundReading(!current.enabled);
      reading.refresh();
    } catch (cause) {
      setFailure(messageOf(cause));
    }
  }, [reading]);

  const state = reading.data;

  return (
    <Panel
      title="Знания"
      icon={<BookOpen size={16} />}
      className="span-2"
      aside={
        state ? (
          <button
            type="button"
            className={`button button--tiny${state.enabled ? " button--active" : ""}`}
            aria-pressed={state.enabled}
            onClick={() => void toggle()}
          >
            <Power size={12} aria-hidden="true" />
            {state.enabled ? "Фон включён" : "Фон выключен"}
          </button>
        ) : null
      }
    >
      <form className="knowledge__form" onSubmit={(event) => void read(event)}>
        <input
          className="knowledge__input"
          value={topic}
          onChange={(event) => setTopic(event.target.value)}
          placeholder="Тема: например, SQLCipher"
          aria-label="Тема для чтения"
        />
        <button
          type="submit"
          className="button button--tiny"
          disabled={busy}
          aria-label="Прочитать страницы по теме"
        >
          <Download size={12} aria-hidden="true" />
          {busy ? "Читаю…" : "Прочитать"}
        </button>
      </form>

      <p className="knowledge__hint">{readingLine(state)}</p>

      {failure ? <p className="notice notice--error">{failure}</p> : null}
      {report ? (
        <div className="knowledge__report">
          <p className="knowledge__note">{report.note}</p>
          {report.pages.length > 0 ? (
            <ul className="knowledge__pages">
              {report.pages.map((page) => (
                <li key={page.url} className="knowledge__page">
                  <span className="knowledge__title">
                    {page.title || page.url}
                  </span>
                  <span className="knowledge__meta">
                    {page.error
                      ? `не прочитана: ${page.error}`
                      : `${page.chars} символов · связей: ${page.relations}`}
                  </span>
                  <a
                    className="knowledge__url"
                    href={page.url}
                    target="_blank"
                    rel="noreferrer"
                  >
                    {page.url}
                  </a>
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      ) : null}
    </Panel>
  );
}

/**
 * Одна строка про фон: включён или нет, когда следующий раз, чем кончился
 * прошлый. Выключенный фон говорит об этом прямо — молчание читалось бы как
 * «включено».
 */
function readingLine(state: ReadingState | null): string {
  if (!state) {
    return "Фоновое чтение: состояние неизвестно";
  }
  if (!state.enabled) {
    return "Фоновое чтение выключено: в интернет без вашего согласия IXI не ходит";
  }
  const next = state.nextInMs === null ? "" : ` · следующий раз ${after(state.nextInMs)}`;
  const last = state.note ? ` · прошлый раз: ${state.note}` : "";
  return `Фоновое чтение включено${next}${last}`;
}

/** «Через 3 ч 20 мин» — без секунд: фон живёт часами, а не секундами. */
function after(ms: number): string {
  if (ms <= 0) {
    return "скоро";
  }
  const minutes = Math.ceil(ms / 60_000);
  if (minutes < 60) {
    return `через ${minutes} мин`;
  }
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest === 0 ? `через ${hours} ч` : `через ${hours} ч ${rest} мин`;
}
