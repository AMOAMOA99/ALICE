import { Boxes, ChevronRight } from "lucide-react";
import type { SystemState } from "../lib/types";
import type { SectionId } from "../navigation";
import { aiModeLabel, engineLabel, formatBytes, statusLabel } from "../lib/format";
import { Panel, StatusPill } from "./Panel";

interface SubsystemOverviewProps {
  state: SystemState | null;
  tasksCount: number | null;
  onNavigate: (section: SectionId) => void;
}

interface ModuleRow {
  key: string;
  label: string;
  status: SystemState["core"]["status"];
  note: string;
  section: SectionId;
}

/**
 * Компактный обзор подсистем. Состояния берутся из снимка ядра; если
 * ядро не отвечает, панель честно показывает пустое состояние, а не
 * зелёные индикаторы «на всякий случай».
 */
export function SubsystemOverview({
  state,
  tasksCount,
  onNavigate,
}: SubsystemOverviewProps) {
  return (
    <Panel
      title="Модули"
      icon={<Boxes size={16} />}
      className="span-2"
      aside={
        <span className="tag">{state ? `${modulesFor(state, tasksCount).length}` : "нет связи"}</span>
      }
    >
      {state ? (
        <ul className="modules">
          {modulesFor(state, tasksCount).map((row) => (
            <li key={row.key}>
              <button
                type="button"
                className="module"
                onClick={() => onNavigate(row.section)}
                title={`Открыть раздел «${row.label}»`}
              >
                <span className="module__text">
                  <strong>{row.label}</strong>
                  <small>{row.note}</small>
                </span>
                <StatusPill status={row.status} compact />
                <ChevronRight size={14} className="module__chevron" aria-hidden="true" />
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <div className="empty">
          <Boxes size={22} />
          <strong>Модули не опрошены</strong>
          <span>Снимок ядра ещё не получен: состояния не выдумываются.</span>
        </div>
      )}
    </Panel>
  );
}

export function modulesFor(
  state: SystemState,
  tasksCount: number | null,
): ModuleRow[] {
  const memoryNote =
    state.memory.entries != null
      ? `${state.memory.entries} записей · ${state.memory.domains ?? "—"} доменов${
          state.memory.sizeBytes != null
            ? ` · ${formatBytes(state.memory.sizeBytes)}`
            : ""
        }`
      : state.memory.note ?? "Память ещё не опрашивалась";

  return [
    {
      key: "core",
      label: "Core Runtime",
      status: state.core.status,
      note: state.core.message ?? statusLabel(state.core.status),
      section: "settings",
    },
    {
      key: "ai",
      label: "AI Router",
      status: state.ai.status,
      note:
        state.ai.model ??
        ([state.ai.provider, aiModeLabel(state.ai.mode)]
          .filter(Boolean)
          .join(" · ") ||
          "Модель не выбрана"),
      section: "models",
    },
    {
      key: "asr",
      label: "Распознавание речи",
      status: state.voice.asr,
      note: state.voice.note ?? "Vosk + VAD",
      section: "voice",
    },
    {
      key: "tts",
      label: "Синтез речи",
      status: state.voice.tts,
      note: [engineLabel(state.voice.engine), state.voice.model]
        .filter(Boolean)
        .join(" · "),
      section: "voice",
    },
    {
      key: "vision",
      label: "Компьютерное зрение",
      status: state.vision.status,
      note: `UIA ${onOff(state.vision.uia)} · OCR ${onOff(state.vision.ocr)}`,
      section: "vision",
    },
    {
      key: "pc",
      label: "Управление ПК",
      status: state.pcControl,
      note: "Действия проходят через ToolBridge и подтверждения",
      section: "vision",
    },
    {
      key: "memory",
      label: "Память",
      status: state.memory.status,
      note: memoryNote,
      section: "memory",
    },
    {
      key: "learning",
      label: "Learning Engine",
      status: state.learning.status,
      note: state.learning.note,
      section: "learning",
    },
    {
      key: "planner",
      label: "Планировщик задач",
      status: state.planner,
      note:
        tasksCount != null
          ? `В очереди: ${tasksCount}`
          : "Очередь ещё не опрошена",
      section: "tasks",
    },
    {
      key: "network",
      label: "Сеть и интеграции",
      status: state.network.status,
      note: `Интеграций: ${state.integrations.length}${
        state.network.note ? ` · ${state.network.note}` : ""
      }`,
      section: "integrations",
    },
  ];
}

function onOff(value: boolean): string {
  return value ? "есть" : "нет";
}
