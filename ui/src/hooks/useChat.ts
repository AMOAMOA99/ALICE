import { useCallback, useState } from "react";
import { bridge, hasCore } from "../lib/bridge";
import type { CommandResult, Source } from "../lib/types";

export interface ChatMessage {
  id: number;
  role: "user" | "ixi" | "system";
  text: string;
  actions: string[];
  /**
   * Цепочка журнала, к которой относится ответ. По ней ставится отзыв:
   * оценка без цепочки не привязана ни к чему и научить ничему не может.
   */
  chainId?: string;
  /** Страницы, на которые ответ опирается. */
  sources: Source[];
  error: boolean;
  at: number;
}

export interface ChatState {
  messages: ChatMessage[];
  busy: boolean;
  pendingText: string | null;
  startedAt: number | null;
  lastResult: CommandResult | null;
  /** `voice` включает голосовой режим: короткий ответ и реальные часы. */
  send: (text: string, voice?: boolean) => Promise<void>;
  /**
   * Показать готовый ответ, не спрашивая ядро.
   *
   * Нужен раннему старту: правило матчера ответило по устойчивой гипотезе,
   * пока человек ещё не замолчал. Ответ уже есть — вызывать модель незачем.
   */
  deliver: (heard: string, answer: string) => Promise<void>;
}

let nextId = 1;

// Состояние диалога живёт в App: переход между разделами не должен стирать
// текущий запрос и его ответ.
export function useChat(onAnswer?: (text: string) => void): ChatState {
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [busy, setBusy] = useState(false);
  const [pendingText, setPendingText] = useState<string | null>(null);
  const [startedAt, setStartedAt] = useState<number | null>(null);
  const [lastResult, setLastResult] = useState<CommandResult | null>(null);

  const push = useCallback((message: Omit<ChatMessage, "id">) => {
    setMessages((current) => [...current.slice(-199), { ...message, id: nextId++ }]);
  }, []);

  const send = useCallback(
    async (text: string, voice = false) => {
      const clean = text.trim();
      if (!clean || busy) {
        return;
      }

      push({
        role: "user",
        text: clean,
        actions: [],
        sources: [],
        error: false,
        at: Date.now(),
      });

      if (!hasCore()) {
        push({
          role: "system",
          text: "Ядро недоступно: интерфейс открыт вне оболочки Electron.",
          actions: [],
          sources: [],
          error: true,
          at: Date.now(),
        });
        return;
      }

      setBusy(true);
      setPendingText(clean);
      setStartedAt(Date.now());
      const began = Date.now();
      try {
        const result = await bridge.sendCommand(clean, voice);
        setLastResult(result);
        push({
          role: result.ok ? "ixi" : "system",
          text: result.ok ? result.text : (result.error ?? "Команда не выполнена"),
          actions: result.actions,
          sources: result.sources ?? [],
          // Оценивать можно только удавшуюся просьбу: у неудачной цепочки нет.
          chainId: result.ok ? result.chainId : undefined,
          error: !result.ok,
          at: Date.now(),
        });
        if (result.ok && result.text.trim()) {
          // Озвучка идёт через реальный Qwen3-TTS в Rust; ошибка синтеза
          // показывается в эквалайзере и не отменяет текстовый ответ.
          onAnswer?.(result.text);
        }
      } catch (error) {
        const message = error instanceof Error ? error.message : "Ошибка команды";
        setLastResult({
          ok: false,
          text: "",
          actions: [],
          sources: [],
          chainId: "",
          error: message,
          durationMs: Date.now() - began,
        });
        push({
          role: "system",
          text: message,
          actions: [],
          sources: [],
          error: true,
          at: Date.now(),
        });
      } finally {
        setBusy(false);
        setPendingText(null);
        setStartedAt(null);
      }
    },
    [busy, push, onAnswer],
  );

  /**
   * Готовый ответ: реплика и ответ появляются в диалоге, ответ озвучивается.
   *
   * Ничего не спрашивает у ядра и не занимает `busy`: это ответ, который уже
   * посчитан. Действий у него нет по построению — матчер выполняет их только
   * по итоговому тексту, а не по гипотезе.
   */
  const deliver = useCallback(
    async (heard: string, answer: string) => {
      const clean = heard.trim();
      const text = answer.trim();
      if (!clean || !text) {
        return;
      }
      push({
        role: "user",
        text: clean,
        actions: [],
        sources: [],
        error: false,
        at: Date.now(),
      });
      push({
        role: "ixi",
        text,
        actions: [],
        sources: [],
        error: false,
        at: Date.now(),
      });
      onAnswer?.(text);
    },
    [push, onAnswer],
  );

  return { messages, busy, pendingText, startedAt, lastResult, send, deliver };
}
