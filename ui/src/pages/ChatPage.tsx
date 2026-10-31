import {
  Bot,
  CornerDownLeft,
  Link2,
  ThumbsDown,
  ThumbsUp,
  UserRound,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { ChatMessage, ChatState } from "../hooks/useChat";
import type { VoiceController } from "../hooks/useVoice";
import { bridge, hasCore } from "../lib/bridge";
import { clockTime, messageOf } from "../lib/format";
import type { FeedbackVerdict } from "../lib/types";
import { CommandInput } from "../components/CommandInput";
import { Panel, StatusPill } from "../components/Panel";
import { VoiceEqualizer } from "../components/VoiceEqualizer";

export function ChatPage({
  chat,
  voice,
}: {
  chat: ChatState;
  voice: VoiceController;
}) {
  const endRef = useRef<HTMLDivElement | null>(null);
  // Оценки живут до перезагрузки окна: хранилище помнит вердикт, но
  // перечитывать его ради кнопки значило бы спрашивать базу на каждый ответ.
  const [verdicts, setVerdicts] = useState<Record<number, FeedbackVerdict>>({});
  const [rating, setRating] = useState<number | null>(null);
  const [rateError, setRateError] = useState<string | null>(null);

  useEffect(() => {
    endRef.current?.scrollIntoView({ block: "end", behavior: "smooth" });
  }, [chat.messages.length, chat.busy]);

  const rate = (message: ChatMessage, verdict: FeedbackVerdict) => {
    if (!message.chainId || !hasCore()) {
      return;
    }
    setRating(message.id);
    setRateError(null);
    bridge
      .feedbackRecord(message.chainId, verdict)
      .then(() => setVerdicts((previous) => ({ ...previous, [message.id]: verdict })))
      .catch((cause) => setRateError(messageOf(cause)))
      .finally(() => setRating(null));
  };

  return (
    <div className="chat-page">
      <Panel
        title="Диалог с IXI"
        icon={<Bot size={16} />}
        aside={
          <StatusPill
            status={chat.busy ? "initializing" : "ready"}
            label={chat.busy ? "выполняется" : "готово"}
            compact
          />
        }
        className="chat-panel"
      >
        <div className="chat">
          {chat.messages.length === 0 ? (
            <div className="chat__empty">
              <Bot size={28} />
              <h3>Начните разговор</h3>
              <p>
                Запрос уходит в существующий runtime: агент, инструменты и разрешения
                остаются в Rust. Модель запускается при первом запросе.
              </p>
              <div className="chat__examples">
                {[
                  "покажи состояние системы",
                  "сколько свободной памяти",
                  "какие задачи выполняются",
                ].map((example) => (
                  <button
                    key={example}
                    type="button"
                    className="chip chip--button"
                    onClick={() => void chat.send(example)}
                  >
                    {example}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <ul className="messages">
              {chat.messages.map((message) => (
                <li key={message.id} className={`message message--${message.role}`}>
                  <span className="message__avatar">
                    {message.role === "user" ? <UserRound size={15} /> : <Bot size={15} />}
                  </span>
                  <div className="message__body">
                    <div className="message__meta">
                      <strong>
                        {message.role === "user"
                          ? "Вы"
                          : message.role === "ixi"
                            ? "IXI"
                            : "Система"}
                      </strong>
                      <time>{clockTime(message.at)}</time>
                    </div>
                    <p className={message.error ? "message__error" : undefined}>{message.text}</p>
                    {message.actions.length > 0 ? (
                      <ul className="chips">
                        {message.actions.map((action) => (
                          <li key={action} className="chip">
                            {action}
                          </li>
                        ))}
                      </ul>
                    ) : null}
                    {/*
                      Источники — отдельными элементами, а не адресом в тексте:
                      источник должен оставаться источником, даже если модель
                      его не упомянула, и по нему можно перейти одним нажатием.
                    */}
                    {message.sources.length > 0 ? (
                      <div className="message__sources">
                        <span className="note">Источники:</span>
                        <ul className="chips">
                          {message.sources.map((source) => (
                            <li key={source.url}>
                              <a
                                className="chip chip--source"
                                href={source.url}
                                target="_blank"
                                rel="noreferrer"
                              >
                                <Link2 size={12} aria-hidden="true" />
                                {source.title || source.url}
                              </a>
                            </li>
                          ))}
                        </ul>
                      </div>
                    ) : null}
                    {/*
                      Оценка ставится ответу, у которого есть цепочка: без неё
                      отзыв не привязан к тому, что человек видел, и научить
                      ничему не может. Поэтому у неудачных ответов кнопок нет.
                    */}
                    {message.role === "ixi" && message.chainId ? (
                      <div className="message__rate">
                        <button
                          type="button"
                          className="icon-button"
                          aria-label="Ответ верный"
                          aria-pressed={verdicts[message.id] === "up"}
                          disabled={rating !== null}
                          onClick={() => rate(message, "up")}
                        >
                          <ThumbsUp size={13} />
                        </button>
                        <button
                          type="button"
                          className="icon-button"
                          aria-label="Ответ неверный"
                          aria-pressed={verdicts[message.id] === "down"}
                          disabled={rating !== null}
                          onClick={() => rate(message, "down")}
                        >
                          <ThumbsDown size={13} />
                        </button>
                        {verdicts[message.id] ? (
                          <span className="note">
                            {verdicts[message.id] === "up" ? "оценено: верно" : "оценено: неверно"}
                          </span>
                        ) : null}
                      </div>
                    ) : null}
                  </div>
                </li>
              ))}
              {chat.busy ? (
                <li className="message message--ixi">
                  <span className="message__avatar">
                    <Bot size={15} />
                  </span>
                  <div className="message__body">
                    <div className="message__meta">
                      <strong>IXI</strong>
                      <span className="typing" aria-label="Печатает">
                        <i />
                        <i />
                        <i />
                      </span>
                    </div>
                    <p className="muted">Обрабатываю запрос…</p>
                  </div>
                </li>
              ) : null}
              <div ref={endRef} />
            </ul>
          )}
        </div>

        <div className="chat__input">
          <CommandInput
            busy={chat.busy}
            autoFocus
            onSend={(text) => void chat.send(text)}
          />
          <VoiceEqualizer voice={voice} compact />
          {rateError ? <p className="note message__error">{rateError}</p> : null}
          <p className="chat__note">
            <CornerDownLeft size={12} /> Лента этого окна не сохраняется, но каждый
            запрос оставляет цепочку в «Журнале»: что решили, что сделали и как
            оценили.
          </p>
        </div>
      </Panel>
    </div>
  );
}
