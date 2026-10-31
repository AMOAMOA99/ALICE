import {
  Brain,
  Cpu,
  Eye,
  ListTodo,
  Mic,
  Network,
  Plug,
  ScrollText,
  Sparkles,
  Volume2,
} from "lucide-react";
import type { ChatState } from "../hooks/useChat";
import type { VoiceController } from "../hooks/useVoice";
import {
  aiModeLabel,
  engineLabel,
  statusLabel,
  taskStateLabel,
  uptime,
} from "../lib/format";
import type {
  AppEvent,
  Status,
  SystemState,
  TasksSnapshot,
  Telemetry,
} from "../lib/types";
import type { SectionId } from "../navigation";
import { CommandInput } from "./CommandInput";
import { NeuralCore, type CoreVisual } from "./NeuralCore";
import { Thread } from "./Thread";
import { VoiceEqualizer } from "./VoiceEqualizer";

interface SceneProps {
  state: SystemState | null;
  stateError: string | null;
  telemetry: Telemetry | null;
  events: AppEvent[];
  tasks: TasksSnapshot | null;
  chat: ChatState;
  voice: VoiceController;
  now: number;
  onNavigate: (section: SectionId) => void;
}

/**
 * Сцена: три слоя в одном экране.
 *
 * Сверху — что IXI делает прямо сейчас (одна строка и шаг, если работа
 * долгая), посередине — нить реплик и действий, внизу — вход и микрофон.
 * Справа — тихая колонка состояния: числа, а не графики; если всё в порядке,
 * её почти не видно.
 *
 * Редкие разделы (модели, голос, зрение, мониторинг, интеграции) открываются
 * отсюда: в постоянной навигации им места нет.
 */
export function Scene({
  state,
  stateError,
  telemetry,
  events,
  tasks,
  chat,
  voice,
  now,
  onNavigate,
}: SceneProps) {
  const runningTask =
    tasks?.items.find((task) =>
      /^(running|awaitingconfirmation|cancelling)$/i.test(task.state),
    ) ?? null;
  const elapsed = chat.startedAt ? Math.max(0, (now - chat.startedAt) / 1000) : 0;
  const coreStatus = state?.core.status ?? "initializing";
  const visual = visualFor({
    core: coreStatus,
    chatBusy: chat.busy,
    voice,
    taskRunning: runningTask !== null,
    stateError,
  });
  const current = describeNow({
    busy: chat.busy,
    pendingText: chat.pendingText,
    lastOk: chat.lastResult?.ok ?? null,
    lastText: chat.lastResult?.ok ? chat.lastResult.text : null,
    lastError: chat.lastResult?.error ?? null,
    runningTask: runningTask?.title ?? null,
    runningState: runningTask?.state ?? null,
    voiceState: voice.ixiState,
    stateError,
    coreStatus,
  });

  return (
    <section className="scene">
      <div className="scene__main">
        <div className="scene__top">
          <NeuralCore
            visual={visual}
            label={current.title}
            detail={current.detail}
            meta={
              state
                ? `профиль ${state.profile} · ${uptime(state.uptimeSecs)}`
                : undefined
            }
          />

          <div className="scene__now">
            <span
              className={`scene__pulse${
                chat.busy || runningTask ? " scene__pulse--busy" : ""
              }`}
              aria-hidden="true"
            />
            <div className="scene__nowtext">
              <strong>{current.title}</strong>
              <span>{current.detail}</span>
            </div>
            <div className="scene__nowmeta">
              {chat.lastResult ? (
                <span className="mono">{chat.lastResult.durationMs} мс</span>
              ) : null}
              {chat.busy ? (
                <span className="mono">{elapsed.toFixed(1)} с</span>
              ) : null}
            </div>
          </div>
        </div>

        <Thread
          messages={chat.messages}
          busy={chat.busy}
          pendingText={chat.pendingText}
        />

        <div className="scene__input">
          <CommandInput busy={chat.busy} onSend={(text) => void chat.send(text)} />
          <VoiceEqualizer voice={voice} />
        </div>
      </div>

      <aside className="scene__state" aria-label="Состояние">
        <StateRow
          icon={<Cpu size={14} />}
          label="Модель"
          value={state?.ai.model ?? "не выбрана"}
          hint={
            state
              ? [state.ai.provider, aiModeLabel(state.ai.mode)]
                  .filter(Boolean)
                  .join(" · ")
              : "нет данных"
          }
          onOpen={() => onNavigate("models")}
        />
        <StateRow
          icon={<Volume2 size={14} />}
          label="Память видео"
          value={state?.ai.vramMb != null ? `${state.ai.vramMb} МиБ` : "не измерена"}
          hint={
            state?.vram
              ? `свободно ${state.vram.availableMib} из ${state.vram.capacityMib} МиБ`
              : "журнал VRAM пуст"
          }
          onOpen={() => onNavigate("monitoring")}
        />
        <StateRow
          icon={<Mic size={14} />}
          label="Слух"
          value={state?.voice.speaker ?? "клон не настроен"}
          hint={
            state
              ? `${engineLabel(state.voice.engine)} · ${
                  state.voice.tts === "ready"
                    ? "готов"
                    : statusLabel(state.voice.tts)
                }`
              : "движок не сообщён"
          }
          onOpen={() => onNavigate("voice")}
        />
        <StateRow
          icon={<Network size={14} />}
          label="Сеть"
          value={statusLabel(state?.network.status ?? "initializing")}
          hint={state?.network.note ?? "интернет не обязателен"}
        />
        <StateRow
          icon={<ListTodo size={14} />}
          label="Очередь"
          value={`${tasks?.items.length ?? 0} задач`}
          hint={
            runningTask
              ? `${taskStateLabel(runningTask.state)} · ${runningTask.title}`
              : "планировщик свободен"
          }
          onOpen={() => onNavigate("tasks")}
        />
        <StateRow
          icon={<Brain size={14} />}
          label="Память"
          value={
            state?.memory.entries != null
              ? `${state.memory.entries} записей`
              : "неизвестно"
          }
          hint={
            state?.memory.domains != null
              ? `${state.memory.domains} доменов`
              : "нет данных"
          }
          onOpen={() => onNavigate("memory")}
        />
        <StateRow
          icon={<Eye size={14} />}
          label="Зрение"
          value={statusLabel(state?.vision.status ?? "initializing")}
          hint={state?.vision.note ?? "проверяется при первом запросе"}
          onOpen={() => onNavigate("vision")}
        />

        <div className="scene__links">
          <span className="scene__linkstitle">Разделы по делу</span>
          <div className="scene__linkrow">
            <button type="button" onClick={() => onNavigate("events")}>
              <ScrollText size={13} aria-hidden="true" />
              <span>События</span>
              <strong>{events.length}</strong>
            </button>
            <button type="button" onClick={() => onNavigate("monitoring")}>
              <Cpu size={13} aria-hidden="true" />
              <span>Система</span>
              <strong>
                {telemetry ? `${Math.round(telemetry.cpuRatio * 100)}%` : "—"}
              </strong>
            </button>
            <button type="button" onClick={() => onNavigate("models")}>
              <Sparkles size={13} aria-hidden="true" />
              <span>Модели</span>
              <strong>{state?.ai.model ?? "—"}</strong>
            </button>
            <button type="button" onClick={() => onNavigate("integrations")}>
              <Plug size={13} aria-hidden="true" />
              <span>Интеграции</span>
              <strong>{state?.integrations.length ?? 0}</strong>
            </button>
          </div>
        </div>
      </aside>
    </section>
  );
}

