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
    "shows a clear connection state without repeating the same error",
    () => {
      renderCenter();
      expect(screen.getByText("IXI не подключена")).toBeTruthy();
      expect(screen.queryByRole("alert")).toBeNull();
    },
    TEST_TIMEOUT,
  );

  it(
    "keeps a helpful overview and an input on one screen",
    () => {
      renderCenter();
      expect(screen.getByRole("region", { name: "Сводка компьютера" })).toBeTruthy();
      expect(screen.getByText("IXI пока не может отвечать")).toBeTruthy();
      expect(screen.getByLabelText("Команда IXI")).toBeTruthy();
      expect(screen.getByRole("complementary", { name: "Состояние" })).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "uses the IXI brand artwork for the assistant mark",
    () => {
      renderCenter();
      expect(screen.getByRole("img", { name: "Логотип IXI" })).toBeTruthy();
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
      expect(screen.getByText("Нет данных")).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "opens a section from the state column",
    () => {
      const onNavigate = vi.fn();
      renderCenter(onNavigate);
      fireEvent.click(screen.getByText("Модель помощника"));
      expect(onNavigate).toHaveBeenCalledWith("models");
    },
    TEST_TIMEOUT,
  );

  it(
    "opens a rare section from the scene links",
    () => {
      const onNavigate = vi.fn();
      renderCenter(onNavigate);
      fireEvent.click(screen.getByText("Сервисы"));
      expect(onNavigate).toHaveBeenCalledWith("integrations");
    },
    TEST_TIMEOUT,
  );
});
