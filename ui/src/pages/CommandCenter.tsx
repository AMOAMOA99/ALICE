import {
  Activity,
  Brain,
  CalendarDays,
  CloudSun,
  Cpu,
  Eye,
  ListTodo,
  Mail,
  Mic,
  Music,
  NotebookPen,
  ScrollText,
  Sparkles,
  Timer,
  Volume2,
  VolumeX,
  Zap,
} from "lucide-react";
import type { ChatState } from "../hooks/useChat";
import type { VoiceController } from "../hooks/useVoice";
import { usePolled } from "../hooks/usePolled";
import {
  aiModeLabel,
  clockTime,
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
  SystemState,
  TasksSnapshot,
  Telemetry,
} from "../lib/types";
import type { SectionId } from "../navigation";
import { bridge } from "../lib/bridge";
import { CommandInput } from "../components/CommandInput";
import { EventFeed } from "../components/EventFeed";
import { Gauge } from "../components/Gauge";
import { NeuralCore, type CoreVisual } from "../components/NeuralCore";
import { Panel, StatusPill } from "../components/Panel";
import { StatTile } from "../components/StatTile";
import { SubsystemOverview } from "../components/SubsystemOverview";
import { UnavailableCard } from "../components/UnavailableCard";
import { VoiceEqualizer } from "../components/VoiceEqualizer";

interface CommandCenterProps {
  state: SystemState | null;
  stateError: string | null;
  telemetry: Telemetry | null;
  telemetryError: string | null;
  events: AppEvent[];
  tasks: TasksSnapshot | null;
  chat: ChatState;
  voice: VoiceController;
  now: number;
  onNavigate: (section: SectionId) => void;
}

