import { ListTodo } from "lucide-react";
import { clockTime, statusLabel, taskStateLabel } from "../lib/format";
import type { SystemState, TasksSnapshot } from "../lib/types";
import { Panel, StatusPill } from "../components/Panel";

export function TasksPage({
  tasks,
  state,
}: {
  tasks: TasksSnapshot | null;
  state: SystemState | null;
}) {
  return (
    <div className="stack">
      <Panel
        title="Очередь задач"
        icon={<ListTodo size={16} />}
        aside={
          <div className="row">
            <StatusPill status={state?.planner ?? "initializing"} label="Планировщик" compact />
            <span className="tag">{tasks?.items.length ?? 0}</span>
          </div>
        }
      >
        {tasks && tasks.items.length > 0 ? (
          <table className="table">
            <thead>
              <tr>
                <th>Задача</th>
                <th>Состояние</th>
                <th>Приоритет</th>
                <th>Прогресс</th>
                <th>Начата</th>
              </tr>
            </thead>
            <tbody>
              {tasks.items.map((task) => (
                <tr key={task.id}>
                  <td>{task.title}</td>
                  <td>{taskStateLabel(task.state)}</td>
                  <td>{task.priority}</td>
                  <td>{task.progress != null ? `${Math.round(task.progress * 100)} %` : "—"}</td>
                  <td className="mono">{clockTime(task.startedAt)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <div className="empty empty--page">
            <ListTodo size={26} />
            <strong>Активных задач нет</strong>
            <span>{tasks?.note ?? "Планировщик ещё не опрашивался."}</span>
          </div>
        )}
      </Panel>

      <div className="info-grid">
        <div className="info">
          <span className="info__label">Состояние планировщика</span>
          <strong>{statusLabel(state?.planner ?? "initializing")}</strong>
          <p>Задачи создаются ядром; интерфейс только показывает реальную очередь.</p>
        </div>
        <div className="info">
          <span className="info__label">Прогресс</span>
          <strong>По этапам</strong>
          <p>Если точный процент неизвестен, интерфейс не рисует выдуманную полосу.</p>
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
