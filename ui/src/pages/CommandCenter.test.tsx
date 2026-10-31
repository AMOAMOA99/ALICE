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
    "keeps the scene: a thread and an input on one screen",
    () => {
      renderCenter();
      expect(screen.getByRole("log", { name: "Нить диалога" })).toBeTruthy();
      expect(screen.getByLabelText("Команда IXI")).toBeTruthy();
      expect(screen.getByRole("complementary", { name: "Состояние" })).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "does not keep place for integrations that do not exist",
    () => {
      renderCenter();
      expect(screen.queryByText("Почта")).toBeNull();
      expect(screen.queryByText("Календарь")).toBeNull();
      expect(screen.queryByText("Заметки")).toBeNull();
    },
    TEST_TIMEOUT,
  );

  it(
    "does not invent counters when the core is absent",
    () => {
      renderCenter();
      // Очередь без ядра — это «0 задач», а не «планировщик ничего не делает»:
      // значение приходит из снимка, а при отсутствии снимка честно «—».
      expect(screen.getByText("0 задач")).toBeTruthy();
      expect(screen.getByText("планировщик свободен")).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "opens a section from the state column",
    () => {
      const onNavigate = vi.fn();
      renderCenter(onNavigate);
      fireEvent.click(screen.getByText("Модель"));
      expect(onNavigate).toHaveBeenCalledWith("models");
    },
    TEST_TIMEOUT,
  );

  it(
    "opens a rare section from the scene links",
    () => {
      const onNavigate = vi.fn();
      renderCenter(onNavigate);
      fireEvent.click(screen.getByText("Интеграции"));
      expect(onNavigate).toHaveBeenCalledWith("integrations");
    },
    TEST_TIMEOUT,
  );
});
