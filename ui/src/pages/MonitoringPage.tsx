import { Activity, Cpu, HardDrive, MemoryStick, Music4 } from "lucide-react";
import { clockTime, gib, pct, ratio, statusLabel } from "../lib/format";
import type { SystemState, Telemetry } from "../lib/types";
import { Gauge } from "../components/Gauge";
import { Panel, StatusPill } from "../components/Panel";

export function MonitoringPage({
  telemetry,
  state,
  error,
}: {
  telemetry: Telemetry | null;
  state: SystemState | null;
  error: string | null;
}) {
  return (
    <div className="stack">
      <Panel
        title="Ресурсы компьютера"
        icon={<Activity size={16} />}
        aside={
          <span className="tag mono">
            {telemetry ? `снимок ${clockTime(telemetry.capturedAt)}` : "нет снимка"}
          </span>
        }
      >
        {telemetry ? (
          <>
            <div className="gauges gauges--wide">
              <Gauge
                label="CPU"
                value={pct(telemetry.cpuRatio)}
                ratio={telemetry.cpuRatio}
                detail={`${telemetry.cpuCores} логических ядер`}
              />
              <Gauge
                label="RAM"
                value={pct(ratio(telemetry.ramUsedGib, telemetry.ramTotalGib))}
                ratio={ratio(telemetry.ramUsedGib, telemetry.ramTotalGib)}
                detail={`${gib(telemetry.ramUsedGib)} / ${gib(telemetry.ramTotalGib)}`}
                tone="cyan"
              />
              <Gauge
                label="GPU"
                value={pct(telemetry.gpuRatio)}
                ratio={telemetry.gpuRatio}
                detail={telemetry.gpu ?? "GPU не определён"}
                tone="amber"
              />
              <Gauge
                label="Диск"
                value={pct(ratio(telemetry.diskUsedGib, telemetry.diskTotalGib))}
                ratio={ratio(telemetry.diskUsedGib, telemetry.diskTotalGib)}
                detail={`${gib(telemetry.diskUsedGib)} / ${gib(telemetry.diskTotalGib)}`}
                tone="green"
              />
            </div>
            <div className="cards-row">
              <div className="mini">
                <MemoryStick size={17} />
                <span>VRAM</span>
                <strong>
                  {telemetry.vramUsedGib != null && telemetry.vramGib != null
                    ? `${gib(telemetry.vramUsedGib)} / ${gib(telemetry.vramGib)}`
                    : "н/д"}
                </strong>
              </div>
              <div className="mini">
                <Cpu size={17} />
                <span>Процессы</span>
                <strong>{telemetry.processes}</strong>
              </div>
              <div className="mini">
                <HardDrive size={17} />
                <span>Окна / приложения</span>
                <strong>
                  {telemetry.windows} / {telemetry.apps}
                </strong>
              </div>
              <div className="mini">
                <Music4 size={17} />
                <span>Медиа</span>
                <strong>
                  {telemetry.nowPlaying
                    ? `${telemetry.nowPlaying.title} — ${telemetry.nowPlaying.artist}`
                    : "не играет"}
                </strong>
              </div>
            </div>
          </>
        ) : (
          <div className="empty empty--page">
            <Activity size={26} />
            <strong>Телеметрия недоступна</strong>
            <span>{error ?? "Фоновый сборщик ещё не прислал снимок."}</span>
          </div>
        )}
      </Panel>

      <div className="info-grid">
        <div className="info">
          <span className="info__label">Источник</span>
          <strong>alice-telemetry</strong>
          <p>Единый фоновый сборщик для Command Center и текущего интерфейса.</p>
        </div>
        <div className="info">
          <span className="info__label">Частота</span>
          <strong>1 с</strong>
          <p>Тяжёлые опросы GPU кэшируются; кадр не ждёт системных вызовов.</p>
        </div>
        <div className="info">
          <span className="info__label">Память</span>
          <strong>{state?.memory.entries ?? "—"} записей</strong>
          <p>Счётчики памяти приходят из alice-memory, а не из интерфейса.</p>
        </div>
        <div className="info">
          <span className="info__label">Состояние</span>
          <strong>{statusLabel(state?.core.status ?? "initializing")}</strong>
          <p>{state?.core.diagnostics ?? "Диагностика ядра пока не получена."}</p>
        </div>
      </div>
      <Panel title="Профиль ресурсов" icon={<Cpu size={16} />} aside={<StatusPill status={state?.core.status ?? "initializing"} compact />}>
        <p className="note">
          Профиль: <strong>{state?.profile ?? "—"}</strong>. Он влияет на бюджеты
          подсистем и не подменяется настройками интерфейса.
        </p>
      </Panel>
    </div>
  );
}
