import type { ChatState } from "../hooks/useChat";
import type { VoiceController } from "../hooks/useVoice";
import type {
  AppEvent,
  SystemState,
  TasksSnapshot,
  Telemetry,
} from "../lib/types";
import type { SectionId } from "../navigation";
import { AttentionStrip } from "../components/AttentionStrip";
import { Scene } from "../components/Scene";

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
 * Весь экран занимает [`Scene`]: строка о текущем деле, нить реплик и
 * действий, вход с микрофоном и тихая колонка состояния — без прокрутки
 * страницы. Под сценой только полоса внимания: она молчит, пока всё в
 * порядке, и называет то, что требует настройки или починки. Подробные
 * инструменты живут в своих разделах: ошибки — в «Событиях», файлы
 * моделей — в «Моделях», шаги мастера — в раскрытой строке полосы.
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
    <div className="center center--home">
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

      <AttentionStrip />
    </div>
  );
}
