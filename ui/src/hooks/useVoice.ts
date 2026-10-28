import { useCallback, useEffect, useRef, useState } from "react";
import { bridge } from "../lib/bridge";

export type MicState = "off" | "connecting" | "on" | "error";
export type IxiState = "idle" | "synthesizing" | "speaking" | "error";
/** Фаза голосового диалога (вход → распознавание → ответ → озвучка). */
export type TurnState =
  | "idle"
  | "listening"
  | "transcribing"
  | "thinking"
  | "speaking"
  | "error";

export interface VoiceController {
  micState: MicState;
  micError: string | null;
  ixiState: IxiState;
  ixiError: string | null;
  speakEnabled: boolean;
  micAnalyser: AnalyserNode | null;
  ixiAnalyser: AnalyserNode | null;
  /** Идёт ли непрерывный голосовой диалог. */
  conversation: boolean;
  /** Текущая фаза диалога. */
  turn: TurnState;
  /** Последняя распознанная реплика пользователя. */
  heard: string | null;
  /** Последняя ошибка распознавания (не путать с ошибкой TTS). */
  asrError: string | null;
  enableMic: () => Promise<void>;
  disableMic: () => void;
  toggleSpeak: () => void;
  toggleConversation: () => void;
  /** Обработчик распознанной реплики: обычно `chat.send`.
   *
   * Второй аргумент — готовый ответ без модели (ранний старт по устойчивой
   * гипотезе). Если он есть, вызывать ядро не нужно: ответ уже посчитан.
   */
  setUtteranceHandler: (
    handler: ((text: string, answer?: string) => Promise<void>) | null,
  ) => void;
  speak: (text: string) => Promise<void>;
  stop: () => void;
}

/** Кадр анализа: 4096 сэмплов при 48 кГц — около 85 мс. */
const VAD_BLOCK = 4096;
/** Пауза, завершающая реплику (~680 мс при 48 кГц). */
// Пауза ~1 с (12 блоков по ~85 мс) завершает фразу. Больше, чем 8: иначе
// короткая пауза внутри «открой … ютуб» резала фразу на две команды.
const VAD_SILENCE_BLOCKS = 12;
/** Минимум речи в реплике (~250 мс). */
const VAD_MIN_SPEECH_BLOCKS = 3;
/** Верхний предел одной реплики, с. */
const MAX_UTTERANCE_SECONDS = 15;
/**
 * Сколько блоков звука накопить перед отправкой в потоковое распознавание.
 *
 * Три блока по ~85 мс — это ~255 мс: достаточно часто, чтобы гипотеза
 * появлялась на глазах, и достаточно редко, чтобы не гонять IPC на каждый
 * кадр.
 */
const STREAM_BLOCKS = 3;

interface VadState {
  active: boolean;
  speechBlocks: number;
  silenceBlocks: number;
  chunks: Float32Array[];
  preRoll: Float32Array[];
  noise: number;
}

function freshVad(): VadState {
  return {
    active: false,
    speechBlocks: 0,
    silenceBlocks: 0,
    chunks: [],
    preRoll: [],
    noise: 0.006,
  };
}

/**
 * Состояние потоковой отправки звука в ядро.
 *
 * Привязка к объекту VAD, а не к номеру: `vadRef.current` заменяется новым
 * объектом на каждую реплику, и это единственный надёжный признак того, что
 * реплика новая. Счётчик отправленных блоков иначе пришлось бы сбрасывать
 * руками в каждом месте, где начинается реплика.
 */
interface StreamState {
  /** Реплика, к которой относится состояние. */
  vad: VadState | null;
  /** Сколько блоков уже ушло в ядро. */
  sentBlocks: number;
  /** Идёт отправка: второй запрос поверх первого не начинаем. */
  busy: boolean;
  /** Ранний ответ уже отдан — дальше эту реплику не слушаем. */
  answered: boolean;
  /** Поток сломался: разбор идёт старым путём, целым куском. */
  failed: boolean;
  /**
   * Запрос, который уже в пути.
   *
   * Тишина может наступить, пока гипотеза ещё считается. Без этой ссылки
   * конец реплики видел `answered === false`, шёл разбирать остаток и получал
   * второй ответ — тот самый, который ранний старт и должен был заменить.
   * Поэтому конец реплики ждёт текущий запрос, а не гоняется с ним.
   */
  inflight: Promise<void> | null;
}

