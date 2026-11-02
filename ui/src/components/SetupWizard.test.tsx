import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SetupWizard } from "./SetupWizard";
import type { OnboardingState } from "../lib/types";

const TEST_TIMEOUT = 3000;

const mocks = vi.hoisted(() => ({
  onboarding: vi.fn(),
  onboardingProfile: vi.fn(),
  onboardingModels: vi.fn(),
}));

vi.mock("../lib/bridge", () => ({
  bridge: mocks,
  hasCore: () => true,
}));

afterEach(() => cleanup());

beforeEach(() => {
  mocks.onboarding.mockReset();
  mocks.onboardingProfile.mockReset();
  mocks.onboardingModels.mockReset();
});

const fresh: OnboardingState = {
  step: "models",
  done: false,
  machine: {
    gpu: true,
    gpuName: "NVIDIA GeForce RTX 3060",
    vramMib: 12 * 1024,
    ramTotalMib: 32 * 1024,
    ramFreeMib: 18 * 1024,
    diskFreeMib: 120 * 1024,
  },
  profile: {
    current: "Balanced",
    recommended: "Performance",
    reason: "видеокарта на 12 ГиБ: можно держать фоновые задачи",
    options: [
      {
        id: "Eco",
        title: "Экономный",
        summary: "одна тяжёлая задача",
        model: "qwen2.5-1.5b-abliterated-q4",
        note: null,
      },
      {
        id: "Balanced",
        title: "Обычный",
        summary: "до двух тяжёлых задач",
        model: "qwen3.5-9b-abliterated-q4",
        note: null,
      },
      {
        id: "Performance",
        title: "Быстрый",
        summary: "до четырёх тяжёлых задач",
        model: "qwen3.5-9b-abliterated-q4",
        note: null,
      },
    ],
  },
  models: {
    engine: false,
    dialogue: {
      id: "qwen3.5-9b-abliterated-q4",
      name: "Qwen3.5 9B",
      installed: false,
      sizeMib: 6400,
      installer: "qwen3.5-9b-abliterated",
    },
    voice: {
      id: "qwen3-4b-abliterated-q4",
      name: "Qwen3 4B",
      installed: false,
      sizeMib: 3484,
      installer: "qwen3-4b-abliterated",
    },
    needMib: 9884,
    diskEnough: true,
  },
  voice: {
    reference: "C:\\Users\\me\\reference.wav",
    present: false,
  },
  download: null,
};

/** Установщик качает основную модель: двадцать пять процентов. */
const downloading: OnboardingState = {
  ...fresh,
  download: {
    state: "running",
    stage: "Модель qwen3.5-9b-abliterated",
    file: "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf",
    downloaded: 1024 * 1024 * 1024,
    total: 4 * 1024 * 1024 * 1024,
    percent: 25,
    message: "",
  },
};

/** Загрузка оборвалась на середине: скачанное осталось. */
const stalled: OnboardingState = {
  ...fresh,
  download: {
    ...downloading.download!,
    state: "stalled",
    downloaded: 2 * 1024 * 1024 * 1024,
    percent: 50,
  },
};

/** Установщик упал и сказал почему. */
const failed: OnboardingState = {
  ...fresh,
  download: {
    ...downloading.download!,
    state: "failed",
    downloaded: 512 * 1024 * 1024,
    percent: 12,
    message: "curl завершился с кодом 22",
  },
};

const ready: OnboardingState = {
  ...fresh,
  step: "done",
  done: true,
  models: {
    ...fresh.models,
    engine: true,
    dialogue: { ...fresh.models.dialogue, installed: true },
    voice: { ...fresh.models.voice, installed: true },
    needMib: 0,
  },
  voice: { ...fresh.voice, present: true },
};