export function CommandCenter({
  state,
  stateError,
  telemetry,
  telemetryError,
  events,
  tasks,
  chat,
  voice,
  now,
  onNavigate,
}: CommandCenterProps) {
  const nowPlaying = usePolled(() => bridge.mediaNowPlaying(), 5000);
  const weatherState = usePolled(() => bridge.weather(), 300000);
  const coreStatus = state?.core.status ?? "initializing";
  const runningTask =
    tasks?.items.find((task) =>
      /^(running|awaitingconfirmation|cancelling)$/i.test(task.state),
    ) ?? null;
  const visual = visualFor(
    coreStatus,
    chat.busy,
    voice,
    runningTask !== null,
    stateError,
  );
  const label = labelFor(visual, chat.busy);
  const elapsed = chat.startedAt ? Math.max(0, (now - chat.startedAt) / 1000) : 0;

  const detail = coreDetail({
    visual,
    state,
    stateError,
    chatBusy: chat.busy,
    pendingText: chat.pendingText,
    lastText: chat.lastResult?.ok ? chat.lastResult.text : null,
    elapsed,
    runningTask: runningTask?.title ?? null,
    micError: voice.micError,
    aliceError: voice.aliceError,
  });

  const meta = state
    ? `профиль ${state.profile} · ${uptime(state.uptimeSecs)}`
    : undefined;

  return (
    <div className="center">
      {stateError ? (
        <div className="notice notice--error" role="alert">
          <strong>Нет связи с ядром.</strong> {stateError}
        </div>
      ) : null}

      <section className="hero">
        <NeuralCore visual={visual} label={label} detail={detail} meta={meta} />

        <div className="hero__side">
          <div className="hero__grid">
            <StatTile
              label="Модель"
              value={state ? (state.ai.model ?? "не выбрана") : "—"}
              hint={
                state
                  ? [state.ai.provider, aiModeLabel(state.ai.mode)]
                      .filter(Boolean)
                      .join(" · ") || "провайдер не сообщён"
                  : "нет данных"
              }
              icon={<Cpu size={15} />}
              tone="violet"
              onOpen={() => onNavigate("models")}
            />
            <StatTile
              label="Голос"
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
              icon={<Mic size={15} />}
              tone="cyan"
              onOpen={() => onNavigate("voice")}
            />
            <StatTile
              label="Память"
              value={
                state?.memory.entries != null
                  ? `${state.memory.entries} записей`
                  : "—"
              }
              hint={
                state?.memory.domains != null
                  ? `${state.memory.domains} доменов`
                  : "нет данных"
              }
              icon={<Brain size={15} />}
              tone="green"
              onOpen={() => onNavigate("memory")}
            />
            <StatTile
              label="Планировщик"
              value={statusLabel(state?.planner ?? "initializing")}
              hint={`в очереди: ${tasks?.items.length ?? "—"}`}
              icon={<ListTodo size={15} />}
              tone="amber"
              onOpen={() => onNavigate("tasks")}
            />
          </div>

          <CommandInput busy={chat.busy} onSend={(text) => void chat.send(text)} />

          <VoiceEqualizer voice={voice} />

          <div className="hero__signals">
            <button type="button" onClick={() => onNavigate("tasks")}>
              <ListTodo size={14} aria-hidden="true" />
              <span>Очередь</span>
              <strong>{tasks?.items.length ?? 0}</strong>
            </button>
            <button type="button" onClick={() => onNavigate("events")}>
              <ScrollText size={14} aria-hidden="true" />
              <span>События</span>
              <strong>{events.length}</strong>
            </button>
            <button type="button" onClick={() => onNavigate("monitoring")}>
              <Cpu size={14} aria-hidden="true" />
              <span>CPU</span>
              <strong>{telemetry ? pct(telemetry.cpuRatio) : "—"}</strong>
            </button>
            <button type="button" onClick={() => onNavigate("memory")}>
              <Brain size={14} aria-hidden="true" />
              <span>Память</span>
              <strong>{state?.memory.entries ?? "—"}</strong>
            </button>
          </div>

          <div className="hero__live">
            <button
              type="button"
              className="livecard"
              onClick={() => scrollToPanel("panel-media")}
              title="Подробнее: сейчас играет"
            >
              <span className="livecard__icon" aria-hidden="true">
                {nowPlaying.data?.playing ? (
                  <Volume2 size={15} />
                ) : (
                  <VolumeX size={15} />
                )}
              </span>
              <span className="livecard__text">
                <small>Сейчас играет</small>
                <strong>
                  {nowPlaying.data
                    ? nowPlaying.data.title || "Без названия"
                    : "Нет медиасеанса"}
                </strong>
              </span>
              <span className="livecard__state">
                {nowPlaying.data
                  ? nowPlaying.data.artist ||
                    nowPlaying.data.app ||
                    (nowPlaying.data.playing ? "играет" : "пауза")
                  : "SMTC"}
              </span>
            </button>

            <button
              type="button"
              className="livecard"
              onClick={() => scrollToPanel("panel-weather")}
              title="Подробнее: погода"
            >
              <span className="livecard__icon" aria-hidden="true">
                <CloudSun size={15} />
              </span>
              <span className="livecard__text">
                <small>Погода</small>
                <strong>
                  {weatherState.data?.status === "ready"
                    ? `${
                        weatherState.data.temperatureC != null
                          ? `${weatherState.data.temperatureC} °C`
                          : "—"
                      }${
                        weatherState.data.condition
                          ? ` · ${weatherState.data.condition}`
                          : ""
                      }`
                    : "Не подключена"}
                </strong>
              </span>
              <span className="livecard__state">
                {weatherState.data?.status === "ready"
                  ? weatherState.data.city ?? "источник"
                  : "нет источника"}
              </span>
            </button>
          </div>

          <div className="hero__foot">
            <span className={`dot dot--${visual}`} aria-hidden="true" />
            <span>{state?.ai.note ?? "Локальный runtime, модель запускается по запросу"}</span>
          </div>
        </div>
      </section>

      <div className="grid">
        <Panel
          title="Сейчас"
          icon={<Activity size={16} />}
          className="span-2"
          aside={
            <StatusPill
              status={chat.busy ? "initializing" : runningTask ? "ready" : coreStatus}
              label={chat.busy ? "выполняется" : runningTask ? "задача" : "ожидание"}
              compact
            />
          }
          onOpen={() => onNavigate(runningTask ? "tasks" : "chat")}
        >
          <div className="activity">
            <div
              className="activity__pulse"
              data-busy={chat.busy || runningTask ? true : undefined}
            >
              <Zap size={20} />
            </div>
            <div className="activity__text">
              {chat.busy ? (
                <>
                  <strong>{chat.pendingText}</strong>
                  <span>Обрабатываю запрос · {elapsed.toFixed(1)} с</span>
                </>
              ) : runningTask ? (
                <>
                  <strong>{runningTask.title}</strong>
                  <span>
                    Задача · {taskStateLabel(runningTask.state)} · приоритет{" "}
                    {runningTask.priority}
                  </span>
                </>
              ) : chat.lastResult ? (
                <>
                  <strong>{chat.lastResult.ok ? "Последний ответ" : "Последняя ошибка"}</strong>
                  <span className="clamp-2">
                    {chat.lastResult.ok
                      ? truncate(chat.lastResult.text, 220)
                      : chat.lastResult.error}
                  </span>
                </>
              ) : (
                <>
                  <strong>Ожидаю команду</strong>
                  <span>Введите запрос или запустите быструю команду ниже.</span>
                </>
              )}
            </div>
            <div className="activity__meta">
              <span className="mono">
                <Timer size={13} />{" "}
                {chat.lastResult ? `${chat.lastResult.durationMs} мс` : "—"}
              </span>
              <span className="mono">
                шагов: {chat.lastResult?.actions.length ?? 0}
              </span>
            </div>
          </div>
          {chat.lastResult && chat.lastResult.actions.length > 0 ? (
            <ul className="chips">
              {chat.lastResult.actions.slice(0, 6).map((action) => (
                <li key={action} className="chip">
                  {truncate(action, 48)}
                </li>
              ))}
            </ul>
          ) : null}
        </Panel>

        <Panel
          title="Активные задачи"
          icon={<ListTodo size={16} />}
          aside={<span className="tag">{tasks?.items.length ?? 0}</span>}
          onOpen={() => onNavigate("tasks")}
        >
          {tasks && tasks.items.length > 0 ? (
            <ul className="tasks">
              {tasks.items.slice(0, 4).map((task) => (
                <li key={task.id} className="task">
                  <span className="task__title">{task.title}</span>
                  <span className="task__state">
                    {taskStateLabel(task.state)}
                  </span>
                  {task.progress != null ? (
                    <span className="mono">{pct(task.progress)}</span>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : (
            <div className="empty">
              <ListTodo size={22} />
              <strong>Очередь пуста</strong>
              <span>{tasks?.note ?? "Планировщик не запускал задач"}</span>
            </div>
          )}
        </Panel>

        <Panel
          title="Память A.L.I.C.E."
          icon={<Brain size={16} />}
          aside={<StatusPill status={state?.memory.status ?? "initializing"} compact />}
          onOpen={() => onNavigate("memory")}
        >
          <div className="metrics-pair">
            <div>
              <span className="big">{state?.memory.entries ?? "—"}</span>
              <span className="muted">записей</span>
            </div>
            <div>
              <span className="big">{state?.memory.domains ?? "—"}</span>
              <span className="muted">доменов</span>
            </div>
          </div>
          <p className="note">{state?.memory.note ?? "Память ещё не опрашивалась."}</p>
          <button type="button" className="button" onClick={() => onNavigate("memory")}>
            Открыть память
          </button>
        </Panel>

        <Panel
          title="Состояние компьютера"
          icon={<Cpu size={16} />}
          className="span-2"
          onOpen={() => onNavigate("monitoring")}
          aside={
            <span className="tag mono">
              {telemetry ? clockTime(telemetry.capturedAt) : "нет снимка"}
            </span>
          }
        >
          {telemetry ? (
            <div className="gauges">
              <Gauge
                label="CPU"
                value={pct(telemetry.cpuRatio)}
                ratio={telemetry.cpuRatio}
                detail={`${telemetry.cpuCores} логических ядер`}
              />
              <Gauge
                label="RAM"
                value={pct(ratio(telemetry.ramUsedGib, telemetry.ramTotalGib))}
                ratio={ratio(telemetry.ramUsedGib, telemetry.ramTotalGib)}
                detail={`${gib(telemetry.ramUsedGib)} / ${gib(telemetry.ramTotalGib)}`}
                tone="cyan"
              />
              <Gauge
                label="GPU"
                value={pct(telemetry.gpuRatio)}
                ratio={telemetry.gpuRatio}
                detail={telemetry.gpu ?? "GPU не определён"}
                tone="amber"
              />
              <Gauge
                label="Диск"
                value={pct(ratio(telemetry.diskUsedGib, telemetry.diskTotalGib))}
                ratio={ratio(telemetry.diskUsedGib, telemetry.diskTotalGib)}
                detail={`${gib(telemetry.diskUsedGib)} / ${gib(telemetry.diskTotalGib)}`}
                tone="green"
              />
            </div>
          ) : (
            <div className="empty">
              <Activity size={22} />
              <strong>Телеметрия недоступна</strong>
              <span>{telemetryError ?? "Снимок ещё не пришёл"}</span>
            </div>
          )}
          {telemetry ? (
            <div className="telemetry-foot">
              <span>{telemetry.processes} процессов</span>
              <span>{telemetry.windows} окон</span>
              <span>{telemetry.apps} приложений</span>
              <span>
                VRAM:{" "}
                {telemetry.vramUsedGib != null && telemetry.vramGib != null
                  ? `${gib(telemetry.vramUsedGib)} / ${gib(telemetry.vramGib)}`
                  : "н/д"}
              </span>
            </div>
          ) : null}
        </Panel>

        <SubsystemOverview
          state={state}
          tasksCount={tasks?.items.length ?? null}
          onNavigate={onNavigate}
        />

        <Panel
          title="Зрение и управление"
          icon={<Eye size={16} />}
          aside={<StatusPill status={state?.vision.status ?? "initializing"} compact />}
          onOpen={() => onNavigate("vision")}
        >
          <ul className="facts">
            <li>
              <span>UI Automation</span>
              <strong>{state?.vision.uia ? "адаптер есть" : "недоступен"}</strong>
            </li>
            <li>
              <span>OCR</span>
              <strong>{state?.vision.ocr ? "адаптер есть" : "недоступен"}</strong>
            </li>
            <li>
              <span>Управление ПК</span>
              <strong>{statusLabel(state?.pcControl ?? "initializing")}</strong>
            </li>
          </ul>
          <p className="note">{state?.vision.note ?? "Возможности проверяются при первом запросе."}</p>
          <button type="button" className="button" onClick={() => onNavigate("vision")}>
            Подробнее
          </button>
        </Panel>

        <Panel
          title="Журнал событий"
          icon={<ScrollText size={16} />}
          aside={
            <button type="button" className="link" onClick={() => onNavigate("events")}>
              все события
            </button>
          }
          onOpen={() => onNavigate("events")}
        >
          <EventFeed events={events} limit={6} />
        </Panel>

        <Panel
          title="Сейчас играет"
          id="panel-media"
          icon={<Music size={16} />}
          aside={
            nowPlaying.data ? (
              <StatusPill
                status={nowPlaying.data.playing ? "ready" : "initializing"}
                label={nowPlaying.data.playing ? "воспроизведение" : "пауза"}
                compact
              />
            ) : (
              <span className="tag muted">нет сеанса</span>
            )
          }
        >
          {nowPlaying.data ? (
            <div className="now-playing">
              <div className="now-playing__icon">
                {nowPlaying.data.playing ? (
                  <Volume2 size={22} />
                ) : (
                  <VolumeX size={22} />
                )}
              </div>
              <div className="now-playing__text">
                <strong className="clamp-1">{nowPlaying.data.title || "Без названия"}</strong>
                <span className="clamp-1">{nowPlaying.data.artist || "Неизвестный исполнитель"}</span>
                <small className="muted">{nowPlaying.data.app || "приложение"}</small>
              </div>
            </div>
          ) : (
            <div className="empty">
              <Music size={22} />
              <strong>Ничего не играет</strong>
              <span>{nowPlaying.error ?? "Медиасеанс не обнаружен (честно)."}</span>
            </div>
          )}
        </Panel>

        <Panel title="Погода" id="panel-weather" icon={<CloudSun size={16} />}>
          {weatherState.data?.status === "ready" ? (
            <div className="weather">
              <div className="weather__temp">
                <CloudSun size={28} />
                <strong>{weatherState.data.temperatureC != null ? `${weatherState.data.temperatureC} °C` : "—"}</strong>
              </div>
              <span>{weatherState.data.condition ?? "Условие неизвестно"}</span>
              {weatherState.data.city ? <small className="muted">{weatherState.data.city}</small> : null}
            </div>
          ) : (
            <div className="empty">
              <CloudSun size={22} />
              <strong>Погода не подключена</strong>
              <span>{weatherState.data?.note ?? weatherState.error ?? "Источник не настроен"}</span>
            </div>
          )}
        </Panel>

        <Panel title="Быстрые команды" icon={<Sparkles size={16} />} className="span-3">
          <div className="quick">
            <button
              type="button"
              className="quick__item"
              disabled={chat.busy}
              onClick={() => void chat.send("покажи состояние системы")}
            >
              <span>Состояние системы</span>
              <small>запрос к ядру</small>
            </button>
            <button
              type="button"
              className="quick__item"
              disabled={chat.busy}
              onClick={() => void chat.send("какие задачи выполняются")}
            >
              <span>Активные задачи</span>
              <small>запрос к ядру</small>
            </button>
            <button
              type="button"
              className="quick__item"
              onClick={() => onNavigate("learning")}
            >
              <span>Обучение</span>
              <small>раздел</small>
            </button>
            <button
              type="button"
              className="quick__item"
              onClick={() => onNavigate("monitoring")}
            >
              <span>Мониторинг</span>
              <small>раздел</small>
            </button>
          </div>
        </Panel>
      </div>

      <section className="connection">
        <div className="connection__head">
          <h2>Связь и развитие</h2>
          <span className="muted">Интеграции, которых пока нет в ядре</span>
        </div>
        <div className="connection__grid">
          <UnavailableCard
            title="Почта"
            note="Интеграция с почтовым сервисом не реализована."
            icon={<Mail size={20} />}
            onOpen={() => onNavigate("mail")}
          />
          <UnavailableCard
            title="Календарь"
            note="Календарь не подключён; события не запрашиваются."
            icon={<CalendarDays size={20} />}
            onOpen={() => onNavigate("calendar")}
          />
          <UnavailableCard
            title="Заметки"
            note="Отдельного хранилища заметок нет."
            icon={<NotebookPen size={20} />}
            onOpen={() => onNavigate("notes")}
          />
          <UnavailableCard
            title="Обучение"
            note="Этап автономного обучения не начат: изменений весов нет."
            icon={<Brain size={20} />}
            onOpen={() => onNavigate("learning")}
          />
        </div>
      </section>
    </div>
  );
}

function visualFor(
  core: SystemState["core"]["status"],
  chatBusy: boolean,
  voice: VoiceController,
  taskRunning: boolean,
  stateError: string | null,
): CoreVisual {
  if (stateError) {
    return "error";
  }
  if (core === "failed") {
    return "error";
  }
  if (core === "paused") {
    return "paused";
  }
  if (chatBusy) {
    return "thinking";
  }
  if (voice.aliceState === "synthesizing") {
    return "thinking";
  }
  if (voice.aliceState === "speaking") {
    return "speaking";
  }
  if (voice.aliceState === "error" || voice.micState === "error") {
    return "limited";
  }
  if (taskRunning) {
    return "executing";
  }
  if (voice.micState === "on") {
    return "listening";
  }
  switch (core) {
    case "ready":
      return "idle";
    case "degraded":
    case "unavailable":
      return "limited";
    case "initializing":
      return "boot";
  }
}

function labelFor(visual: CoreVisual, chatBusy: boolean): string {
  switch (visual) {
    case "thinking":
      return chatBusy ? "Обрабатываю запрос" : "Готовлю голос";
    case "idle":
      return "Готова к работе";
    case "listening":
      return "Слушаю микрофон";
    case "speaking":
      return "Говорю";
    case "executing":
      return "Выполняю задачу";
    case "paused":
      return "Пауза";
    case "limited":
      return "Ограниченный режим";
    case "error":
      return "Требуется внимание";
    case "boot":
      return "Инициализация";
  }
}

function coreDetail(input: {
  visual: CoreVisual;
  state: SystemState | null;
  stateError: string | null;
  chatBusy: boolean;
  pendingText: string | null;
  lastText: string | null;
  elapsed: number;
  runningTask: string | null;
  micError: string | null;
  aliceError: string | null;
}): string {
  const { visual, state } = input;
  switch (visual) {
    case "thinking":
      return input.chatBusy
        ? `«${truncate(input.pendingText ?? "запрос", 64)}» · ${input.elapsed.toFixed(1)} с`
        : "Синтез голоса A.L.I.C.E.";
    case "speaking":
      return input.lastText
        ? truncate(input.lastText, 72)
        : "Воспроизвожу ответ";
    case "executing":
      return input.runningTask
        ? truncate(input.runningTask, 72)
        : "Выполняю задачу";
    case "listening":
      return "Микрофон включён: уровень реальный";
    case "paused":
      return "Выполнение приостановлено";
    case "limited":
      return (
        input.micError ??
        input.aliceError ??
        state?.core.message ??
        "Работа с ограничениями"
      );
    case "error":
      return (
        input.stateError ??
        state?.core.message ??
        "Ядро не запустилось"
      );
    case "idle":
      return "Ожидаю команду";
    case "boot":
      return "Инициализация ядра";
  }
}

function scrollToPanel(id: string): void {
  document
    .getElementById(id)
    ?.scrollIntoView({ behavior: "smooth", block: "center" });
}

function truncate(text: string, max: number): string {  if (text.length <= max) {
    return text;
  }
  return `${text.slice(0, max - 1)}…`;
}