function freshStream(): StreamState {
  return {
    vad: null,
    sentBlocks: 0,
    busy: false,
    answered: false,
    failed: false,
    inflight: null,
  };
}

/**
 * Голосовой контур Command Center.
 *
 * Микрофон — реальный поток Web Audio. IXI — настоящий WAV из
 * Qwen3-TTS. Диалог: речь пользователя (VAD) → PCM 16 кГц → Vosk в Rust →
 * текст в чат → ответ LLM → озвучка. Ни один шаг не имитируется: если
 * распознавание недоступно, интерфейс показывает ошибку, а не выдуманный текст.
 */
export function useVoice(autoSpeak: boolean | null): VoiceController {
  const [micState, setMicState] = useState<MicState>("off");
  const [micError, setMicError] = useState<string | null>(null);
  const [ixiState, setIxiState] = useState<IxiState>("idle");
  const [ixiError, setIxiError] = useState<string | null>(null);
  const [speakEnabled, setSpeakEnabled] = useState(false);
  const [micAnalyser, setMicAnalyser] = useState<AnalyserNode | null>(null);
  const [ixiAnalyser, setIxiAnalyser] = useState<AnalyserNode | null>(null);
  const [conversation, setConversation] = useState(false);
  const [turn, setTurn] = useState<TurnState>("idle");
  const [heard, setHeard] = useState<string | null>(null);
  const [asrError, setAsrError] = useState<string | null>(null);

  const contextRef = useRef<AudioContext | null>(null);
  const micStreamRef = useRef<MediaStream | null>(null);
  const micSourceRef = useRef<MediaStreamAudioSourceNode | null>(null);
  const captureRef = useRef<ScriptProcessorNode | null>(null);
  const captureSinkRef = useRef<GainNode | null>(null);
  const bufferSourceRef = useRef<AudioBufferSourceNode | null>(null);
  const speechGeneration = useRef(0);
  const speakEnabledRef = useRef(false);
  const defaultApplied = useRef(false);

  const conversationRef = useRef(false);
  const turnRef = useRef<TurnState>("idle");
  const lastIgnoredPhaseRef = useRef<TurnState | null>(null);
  const ixiStateRef = useRef<IxiState>("idle");
  const vadRef = useRef<VadState>(freshVad());
  const streamRef = useRef<StreamState>(freshStream());
  const busyTurnRef = useRef(false);
  const handlerRef = useRef<
    ((text: string, answer?: string) => Promise<void>) | null
  >(null);

  const setTurnState = useCallback((next: TurnState) => {
    turnRef.current = next;
    setTurn(next);
  }, []);

  const getContext = useCallback(async (): Promise<AudioContext> => {
    const existing = contextRef.current;
    if (existing) {
      if (existing.state === "suspended") {
        await existing.resume();
      }
      return existing;
    }
    const context = new AudioContext();
    contextRef.current = context;
    if (context.state === "suspended") {
      await context.resume();
    }
    return context;
  }, []);

  const disposeAudio = useCallback(() => {
    const source = bufferSourceRef.current;
    if (source) {
      source.onended = null;
      try {
        source.stop();
      } catch {
        // Источник мог уже завершиться — это не ошибка.
      }
      try {
        source.disconnect();
      } catch {
        // Узел мог быть уже отключён — это не ошибка.
      }
      bufferSourceRef.current = null;
    }
    setIxiAnalyser(null);
  }, []);

  useEffect(() => {
    ixiStateRef.current = ixiState;
  }, [ixiState]);

  useEffect(() => {
    return () => {
      speechGeneration.current += 1;
      const stream = micStreamRef.current;
      if (stream) {
        stream.getTracks().forEach((track) => track.stop());
      }
      micSourceRef.current?.disconnect();
      captureRef.current?.disconnect();
      captureSinkRef.current?.disconnect();
      const source = bufferSourceRef.current;
      if (source) {
        try {
          source.stop();
        } catch {
          // Источник мог уже завершиться — это не ошибка.
        }
      }
      bufferSourceRef.current = null;
      void contextRef.current?.close();
    };
  }, []);

  // Разблокировать AudioContext первым жестом пользователя: иначе WebView2
  // может запретить автовоспроизведение ответа.
  useEffect(() => {
    const unlock = () => {
      void getContext().catch(() => undefined);
    };
    window.addEventListener("pointerdown", unlock, { once: true, capture: true });
    return () =>
      window.removeEventListener("pointerdown", unlock, { capture: true });
  }, [getContext]);

  useEffect(() => {
    if (defaultApplied.current || autoSpeak == null) {
      return;
    }
    defaultApplied.current = true;
    speakEnabledRef.current = autoSpeak;
    setSpeakEnabled(autoSpeak);
  }, [autoSpeak]);

  // Фаза диалога следует за фактическим состоянием озвучки: «говорю» — только
  // когда играет настоящий WAV, «слушаю» — когда ответ закончился.
  useEffect(() => {
    if (!conversationRef.current) {
      return;
    }
    if (ixiState === "speaking") {
      setTurnState("speaking");
    } else if (ixiState === "synthesizing") {
      setTurnState("thinking");
    } else if (ixiState === "error") {
      setTurnState("listening");
    } else if (ixiState === "idle" && !busyTurnRef.current) {
      setTurnState("listening");
    }
  }, [ixiState, setTurnState]);

  const finishUtterance = useCallback(async () => {
    const vad = vadRef.current;
    const chunks = vad.chunks;
    vadRef.current = freshVad();
    vadRef.current.noise = vad.noise;
    const stream = streamRef.current;
    streamRef.current = freshStream();
    // Гипотеза, отправленная до тишины, ещё может ответить: ждём её, иначе
    // итог и ранний ответ прозвучат двумя репликами.
    if (stream.inflight) {
      await stream.inflight;
    }
    if (stream.answered) {
      // Ранний ответ уже прозвучал: реплику остаётся только закрыть в ядре,
      // иначе следующая начнётся поверх недоигранной. Расхождение итога с
      // гипотезой только пишем в журнал: ответ прозвучал, и переспрашивать
      // человека «правильно ли я поняла» хуже, чем один раз ошибиться.
      void bridge
        .voiceStream("", { final: true })
        .then((state) => {
          if (!state.agreesWithReady) {
            console.log(
              `[voice] итог разошёлся с ранней гипотезой: "${state.text ?? ""}"`,
            );
          }
        })
        .catch(() => undefined);
      return;
    }

    // Предыдущая реплика ещё в работе (её ответ звучит или считается): новый
    // звук не разбираем — иначе две реплики пойдут наперегонки.
    if (busyTurnRef.current || chunks.length === 0) {
      return;
    }

    const sampleRate = contextRef.current?.sampleRate ?? 48_000;
    const total = chunks.reduce((sum, chunk) => sum + chunk.length, 0);
    const seconds = total / sampleRate;
    if (seconds < 0.25) {
      return;
    }

    busyTurnRef.current = true;
    setTurnState("transcribing");
    setAsrError(null);
    const streamed = stream.vad === vad && !stream.failed && stream.sentBlocks > 0;
    console.log(
      `[voice] finishUtterance: chunks=${chunks.length} sec=${seconds.toFixed(2)} streamed=${streamed}`,
    );
    try {
      let text = "";
      if (streamed) {
        // Досылаем только тот звук, который ещё не ушёл: остальное ядро уже
        // распознало по кускам.
        const rest = chunks.slice(stream.sentBlocks);
        const pcm = await resampleToPcm16k(rest, sampleRate);
        const state = await bridge.voiceStream(bytesToBase64(pcm), {
          final: true,
        });
        text = (state.text ?? "").trim();
        console.log(`[voice] stream final → "${text.slice(0, 60)}"`);
      } else {
        // Поток не сложился (или не начинался): разбираем реплику целиком,
        // как раньше. Один и тот же результат, просто без раннего старта.
        const pcm = await resampleToPcm16k(chunks, sampleRate);
        const result = await bridge.transcribeAudio(bytesToBase64(pcm));
        text = result.text.trim();
        console.log(
          `[voice] transcribe → "${text.slice(0, 60)}" (${result.engine})`,
        );
      }
      if (!text) {
        setAsrError("Речь не распознана: попробуйте сказать ещё раз");
        return;
      }
      setHeard(text);
      setTurnState("thinking");
      const handler = handlerRef.current;
      console.log(`[voice] handler present: ${Boolean(handler)}`);
      if (handler) {
        await handler(text);
      }
      if (!conversationRef.current) {
        return;
      }
      const state = ixiStateRef.current;
      if (state === "idle" || state === "error") {
        setTurnState("listening");
      }
    } catch (error) {
      console.log(`[voice] finishUtterance error: ${error instanceof Error ? error.message : String(error)}`);
      setAsrError(
        error instanceof Error ? error.message : "Распознавание недоступно",
      );
      setTurnState("listening");
    } finally {
      busyTurnRef.current = false;
    }
  }, [setTurnState]);

  /**
   * Отправить накопленный звук в потоковое распознавание.
   *
   * Работает, пока человек говорит: ядро получает звук кусками по ~250 мс и
   * отвечает гипотезой. Если правило матчера совпало с устойчивой гипотезой,
   * ответ приходит здесь же — за секунду до того, как VAD решит, что фраза
   * закончилась.
   *
   * Любая ошибка выключает поток для этой реплики: разбор пойдёт целым куском,
   * как раньше. Молчаливой подмены нет — только откат к проверенному пути.
   */
  const flushStream = useCallback(
    async (vad: VadState) => {
      const stream = streamRef.current;
      if (stream.vad !== vad) {
        streamRef.current = { ...freshStream(), vad };
      }
      const current = streamRef.current;
      if (current.busy || current.answered || current.failed) {
        return;
      }
      const pending = vad.chunks.length - current.sentBlocks;
      if (pending < STREAM_BLOCKS) {
        return;
      }
      const from = current.sentBlocks;
      const slice = vad.chunks.slice(from);
      current.sentBlocks = vad.chunks.length;
      current.busy = true;
      const request = (async () => {
        try {
          const sampleRate = contextRef.current?.sampleRate ?? 48_000;
          const pcm = await resampleToPcm16k(slice, sampleRate);
          const state = await bridge.voiceStream(bytesToBase64(pcm), {
            reset: from === 0,
          });
          if (!state.partial) {
            return;
          }
          setHeard(state.partial);
          if (!state.earlyAnswer) {
            return;
          }
          // Гипотеза перестала меняться и правило ответило без модели:
          // произносим сразу, не дожидаясь тишины.
          current.answered = true;
          const handler = handlerRef.current;
          console.log(
            `[voice] early answer after ${state.elapsedMs} мс: "${state.partial}"`,
          );
          if (handler) {
            busyTurnRef.current = true;
            try {
              await handler(state.partial, state.earlyAnswer);
            } finally {
              busyTurnRef.current = false;
            }
          }
        } catch (error) {
          current.failed = true;
          console.log(
            `[voice] stream failed, fallback to whole-blob: ${error instanceof Error ? error.message : String(error)}`,
          );
        } finally {
          current.busy = false;
          // Снимаем ссылку здесь же, одним куском с `busy`: второй запрос
          // поверх первого не начинается, поэтому «мой» и «текущий» — одно.
          current.inflight = null;
        }
      })();
      current.inflight = request;
      await request;
    },
    [setHeard],
  );

  const handleBlock = useCallback(
    (block: Float32Array) => {
      if (!conversationRef.current || busyTurnRef.current) {
        return;
      }
      const phase = turnRef.current;
      if (phase !== "listening" && phase !== "speaking") {
        if (lastIgnoredPhaseRef.current !== phase) {
          lastIgnoredPhaseRef.current = phase;
          console.log(`[voice] block ignored: phase=${phase} conversation=${conversationRef.current}`);
        }
        return;
      }

      let sum = 0;
      for (let index = 0; index < block.length; index += 1) {
        const sample = block[index] ?? 0;
        sum += sample * sample;
      }
      const rms = Math.sqrt(sum / block.length);
      const vad = vadRef.current;

      // Шумовая подложка оценивается только вне речи: порог подстраивается
      // под конкретный микрофон, а не под фиксированное «магическое» число.
      if (!vad.active) {
        vad.noise = vad.noise * 0.95 + rms * 0.05;
      }
      const threshold =
        phase === "speaking"
          ? Math.max(0.045, vad.noise * 4)
          : Math.max(0.015, vad.noise * 3);

      if (!vad.active) {
        vad.preRoll.push(block);
        if (vad.preRoll.length > 3) {
          vad.preRoll.shift();
        }
        if (rms > threshold) {
          vad.active = true;
          vad.speechBlocks = 1;
          vad.silenceBlocks = 0;
          vad.chunks = [...vad.preRoll];
          vad.preRoll = [];
          // Barge-in: пользователь заговорил во время ответа — ответ
          // останавливается, новая реплика начинается сразу.
          if (phase === "speaking") {
            speechGeneration.current += 1;
            disposeAudio();
            setIxiState("idle");
          }
          setTurnState("listening");
        }
        return;
      }

      vad.chunks.push(block);
      if (rms > threshold) {
        vad.speechBlocks += 1;
        vad.silenceBlocks = 0;
      } else {
        vad.silenceBlocks += 1;
      }
      // Звук уходит в ядро, пока человек говорит: к концу фразы распознавание
      // уже готово, и остаётся только его закрыть.
      if (vad.speechBlocks >= VAD_MIN_SPEECH_BLOCKS) {
        void flushStream(vad);
      }

      const tooLong =
        vad.chunks.length * (block.length / 48_000) > MAX_UTTERANCE_SECONDS;
      if (
        (vad.silenceBlocks >= VAD_SILENCE_BLOCKS &&
          vad.speechBlocks >= VAD_MIN_SPEECH_BLOCKS) ||
        tooLong
      ) {
        if (vad.speechBlocks >= VAD_MIN_SPEECH_BLOCKS) {
          console.log(`[voice] VAD finish trigger: speech=${vad.speechBlocks} silence=${vad.silenceBlocks}`);
          void finishUtterance();
        } else {
          vadRef.current = freshVad();
          vadRef.current.noise = vad.noise;
        }
      }
    },
    [disposeAudio, finishUtterance, flushStream, setTurnState],
  );

  const enableMic = useCallback(async () => {
    if (micState === "on" || micState === "connecting") {
      return;
    }
    setMicError(null);
    setMicState("connecting");
    try {
      if (!navigator.mediaDevices?.getUserMedia) {
        throw new Error("WebView2 не предоставляет доступ к микрофону");
      }
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: {
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: false,
        },
        video: false,
      });
      const context = await getContext();
      const source = context.createMediaStreamSource(stream);
      const analyser = context.createAnalyser();
      analyser.fftSize = 1024;
      analyser.smoothingTimeConstant = 0.78;
      source.connect(analyser);

      // Захват для распознавания: процессор обязан быть подключён к выходу,
      // поэтому через нулевую громкость — слышимого эха нет.
      const capture = context.createScriptProcessor(VAD_BLOCK, 1, 1);
      capture.onaudioprocess = (event) => {
        const channel = event.inputBuffer.getChannelData(0);
        handleBlock(Float32Array.from(channel));
      };
      const sink = context.createGain();
      sink.gain.value = 0;
      source.connect(capture);
      capture.connect(sink);
      sink.connect(context.destination);

      micStreamRef.current = stream;
      micSourceRef.current = source;
      captureRef.current = capture;
      captureSinkRef.current = sink;
      setMicAnalyser(analyser);
      setMicState("on");
    } catch (error) {
      const message =
        error instanceof Error
          ? error.message
          : "Не удалось получить доступ к микрофону";
      setMicError(message);
      setMicState("error");
    }
  }, [micState, getContext, handleBlock]);

  const disableMic = useCallback(() => {
    conversationRef.current = false;
    setConversation(false);
    setTurnState("idle");
    vadRef.current = freshVad();
    captureRef.current?.disconnect();
    captureRef.current = null;
    captureSinkRef.current?.disconnect();
    captureSinkRef.current = null;
    micSourceRef.current?.disconnect();
    micSourceRef.current = null;
    const stream = micStreamRef.current;
    if (stream) {
      stream.getTracks().forEach((track) => track.stop());
    }
    micStreamRef.current = null;
    setMicAnalyser(null);
    setMicError(null);
    setMicState("off");
  }, [setTurnState]);

  const stop = useCallback(() => {
    speechGeneration.current += 1;
    disposeAudio();
    setIxiState("idle");
    setIxiError(null);
  }, [disposeAudio]);

  /** Проиграть готовый фрагмент и дождаться его конца. */
  const playBuffer = useCallback(
    (context: AudioContext, analyser: AnalyserNode, buffer: AudioBuffer) =>
      new Promise<void>((resolve) => {
        const source = context.createBufferSource();
        source.buffer = buffer;
        source.connect(analyser);
        bufferSourceRef.current = source;
        source.onended = () => {
          if (bufferSourceRef.current === source) {
            bufferSourceRef.current = null;
          }
          resolve();
        };
        source.start();
      }),
    [],
  );

  const speak = useCallback(
    async (text: string) => {
      if (!speakEnabledRef.current) {
        return;
      }
      const clean = text.trim();
      if (!clean) {
        return;
      }

      const generation = speechGeneration.current + 1;
      speechGeneration.current = generation;
      disposeAudio();
      setIxiError(null);
      setIxiState("synthesizing");

      const phrases = speechPhrases(clean);
      try {
        const context = await getContext();
        if (generation !== speechGeneration.current) {
          return;
        }
        const analyser = context.createAnalyser();
        analyser.fftSize = 1024;
        analyser.smoothingTimeConstant = 0.72;
        analyser.connect(context.destination);
        setIxiAnalyser(analyser);

        // Ответ синтезируется по фразам: следующая готовится, пока звучит
        // текущая. Первый звук появляется после готовности первой фразы, а не
        // после всего ответа — синтез идёт втрое медленнее реального времени.
        let pending: ReturnType<typeof bridge.synthesizeSpeech> | null = null;
        for (let index = 0; index < phrases.length; index += 1) {
          const phrase = phrases[index];
          if (!phrase) {
            continue;
          }
          const current = pending ?? bridge.synthesizeSpeech(phrase);
          const next = phrases[index + 1];
          pending = next ? bridge.synthesizeSpeech(next) : null;
          const speech = await current;
          if (generation !== speechGeneration.current) {
            return;
          }
          const bytes = base64ToBytes(speech.wavBase64);
          const buffer = await context.decodeAudioData(bytes.buffer);
          if (generation !== speechGeneration.current) {
            return;
          }
          setIxiState("speaking");
          await playBuffer(context, analyser, buffer);
        }
        if (generation === speechGeneration.current) {
          disposeAudio();
          setIxiState("idle");
        }
      } catch (error) {
        if (generation !== speechGeneration.current) {
          return;
        }
        disposeAudio();
        setIxiState("error");
        setIxiError(
          error instanceof Error ? error.message : "Озвучка недоступна",
        );
      }
    },
    [disposeAudio, getContext, playBuffer],
  );

  const toggleSpeak = useCallback(() => {
    const next = !speakEnabledRef.current;
    speakEnabledRef.current = next;
    setSpeakEnabled(next);
    if (!next) {
      stop();
    } else {
      void getContext().catch(() => undefined);
    }
  }, [getContext, stop]);

  const toggleConversation = useCallback(() => {
    if (conversationRef.current) {
      conversationRef.current = false;
      setConversation(false);
      setTurnState("idle");
      vadRef.current = freshVad();
      setAsrError(null);
      stop();
      return;
    }
    setAsrError(null);
    // Диалог — это голос в обе стороны: включаем и озвучку ответов.
    speakEnabledRef.current = true;
    setSpeakEnabled(true);
    conversationRef.current = true;
    setConversation(true);
    setTurnState("listening");
    vadRef.current = freshVad();
    void getContext().catch(() => undefined);
    // Диалог невозможен без голоса: греем TTS сразу, иначе первый ответ
    // ждёт холодную загрузку модели (8–28 с) поверх синтеза.
    void bridge.warmVoice().catch(() => undefined);
    if (!micStreamRef.current) {
      void enableMic();
    }
  }, [enableMic, getContext, setTurnState, stop]);

  const setUtteranceHandler = useCallback(
    (handler: ((text: string, answer?: string) => Promise<void>) | null) => {
      handlerRef.current = handler;
    },
    [],
  );

  // Микрофон мог не открыться (нет разрешения) — диалог не должен выглядеть
  // работающим. Возвращаем переключатель в честное «выключено».
  useEffect(() => {
    if (conversation && micState === "error") {
      conversationRef.current = false;
      setConversation(false);
      setTurnState("error");
    }
  }, [conversation, micState, setTurnState]);

  return {
    micState,
    micError,
    ixiState,
    ixiError,
    speakEnabled,
    micAnalyser,
    ixiAnalyser,
    conversation,
    turn,
    heard,
    asrError,
    enableMic,
    disableMic,
    toggleSpeak,
    toggleConversation,
    setUtteranceHandler,
    speak,
    stop,
  };
}

