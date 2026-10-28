import { useCallback, useEffect, useMemo, useState } from "react";
import { bridge, hasCore } from "./lib/bridge";
import { usePolled, useNow } from "./hooks/usePolled";
import { useChat } from "./hooks/useChat";
import { useUiPreferences } from "./hooks/useUiPreferences";
import { useVoice } from "./hooks/useVoice";
import {
  SECTION_SUBTITLES,
  SECTION_TITLES,
  type SectionId,
} from "./navigation";
import type { SystemState } from "./lib/types";
import { Sidebar } from "./components/Sidebar";
import { TopBar } from "./components/TopBar";
import { ConfirmationDialog } from "./components/ConfirmationDialog";
import { CommandCenter } from "./pages/CommandCenter";
import { ChatPage } from "./pages/ChatPage";
import { TasksPage } from "./pages/TasksPage";
import { MonitoringPage } from "./pages/MonitoringPage";
import { EventsPage } from "./pages/EventsPage";
import { MemoryPage } from "./pages/MemoryPage";
import {
  CalendarPage,
  IntegrationsPage,
  LearningPage,
  MailPage,
  ModelsPage,
  NotesPage,
  SettingsPage,
  VisionPage,
  VoicePage,
} from "./pages/SystemPages";

export function App() {
  const [section, setSection] = useState<SectionId>("home");
  const now = useNow(1000);
  const ui = useUiPreferences();

  const system = usePolled(() => bridge.systemState(), 5000);
  const telemetry = usePolled(
    () => bridge.telemetry(),
    ui.preferences.refreshMs,
  );
  const events = usePolled(() => bridge.events(80), 2000);
  const tasks = usePolled(() => bridge.tasks(), 5000);

  const state = system.data;
  const voice = useVoice(state?.voice.autoSpeak ?? null);
  const chat = useChat(voice.speak);

  // Речь пользователя из микрофона входит в тот же диалог, что и текст:
  // распознанная реплика уходит в `chat.send` в голосовом режиме (короткий
  // ответ и реальные часы), ответ озвучивается как обычно.
  //
  // Второй аргумент — готовый ответ матчера по устойчивой гипотезе: он уже
  // посчитан, и спрашивать ядро незачем.
  const setUtteranceHandler = voice.setUtteranceHandler;
  const sendChat = chat.send;
  const deliverAnswer = chat.deliver;
  useEffect(() => {
    setUtteranceHandler((text, answer) =>
      answer ? deliverAnswer(text, answer) : sendChat(text, true),
    );
    return () => setUtteranceHandler(null);
  }, [setUtteranceHandler, sendChat, deliverAnswer]);

  const onNavigate = useCallback((next: SectionId) => setSection(next), []);

  const page = useMemo(() => {
    switch (section) {
      case "home":
        return (
          <CommandCenter
            state={state}
            stateError={system.error}
            telemetry={telemetry.data}
            telemetryError={telemetry.error}
            events={events.data ?? []}
            tasks={tasks.data}
            chat={chat}
            voice={voice}
            now={now}
            onNavigate={onNavigate}
          />
        );
      case "chat":
        return <ChatPage chat={chat} voice={voice} />;
      case "tasks":
        return <TasksPage tasks={tasks.data} state={state} />;
      case "monitoring":
        return (
          <MonitoringPage telemetry={telemetry.data} state={state} error={telemetry.error} />
        );
      case "events":
        return <EventsPage events={events.data ?? []} />;
      case "memory":
        return (
          <MemoryPage
            state={state}
            telemetry={telemetry.data}
            onRefresh={system.refresh}
          />
        );
      case "voice":
        return <VoicePage state={state} />;
      case "learning":
        return <LearningPage state={state} />;
      case "vision":
        return <VisionPage state={state} />;
      case "models":
        return <ModelsPage state={state} />;
      case "integrations":
        return <IntegrationsPage state={state} />;
      case "settings":
        return (
          <SettingsPage
            state={state}
            preferences={ui.preferences}
            onPreferencesChange={ui.update}
            onPreferencesReset={ui.reset}
          />
        );
      case "mail":
        return <MailPage />;
      case "calendar":
        return <CalendarPage />;
      case "notes":
        return <NotesPage />;
    }
  }, [
    section,
    state,
    system.error,
    system.refresh,
    telemetry.data,
    telemetry.error,
    events.data,
    tasks.data,
    chat,
    voice,
    now,
    onNavigate,
    ui.preferences,
    ui.update,
    ui.reset,
  ]);

  return (
    <div className="shell">
      <Sidebar
        current={section}
        onNavigate={onNavigate}
        coreStatus={statusForSidebar(state, system.error)}
        version={state?.version ?? null}
      />
      <div className="main">
        <TopBar
          title={SECTION_TITLES[section]}
          subtitle={SECTION_SUBTITLES[section]}
          now={now}
        />
        {!hasCore() ? (
          <div className="notice notice--warn" role="status">
            <strong>Предпросмотр интерфейса.</strong> Окно открыто в браузере, а не в
            оболочке (Electron): живые данные ядра недоступны, панели
            показывают состояние «нет связи».
          </div>
        ) : null}
        <main className="content" id="content">
          {page}
        </main>
      </div>
      <ConfirmationDialog />
    </div>
  );
}

function statusForSidebar(
  state: SystemState | null,
  error: string | null,
): SystemState["core"]["status"] {
  if (state) {
    return state.core.status;
  }
  return error ? "failed" : "initializing";
}
