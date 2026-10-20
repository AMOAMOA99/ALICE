import { ScrollText } from "lucide-react";
import { useMemo, useState } from "react";
import type { AppEvent, EventLevel } from "../lib/types";
import { EventFeed } from "../components/EventFeed";
import { Panel } from "../components/Panel";

const FILTERS: Array<{ id: "all" | EventLevel; label: string }> = [
  { id: "all", label: "Все" },
  { id: "info", label: "Информация" },
  { id: "warn", label: "Предупреждения" },
  { id: "error", label: "Ошибки" },
];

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
          Журнал хранится в памяти оболочки (256 записей) и очищается при
          перезапуске. Постоянный журнал ядра подключается через alice-events.
        </p>
      </Panel>
    </div>
  );
}