describe("SetupWizard — мастер первого запуска", () => {
  it(
    "показывает машину, профиль и то, чего не хватает",
    async () => {
      mocks.onboarding.mockResolvedValue(fresh);
      render(<SetupWizard />);

      await waitFor(() => {
        expect(screen.getByText(/NVIDIA GeForce RTX 3060/)).toBeTruthy();
      });
      // Основание рекомендации видно: выбор без причины — это гадание.
      expect(screen.getByText(/Рекомендуем «Быстрый»/)).toBeTruthy();
      expect(screen.getByText("Диалог · Qwen3.5 9B")).toBeTruthy();
      expect(screen.getAllByText(/не установлена/).length).toBe(2);
      // Место на диске проверяется до того, как человек начнёт качать.
      expect(screen.getByText(/свободно 120\.0 ГиБ/)).toBeTruthy();
    },
    TEST_TIMEOUT,
  );

  it(
    "смена профиля идёт в ядро и итог показывается",
    async () => {
      mocks.onboarding.mockResolvedValue(fresh);
      mocks.onboardingProfile.mockResolvedValue({
        id: "Performance",
        note: "Профиль «Performance»: ядро поднимет модель Qwen3.5 9B.",
      });
      render(<SetupWizard />);

      const button = await screen.findByRole("button", { name: /Быстрый/ });
      fireEvent.click(button);

      await waitFor(() => {
        expect(mocks.onboardingProfile).toHaveBeenCalledWith("Performance");
      });
      await waitFor(() => {
        expect(screen.getByText(/ядро поднимет модель Qwen3\.5 9B/)).toBeTruthy();
      });
    },
    TEST_TIMEOUT,
  );

  it(
    "кнопка «скачать» просит нужную модель",
    async () => {
      mocks.onboarding.mockResolvedValue(fresh);
      mocks.onboardingModels.mockResolvedValue({
        id: "qwen3.5-9b-abliterated-q4",
        note: "Загрузка запущена: Qwen3.5 9B и модель голоса.",
      });
      render(<SetupWizard />);

      const button = await screen.findByRole("button", { name: "Скачать Qwen3.5 9B" });
      fireEvent.click(button);

      await waitFor(() => {
        expect(mocks.onboardingModels).toHaveBeenCalledWith("qwen3.5-9b-abliterated-q4");
      });
      await waitFor(() => {
        expect(screen.getByText(/Загрузка запущена/)).toBeTruthy();
      });
    },
    TEST_TIMEOUT,
  );

  it(
    "идущая загрузка показывает этап, сколько скачано и долю",
    async () => {
      mocks.onboarding.mockResolvedValue(downloading);
      render(<SetupWizard />);

      await waitFor(() => {
        expect(
          screen.getByText(/Модель qwen3\.5-9b-abliterated: 1\.0 ГиБ из 4\.0 ГиБ/),
        ).toBeTruthy();
      });
      // Число и полоса говорят одно и то же: полоса без числа не отвечает
      // на вопрос «сколько ещё ждать».
      expect(screen.getByText("25 %")).toBeTruthy();
      const bar = screen.getByRole("progressbar");
      expect(bar.getAttribute("aria-valuenow")).toBe("25");
      // Второй установщик поверх первого писал бы в тот же файл.
      const button = screen.getByRole("button", {
        name: "Скачать Qwen3.5 9B",
      }) as HTMLButtonElement;
      expect(button.disabled).toBe(true);
    },
    TEST_TIMEOUT,
  );

  it(
    "оборвавшаяся загрузка называется обрывом, а не «идёт»",
    async () => {
      mocks.onboarding.mockResolvedValue(stalled);
      render(<SetupWizard />);

      await waitFor(() => {
        expect(screen.getByText(/Загрузка прервалась на 2\.0 ГиБ из 4\.0 ГиБ/)).toBeTruthy();
      });
      // Скачанное не потеряно, и об этом сказано: иначе человек начнёт с нуля.
      expect(screen.getByText(/скачанное останется/)).toBeTruthy();
      // Повторить можно: обрыв — не повод запирать кнопку.
      const button = screen.getByRole("button", {
        name: "Скачать Qwen3.5 9B",
      }) as HTMLButtonElement;
      expect(button.disabled).toBe(false);
    },
    TEST_TIMEOUT,
  );

  it(
    "ошибка установщика показывается его словами",
    async () => {
      mocks.onboarding.mockResolvedValue(failed);
      render(<SetupWizard />);

      await waitFor(() => {
        expect(screen.getByText(/curl завершился с кодом 22/)).toBeTruthy();
      });
    },
    TEST_TIMEOUT,
  );

  it(
    "свернутый мастер показывает итог одной строкой",
    async () => {
      mocks.onboarding.mockResolvedValue(ready);
      render(<SetupWizard />);

      await waitFor(() => {
        expect(screen.getByText(/Настроено:/)).toBeTruthy();
      });
      // Шаги скрыты: постоянно висящие шаги — шум, а не помощь.
      expect(screen.queryByText(/Рекомендуем/)).toBeNull();
    },
    TEST_TIMEOUT,
  );

  it(
    "отказ ядра показывается как есть, а не как «всё хорошо»",
    async () => {
      mocks.onboarding.mockRejectedValue(new Error("Ядро недоступно"));
      render(<SetupWizard />);

      await waitFor(() => {
        expect(screen.getByText("Ядро недоступно")).toBeTruthy();
      });
      expect(screen.queryByText(/Настроено:/)).toBeNull();
    },
    TEST_TIMEOUT,
  );
});
