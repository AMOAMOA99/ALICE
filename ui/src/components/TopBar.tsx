import { Clock3 } from "lucide-react";
import { clockTime } from "../lib/format";

interface TopBarProps {
  title: string;
  subtitle: string;
  now: number;
}

export function TopBar({ title, subtitle, now }: TopBarProps) {
  return (
    <header className="topbar">
      <div className="topbar__titles">
        <h1>{title}</h1>
        <p>{subtitle}</p>
      </div>

      <div className="topbar__status">
        <div className="topbar__clock" title="Локальное время">
          <Clock3 size={18} aria-hidden="true" />
          <span>{clockTime(now)}</span>
        </div>
      </div>
    </header>
  );
}
