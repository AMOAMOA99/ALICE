import { Bot, CornerDownLeft, UserRound } from "lucide-react";
import { useEffect, useRef } from "react";
import type { ChatState } from "../hooks/useChat";
import type { VoiceController } from "../hooks/useVoice";
import { clockTime } from "../lib/format";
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

  useEffect(() => {
    endRef.current?.scrollIntoView({ block: "end", behavior: "smooth" });
  }, [chat.messages.length, chat.busy]);

  return (
    <div className="chat-page">
      <Panel
        title="Диалог с A.L.I.C.E."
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
                          : message.role === "alice"
                            ? "A.L.I.C.E."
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
                  </div>
                </li>
              ))}
              {chat.busy ? (
                <li className="message message--alice">
                  <span className="message__avatar">
                    <Bot size={15} />
                  </span>
                  <div className="message__body">
                    <div className="message__meta">
                      <strong>A.L.I.C.E.</strong>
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
          <p className="chat__note">
            <CornerDownLeft size={12} /> История этого окна не сохраняется: постоянный
            журнал диалога — отдельная задача памяти.
          </p>
        </div>
      </Panel>
    </div>
  );
}
