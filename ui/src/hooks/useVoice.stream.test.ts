// Потоковый ввод: звук уходит в ядро, пока человек говорит.
//
// Проверяется не арифметика VAD, а поведение, которое легко испортить молча:
// сколько раз звучит ответ и что происходит, когда поток сломался. Оба случая
// видны только при настоящей последовательности блоков звука, поэтому здесь
// живёт фальшивый Web Audio, а мост — настоящий: `useVoice` зовёт
// `bridge.voiceStream`, тот идёт в `window.ixi.invoke`, и подменяется только
// ответ ядра.

import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { VoiceStreamState } from "../lib/types";
import { useVoice } from "./useVoice";

/** Кадр VAD — 4096 сэмплов, как в `useVoice`. */
const BLOCK = 4096;
/** Пауза, завершающая реплику, — 12 блоков. */
const SILENCE_BLOCKS = 12;

class FakeAnalyser {
  fftSize = 1024;
  smoothingTimeConstant = 0;
  connect() {}
  disconnect() {}
}

class FakeGain {
  gain = { value: 0 };
  connect() {}
  disconnect() {}
}

class FakeSource {
  connect() {}
  disconnect() {}
}

class FakeProcessor {
  onaudioprocess: ((event: unknown) => void) | null = null;
  connect() {}
  disconnect() {}
}

/** Звук с заданной громкостью: RMS блока равен `amplitude`. */
function block(amplitude: number): Float32Array {
  const samples = new Float32Array(BLOCK);
  samples.fill(amplitude);
  return samples;
}

function state(overrides: Partial<VoiceStreamState>): VoiceStreamState {
  return {
    partial: "",
    words: 0,
    elapsedMs: 0,
    ready: false,
    settled: false,
    earlyAnswer: null,
    text: null,
    agreesWithReady: true,
    ...overrides,
  };
}

let processors: FakeProcessor[] = [];
let invoke: ReturnType<typeof vi.fn>;

/** Ответ ядра на `voice_stream`: задаётся тестом. */
let onStream: (args: Record<string, unknown>) => Promise<VoiceStreamState>;

beforeEach(() => {
  processors = [];
  onStream = async () => state({});

  class FakeAudioContext {
    // 16 кГц — иначе `resampleToPcm16k` полез бы в `OfflineAudioContext`,
    // которого в jsdom нет. Это законная настройка, а не обход: частота
    // берётся из контекста и в бою бывает 48 кГц.
    sampleRate = 16_000;
    state = "running";
    destination = {};
    async resume() {}
    async close() {}
    createMediaStreamSource() {
      return new FakeSource();
    }
    createAnalyser() {
      return new FakeAnalyser();
    }
    createGain() {
      return new FakeGain();
    }
    createScriptProcessor() {
      const processor = new FakeProcessor();
      processors.push(processor);
      return processor;
    }
  }

  const AudioContextStub = FakeAudioContext as unknown as typeof AudioContext;
  vi.stubGlobal("AudioContext", AudioContextStub);

  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true,
    value: {
      getUserMedia: async () => ({
        getTracks: () => [{ stop() {} }],
      }),
    },
  });

  invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    switch (command) {
      case "warm_voice":
        return true;
      case "voice_stream":
        return onStream(args ?? {});
      case "transcribe_audio":
        return { text: "открой блокнот", engine: "vosk" };
      default:
        throw new Error(`неожиданная команда: ${command}`);
    }
  });

  (window as unknown as { ixi?: unknown }).ixi = { shell: "electron", invoke };
});

afterEach(() => {
  vi.unstubAllGlobals();
  delete (window as unknown as { ixi?: unknown }).ixi;
});

/** Довести диалог до состояния «слушаю» и вернуть процессор захвата. */
async function startConversation() {
  const hook = renderHook(() => useVoice(false));
  await act(async () => {
    hook.result.current.toggleConversation();
  });
  await waitFor(() => expect(processors.length).toBeGreaterThan(0));
  return { ...hook, processor: processors[0]! };
}

/** Скормить VAD один блок звука. */
async function feed(processor: FakeProcessor, amplitude: number) {
  await act(async () => {
    processor.onaudioprocess?.({
      inputBuffer: { getChannelData: () => block(amplitude) },
    });
    // Дать отработать промисам, которые запустил блок.
    await Promise.resolve();
    await Promise.resolve();
  });
}

/** Довести реплику до отправки: тишина перед фразой, затем речь. */
async function speak(processor: FakeProcessor, blocks = 3) {
  await feed(processor, 0);
  await feed(processor, 0);
  await feed(processor, 0);
  for (let index = 0; index < blocks; index += 1) {
    await feed(processor, 0.2);
  }
}

