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
                label="Процессор"
                value={pct(telemetry.cpuRatio)}
                ratio={telemetry.cpuRatio}
                detail={`${telemetry.cpuCores} ядер`}
              />
              <Gauge
                label="Оперативная память"
                value={pct(ratio(telemetry.ramUsedGib, telemetry.ramTotalGib))}
                ratio={ratio(telemetry.ramUsedGib, telemetry.ramTotalGib)}
                detail={`${gib(telemetry.ramUsedGib)} / ${gib(telemetry.ramTotalGib)}`}
                tone="cyan"
              />
              <Gauge
                label="Видеокарта"
                value={pct(telemetry.gpuRatio)}
                ratio={telemetry.gpuRatio}
                detail={telemetry.gpu ?? "Видеокарта не определена"}
                tone="amber"
              />
              <Gauge
                label="Накопитель"
                value={pct(ratio(telemetry.diskUsedGib, telemetry.diskTotalGib))}
                ratio={ratio(telemetry.diskUsedGib, telemetry.diskTotalGib)}
                detail={`${gib(telemetry.diskUsedGib)} / ${gib(telemetry.diskTotalGib)}`}
                tone="green"
              />
            </div>
            <div className="cards-row">
              <div className="mini">
                <MemoryStick size={17} />
                <span>Видеопамять</span>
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
            <span className="info__label">Откуда берутся показатели</span>
          <strong>Данные компьютера</strong>
          <p>Показатели поступают из фоновой службы приложения.</p>
        </div>
        <div className="info">
            <span className="info__label">Обновление данных</span>
            <strong>Каждую секунду</strong>
          <p>Некоторые показатели обновляются реже, чтобы не нагружать компьютер.</p>
        </div>
        <div className="info">
          <span className="info__label">Записи IXI</span>
          <strong>{state?.memory.entries ?? "—"} записей</strong>
          <p>Количество сохранённых воспоминаний.</p>
        </div>
        <div className="info">
            <span className="info__label">Состояние IXI</span>
          <strong>{statusLabel(state?.core.status ?? "initializing")}</strong>
          <p>{state?.core.diagnostics ?? "Диагностика ядра пока не получена."}</p>
        </div>
      </div>
      <Panel title="Режим работы компьютера" icon={<Cpu size={16} />} aside={<StatusPill status={state?.core.status ?? "initializing"} compact />}>
        <p className="note">
          Текущий режим: <strong>{profileLabel(state?.profile)}</strong>. Он
          определяет, как приложение распределяет нагрузку между задачами.
        </p>
      </Panel>
    </div>
  );
}

function profileLabel(profile: string | undefined): string {
  switch (profile?.toLowerCase()) {
    case "eco": return "Экономный";
    case "balanced": return "Сбалансированный";
    case "performance": return "Высокая производительность";
    case "adaptive": return "Адаптивный";
    default: return profile ?? "не выбран";
  }
}
