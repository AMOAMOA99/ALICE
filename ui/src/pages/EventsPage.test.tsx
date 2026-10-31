import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { EventsPage } from "./EventsPage";

const TEST_TIMEOUT = 3000;

const mocks = vi.hoisted(() => ({
  journalRecent: vi.fn(),
  journalChain: vi.fn(),
  errorsRecent: vi.fn(),
}));

vi.mock("../lib/bridge", () => ({
  bridge: mocks,
  hasCore: () => true,
}));

afterEach(() => cleanup());

beforeEach(() => {
  mocks.journalRecent.mockReset();
  mocks.journalChain.mockReset();
  mocks.errorsRecent.mockReset();
  mocks.journalRecent.mockResolvedValue([]);
  // Панель ошибок живёт на этой странице и молчит при пустом списке.
  mocks.errorsRecent.mockResolvedValue([]);
});

describe("EventsPage — цепочки запросов", () => {
  it(
    "показывает итог цепочки и разбирает её по кнопке",
    async () => {
      mocks.journalRecent.mockResolvedValue([
        {
          id: "abc-1",
          steps: [
            {
              seq: 1,
              kind: "request",
              atMs: 1,
              actor: "user",
              subject: "открой браузер",
              status: "ok",
              provenance: "trusted",
            },
            {
              seq: 2,
              kind: "action",
              atMs: 2,
              actor: "tool",
              subject: "url.open",
              status: "ok",
              provenance: "trusted",
            },
          ],
          verified: true,
          denied: false,
        },
      ]);
      mocks.journalChain.mockResolvedValue({
        id: "abc-1",
        steps: [
          {
            seq: 1,
            kind: "request",
            atMs: 1,
            actor: "user",
            subject: "открой браузер",
            status: "ok",
            provenance: "trusted",
          },
          {
            seq: 2,
            kind: "action",
            atMs: 2,
            actor: "tool",
            subject: "url.open",
            status: "ok",
            provenance: "trusted",
            payload: { url: "example.com" },
          },
        ],
        verified: true,
        denied: false,
      });

      render(<EventsPage events={[]} />);

      await waitFor(() => {
        expect(screen.getByText("abc-1")).toBeTruthy();
      });
      // Итог виден без разбора: «проверено» — это про всю цепочку, а не про
      // последний шаг.
      expect(screen.getByText(/2 шагов · проверено/)).toBeTruthy();

      fireEvent.click(screen.getByRole("button", { name: /Разобрать/ }));

      await waitFor(() => {
        expect(mocks.journalChain).toHaveBeenCalledWith("abc-1");
      });
      await waitFor(() => {
        expect(screen.getByText(/действие · tool · ok/)).toBeTruthy();
      });
      // Детали шага приходят только при разборе — и видны как есть.
      expect(screen.getByText(/"url": "example\.com"/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "пустой журнал объясняет, почему он пуст",
    async () => {
      render(<EventsPage events={[]} />);
      await waitFor(() => {
        expect(screen.getByText(/Цепочек нет/)).toBeTruthy();
      });
    },
    TEST_TIMEOUT,
  );
});
