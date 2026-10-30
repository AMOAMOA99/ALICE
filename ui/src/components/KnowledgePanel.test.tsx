import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { KnowledgePanel } from "./KnowledgePanel";
import type { ReadingState } from "../lib/types";

const TEST_TIMEOUT = 3000;

const mocks = vi.hoisted(() => ({
  backgroundReading: vi.fn(),
  knowledgeFeed: vi.fn(),
}));

vi.mock("../lib/bridge", () => ({
  bridge: mocks,
  hasCore: () => true,
}));

afterEach(() => cleanup());

beforeEach(() => {
  mocks.backgroundReading.mockReset();
  mocks.knowledgeFeed.mockReset();
});

const off: ReadingState = {
  enabled: false,
  lastMs: null,
  nextInMs: null,
  note: "",
};

const on: ReadingState = {
  enabled: true,
  lastMs: 1_700_000_000_000,
  nextInMs: 3 * 60 * 60 * 1000 + 20 * 60 * 1000,
  note: "прочитано страниц: 1, связей добавлено: 2",
};

describe("KnowledgePanel", () => {
  it(
    "выключенный фон говорит об этом прямо",
    async () => {
      mocks.backgroundReading.mockResolvedValue(off);
      render(<KnowledgePanel />);
      expect(await screen.findByText(/Фон выключен/)).toBeTruthy();
      expect(
        screen.getByText(/в интернет без вашего согласия IXI не ходит/),
      ).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "включённый фон показывает, когда следующий раз и чем кончился прошлый",
    async () => {
      mocks.backgroundReading.mockResolvedValue(on);
      render(<KnowledgePanel />);
      expect(await screen.findByText(/Фон включён/)).toBeTruthy();
      expect(screen.getByText(/следующий раз через 3 ч 20 мин/)).toBeTruthy();
      expect(screen.getByText(/прошлый раз: прочитано страниц: 1/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "без темы в сеть не ходим — сначала просим назвать тему",
    async () => {
      mocks.backgroundReading.mockResolvedValue(off);
      render(<KnowledgePanel />);
      await screen.findByText(/Фон выключен/);

      fireEvent.click(screen.getByLabelText("Прочитать страницы по теме"));

      expect(await screen.findByText("Сначала назовите тему")).toBeTruthy();
      expect(mocks.knowledgeFeed).not.toHaveBeenCalled();
    },
    TEST_TIMEOUT,
  );

  it(
    "итог чтения показывает страницы, связи и адрес",
    async () => {
      mocks.backgroundReading.mockResolvedValue(off);
      mocks.knowledgeFeed.mockResolvedValue({
        topic: "SQLCipher",
        pages: [
          {
            url: "https://www.zetetic.net/sqlcipher/",
            title: "SQLCipher — Full Database Encryption",
            chars: 3632,
            relations: 1,
            error: null,
          },
        ],
        skipped: [],
        entities: 2,
        relations: 1,
        note: "прочитано страниц: 1, связей добавлено: 1",
      });
      render(<KnowledgePanel />);
      await screen.findByText(/Фон выключен/);

      fireEvent.change(screen.getByLabelText("Тема для чтения"), {
        target: { value: "SQLCipher" },
      });
      fireEvent.click(screen.getByLabelText("Прочитать страницы по теме"));

      expect(await screen.findByText(/связей добавлено: 1/)).toBeTruthy();
      expect(screen.getByText(/3632 символов · связей: 1/)).toBeTruthy();
      expect(
        screen.getByText("https://www.zetetic.net/sqlcipher/"),
      ).toBeTruthy();
      expect(mocks.knowledgeFeed).toHaveBeenCalledWith("SQLCipher", 2);
    },
    TEST_TIMEOUT,
  );

  it(
    "непрочитанная страница названа, а не спрятана",
    async () => {
      mocks.backgroundReading.mockResolvedValue(off);
      mocks.knowledgeFeed.mockResolvedValue({
        topic: "тема",
        pages: [
          {
            url: "https://broken.example/",
            title: "",
            chars: 0,
            relations: 0,
            error: "страница не открылась: тайм-аут",
          },
        ],
        skipped: [],
        entities: 0,
        relations: 0,
        note: "ни одна страница не прочиталась: см. причины ниже",
      });
      render(<KnowledgePanel />);
      await screen.findByText(/Фон выключен/);

      fireEvent.change(screen.getByLabelText("Тема для чтения"), {
        target: { value: "тема" },
      });
      fireEvent.click(screen.getByLabelText("Прочитать страницы по теме"));

      expect(
        await screen.findByText(/не прочитана: страница не открылась/),
      ).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "переключатель зовёт ядро с противоположным значением",
    async () => {
      mocks.backgroundReading.mockResolvedValueOnce(off).mockResolvedValue(on);
      render(<KnowledgePanel />);
      const toggle = await screen.findByText(/Фон выключен/);

      fireEvent.click(toggle);

      await waitFor(() => expect(mocks.backgroundReading).toHaveBeenCalledWith(true));
      expect(await screen.findByText(/Фон включён/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );
});
