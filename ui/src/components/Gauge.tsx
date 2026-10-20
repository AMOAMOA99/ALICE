import type { ReactNode } from "react";

interface GaugeProps {
  label: string;
  value: string;
  ratio: number;
  detail?: ReactNode;
  tone?: "violet" | "cyan" | "amber" | "green";
}

export function Gauge({ label, value, ratio, detail, tone = "violet" }: GaugeProps) {
  const filled = Math.max(0, Math.min(1, Number.isFinite(ratio) ? ratio : 0));
  return (
    <div className="gauge">
      <div className="gauge__top">
        <span className="gauge__label">{label}</span>
        <span className="gauge__value">{value}</span>
      </div>
      <div className="gauge__track" role="img" aria-label={`${label}: ${value}`}>
        <div
          className={`gauge__fill gauge__fill--${tone}`}
          style={{ width: `${filled * 100}%` }}
        />
      </div>
      {detail ? <div className="gauge__detail">{detail}</div> : null}
    </div>
  );
}
