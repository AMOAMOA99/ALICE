import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HealthPanel } from "./HealthPanel";
import type { HealthState } from "../lib/types";

const TEST_TIMEOUT = 3000;

const mocks = vi.hoisted(() => ({
  health: vi.fn(),
  healthFix: vi.fn(),
}));

vi.mock("../lib/bridge", () => ({
  bridge: mocks,
  hasCore: () => true,
}));

afterEach(() => cleanup());

beforeEach(() => {
  mocks.health.mockReset();
  mocks.healthFix.mockReset();
});

const healthy: HealthState = {
  verdict: "ok",
  ok: 2,
  total: 2,
  components: [
    { id: "core", name: "Ядро", verdict: "ok", detail: "Готово", fix: null, action: null },
    {
      id: "memory",
      name: "Память",
      verdict: "ok",
      detail: "12 записей",
      fix: null,
      action: null,
    },
  ],
};

const broken: HealthState = {
  verdict: "missing",
  ok: 1,
  total: 2,
  components: [
    { id: "core", name: "Ядро", verdict: "ok", detail: "Готово", fix: null, action: null },
    {
      id: "model",
      name: "Модель ИИ",
      verdict: "missing",
      detail: "llama-server не найден: запускать модель нечем",
      fix: "меню «Пуск» → IXI → «Загрузить компоненты ИИ»",
      action: "install_ai",
    },
  ],
};

describe("HealthPanel — панель состояния", () => {
  it(
    "молчит, когда всё в порядке",
    async () => {
      mocks.health.mockResolvedValue(healthy);
      render(<HealthPanel />);

      await waitFor(() => {
        expect(screen.getByText(/Всё в порядке/)).toBeTruthy();
      });
      expect(screen.queryByRole("button", { name: /Исправить/ })).toBeNull();
      expect(screen.getByText(/2 из 2 в порядке/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "показывает проблемный компонент, причину и что делать",
    async () => {
      mocks.health.mockResolvedValue(broken);
      render(<HealthPanel />);

      await waitFor(() => {
        expect(screen.getByText("Модель ИИ")).toBeTruthy();
      });
      expect(
        screen.getByText("llama-server не найден: запускать модель нечем"),
      ).toBeTruthy();
      expect(screen.getByText(/Загрузить компоненты ИИ/)).toBeTruthy();
      // Исправный компонент не занимает место: о нём одна строка внизу.
      expect(screen.getByText(/В порядке: Ядро/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "кнопка «исправить» выполняет действие строки и показывает итог",
    async () => {
      mocks.health.mockResolvedValue(broken);
      mocks.healthFix.mockResolvedValue({
        id: "install_ai",
        note: "Открылась загрузка компонентов ИИ (около 4 ГБ).",
      });
      render(<HealthPanel />);

      const button = await screen.findByRole("button", { name: /Исправить/ });
      fireEvent.click(button);

      await waitFor(() => {
        expect(mocks.healthFix).toHaveBeenCalledWith("install_ai");
      });
      await waitFor(() => {
        expect(screen.getByText(/Открылась загрузка компонентов ИИ/)).toBeTruthy();
      });
    },
    TEST_TIMEOUT,
  );

  it(
    "отказ ядра показывается как есть, а не как «всё хорошо»",
    async () => {
      mocks.health.mockRejectedValue(new Error("Ядро недоступно"));
      render(<HealthPanel />);

      await waitFor(() => {
        expect(screen.getByText("Ядро недоступно")).toBeTruthy();
      });
      expect(screen.queryByText(/Всё в порядке/)).toBeNull();
    },
    TEST_TIMEOUT,
  );
});
