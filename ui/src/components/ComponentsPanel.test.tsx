import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ComponentsPanel } from "./ComponentsPanel";
import type { ComponentsReport, ModelUpdatesReport } from "../lib/types";

const TEST_TIMEOUT = 3000;

const mocks = vi.hoisted(() => ({
  componentsReport: vi.fn(),
  modelsUpdate: vi.fn(),
}));

vi.mock("../lib/bridge", () => ({
  bridge: mocks,
  hasCore: () => true,
}));

afterEach(() => cleanup());

beforeEach(() => {
  mocks.componentsReport.mockReset();
  mocks.modelsUpdate.mockReset();
});

const updates: ModelUpdatesReport = {
  source: "https://api.github.com/repos/example/releases/latest",
  release: "v0.13.0",
  status: "updates",
  note: "в релизе v0.13.0 новых или отличающихся файлов: 1 из 1",
  models: [
    {
      id: "qwen3.5-9b-abliterated-q4",
      file: "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf",
      remoteBytes: 6442450944,
      installedBytes: null,
      status: "missing",
      known: true,
      needsDownload: true,
    },
  ],
};

const clean: ComponentsReport = {
  server: true,
  models: [
    {
      id: "qwen3-1.7b-abliterated-q4",
      file: "Qwen3-1.7B-abliterated.Q4_K_M.gguf",
      present: true,
      sizeMib: 1050,
      magicOk: true,
      problem: null,
    },
  ],
  orphans: [],
  installed: 1,
  broken: 0,
  orphanMib: 0,
  note: "моделей на месте: 1 из 1",
};

describe("ComponentsPanel", () => {
  it(
    "чистая установка говорит об этом одной строкой",
    async () => {
      mocks.componentsReport.mockResolvedValue(clean);
      render(<ComponentsPanel />);
      expect(await screen.findByText("моделей на месте: 1 из 1")).toBeTruthy();
      expect(screen.queryByText(/Движок не найден/)).toBeNull();
    },
    TEST_TIMEOUT,
  );

  it(
    "битый файл назван с причиной, а не спрятан",
    async () => {
      mocks.componentsReport.mockResolvedValue({
        ...clean,
        models: [
          {
            id: "qwen3-1.7b-abliterated-q4",
            file: "Qwen3-1.7B-abliterated.Q4_K_M.gguf",
            present: true,
            sizeMib: 0,
            magicOk: false,
            problem: "файл не похож на модель GGUF: возможно, скачалась страница ошибки",
          },
        ],
        broken: 1,
        note: "моделей на месте: 1 из 1, проблемных: 1",
      });
      render(<ComponentsPanel />);
      expect(
        await screen.findByText(/файл не похож на модель GGUF/),
      ).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "модели без движка — отдельное предупреждение, а не молчание",
    async () => {
      mocks.componentsReport.mockResolvedValue({ ...clean, server: false });
      render(<ComponentsPanel />);
      expect(await screen.findByText(/Движок не найден/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "лишний файл показан с местом на диске",
    async () => {
      mocks.componentsReport.mockResolvedValue({
        ...clean,
        orphans: [{ file: "старая-модель.gguf", sizeMib: 3072 }],
        orphanMib: 3072,
        note: "моделей на месте: 1 из 1, лишних файлов: 1 (3072 МиБ)",
      });
      render(<ComponentsPanel />);
      expect(await screen.findByText("старая-модель.gguf")).toBeTruthy();
      expect(screen.getByText(/лишний файл · 3072 МиБ/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "проверка перечитывает состояние, а не показывает старое",
    async () => {
      mocks.componentsReport.mockResolvedValue(clean);
      render(<ComponentsPanel />);
      await screen.findByText("моделей на месте: 1 из 1");

      fireEvent.click(screen.getByText("проверить"));

      expect(mocks.componentsReport.mock.calls.length).toBeGreaterThanOrEqual(2);
    },
    TEST_TIMEOUT,
  );

  it(
    "обновления спрашиваются по нажатию и называют причину, а не код",
    async () => {
      mocks.componentsReport.mockResolvedValue(clean);
      mocks.modelsUpdate.mockResolvedValue(updates);
      render(<ComponentsPanel />);
      await screen.findByText("моделей на месте: 1 из 1");
      expect(mocks.modelsUpdate).not.toHaveBeenCalled();

      fireEvent.click(screen.getByText("обновления"));

      expect(
        await screen.findByText("в релизе v0.13.0 новых или отличающихся файлов: 1 из 1"),
      ).toBeTruthy();
      expect(screen.getByText("Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf")).toBeTruthy();
      expect(
        screen.getByText("файла нет · в релизе 6442450944 байт"),
      ).toBeTruthy();
    },
    TEST_TIMEOUT,
  );
});
