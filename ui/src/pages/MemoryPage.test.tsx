import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SystemState } from "../lib/types";
import { MemoryPage } from "./MemoryPage";

const TEST_TIMEOUT = 2000;

const { memoryEntries } = vi.hoisted(() => ({
  memoryEntries: vi.fn(),
}));

vi.mock("../lib/bridge", () => ({
  bridge: { memoryEntries },
}));

afterEach(() => cleanup());

beforeEach(() => {
  memoryEntries.mockReset();
  memoryEntries.mockResolvedValue([]);
});

const state = {
  memory: {
    status: "ready",
    domains: 7,
    entries: 0,
    sizeBytes: 84 * 1024,
    breakdown: [
      { domain: "settings", count: 0, disabled: false },
      { domain: "preferences", count: 0, disabled: false },
      { domain: "notes", count: 0, disabled: false },
      { domain: "rules", count: 0, disabled: false },
      { domain: "task_history", count: 0, disabled: false },
      { domain: "tool_results", count: 0, disabled: false },
      { domain: "statistics", count: 0, disabled: false },
    ],
    note: "SQLite ixi-memory",
  },
} as unknown as SystemState;

describe("MemoryPage", () => {
  it(
    "shows real domain rows and the empty state without inventing records",
    async () => {
      render(<MemoryPage state={state} telemetry={null} />);

      expect(screen.getAllByText("Предпочтения").length).toBeGreaterThanOrEqual(1);
      expect(screen.getByText("История задач")).toBeTruthy();
      await waitFor(() => {
        expect(memoryEntries).toHaveBeenCalledWith({
          query: "",
          category: "",
          includeDisabled: false,
          limit: 200,
        });
      });

      await waitFor(() => {
        expect(screen.getByText("Записей не найдено")).toBeTruthy();
      });
      expect(screen.getByText("Скопировать копию")).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "surfaces a bridge error instead of a fabricated success",
    async () => {
      memoryEntries.mockRejectedValue(new Error("ядро недоступно"));

      render(<MemoryPage state={state} telemetry={null} />);

      await waitFor(() => {
        expect(screen.getByRole("alert").textContent).toContain(
          "ядро недоступно",
        );
      });
    },
    TEST_TIMEOUT,
  );
});
