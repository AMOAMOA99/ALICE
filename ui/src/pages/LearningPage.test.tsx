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
  knowledgeGraph: vi.fn(),
  knowledgePath: vi.fn(),
  learningSourceAdd: vi.fn(),
  learningSourceRemove: vi.fn(),
  learningSourceSetStatus: vi.fn(),
  learningIndexSource: vi.fn(),
  memoryHistoryStatus: vi.fn(),
  clipboardHistoryStatus: vi.fn(),
  clipboardHistoryAutoStatus: vi.fn(),
  clipboardHistoryExclusions: vi.fn(),
  macroList: vi.fn(),
  promptEvalRuns: vi.fn(),
  scheduleDrafts: vi.fn(),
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
    derivedSkills: 0,
    skills: [],
    stats: { totalObservations: 0, totalPatterns: 0, byKind: [] },
  });
  mocks.learningSources.mockResolvedValue([]);
  mocks.knowledgeGraph.mockResolvedValue({ entities: [], relations: [] });
  mocks.memoryHistoryStatus.mockResolvedValue({ enabled: false, count: 0, retentionDays: 365 });
  mocks.clipboardHistoryStatus.mockResolvedValue({ enabled: false, retentionDays: 30, maxItems: 500 });
  mocks.clipboardHistoryAutoStatus.mockResolvedValue({ enabled: false, pollMs: 1500, note: "off" });
  mocks.clipboardHistoryExclusions.mockResolvedValue([]);
  mocks.macroList.mockResolvedValue([]);
  mocks.promptEvalRuns.mockResolvedValue([]);
  mocks.scheduleDrafts.mockResolvedValue([]);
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

      const input = document.querySelector<HTMLInputElement>(".source-search input")!;
      fireEvent.change(input, { target: { value: "Word" } });
      fireEvent.click(screen.getAllByRole("button", { name: "Найти" })[1]!);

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

      const input = document.querySelector<HTMLInputElement>(".source-search input")!;
      fireEvent.change(input, { target: { value: "нет-такого" } });
      fireEvent.click(screen.getAllByRole("button", { name: "Найти" })[1]!);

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

      const input = document.querySelector<HTMLInputElement>(".source-search input")!;
      fireEvent.change(input, { target: { value: "   " } });
      const button = screen.getAllByRole("button", { name: "Найти" })[1]!;
      expect((button as HTMLButtonElement).disabled).toBe(true);
      fireEvent.click(button);
      await new Promise((resolve) => setTimeout(resolve, 50));
      expect(mocks.learningSearch).not.toHaveBeenCalled();
    },
    TEST_TIMEOUT,
  );
});

describe("LearningPage — граф знаний", () => {
  it(
    "показывает узлы и связи, а по кнопке — путь между ними",
    async () => {
      mocks.knowledgeGraph.mockResolvedValue({
        entities: [
          { id: "tool:window.focus", kind: "tool", name: "window.focus", mentions: 2, lastSeenMs: 1 },
          { id: "tool:ui.type", kind: "tool", name: "ui.type", mentions: 2, lastSeenMs: 2 },
        ],
        relations: [
          { from: "tool:window.focus", to: "tool:ui.type", kind: "followed_by", weight: 3, tier: "exact" },
        ],
      });
      mocks.knowledgePath.mockResolvedValue({
        from: "tool:window.focus",
        to: "tool:ui.type",
        depth: 3,
        found: true,
        path: ["tool:window.focus", "tool:ui.type"],
        neighbours: [],
      });

      render(<LearningPage state={state} />);
      await waitFor(() => {
        expect(screen.getByText("Граф инструментов и знаний")).toBeTruthy();
      });
      // Вес и уровень видны рядом со связью: догадка не должна выглядеть как
      // факт.
      expect(screen.getByText(/×3 · exact/)).toBeTruthy();

      fireEvent.click(screen.getByRole("button", { name: "Путь" }));
      await waitFor(() => {
        expect(mocks.knowledgePath).toHaveBeenCalledWith("tool:window.focus", "tool:ui.type", 3);
      });
      await waitFor(() => {
        expect(screen.getByText(/Путь \(до 3 шагов\): window\.focus → ui\.type/)).toBeTruthy();
      });
    },
    TEST_TIMEOUT,
  );
});

describe("LearningPage — навык из повторённой последовательности", () => {
  it(
    "после обслуживания черновик виден сразу, без обновления вручную",
    async () => {
      mocks.learningIdleMaintenance.mockResolvedValue({
        writtenPatterns: 1,
        derivedSkills: 1,
        skills: ["seq:ui.find>ui.click"],
        stats: { totalObservations: 1, totalPatterns: 1, byKind: [] },
      });
      // Первый проход — навыков нет, второй (после обслуживания) — черновик.
      mocks.learningSkills.mockResolvedValueOnce([]);
      mocks.learningSkills.mockResolvedValue([
        {
          id: "seq:ui.find>ui.click",
          purpose: "повторять: ui.find → ui.click",
          steps: ["ui.find", "ui.click"],
          permissions: ["tool:ui.find", "tool:ui.click"],
          verification: "последний шаг «ui.click» вернул успех",
          version: 1,
          status: "draft",
          publishable: false,
          hasHistory: false,
        },
      ]);

      render(<LearningPage state={state} />);
      await waitFor(() => {
        expect(mocks.learningSkills).toHaveBeenCalled();
      });

      fireEvent.click(screen.getByRole("button", { name: /Анализировать историю/ }));

      await waitFor(() => {
        expect(screen.getByText(/Выведено навыков: 1/)).toBeTruthy();
      });
      // Навык показан как черновик: наблюдение не делает его публикуемым.
      await waitFor(() => {
        expect(screen.getByText(/повторять: ui\.find/)).toBeTruthy();
      });
      expect(screen.getByText("черновик")).toBeTruthy();
    },
    TEST_TIMEOUT,
  );
});
