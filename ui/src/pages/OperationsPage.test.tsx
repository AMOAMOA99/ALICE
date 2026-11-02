import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OperationsPage } from "./OperationsPage";

const TEST_TIMEOUT = 3000;

const mocks = vi.hoisted(() => ({
  systemProcesses: vi.fn(),
  systemWindows: vi.fn(),
  systemServices: vi.fn(),
  filesystemRoots: vi.fn(),
  windowLayouts: vi.fn(),
  scheduleDrafts: vi.fn(),
  systemTemperature: vi.fn(),
}));

vi.mock("../lib/bridge", () => ({
  bridge: mocks,
  hasCore: () => true,
}));

afterEach(() => cleanup());

beforeEach(() => {
  for (const mock of Object.values(mocks)) mock.mockReset();
  mocks.systemProcesses.mockResolvedValue([]);
  mocks.systemWindows.mockResolvedValue([]);
  mocks.systemServices.mockRejectedValue(
    new Error("операция не поддерживается этой платформой"),
  );
  mocks.filesystemRoots.mockResolvedValue([]);
  mocks.windowLayouts.mockResolvedValue([]);
  mocks.scheduleDrafts.mockResolvedValue([]);
  mocks.systemTemperature.mockResolvedValue({
    available: false,
    sensors: [],
    note: "Датчики недоступны",
  });
});

describe("OperationsPage", () => {
  it(
    "keeps other operation panels available when service enumeration is unsupported",
    async () => {
      render(<OperationsPage />);

      await waitFor(() => {
        expect(mocks.systemProcesses).toHaveBeenCalledOnce();
        expect(mocks.systemWindows).toHaveBeenCalledOnce();
        expect(mocks.systemServices).toHaveBeenCalledOnce();
      });

      expect(screen.getByText("Процессы (0)")).toBeTruthy();
      expect(screen.getByText("Поиск файлов")).toBeTruthy();
      expect(screen.getByText("Окна и раскладки")).toBeTruthy();
      expect(
        screen.getByText(/Перечень служб недоступен: операция не поддерживается/),
      ).toBeTruthy();
      expect(screen.queryByRole("alert")).toBeNull();
    },
    TEST_TIMEOUT,
  );
});
