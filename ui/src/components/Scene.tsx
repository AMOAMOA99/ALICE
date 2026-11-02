import {
  Activity,
  Brain,
  Cpu,
  HardDrive,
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
  eventSourceLabel,
  engineLabel,
  gib,
  pct,
  ratio,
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
  const recentEvents = events.slice(-4).reverse();
  const recentTask = tasks?.items.find((task) =>
    /^(running|awaitingconfirmation|cancelling)$/i.test(task.state),
  ) ?? tasks?.items[0] ?? null;
  const inactiveSubsystems = state
    ? [
        ["модель", state.ai.status],
        ["голос", state.voice.tts],
        ["экран", state.vision.status],
        ["память", state.memory.status],
      ].filter(([, status]) => status !== "ready" && status !== "available")
    : [];
  const ramRatio = telemetry
    ? ratio(telemetry.ramUsedGib, telemetry.ramTotalGib)
    : null;
  const vramRatio = telemetry?.vramUsedGib != null && telemetry.vramGib != null
    ? ratio(telemetry.vramUsedGib, telemetry.vramGib)
    : null;

  return (
    <section className="scene">
      <div className="scene__masthead">
        <div className="scene__masthead-copy">
          <span className="scene__eyebrow">ЛИЧНЫЙ ПОМОЩНИК · ОБЗОР</span>
          <h1>Всё под контролем</h1>
          <p>Состояние компьютера, задачи и последние события — в одном месте.</p>
        </div>
        <div className={`scene__connection scene__connection--${visual === "error" ? "error" : visual === "limited" ? "warn" : "ok"}`}>
          <span aria-hidden="true" />
          <div>
            <strong>{visual === "error" ? "IXI не подключена" : visual === "limited" ? "Работа ограничена" : "IXI на связи"}</strong>
            <small>{visual === "error" ? "Запустите приложение IXI" : visual === "limited" ? "Часть возможностей недоступна" : state ? `Работает ${uptime(state.uptimeSecs)}` : "Состояние обновляется"}</small>
          </div>
        </div>
      </div>
      <div className="scene__main">
        <div className="scene__top">
          <NeuralCore
            visual={visual}
            label={current.title}
            detail={current.detail}
            meta={
              state
                ? `${profileLabel(state.profile)} · ${uptime(state.uptimeSecs)}`
                : undefined
            }
          />

          <div className="scene__now">
            <span
              className={`scene__pulse${
                chat.busy || runningTask
                  ? " scene__pulse--busy"
                  : visual === "error"
                    ? " scene__pulse--error"
                    : ""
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

        <section className="scene__overview" aria-label="Сводка компьютера">
          <div className="scene__metrics">
            <MetricCard
              icon={<Cpu size={15} />}
              label="Процессор"
              value={telemetry ? pct(telemetry.cpuRatio) : "—"}
              detail={telemetry ? `${telemetry.cpuCores} логических ядер` : "ждём данные компьютера"}
              valueTone={telemetry && telemetry.cpuRatio >= 0.85 ? "warn" : undefined}
            />
            <MetricCard
              icon={<Activity size={15} />}
              label="Оперативная память"
              value={telemetry ? pct(ramRatio ?? 0) : "—"}
              detail={telemetry ? `${gib(telemetry.ramUsedGib)} из ${gib(telemetry.ramTotalGib)} занято` : "ждём данные компьютера"}
              valueTone={ramRatio != null && ramRatio >= 0.88 ? "warn" : undefined}
            />
            <MetricCard
              icon={<Sparkles size={15} />}
              label="Видеокарта"
              value={telemetry ? pct(telemetry.gpuRatio) : "—"}
              detail={telemetry?.gpu ?? "данные пока недоступны"}
              valueTone={telemetry && telemetry.gpuRatio >= 0.9 ? "warn" : undefined}
            />
            <MetricCard
              icon={<HardDrive size={15} />}
              label="Видеопамять"
              value={telemetry && vramRatio != null ? pct(vramRatio) : "—"}
              detail={telemetry?.vramUsedGib != null && telemetry.vramGib != null
                ? `${gib(telemetry.vramUsedGib)} из ${gib(telemetry.vramGib)} занято`
                : state?.ai.vramMb != null
                  ? `${Math.round(state.ai.vramMb)} МиБ выделено модели`
                  : "данные пока недоступны"}
            />
          </div>

          {chat.messages.length > 0 || chat.busy ? (
            <Thread
              messages={chat.messages}
              busy={chat.busy}
              pendingText={chat.pendingText}
            />
          ) : recentEvents.length > 0 ? (
            <section className="scene__activity" aria-label="Недавняя активность">
              <div className="scene__section-heading">
                <div>
                  <span className="scene__eyebrow">ИСТОРИЯ</span>
                  <h2>Что происходило</h2>
                </div>
                <button type="button" className="link" onClick={() => onNavigate("events")}>
                  Вся история <ScrollText size={13} aria-hidden="true" />
                </button>
              </div>
              <ol className="scene__event-list">
                {recentEvents.map((event) => (
                  <li key={event.id} className={`scene__event scene__event--${event.level}`}>
                    <span className="scene__event-dot" aria-hidden="true" />
                    <time>{new Date(event.timestampMs).toLocaleTimeString("ru-RU", { hour: "2-digit", minute: "2-digit" })}</time>
                    <span className="scene__event-message">{event.message}</span>
                    <span className="scene__event-source">{eventSourceLabel(event.source)}</span>
                  </li>
                ))}
              </ol>
            </section>
          ) : (
            <section className="scene__activity" aria-label="Недавняя активность">
              <div className="scene__section-heading">
                <div>
                  <span className="scene__eyebrow">ИСТОРИЯ</span>
                  <h2>Что происходило</h2>
                </div>
                <button type="button" className="link" onClick={() => onNavigate("events")}>
                  Все события <ScrollText size={13} aria-hidden="true" />
                </button>
              </div>
              {recentEvents.length > 0 ? (
                <ol className="scene__event-list">
                  {recentEvents.map((event) => (
                    <li key={event.id} className={`scene__event scene__event--${event.level}`}>
                      <span className="scene__event-dot" aria-hidden="true" />
                      <time>{new Date(event.timestampMs).toLocaleTimeString("ru-RU", { hour: "2-digit", minute: "2-digit" })}</time>
                      <span className="scene__event-message">{event.message}</span>
                    <span className="scene__event-source">{eventSourceLabel(event.source)}</span>
                    </li>
                  ))}
                </ol>
              ) : (
                <div className="scene__welcome">
                  <div className="scene__welcome-mark"><Sparkles size={19} /></div>
                  <div>
                    <strong>{stateError ? "IXI пока не может отвечать" : recentTask ? "Ваша просьба" : "С чего начнём?"}</strong>
                    <p>{stateError ? "Запустите приложение IXI, чтобы подключить помощника." : recentTask ? `${recentTask.title} · ${taskStateLabel(recentTask.state)}` : "Спросите о компьютере или попросите IXI выполнить задачу."}</p>
                </div>
                {inactiveSubsystems.length > 0 ? (
                  <div className="scene__setup-note">
                    <strong>Чтобы IXI была полностью готова:</strong>
                    <span>{inactiveSubsystems.map(([name]) => name).join(" · ")}</span>
                    <button type="button" onClick={() => onNavigate("settings")}>Настроить приложение</button>
                  </div>
                ) : null}
                <div className="scene__suggestions">
                    {["Как дела у компьютера?", "Какие задачи выполняются?", "Открой блокнот"].map((prompt) => (
                      <button key={prompt} type="button" onClick={() => void chat.send(prompt)}>
                        {prompt}
                      </button>
                    ))}
                  </div>
                </div>
              )}
            </section>
          )}
        </section>

        <div className="scene__input">
          <CommandInput busy={chat.busy} onSend={(text) => void chat.send(text)} />
          <VoiceEqualizer voice={voice} />
        </div>
      </div>

      <aside className="scene__state" aria-label="Состояние">
        <StateRow
          icon={<Cpu size={14} />}
          label="Модель помощника"
          value={state?.ai.model ?? "не выбрана"}
          hint={state?.ai.mode === "local" ? "Работает на этом компьютере" : state?.ai.mode === "remote" ? "Работает через интернет" : "Модель сейчас недоступна"}
          onOpen={() => onNavigate("models")}
        />
        <StateRow
          icon={<Volume2 size={14} />}
          label="Память видеокарты"
          value={state?.ai.vramMb != null ? `${state.ai.vramMb} МиБ` : "не измерена"}
          hint={
            state?.vram
              ? `свободно ${state.vram.availableMib} из ${state.vram.capacityMib} МиБ`
              : "Нет данных о видеопамяти"
          }
          onOpen={() => onNavigate("monitoring")}
        />
        <StateRow
          icon={<Mic size={14} />}
          label="Голос"
          value={state?.voice.speaker ?? "клон не настроен"}
          hint={
            state
              ? `${engineLabel(state.voice.engine)} · ${
                  state.voice.tts === "ready"
                    ? "готов"
                    : statusLabel(state.voice.tts)
                }`
              : "Голосовая система не готова"
          }
          onOpen={() => onNavigate("voice")}
        />
        <StateRow
          icon={<Network size={14} />}
          label="Интернет"
          value={statusLabel(state?.network.status ?? "initializing")}
          hint={state?.network.note ?? "Не нужен для локальной модели"}
        />
        <StateRow
          icon={<ListTodo size={14} />}
          label="Задачи"
          value={tasks ? `${tasks.items.length} дел` : "Нет данных"}
          hint={
            runningTask
              ? `${taskStateLabel(runningTask.state)} · ${runningTask.title}`
              : "Сейчас дел нет"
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
              ? `${state.memory.domains} разделов памяти`
              : "Данные пока недоступны"
          }
          onOpen={() => onNavigate("memory")}
        />
        <StateRow
          icon={<Eye size={14} />}
          label="Что IXI видит на экране"
          value={statusLabel(state?.vision.status ?? "initializing")}
          hint={state?.vision.note ?? "проверяется при первом запросе"}
          onOpen={() => onNavigate("vision")}
        />

        <div className="scene__links">
          <span className="scene__linkstitle">Быстрый переход</span>
          <div className="scene__linkrow">
            <button type="button" onClick={() => onNavigate("events")}>
              <ScrollText size={13} aria-hidden="true" />
              <span>История</span>
              <strong>{events.length}</strong>
            </button>
            <button type="button" onClick={() => onNavigate("monitoring")}>
              <Cpu size={13} aria-hidden="true" />
              <span>Компьютер</span>
              <strong>
                {telemetry ? `${Math.round(telemetry.cpuRatio * 100)}%` : "—"}
              </strong>
            </button>
            <button type="button" onClick={() => onNavigate("models")}>
              <Sparkles size={13} aria-hidden="true" />
              <span>Модель</span>
              <strong>{state?.ai.model ?? "—"}</strong>
            </button>
            <button type="button" onClick={() => onNavigate("integrations")}>
              <Plug size={13} aria-hidden="true" />
              <span>Сервисы</span>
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

function MetricCard({
  icon,
  label,
  value,
  detail,
  valueTone,
}: {
  icon: React.ReactNode;
  label: string;
  value: string;
  detail: string;
  valueTone?: "warn";
}) {
  return (
    <article className="scene__metric">
      <div className="scene__metric-head">
        <span className="scene__metric-icon" aria-hidden="true">{icon}</span>
        <span>{label}</span>
      </div>
      <strong className={valueTone ? "scene__metric-value scene__metric-value--warn" : "scene__metric-value"}>
        {value}
      </strong>
      <span className="scene__metric-detail" title={detail}>{detail}</span>
    </article>
  );
}

function profileLabel(value: string): string {
  switch (value.toLowerCase()) {
    case "eco": return "Экономный режим";
    case "balanced": return "Сбалансированный режим";
    case "performance": return "Высокая производительность";
    case "adaptive": return "Адаптивный режим";
    default: return value;
  }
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
    return {
      title: "Нет связи с IXI",
      detail: "Проверьте, что приложение IXI запущено, и попробуйте ещё раз.",
    };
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
      detail: "Напишите вопрос или попросите меня о помощи.",
    };
  }
  return {
    title: "Запускаюсь",
    detail: "Готовлюсь к работе. Это может занять несколько секунд.",
  };
}
