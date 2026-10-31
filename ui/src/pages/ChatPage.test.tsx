import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatMessage, ChatState } from "../hooks/useChat";
import type { VoiceController } from "../hooks/useVoice";
import { ChatPage } from "./ChatPage";

const TEST_TIMEOUT = 3000;

const mocks = vi.hoisted(() => ({
  feedbackRecord: vi.fn(),
  sendCommand: vi.fn(),
}));

vi.mock("../lib/bridge", () => ({
  bridge: mocks,
  hasCore: () => true,
}));

afterEach(() => cleanup());

beforeEach(() => {
  // jsdom не умеет прокрутку, а нить прокручивается к последнему сообщению.
  Element.prototype.scrollIntoView = vi.fn();
  for (const mock of Object.values(mocks)) {
    mock.mockReset();
  }
  mocks.feedbackRecord.mockResolvedValue({
    chainId: "c-1",
    verdict: "down",
    comment: "",
    atMs: 1,
  });
});

function answer(overrides: Partial<ChatMessage> = {}): ChatMessage {
  return {
    id: 2,
    role: "ixi",
    text: "Открыла браузер.",
    actions: [],
    chainId: "c-1",
    sources: [],
    error: false,
    at: 0,
    ...overrides,
  };
}

function chatWith(messages: ChatMessage[]): ChatState {
  return {
    messages,
    busy: false,
    pendingText: null,
    startedAt: null,
    lastResult: null,
    send: vi.fn(),
    deliver: vi.fn(),
  } as unknown as ChatState;
}

// Озвучивание в этом тесте не проверяется: важен только отзыв.
const voice = {
  micState: "idle",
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
  enableMic: vi.fn(),
  disableMic: vi.fn(),
  toggleSpeak: vi.fn(),
  toggleConversation: vi.fn(),
  setUtteranceHandler: vi.fn(),
  stop: vi.fn(),
} as unknown as VoiceController;

describe("ChatPage — отзыв на ответ", () => {
  it(
    "оценка уходит с цепочкой ответа, а не «в воздух»",
    async () => {
      render(<ChatPage chat={chatWith([answer()])} voice={voice} />);

      fireEvent.click(screen.getByRole("button", { name: "Ответ неверный" }));

      await waitFor(() => {
        expect(mocks.feedbackRecord).toHaveBeenCalledWith("c-1", "down");
      });
      // Нажатая кнопка видна: иначе человек жмёт второй раз, не понимая,
      // дошло ли.
      await waitFor(() => {
        expect(screen.getByText("оценено: неверно")).toBeTruthy();
      });
    },
    TEST_TIMEOUT,
  );

  it(
    "у ответа без цепочки кнопок нет: оценивать нечего",
    async () => {
      render(<ChatPage chat={chatWith([answer({ chainId: undefined })])} voice={voice} />);

      expect(screen.queryByRole("button", { name: "Ответ верный" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Ответ неверный" })).toBeNull();
    },
    TEST_TIMEOUT,
  );
});
