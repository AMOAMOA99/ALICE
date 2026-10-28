import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ChatState } from "../hooks/useChat";
import type { VoiceController } from "../hooks/useVoice";
import type { SectionId } from "../navigation";
import { CommandCenter } from "./CommandCenter";

const TEST_TIMEOUT = 3000;

const chat: ChatState = {
  messages: [],
  busy: false,
  pendingText: null,
  startedAt: null,
  lastResult: null,
  send: async () => {},
  deliver: async () => {},
};

const voice: VoiceController = {
  micState: "off",
  micError: null,
  ixiState: "idle",
  ixiError: null,
  speakEnabled: false,
  micAnalyser: null,
  ixiAnalyser: null,
  conversation: false,
  turn: "idle",
  heard: null,
  asrError: null,
  enableMic: async () => {},
  disableMic: () => {},
  toggleSpeak: () => {},
  toggleConversation: () => {},
  setUtteranceHandler: () => {},
  speak: async () => {},
  stop: () => {},
};

afterEach(() => cleanup());

function renderCenter(onNavigate: (section: SectionId) => void = () => {}) {
  render(
    <CommandCenter
      state={null}
      stateError="Оболочка Electron не запущена: ядро IXI недоступно"
      telemetry={null}
      telemetryError="нет снимка"
      events={[]}
      tasks={null}
      chat={chat}
      voice={voice}
      now={Date.now()}
      onNavigate={onNavigate}
    />,
  );
}

describe("CommandCenter", () => {
  it(
    "shows a real error instead of invented statuses",
    () => {
      renderCenter();
      const alert = screen.getByRole("alert");
      expect(alert.textContent).toContain("Нет связи с ядром");
      expect(alert.textContent).toContain("Electron");
    },
    TEST_TIMEOUT,
  );

  it(
    "renders honest unavailable cards for missing integrations",
    () => {
      renderCenter();
      expect(screen.getAllByText("Не подключено").length).toBeGreaterThanOrEqual(4);
      expect(screen.getByText("Почта")).toBeTruthy();
      expect(screen.getByText("Календарь")).toBeTruthy();
      expect(screen.getByText("Заметки")).toBeTruthy();
      expect(screen.getAllByText("Обучение").length).toBeGreaterThanOrEqual(1);
    },
    TEST_TIMEOUT,
  );

  it(
    "does not draw task or telemetry data when the core is absent",
    () => {
      renderCenter();
      expect(screen.getByText("Очередь пуста")).toBeTruthy();
      expect(screen.getByText("Телеметрия недоступна")).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "opens an expanded section when a command-center panel is clicked",
    () => {
      const onNavigate = vi.fn();
      renderCenter(onNavigate);
      fireEvent.click(screen.getByText("Память IXI"));
      expect(onNavigate).toHaveBeenCalledWith("memory");
    },
    TEST_TIMEOUT,
  );

  it(
    "opens a section from a hero tile",
    () => {
      const onNavigate = vi.fn();
      renderCenter(onNavigate);
      fireEvent.click(screen.getByText("Модель"));
      expect(onNavigate).toHaveBeenCalledWith("models");
    },
    TEST_TIMEOUT,
  );

  it(
    "does not navigate when an inner button is clicked",
    () => {
      const onNavigate = vi.fn();
      renderCenter(onNavigate);
      fireEvent.click(screen.getByText("Открыть память"));
      expect(onNavigate).toHaveBeenCalledTimes(1);
      expect(onNavigate).toHaveBeenCalledWith("memory");
    },
    TEST_TIMEOUT,
  );
});
