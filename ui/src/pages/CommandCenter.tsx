import { Sparkles } from "lucide-react";
import type { ChatState } from "../hooks/useChat";
import type { VoiceController } from "../hooks/useVoice";
import type {
  AppEvent,
  SystemState,
  TasksSnapshot,
  Telemetry,
} from "../lib/types";
import type { SectionId } from "../navigation";
import { ComponentsPanel } from "../components/ComponentsPanel";
import { ErrorsPanel } from "../components/ErrorsPanel";
import { HealthPanel } from "../components/HealthPanel";
import { KnowledgePanel } from "../components/KnowledgePanel";
import { Panel } from "../components/Panel";
import { Scene } from "../components/Scene";
import { SetupWizard } from "../components/SetupWizard";

interface CommandCenterProps {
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
 * Командный центр — это сцена, а не одна из страниц.
 *
 * Всё, что происходит «сейчас», живёт в [`Scene`]: одна строка о текущем
 * деле, нить реплик и действий, вход с микрофоном и тихая колонка состояния.
 * Ниже — панели, которые открывают то, что нужно починить: мастер первого
 * запуска, знания, компоненты, ошибки и здоровье.
 *
 * Отдельных страниц «почта», «календарь» и «заметки» здесь нет: таких
 * интеграций в продукте ещё не существует, а место под них в навигации
 * занимало бы место, которого нет.
 */
export function CommandCenter({
  state,
  stateError,
  telemetry,
  events,
  tasks,
  chat,
  voice,
  now,
  onNavigate,
}: CommandCenterProps) {
  return (
    <div className="center">
      {stateError ? (
        <div className="notice notice--error" role="alert">
          <strong>Нет связи с ядром.</strong> {stateError}
        </div>
      ) : null}

      <Scene
        state={state}
        stateError={stateError}
        telemetry={telemetry}
        events={events}
        tasks={tasks}
        chat={chat}
        voice={voice}
        now={now}
        onNavigate={onNavigate}
      />

      <div className="grid">
        <SetupWizard />
        <KnowledgePanel />
        <ComponentsPanel />
        <ErrorsPanel />
        <HealthPanel />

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
    </div>
  );
}
