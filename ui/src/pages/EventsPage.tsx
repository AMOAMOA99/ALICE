import { ChevronRight, ScrollText, Workflow } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { bridge, hasCore } from "../lib/bridge";
import { messageOf } from "../lib/format";
import type {
  AppEvent,
  EventLevel,
  JournalChainView,
  JournalStep,
} from "../lib/types";
import { EventFeed } from "../components/EventFeed";
import { ErrorsPanel } from "../components/ErrorsPanel";
import { Panel } from "../components/Panel";

const FILTERS: Array<{ id: "all" | EventLevel; label: string }> = [
  { id: "all", label: "Все" },
  { id: "info", label: "Информация" },
  { id: "warn", label: "Предупреждения" },
  { id: "error", label: "Ошибки" },
];

/** Шаг контура по-русски: в журнале лежит имя, а не подпись. */
const STEP_LABELS: Record<string, string> = {
  request: "запрос",
  plan: "план",
  decision: "решение",
  action: "действие",
  verify: "проверка",
  experience: "опыт",
  skill: "навык",
  feedback: "отзыв",
};

export function EventsPage({ events }: { events: AppEvent[] }) {
  const [filter, setFilter] = useState<"all" | EventLevel>("all");
  const visible = useMemo(
    () => (filter === "all" ? events : events.filter((event) => event.level === filter)),
    [events, filter],
  );

  return (
    <div className="stack">
      <Panel
        title="Журнал событий"
        icon={<ScrollText size={16} />}
        aside={<span className="tag">{events.length} записей</span>}
      >
        <div className="filters" role="tablist" aria-label="Фильтр событий">
          {FILTERS.map((item) => (
            <button
              key={item.id}
              type="button"
              role="tab"
              aria-selected={filter === item.id}
              className={`filter${filter === item.id ? " filter--active" : ""}`}
              onClick={() => setFilter(item.id)}
            >
              {item.label}
            </button>
          ))}
        </div>
        <EventFeed
          events={visible}
          limit={200}
          empty={
            events.length === 0
              ? "Событий пока нет: журнал заполняется реальными действиями."
              : "В этой категории событий нет."
          }
        />
        <p className="note">
          Это лента оболочки: 256 записей, очищается при перезапуске. Постоянная
          история запросов — ниже, в журнале цепочек.
        </p>
      </Panel>

      <ChainsPanel />

      <ErrorsPanel />
    </div>
  );
}

/**
 * Журнал цепочек: одна просьба — одна цепочка от запроса до навыка.
 *
 * Показывается только то, что лежит в базе. Отсутствие шага означает, что
 * шага не было, а не что он потерялся: поэтому у цепочки видно и число шагов,
 * и итог (`verified`/`denied`), а детали открываются по требованию.
 */
function ChainsPanel() {
  const [chains, setChains] = useState<JournalChainView[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<JournalChainView | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    if (!hasCore()) {
      setError("Оболочка Electron не запущена: журнал цепочек недоступен.");
      return;
    }
    bridge
      .journalRecent(20)
      .then(setChains)
      .catch((cause) => setError(messageOf(cause)));
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const expand = async (id: string) => {
    setBusy(true);
    setError(null);
    try {
      setOpen(await bridge.journalChain(id));
    } catch (cause) {
      setError(messageOf(cause));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Panel
      title="Цепочки запросов"
      icon={<Workflow size={16} />}
      aside={
        <button type="button" className="button button--tiny" onClick={load}>
          Обновить
        </button>
      }
    >
      {error ? <p className="note">{error}</p> : null}
      {chains === null && !error ? (
        <p className="note">Читаю журнал…</p>
      ) : chains !== null && chains.length === 0 ? (
        <p className="note">
          Цепочек нет: журнал заполняется, когда модель отвечает на просьбу.
        </p>
      ) : (
        <ul className="learning-skills">
          {(chains ?? []).map((chain) => (
            <li key={chain.id}>
              <span className="mono">{chain.id}</span>
              <span className="learning-skills__state">
                {chain.steps.length} шагов
                {chain.denied ? " · отказ" : chain.verified ? " · проверено" : ""}
              </span>
              <button
                type="button"
                className="button button--tiny"
                disabled={busy}
                onClick={() => void expand(chain.id)}
              >
                <ChevronRight size={13} /> Разобрать
              </button>
            </li>
          ))}
        </ul>
      )}
      {open ? <ChainDetails chain={open} /> : null}
    </Panel>
  );
}

/** Разбор одной цепочки: шаги по порядку и их детали. */
function ChainDetails({ chain }: { chain: JournalChainView }) {
  return (
    <div className="chain">
      <p className="note mono">{chain.id}</p>
      <ul className="chunk-results">
        {chain.steps.map((step) => (
          <li key={step.seq}>
            <span className="mono muted">
              {STEP_LABELS[step.kind] ?? step.kind} · {step.actor} · {step.status}
            </span>
            <p>{step.subject}</p>
            {hasPayload(step) ? (
              <pre className="chain__payload">{JSON.stringify(step.payload, null, 2)}</pre>
            ) : null}
          </li>
        ))}
      </ul>
    </div>
  );
}

/** Есть ли у шага детали, которые стоит показывать. */
function hasPayload(step: JournalStep): boolean {
  return step.payload !== undefined && step.payload !== null && step.payload !== "";
}
