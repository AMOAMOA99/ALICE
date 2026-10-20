import { Brain, Clock3, Mic } from "lucide-react";
import { clockTime, statusLabel, statusTone } from "../lib/format";
import type { SystemState } from "../lib/types";

interface TopBarProps {
  title: string;
  subtitle: string;
  state: SystemState | null;
  now: number;
}

export function TopBar({ title, subtitle, state, now }: TopBarProps) {
  const core = state?.core.status ?? "initializing";
  const tone = statusTone(core);
  const voice =
    state?.voice.speaker ??
    (state?.voice.tts === "ready" ? "готов" : state ? "нет" : "—");
  const memory =
    state?.memory.entries != null ? String(state.memory.entries) : "—";

  return (
    <header className="topbar">
      <div className="topbar__titles">
        <h1>{title}</h1>
        <p>{subtitle}</p>
      </div>

      <div className="topbar__status">
        <div className="statusrail" aria-label="Состояние системы">
          <div
            className="statusrail__item"
            title={
              state?.core.message ??
              state?.core.diagnostics ??
              "Состояние ядра"
            }
          >
            <span
              className={`statusrail__dot statusrail__dot--${tone}`}
              aria-hidden="true"
            />
            <span className="statusrail__label">ядро</span>
            <strong className={`statusrail__value statusrail__value--${tone}`}>
              {statusLabel(core)}
            </strong>
          </div>

          <div
            className="statusrail__item"
            title={state?.voice.note ?? "Синтез речи"}
          >
            <Mic size={13} aria-hidden="true" />
            <span className="statusrail__label">голос</span>
            <strong className="statusrail__value">{voice}</strong>
          </div>

          <div
            className="statusrail__item"
            title={state?.memory.note ?? "Долговременная память"}
          >
            <Brain size={13} aria-hidden="true" />
            <span className="statusrail__label">память</span>
            <strong className="statusrail__value">{memory}</strong>
          </div>
        </div>

        <div className="topbar__clock" title="Локальное время">
          <Clock3 size={14} aria-hidden="true" />
          <span>{clockTime(now)}</span>
        </div>

        <div className="topbar__live" title="Данные обновляются с ядра">
          <span className="live-dot" aria-hidden="true" />
          <span>live</span>
        </div>
      </div>
    </header>
  );
}
