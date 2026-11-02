import { Layers } from "lucide-react";
import { NAV_GROUPS, type SectionId } from "../navigation";
import { statusTone } from "../lib/format";
import type { Status } from "../lib/types";
import brandIcon from "./brand.png";

interface SidebarProps {
  current: SectionId;
  onNavigate: (section: SectionId) => void;
  coreStatus: Status;
  version: string | null;
}

export function Sidebar({ current, onNavigate, coreStatus, version }: SidebarProps) {
  return (
    <aside className="sidebar">
      <button
        type="button"
        className="brand"
        onClick={() => onNavigate("home")}
        title="Главная страница"
      >
        <span className="brand__mark" aria-hidden="true">
          <img className="brand__icon" src={brandIcon} alt="" draggable={false} />
        </span>
        <span className="brand__text">
          <strong>IXI</strong>
          <small>Личный помощник</small>
        </span>
      </button>

      <nav className="nav" aria-label="Разделы">
        {NAV_GROUPS.map((group) => (
          <div className="nav__group" key={group.title}>
            <div className="nav__title">{group.title}</div>
            {group.items.map((item) => {
              const Icon = item.icon;
              const active = item.id === current;
              return (
                <button
                  key={item.id}
                  type="button"
                  className={`nav__item${active ? " nav__item--active" : ""}`}
                  aria-current={active ? "page" : undefined}
                  aria-label={item.label}
                  title={item.label}
                  onClick={() => onNavigate(item.id)}
                >
                  <Icon size={17} strokeWidth={1.8} aria-hidden="true" />
                  <span className="nav__label">{item.label}</span>
                </button>
              );
            })}
          </div>
        ))}
      </nav>

      <div className="sidebar__hint">
        <Layers size={15} aria-hidden="true" />
        <div>
          <strong>Нужны подробности?</strong>
          <p>Нажмите на карточку, чтобы открыть соответствующую страницу.</p>
        </div>
      </div>

      <footer className="sidebar__foot">
        <div className="sidebar__state" title="Состояние ядра">
          <span
            className={`sidebar__dot sidebar__dot--${statusTone(coreStatus)}`}
            aria-hidden="true"
          />
          <span>{labelFor(coreStatus)}</span>
        </div>
        <span className="sidebar__version">v{version ?? "—"}</span>
      </footer>
    </aside>
  );
}

function labelFor(status: Status): string {
  switch (status) {
    case "ready":
    case "available":
      return "готово";
    case "degraded":
      return "ограничено";
    case "initializing":
      return "запуск";
    case "paused":
      return "пауза";
    case "unavailable":
      return "нет";
    case "failed":
      return "ошибка";
  }
}
