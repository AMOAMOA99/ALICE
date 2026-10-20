import { ChevronRight, Plug, ShieldAlert } from "lucide-react";
import type { ReactNode } from "react";
import { Panel, StatusPill } from "./Panel";
import type { Status } from "../lib/types";

interface UnavailableCardProps {
  title: string;
  note: string;
  icon: ReactNode;
  status?: Status;
  action?: ReactNode;
  onOpen?: () => void;
}

export function UnavailableCard({
  title,
  note,
  icon,
  status = "unavailable",
  action,
  onOpen,
}: UnavailableCardProps) {
  const content = (
    <>
      <div className="unavailable__icon">
        {icon}
        <span className="unavailable__slash" aria-hidden="true" />
      </div>
      <div className="unavailable__text">
        <div className="unavailable__head">
          <strong>{title}</strong>
          <StatusPill status={status} label="Не подключено" compact />
        </div>
        <p>{note}</p>
      </div>
      {action ? <div className="unavailable__action">{action}</div> : null}
      {onOpen ? (
        <ChevronRight
          size={15}
          className="unavailable__chevron"
          aria-hidden="true"
        />
      ) : null}
    </>
  );

  if (onOpen) {
    return (
      <button
        type="button"
        className="unavailable unavailable--button"
        onClick={onOpen}
        title={`Открыть раздел «${title}»`}
      >
        {content}
      </button>
    );
  }

  return <div className="unavailable">{content}</div>;
}

export function UnavailablePage({
  icon,
  title,
  note,
  detail,
}: {
  icon: ReactNode;
  title: string;
  note: string;
  detail: string;
}) {
  return (
    <div className="page-grid">
      <Panel
        title={title}
        icon={icon}
        className="span-2"
        aside={<StatusPill status="unavailable" label="Не подключено" compact />}
      >
        <div className="unavailable-lead">
          <div className="empty-page__icon">{icon}</div>
          <div>
            <p className="empty-page__note">{note}</p>
            <p className="empty-page__detail">{detail}</p>
            <div className="empty-page__badge">
              <ShieldAlert size={15} />
              Фиктивные данные не показываются
            </div>
          </div>
        </div>
      </Panel>

      <Panel title="Границы раздела" icon={<ShieldAlert size={16} />}>
        <ul className="facts">
          <li>
            <span>Демо-данные</span>
            <strong>не используются</strong>
          </li>
          <li>
            <span>Статус</span>
            <strong>Unavailable</strong>
          </li>
          <li>
            <span>Включение</span>
            <strong>после реализации в ядре</strong>
          </li>
        </ul>
        <p className="note">
          Интерфейс не создаёт второй источник данных и не показывает
          правдоподобные записи вместо реальных.
        </p>
      </Panel>

      <Panel title="Как появится подключение" icon={<Plug size={16} />}>
        <ul className="facts">
          <li>
            <span>Секреты</span>
            <strong>только в Rust</strong>
          </li>
          <li>
            <span>Разрешения</span>
            <strong>через ToolBridge</strong>
          </li>
          <li>
            <span>Подтверждение</span>
            <strong>опасных действий</strong>
          </li>
        </ul>
        <p className="note">
          Раздел станет доступен после реального адаптера сервиса, проверки
          ошибок и отзыва доступа — без имитации в клиенте.
        </p>
      </Panel>
    </div>
  );
}