function StateRow(props: {
  icon: React.ReactNode;
  label: string;
  value: string;
  hint?: string | null;
  onOpen?: () => void;
}) {
  const { icon, label, value, hint, onOpen } = props;
  const content = (
    <>
      <span className="scene__rowicon" aria-hidden="true">
        {icon}
      </span>
      <span className="scene__rowtext">
        <small>{label}</small>
        <strong>{value}</strong>
      </span>
      {hint ? <span className="scene__rowhint">{hint}</span> : null}
    </>
  );
  if (onOpen) {
    return (
      <button type="button" className="scene__row" onClick={onOpen}>
        {content}
      </button>
    );
  }
  return <div className="scene__row">{content}</div>;
}

function visualFor(input: {
  core: Status;
  chatBusy: boolean;
  voice: VoiceController;
  taskRunning: boolean;
  stateError: string | null;
}): CoreVisual {
  if (input.stateError) {
    return "error";
  }
  if (input.core === "failed") {
    return "error";
  }
  if (input.core === "paused") {
    return "paused";
  }
  if (input.chatBusy) {
    return "thinking";
  }
  if (input.voice.ixiState === "synthesizing") {
    return "thinking";
  }
  if (input.voice.ixiState === "speaking") {
    return "speaking";
  }
  if (input.voice.ixiState === "error" || input.voice.micState === "error") {
    return "limited";
  }
  if (input.taskRunning) {
    return "executing";
  }
  if (input.voice.micState === "on") {
    return "listening";
  }
  switch (input.core) {
    case "ready":
    case "available":
      return "idle";
    case "degraded":
    case "unavailable":
      return "limited";
    case "initializing":
      return "boot";
  }
}

function describeNow(input: {
  busy: boolean;
  pendingText: string | null;
  lastOk: boolean | null;
  lastText: string | null;
  lastError: string | null;
  runningTask: string | null;
  runningState: string | null;
  voiceState: string;
  stateError: string | null;
  coreStatus: Status;
}): { title: string; detail: string } {
  if (input.stateError) {
    return { title: "Нет связи с ядром", detail: input.stateError };
  }
  if (input.busy) {
    return {
      title: "Обрабатываю запрос",
      detail: input.pendingText ?? "запрос ушёл в ядро",
    };
  }
  if (input.voiceState === "speaking") {
    return {
      title: "Говорю",
      detail: input.lastText ? input.lastText : "воспроизвожу ответ",
    };
  }
  if (input.runningTask) {
    return {
      title: "Выполняю задачу",
      detail: input.runningState
        ? `${input.runningTask} · ${taskStateLabel(input.runningState)}`
        : input.runningTask,
    };
  }
  if (input.lastOk === false) {
    return {
      title: "Последний запрос не удался",
      detail: input.lastError ?? "ядро не ответило",
    };
  }
  if (input.lastOk === true) {
    return {
      title: "Готов к следующему",
      detail: input.lastText ?? "ответ получен",
    };
  }
  if (input.coreStatus === "ready" || input.coreStatus === "available") {
    return {
      title: "Жду запрос",
      detail: "Скажите вслух или напишите — отвечу сразу.",
    };
  }
  return {
    title: "Ядро запускается",
    detail: "Компоненты поднимаются; первые команды будут медленнее.",
  };
}
