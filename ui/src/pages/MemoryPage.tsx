import { Brain, Database, HardDrive, Layers, ShieldCheck } from "lucide-react";
import { formatBytes, statusLabel } from "../lib/format";
import type { MemoryDomain, SystemState, Telemetry } from "../lib/types";
import { Panel, StatusPill } from "../components/Panel";

const DOMAIN_LABELS: Record<
  string,
  { title: string; description: string }
> = {
  settings: {
    title: "Настройки",
    description: "Профиль, голос и параметры оболочки",
  },
  preferences: {
    title: "Предпочтения",
    description: "Выбор пользователя и привычные действия",
  },
  notes: {
    title: "Заметки",
    description: "Текстовые записи в памяти A.L.I.C.E.",
  },
  rules: {
    title: "Правила",
    description: "Подтверждённые коррекции и запреты",
  },
  task_history: {
    title: "История задач",
    description: "Выполненные и отменённые задачи",
  },
  tool_results: {
    title: "Результаты инструментов",
    description: "Итоги вызовов через ToolBridge",
  },
  statistics: {
    title: "Статистика",
    description: "Агрегаты использования и повторений",
  },
};

function domainInfo(domain: MemoryDomain) {
  return (
    DOMAIN_LABELS[domain.domain] ?? {
      title: domain.domain,
      description: "Домен памяти без описания в оболочке",
    }
  );
}

export function MemoryPage({
  state,
  telemetry,
}: {
  state: SystemState | null;
  telemetry: Telemetry | null;
}) {
  const memory = state?.memory;
  const rows = memory?.breakdown ?? [];
  const total = memory?.entries ?? 0;
  const active = rows.filter((row) => !row.disabled).length;

  return (
    <div className="stack">
      <Panel
        title="Память A.L.I.C.E."
        icon={<Brain size={16} />}
        aside={<StatusPill status={memory?.status ?? "initializing"} compact />}
      >
        <div className="metrics-pair metrics-pair--big">
          <div>
            <span className="big">{memory?.entries ?? "—"}</span>
            <span className="muted">записей</span>
          </div>
          <div>
            <span className="big">{memory?.domains ?? "—"}</span>
            <span className="muted">доменов</span>
          </div>
          <div>
            <span className="big">{formatBytes(memory?.sizeBytes)}</span>
            <span className="muted">размер базы</span>
          </div>
          <div>
            <span className="big">{memory ? `${active}/${rows.length || 0}` : "—"}</span>
            <span className="muted">активных доменов</span>
          </div>
        </div>
        <p className="note">
          {memory?.note ?? "Память ещё не ответила: оболочка не подменяет её данные."}
        </p>
      </Panel>

      <Panel
        title="Что собрано"
        icon={<Database size={16} />}
        aside={<span className="tag mono">SQLite</span>}
      >
        {rows.length > 0 ? (
          <div className="table-wrap">
            <table className="memory-table">
              <thead>
                <tr>
                  <th scope="col">Тип данных</th>
                  <th scope="col" className="memory-table__num">
                    Записей
                  </th>
                  <th scope="col">Доля</th>
                  <th scope="col">Состояние</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((row) => {
                  const info = domainInfo(row);
                  const share = total > 0 ? row.count / total : 0;
                  return (
                    <tr key={row.domain}>
                      <td>
                        <div className="memory-domain">
                          <strong>{info.title}</strong>
                          <span>{info.description}</span>
                        </div>
                      </td>
                      <td className="memory-table__num mono">{row.count}</td>
                      <td>
                        <div className="memory-share">
                          <span
                            className="memory-share__bar"
                            aria-hidden="true"
                          >
                            <span style={{ width: `${share * 100}%` }} />
                          </span>
                          <span className="mono">
                            {total > 0 ? `${Math.round(share * 100)} %` : "—"}
                          </span>
                        </div>
                      </td>
                      <td>
                        <span
                          className={
                            row.disabled
                              ? "domain-state domain-state--off"
                              : "domain-state"
                          }
                        >
                          {row.disabled ? "отключён" : "активен"}
                        </span>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        ) : (
          <div className="empty empty--page">
            <Database size={26} />
            <strong>Таблица памяти недоступна</strong>
            <span>
              Ядро не вернуло разбивку по доменам. Оболочка не придумывает
              записи и проценты.
            </span>
          </div>
        )}
      </Panel>

      <div className="page-grid">
        <Panel title="Границы хранения" icon={<ShieldCheck size={16} />}>
          <ul className="facts">
            <li>
              <span>Сырой звук</span>
              <strong>не хранится</strong>
            </li>
            <li>
              <span>Снимки экрана</span>
              <strong>не хранятся</strong>
            </li>
            <li>
              <span>Пароли и токены</span>
              <strong>вне памяти</strong>
            </li>
          </ul>
          <p className="note">
            В таблице только реальные домены alice-memory. Отключение домена
            выполняется в ядре, а оболочка показывает фактическое состояние.
          </p>
        </Panel>

        <Panel title="Связь с телеметрией" icon={<Layers size={16} />}>
          <ul className="facts">
            <li>
              <span>Снимок телеметрии</span>
              <strong>
                {telemetry?.memoryEntries != null
                  ? `${telemetry.memoryEntries} записей`
                  : "нет данных"}
              </strong>
            </li>
            <li>
              <span>Состояние</span>
              <strong>{statusLabel(memory?.status ?? "initializing")}</strong>
            </li>
            <li>
              <span>Источник</span>
              <strong>alice-memory</strong>
            </li>
          </ul>
          <p className="note">
            Телеметрия и таблица читают один и тот же SQLite. Расхождение
            означает, что снимки сделаны в разные моменты, а не разные базы.
          </p>
        </Panel>
      </div>

      <p className="note memory-foot">
        <HardDrive size={14} /> База: %LOCALAPPDATA%\ALICE\memory.sqlite
      </p>
    </div>
  );
}