/** Пересэмплировать записанные блоки в PCM16 моно 16 кГц. */
async function resampleToPcm16k(
  chunks: Float32Array[],
  sampleRate: number,
): Promise<Int16Array> {
  const total = chunks.reduce((sum, chunk) => sum + chunk.length, 0);
  const samples = new Float32Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    samples.set(chunk, offset);
    offset += chunk.length;
  }
  if (sampleRate === 16_000) {
    return floatToPcm16(samples);
  }
  const outputLength = Math.max(1, Math.floor((total * 16_000) / sampleRate));
  const context = new OfflineAudioContext(1, outputLength, 16_000);
  const buffer = context.createBuffer(1, total, sampleRate);
  buffer.copyToChannel(samples, 0);
  const source = context.createBufferSource();
  source.buffer = buffer;
  source.connect(context.destination);
  source.start();
  const rendered = await context.startRendering();
  return floatToPcm16(rendered.getChannelData(0));
}

function floatToPcm16(samples: Float32Array): Int16Array {
  const pcm = new Int16Array(samples.length);
  for (let index = 0; index < samples.length; index += 1) {
    const value = Math.max(-1, Math.min(1, samples[index] ?? 0));
    pcm[index] = value < 0 ? value * 0x8000 : value * 0x7fff;
  }
  return pcm;
}

