import { ChevronRight, Link2 } from "lucide-react";
import { useState } from "react";
import type { ChatMessage } from "../hooks/useChat";

interface ThreadProps {
  messages: ChatMessage[];
  busy: boolean;
  pendingText: string | null;
}

/**
 * Нить: реплики и действия — одна лента.
 *
 * Действие занимает одну строку и разворачивается по клику: полный вывод
 * инструмента в ленте превращает разговор в протокол. Источники ответа
 * показываются рядом с репликой, а не прячутся в тексте — по ним видно,
 * на что опирался ответ.
 */
export function Thread({ messages, busy, pendingText }: ThreadProps) {
  const [opened, setOpened] = useState<number | null>(null);
  const visible = messages.slice(-14);

  const empty = visible.length === 0 && !busy;

  return (
    <div
      className={`thread${empty ? " thread--empty" : ""}`}
      role="log"
      aria-label="Нить диалога"
    >
      {empty ? (
        <>
          <strong>Нить пока пуста</strong>
          <span>
            Спросите IXI или скажите вслух — здесь появятся реплики и действия.
          </span>
        </>
      ) : null}
      {visible.map((message) => (
        <article
          key={message.id}
          className={`thread__item thread__item--${message.role}${
            message.error ? " thread__item--error" : ""
          }`}
        >
          <div className="thread__who">
            <span>{whoFor(message.role)}</span>
            <time dateTime={new Date(message.at).toISOString()}>
              {clockOf(message.at)}
            </time>
          </div>
          <p className="thread__text">{message.text}</p>

          {message.sources.length > 0 ? (
            <ul className="thread__sources">
              {message.sources.map((source) => (
                <li key={source.url}>
                  <Link2 size={12} aria-hidden="true" />
                  <a href={source.url} target="_blank" rel="noreferrer">
                    {source.title || source.url}
                  </a>
                </li>
              ))}
            </ul>
          ) : null}

          {message.actions.length > 0 ? (
            <div className="thread__actions">
              <button
                type="button"
                className="thread__action"
                aria-expanded={opened === message.id}
                onClick={() =>
                  setOpened(opened === message.id ? null : message.id)
                }
              >
                <ChevronRight
                  size={13}
                  aria-hidden="true"
                  className={
                    opened === message.id
                      ? "thread__chev thread__chev--open"
                      : "thread__chev"
                  }
                />
                <span>
                  {message.actions.length}{" "}
                  {message.actions.length === 1 ? "действие" : "действий"}
                </span>
              </button>
              {opened === message.id ? (
                <ul className="thread__actionlist">
                  {message.actions.map((action, index) => (
                    <li key={`${message.id}-${index}`}>{action}</li>
                  ))}
                </ul>
              ) : null}
            </div>
          ) : null}
        </article>
      ))}

      {busy ? (
        <article className="thread__item thread__item--pending">
          <div className="thread__who">
            <span>IXI</span>
          </div>
          <p className="thread__text">{pendingText ?? "Обрабатываю запрос…"}</p>
        </article>
      ) : null}
    </div>
  );
}

function whoFor(role: ChatMessage["role"]): string {
  switch (role) {
    case "user":
      return "Вы";
    case "ixi":
      return "IXI";
    case "system":
      return "Система";
  }
}

function clockOf(at: number): string {
  const date = new Date(at);
  const hours = `${date.getHours()}`.padStart(2, "0");
  const minutes = `${date.getMinutes()}`.padStart(2, "0");
  return `${hours}:${minutes}`;
}
