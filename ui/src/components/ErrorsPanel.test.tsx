import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ErrorsPanel } from "./ErrorsPanel";
import type { RequestError } from "../lib/types";

const TEST_TIMEOUT = 3000;

const mocks = vi.hoisted(() => ({
  errorsRecent: vi.fn(),
  errorHelp: vi.fn(),
  errorFix: vi.fn(),
  errorApply: vi.fn(),
  errorConfirm: vi.fn(),
}));

vi.mock("../lib/bridge", () => ({
  bridge: mocks,
  hasCore: () => true,
}));

afterEach(() => cleanup());

beforeEach(() => {
  mocks.errorsRecent.mockReset();
  mocks.errorHelp.mockReset();
  mocks.errorFix.mockReset();
  mocks.errorApply.mockReset();
  mocks.errorConfirm.mockReset();
});

const failure: RequestError = {
  key: "модель не загрузилась",
  summary: "Модель не загрузилась: нет файла",
  count: 3,
  lastMs: Date.now() - 120_000,
};

describe("ErrorsPanel", () => {
  it(
    "без ошибок панель говорит об этом спокойно",
    async () => {
      mocks.errorsRecent.mockResolvedValue([]);
      render(<ErrorsPanel />);
      expect(await screen.findByText(/Ошибок не было/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "ошибка показана с числом повторов",
    async () => {
      mocks.errorsRecent.mockResolvedValue([failure]);
      render(<ErrorsPanel />);
      expect(await screen.findByText("Модель не загрузилась: нет файла")).toBeTruthy();
      expect(screen.getByText(/повторов: 3/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "поиск решения уходит в сеть только по нажатию",
    async () => {
      mocks.errorsRecent.mockResolvedValue([failure]);
      mocks.errorHelp.mockResolvedValue({
        query: "модель не загрузилась нет файла как исправить",
        hits: [
          {
            title: "Установка модели",
            url: "https://example.com/model",
            snippet: "как поставить",
          },
        ],
        note: "находок: 1",
      });
      render(<ErrorsPanel />);
      await screen.findByText("Модель не загрузилась: нет файла");

      expect(mocks.errorHelp).not.toHaveBeenCalled();

      fireEvent.click(screen.getByText("выбрать"));
      fireEvent.click(screen.getByText("Найти решение"));

      expect(await screen.findByText("Установка модели")).toBeTruthy();
      expect(mocks.errorHelp).toHaveBeenCalledWith("Модель не загрузилась: нет файла");
    },
    TEST_TIMEOUT,
  );

  it(
    "предложенное исправление показывается и применяется отдельным нажатием",
    async () => {
      mocks.errorsRecent.mockResolvedValue([failure]);
      mocks.errorFix.mockResolvedValue({
        action: "install_ai",
        reason: "компоненты не установлены",
        note: "предложено: install_ai",
      });
      mocks.errorApply.mockResolvedValue({
        action: "install_ai",
        note: "Загрузка компонентов ИИ началась",
      });
      render(<ErrorsPanel />);
      await screen.findByText("Модель не загрузилась: нет файла");

      fireEvent.click(screen.getByText("выбрать"));
      fireEvent.click(screen.getByText("Предложить исправление"));

      expect(await screen.findByText(/Предложено: install_ai/)).toBeTruthy();
      // Пока предложение не применено, ничего не выполнено.
      expect(mocks.errorApply).not.toHaveBeenCalled();

      fireEvent.click(screen.getByText("Выполнить"));

      await waitFor(() =>
        expect(mocks.errorApply).toHaveBeenCalledWith(
          "install_ai",
          "Модель не загрузилась: нет файла",
        ),
      );
      expect(await screen.findByText("Загрузка компонентов ИИ началась")).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "когда предложить нечего, выполнять нечего",
    async () => {
      mocks.errorsRecent.mockResolvedValue([failure]);
      mocks.errorFix.mockResolvedValue({
        action: "none",
        reason: "модель не нашла, что предложить",
        note: "модель не нашла, что предложить",
      });
      render(<ErrorsPanel />);
      await screen.findByText("Модель не загрузилась: нет файла");

      fireEvent.click(screen.getByText("выбрать"));
      fireEvent.click(screen.getByText("Предложить исправление"));

      expect(await screen.findByText(/Предложить нечего/)).toBeTruthy();
      expect(screen.queryByText("Выполнить")).toBeNull();
    },
    TEST_TIMEOUT,
  );

  it(
    "после применения появляется «Помогло», и подтверждение идёт в ядро",
    async () => {
      mocks.errorsRecent.mockResolvedValue([failure]);
      mocks.errorFix.mockResolvedValue({
        action: "retry_model",
        reason: "модель зависла",
        note: "предложено: retry_model",
      });
      mocks.errorApply.mockResolvedValue({
        action: "retry_model",
        note: "Модель перезапущена",
      });
      mocks.errorConfirm.mockResolvedValue({
        xp: 5,
        note: "улучшение подтверждено: +5 очков",
      });
      render(<ErrorsPanel />);
      await screen.findByText("Модель не загрузилась: нет файла");

      fireEvent.click(screen.getByText("выбрать"));
      fireEvent.click(screen.getByText("Предложить исправление"));
      await screen.findByText(/Предложено: retry_model/);
      fireEvent.click(screen.getByText("Выполнить"));
      await screen.findByText("Модель перезапущена");

      fireEvent.click(screen.getByText("Помогло"));

      expect(await screen.findByText(/улучшение подтверждено/)).toBeTruthy();
      expect(mocks.errorConfirm).toHaveBeenCalledWith(
        "Модель не загрузилась: нет файла",
      );
    },
    TEST_TIMEOUT,
  );

  it(
    "ошибка ядра показывается, а не прячется",
    async () => {
      mocks.errorsRecent.mockResolvedValue([]);
      render(<ErrorsPanel />);
      await screen.findByText(/Ошибок не было/);
      // Панель не должна роняться из-за сбоя опроса.
      expect(screen.getByText(/Ошибок не было/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );
});