function bytesToBase64(pcm: Int16Array): string {
  const bytes = new Uint8Array(pcm.buffer, pcm.byteOffset, pcm.byteLength);
  let binary = "";
  const block = 0x8000;
  for (let index = 0; index < bytes.length; index += block) {
    binary += String.fromCharCode(
      ...Array.from(bytes.subarray(index, index + block)),
    );
  }
  return btoa(binary);
}

/** Фразы для инкрементального синтеза: первый звук появляется раньше.
 *
 * Делим по концам предложений; слишком длинное предложение — по запятым,
 * иначе первый фрагмент синтезируется почти столько же, сколько весь ответ.
 */
export function speechPhrases(text: string): string[] {
  const sentences = text
    .replace(/\s+/g, " ")
    .split(/(?<=[.!?…])\s+/)
    .map((part) => part.trim())
    .filter(Boolean);
  const phrases: string[] = [];
  for (const sentence of sentences) {
    if (sentence.length <= 90) {
      phrases.push(sentence);
      continue;
    }
    let current = "";
    for (const piece of sentence.split(/(?<=,)\s+/)) {
      if (current && current.length + 1 + piece.length > 90) {
        phrases.push(current.trim());
        current = piece;
      } else {
        current = current ? `${current} ${piece}` : piece;
      }
    }
    if (current.trim()) {
      phrases.push(current.trim());
    }
  }
  return phrases.length > 0 ? phrases : [text];
}

function base64ToBytes(input: string): Uint8Array<ArrayBuffer> {
  const binary = atob(input);
  const buffer = new ArrayBuffer(binary.length);
  const bytes = new Uint8Array(buffer);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes;
}
