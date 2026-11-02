import { ListTodo, RefreshCw, Search, ShieldAlert } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { bridge, hasCore } from "../lib/bridge";
import { clockTime, formatBytes, messageOf, statusLabel, taskStateLabel } from "../lib/format";
import type { ProcessInfo, SystemState, TasksSnapshot, UnitStatus, WindowInfo } from "../lib/types";
import { Panel, StatusPill } from "../components/Panel";

export function TasksPage({
  tasks,
  state,
}: {
  tasks: TasksSnapshot | null;
  state: SystemState | null;
}) {
  const [processes, setProcesses] = useState<ProcessInfo[] | null>(null);
  const [windows, setWindows] = useState<WindowInfo[] | null>(null);
  const [services, setServices] = useState<UnitStatus[] | null>(null);
  const [query, setQuery] = useState("");
  const [error, setError] = useState<string | null>(null);
  const refresh = useCallback(async () => {
    if (!hasCore()) {
      setError("Управление ПК доступно только через оболочку IXI.");
      return;
    }
    try {
      const [nextProcesses, nextWindows, nextServices] = await Promise.all([
        bridge.systemProcesses(query || undefined), bridge.systemWindows(), bridge.systemServices(),
      ]);
      setProcesses(nextProcesses);
      setWindows(nextWindows);
      setServices(nextServices);
      setError(null);
    } catch (cause) {
      setError(messageOf(cause));
    }
  }, [query]);
  useEffect(() => { void refresh(); }, [refresh]);
  const terminate = async (process: ProcessInfo) => {
    if (!window.confirm(`Завершить процесс ${process.name} (PID ${process.pid})? Несохранённые данные могут быть потеряны.`)) return;
    try {
      await bridge.systemProcessTerminate(process.pid);
      await refresh();
    } catch (cause) {
      setError(messageOf(cause));
    }
  };

  return (
    <div className="stack">
      <Panel title="Процессы и службы" icon={<ShieldAlert size={16} />} aside={
        <button type="button" className="button" onClick={() => void refresh()}><RefreshCw size={13} /> Обновить</button>
      }>
        <p className="note">Список read-only по умолчанию. Завершение процесса требует отдельного подтверждения; системные процессы и IXI защищены.</p>
        {error ? <p className="note" role="alert">{error}</p> : null}
        <form className="knowledge__form" onSubmit={(event) => { event.preventDefault(); void refresh(); }}>
          <input aria-label="Фильтр процессов" placeholder="Фильтр процессов…" value={query} onChange={(event) => setQuery(event.target.value)} />
          <button type="submit" className="button"><Search size={13} /> Найти</button>
        </form>
        {processes ? <div className="table-scroll"><table className="table">
          <thead><tr><th>Процесс</th><th>PID</th><th>Память</th><th>Executable</th><th>Действие</th></tr></thead>
          <tbody>{processes.map((process) => <tr key={process.pid}>
            <td>{process.name}</td><td className="mono">{process.pid}</td><td>{formatBytes(process.memoryBytes)}</td>
            <td className="mono">{process.executable ?? "—"}</td>
            <td><button type="button" className="button button--tiny" onClick={() => void terminate(process)}>Завершить…</button></td>
          </tr>)}</tbody>
        </table></div> : <p className="note">Загрузка процессов…</p>}
        <h4>Окна</h4>
        {windows?.length ? <ul className="plain-list">{windows.filter((item) => item.visible).slice(0, 40).map((item) =>
          <li key={item.id}><span>{item.title || "(без заголовка)"}</span><span className="note">PID {item.processId ?? "—"}{item.active ? " · активно" : ""}</span></li>,
        )}</ul> : <p className="note">Нет видимых окон или адаптер окон недоступен.</p>}
        <h4>Службы</h4>
        {services?.length ? <div className="table-scroll"><table className="table"><thead><tr><th>Служба</th><th>Состояние</th><th>Активна</th></tr></thead>
          <tbody>{services.slice(0, 80).map((service) => <tr key={service.unit}><td>{service.unit}</td><td>{service.state}</td><td>{service.active ? "Да" : "Нет"}</td></tr>)}</tbody>
        </table></div> : <p className="note">Службы не перечислены: адаптер может требовать прав или быть недоступен.</p>}
      </Panel>
      <Panel
        title="Что сейчас делает IXI"
        icon={<ListTodo size={16} />}
        aside={
          <div className="row">
            <StatusPill status={state?.planner ?? "initializing"} label="Очередь дел" compact />
            <span className="tag">{tasks?.items.length ?? 0}</span>
          </div>
        }
      >
        {tasks && tasks.items.length > 0 ? (
          <table className="table">
            <thead>
              <tr>
                <th>Дело</th>
                <th>Состояние</th>
                <th>Приоритет</th>
                <th>Прогресс</th>
                <th>Начало</th>
              </tr>
            </thead>
            <tbody>
              {tasks.items.map((task) => (
                <tr key={task.id}>
                  <td>{task.title}</td>
                  <td>{taskStateLabel(task.state)}</td>
                  <td>{priorityLabel(task.priority)}</td>
                  <td>{task.progress != null ? `${Math.round(task.progress * 100)} %` : "—"}</td>
                  <td className="mono">{clockTime(task.startedAt)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <div className="empty empty--page">
            <ListTodo size={26} />
          <strong>Сейчас дел нет</strong>
          <span>{tasks?.note ?? "Попросите IXI помочь с чем-нибудь — здесь появится ход работы."}</span>
          </div>
        )}
      </Panel>

      <div className="info-grid">
        <div className="info">
          <span className="info__label">Состояние очереди</span>
          <strong>{statusLabel(state?.planner ?? "initializing")}</strong>
          <p>Здесь отображаются просьбы, которые IXI действительно выполняет.</p>
        </div>
        <div className="info">
          <span className="info__label">Прогресс</span>
          <strong>По мере выполнения</strong>
          <p>Если точный ход работы неизвестен, интерфейс не показывает выдуманный прогресс.</p>
        </div>
        <div className="info">
          <span className="info__label">История</span>
          <strong>Журнал событий</strong>
          <p>Завершённые задачи отражаются в журнале событий ядра.</p>
        </div>
      </div>
    </div>
  );
}

function priorityLabel(value: string): string {
  const priority = value.toLowerCase();
  if (priority.includes("high") || priority.includes("urgent")) return "Срочно";
  if (priority.includes("low")) return "Можно позже";
  if (priority.includes("normal") || priority.includes("medium")) return "Обычная";
  return value;
}
