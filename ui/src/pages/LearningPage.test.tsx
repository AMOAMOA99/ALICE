import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SystemState } from "../lib/types";
import { LearningPage } from "./SystemPages";

const TEST_TIMEOUT = 3000;

// LearningPage тянет много данных. Мокаем весь bridge: каждый метод отдаёт
// пустой результат, а search мы проверяем отдельно.
const mocks = vi.hoisted(() => ({
  learningSkills: vi.fn(),
  learningExperiments: vi.fn(),
  learningCandidates: vi.fn(),
  learningRules: vi.fn(),
  evolutionSnapshot: vi.fn(),
  learningDataset: vi.fn(),
  learningSources: vi.fn(),
  learningSearch: vi.fn(),
  learningExperience: vi.fn(),
  learningIdleMaintenance: vi.fn(),
  learningSourceAdd: vi.fn(),
  learningSourceRemove: vi.fn(),
  learningSourceSetStatus: vi.fn(),
  learningIndexSource: vi.fn(),
}));

vi.mock("../lib/bridge", () => ({
  bridge: mocks,
  hasCore: () => true,
}));

afterEach(() => cleanup());

beforeEach(() => {
  for (const mock of Object.values(mocks)) {
    mock.mockReset();
    mock.mockResolvedValue([]);
  }
  mocks.evolutionSnapshot.mockResolvedValue({
    overall: 0,
    skills: [],
    quests: [],
    dimensions: [],
    acquiredSkills: 0,
    economy: {
      xp: 0,
      researchPoints: 0,
      developmentPoints: 0,
      level: 1,
      xpToNext: 200,
      observations: 0,
    },
  });
  mocks.learningExperience.mockResolvedValue({
    patterns: [],
    stats: { totalObservations: 0, totalPatterns: 0, byKind: [] },
  });
  mocks.learningIdleMaintenance.mockResolvedValue({
    writtenPatterns: 0,
    stats: { totalObservations: 0, totalPatterns: 0, byKind: [] },
  });
});

const state = {
  learning: { status: "ready" },
} as unknown as SystemState;

describe("LearningPage — поиск по источникам", () => {
  it(
    "ищет по проиндексированным источникам и показывает результат",
    async () => {
      mocks.learningSearch.mockResolvedValue([
        {
          id: 1,
          sourceId: 2,
          ordinal: 0,
          text: "Руководство по Word: как писать документы.",
          checksum: "abc",
          createdAtMs: 0,
        },
      ]);

      render(<LearningPage state={state} />);
      await waitFor(() => {
        expect(mocks.learningSkills).toHaveBeenCalled();
      });

      const input = screen.getByPlaceholderText(
        "Поиск по проиндексированным источникам…",
      );
      fireEvent.change(input, { target: { value: "Word" } });
      fireEvent.click(screen.getByRole("button", { name: /Найти/ }));

      await waitFor(() => {
        expect(mocks.learningSearch).toHaveBeenCalledWith("Word");
      });
      expect(
        screen.getByText(/Руководство по Word/),
      ).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "показывает честное «ничего не найдено» при пустом результате",
    async () => {
      mocks.learningSearch.mockResolvedValue([]);

      render(<LearningPage state={state} />);
      await waitFor(() => {
        expect(mocks.learningSkills).toHaveBeenCalled();
      });

      const input = screen.getByPlaceholderText(
        "Поиск по проиндексированным источникам…",
      );
      fireEvent.change(input, { target: { value: "нет-такого" } });
      fireEvent.click(screen.getByRole("button", { name: /Найти/ }));

      await waitFor(() => {
        expect(
          screen.getByText(/Ничего не найдено/),
        ).toBeTruthy();
      });
    },
    TEST_TIMEOUT,
  );

  it(
    "не отправляет пустой запрос",
    async () => {
      render(<LearningPage state={state} />);
      await waitFor(() => {
        expect(mocks.learningSkills).toHaveBeenCalled();
      });

      const input = screen.getByPlaceholderText(
        "Поиск по проиндексированным источникам…",
      );
      fireEvent.change(input, { target: { value: "   " } });
      const button = screen.getByRole("button", { name: /Найти/ });
      expect((button as HTMLButtonElement).disabled).toBe(true);
      fireEvent.click(button);
      await new Promise((resolve) => setTimeout(resolve, 50));
      expect(mocks.learningSearch).not.toHaveBeenCalled();
    },
    TEST_TIMEOUT,
  );
});
