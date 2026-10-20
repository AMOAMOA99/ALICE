import { ChevronRight } from "lucide-react";
import type { ReactNode } from "react";

type StatTone = "violet" | "cyan" | "green" | "amber";

interface StatTileProps {
  label: string;
  value: ReactNode;
  hint?: ReactNode;
  icon?: ReactNode;
  tone?: StatTone;
  onOpen?: () => void;
}

export function StatTile({
  label,
  value,
  hint,
  icon,
  tone = "violet",
  onOpen,
}: StatTileProps) {
  const content = (
    <>
      <span className="stat__top">
        {icon ? (
          <span className={`stat__icon stat__icon--${tone}`} aria-hidden="true">
            {icon}
          </span>
        ) : null}
        <span className="stat__label">{label}</span>
        {onOpen ? (
          <ChevronRight size={14} className="stat__chevron" aria-hidden="true" />
        ) : null}
      </span>
      <span className="stat__value">{value}</span>
      {hint ? <span className="stat__hint">{hint}</span> : null}
    </>
  );

  if (onOpen) {
    return (
      <button
        type="button"
        className={`stat stat--button stat--${tone}`}
        onClick={onOpen}
        title={`Открыть раздел «${label}»`}
      >
        {content}
      </button>
    );
  }

  return (
    <div className={`stat stat--${tone}`} title={label}>
      {content}
    </div>
  );
}