/** Пауза, после которой VAD закрывает реплику. */
async function fallSilent(processor: FakeProcessor) {
  for (let index = 0; index < SILENCE_BLOCKS; index += 1) {
    await feed(processor, 0);
  }
}

describe("потоковый ввод", () => {
  it("ранний ответ звучит один раз, а конец реплики только закрывает поток", async () => {
    onStream = async (args) =>
      args.final
        ? state({ text: "который час" })
        : state({
            partial: "который час",
            words: 2,
            elapsedMs: 600,
            ready: true,
            settled: true,
            earlyAnswer: "Сейчас 18:36.",
            text: "который час",
          });

    const handler = vi.fn(async () => {});
    const { result, processor } = await startConversation();
    await act(async () => {
      result.current.setUtteranceHandler(handler);
    });

    await speak(processor);
    await fallSilent(processor);
    await waitFor(() => expect(handler).toHaveBeenCalled());

    expect(handler).toHaveBeenCalledTimes(1);
    expect(handler).toHaveBeenCalledWith("который час", "Сейчас 18:36.");

    // Реплику всё равно надо закрыть в ядре — иначе следующая начнётся
    // поверх недоигранной.
    const finals = invoke.mock.calls.filter(
      ([command, args]) =>
        command === "voice_stream" &&
        (args as { final?: boolean } | undefined)?.final === true,
    );
    expect(finals).toHaveLength(1);
  });

  it("тишина во время расчёта гипотезы не даёт второго ответа", async () => {
    // Ядро ещё считает гипотезу, а человек уже замолчал: конец реплики обязан
    // дождаться ответа, иначе тот же вопрос уйдёт в модель вторым заходом.
    let release: ((value: VoiceStreamState) => void) | null = null;
    onStream = (args) => {
      if (args.final) {
        return Promise.resolve(state({ text: "который час" }));
      }
      return new Promise<VoiceStreamState>((resolve) => {
        release = resolve;
      });
    };

    const handler = vi.fn(async () => {});
    const { result, processor } = await startConversation();
    await act(async () => {
      result.current.setUtteranceHandler(handler);
    });

    await speak(processor);
    // Запрос в пути: тишина закрывает реплику, но ответа ещё нет.
    await fallSilent(processor);
    expect(handler).not.toHaveBeenCalled();

    await act(async () => {
      release?.(
        state({
          partial: "который час",
          words: 2,
          elapsedMs: 600,
          ready: true,
          settled: true,
          earlyAnswer: "Сейчас 18:36.",
          text: "который час",
        }),
      );
      await Promise.resolve();
      await Promise.resolve();
    });

    await waitFor(() => expect(handler).toHaveBeenCalled());
    // Главное: разбора целым куском не было — второго ответа тоже.
    expect(invoke).not.toHaveBeenCalledWith("transcribe_audio", expect.anything());
    expect(handler).toHaveBeenCalledTimes(1);
    expect(handler).toHaveBeenCalledWith("который час", "Сейчас 18:36.");
  });

  it("сломанный поток откатывается на разбор целым куском", async () => {
    onStream = async () => {
      throw new Error("движок распознавания недоступен");
    };

    const handler = vi.fn(async () => {});
    const { result, processor } = await startConversation();
    await act(async () => {
      result.current.setUtteranceHandler(handler);
    });

    await speak(processor);
    await fallSilent(processor);
    await waitFor(() => expect(handler).toHaveBeenCalled());

    expect(invoke).toHaveBeenCalledWith("transcribe_audio", expect.anything());
    // Откат — это не второй ответ: реплика разобрана один раз.
    expect(handler).toHaveBeenCalledTimes(1);
    expect(handler).toHaveBeenCalledWith("открой блокнот");
  });

  it("без созревшей гипотезы раннего ответа нет", async () => {
    onStream = async (args) =>
      args.final
        ? state({ text: "открой блокнот" })
        : state({ partial: "открой", words: 1, elapsedMs: 300 });

    const handler = vi.fn(async () => {});
    const { result, processor } = await startConversation();
    await act(async () => {
      result.current.setUtteranceHandler(handler);
    });

    await speak(processor);
    // Гипотеза показана, но ответа нет: ждём конца фразы.
    expect(result.current.heard).toBe("открой");
    expect(handler).not.toHaveBeenCalled();

    await fallSilent(processor);
    await waitFor(() => expect(handler).toHaveBeenCalled());
    expect(handler).toHaveBeenCalledWith("открой блокнот");
  });
});
