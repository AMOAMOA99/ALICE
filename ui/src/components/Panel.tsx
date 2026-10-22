import { ChevronRight } from "lucide-react";
import type { MouseEvent, ReactNode } from "react";
import { statusLabel, statusTone } from "../lib/format";
import type { Status } from "../lib/types";

interface StatusPillProps {
  status: Status;
  label?: string;
  compact?: boolean;
}

export function StatusPill({ status, label, compact = false }: StatusPillProps) {
  const tone = statusTone(status);
  return (
    <span className={`pill pill--${tone}${compact ? " pill--compact" : ""}`}>
      <span className="pill__dot" aria-hidden="true" />
      {label ?? statusLabel(status)}
    </span>
  );
}

interface PanelProps {
  title: string;
  icon?: ReactNode;
  aside?: ReactNode;
  children: ReactNode;
  className?: string;
  tone?: "default" | "quiet";
  /** Якорь для перехода из компактных индикаторов. */
  id?: string;
  /** Нажатие на панель раскрывает подробный раздел. */
  onOpen?: () => void;
}

export function Panel({
  title,
  icon,
  aside,
  children,
  className = "",
  tone = "default",
  id,
  onOpen,
}: PanelProps) {
  const handleClick = (event: MouseEvent<HTMLElement>) => {
    if (!onOpen) {
      return;
    }
    const target = event.target as HTMLElement;
    // Кнопки, ссылки и поля внутри панели работают сами по себе.
    if (target.closest("button, a, input, textarea, select, form")) {
      return;
    }
    onOpen();
  };

  return (
    <section
      id={id}
      className={`panel panel--${tone}${onOpen ? " panel--clickable" : ""} ${className}`}
      onClick={onOpen ? handleClick : undefined}
      title={onOpen ? "Открыть подробный раздел" : undefined}
    >
      <header className="panel__head">
        <h2 className="panel__title">
          {icon ? <span className="panel__icon">{icon}</span> : null}
          {title}
        </h2>
        {aside ? <div className="panel__aside">{aside}</div> : null}
        {onOpen ? (
          <button
            type="button"
            className="panel__open"
            aria-label={`Открыть раздел «${title}»`}
            title="Открыть подробный раздел"
            onClick={onOpen}
          >
            <ChevronRight size={15} />
          </button>
        ) : null}
      </header>
      <div className="panel__body">{children}</div>
    </section>
  );
}
