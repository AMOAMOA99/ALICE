import { useCallback, useEffect, useRef, useState } from "react";
import { bridge } from "../lib/bridge";

export type MicState = "off" | "connecting" | "on" | "error";
export type AliceState = "idle" | "synthesizing" | "speaking" | "error";

export interface VoiceController {
  micState: MicState;
  micError: string | null;
  aliceState: AliceState;
  aliceError: string | null;
  speakEnabled: boolean;
  micAnalyser: AnalyserNode | null;
  aliceAnalyser: AnalyserNode | null;
  enableMic: () => Promise<void>;
  disableMic: () => void;
  toggleSpeak: () => void;
  speak: (text: string) => Promise<void>;
  stop: () => void;
}

/**
 * Голосовой контур Command Center.
 *
 * Микрофон — реальный поток Web Audio (пользователь явно включает его).
 * A.L.I.C.E. — настоящий WAV из Qwen3-TTS, который приходит из Rust и
 * проигрывается через Web Audio. Эквалайзер получает два анализатора и
 * реагирует только на фактический звук: имитации по таймеру нет.
 */
export function useVoice(autoSpeak: boolean | null): VoiceController {
  const [micState, setMicState] = useState<MicState>("off");
  const [micError, setMicError] = useState<string | null>(null);
  const [aliceState, setAliceState] = useState<AliceState>("idle");
  const [aliceError, setAliceError] = useState<string | null>(null);
  const [speakEnabled, setSpeakEnabled] = useState(false);
  const [micAnalyser, setMicAnalyser] = useState<AnalyserNode | null>(null);
  const [aliceAnalyser, setAliceAnalyser] = useState<AnalyserNode | null>(null);

  const contextRef = useRef<AudioContext | null>(null);
  const micStreamRef = useRef<MediaStream | null>(null);
  const micSourceRef = useRef<MediaStreamAudioSourceNode | null>(null);
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const audioUrlRef = useRef<string | null>(null);
  const audioSourceRef = useRef<MediaElementAudioSourceNode | null>(null);
  const speechGeneration = useRef(0);
  const speakEnabledRef = useRef(false);
  const defaultApplied = useRef(false);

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
    const audio = audioRef.current;
    if (audio) {
      audio.onended = null;
      audio.onerror = null;
      audio.pause();
      audio.removeAttribute("src");
      audio.load();
    }
    if (audioUrlRef.current) {
      URL.revokeObjectURL(audioUrlRef.current);
      audioUrlRef.current = null;
    }
    if (audioSourceRef.current) {
      try {
        audioSourceRef.current.disconnect();
      } catch {
        // Узел мог быть уже отключён — это не ошибка.
      }
      audioSourceRef.current = null;
    }
    audioRef.current = null;
    setAliceAnalyser(null);
  }, []);

  useEffect(() => {
    return () => {
      speechGeneration.current += 1;
      const stream = micStreamRef.current;
      if (stream) {
        stream.getTracks().forEach((track) => track.stop());
      }
      micSourceRef.current?.disconnect();
      const audio = audioRef.current;
      if (audio) {
        audio.pause();
        audio.removeAttribute("src");
      }
      if (audioUrlRef.current) {
        URL.revokeObjectURL(audioUrlRef.current);
      }
      audioSourceRef.current?.disconnect();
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

      micStreamRef.current = stream;
      micSourceRef.current = source;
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
  }, [micState, getContext]);

  const disableMic = useCallback(() => {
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
  }, []);

  const stop = useCallback(() => {
    speechGeneration.current += 1;
    disposeAudio();
    setAliceState("idle");
    setAliceError(null);
  }, [disposeAudio]);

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
      setAliceError(null);
      setAliceState("synthesizing");

      try {
        const speech = await bridge.synthesizeSpeech(clean);
        if (generation !== speechGeneration.current) {
          return;
        }

        const bytes = base64ToBytes(speech.wavBase64);
        const url = URL.createObjectURL(new Blob([bytes], { type: "audio/wav" }));
        const audio = new Audio(url);
        audio.preload = "auto";
        audioRef.current = audio;
        audioUrlRef.current = url;

        const context = await getContext();
        if (generation !== speechGeneration.current) {
          URL.revokeObjectURL(url);
          audioUrlRef.current = null;
          return;
        }
        const source = context.createMediaElementSource(audio);
        const analyser = context.createAnalyser();
        analyser.fftSize = 1024;
        analyser.smoothingTimeConstant = 0.72;
        source.connect(analyser);
        analyser.connect(context.destination);
        audioSourceRef.current = source;
        setAliceAnalyser(analyser);

        audio.onended = () => {
          if (generation !== speechGeneration.current) {
            return;
          }
          disposeAudio();
          setAliceState("idle");
        };
        audio.onerror = () => {
          if (generation !== speechGeneration.current) {
            return;
          }
          disposeAudio();
          setAliceState("error");
          setAliceError("WAV получен, но воспроизведение не удалось");
        };

        setAliceState("speaking");
        await audio.play();
      } catch (error) {
        if (generation !== speechGeneration.current) {
          return;
        }
        disposeAudio();
        setAliceState("error");
        setAliceError(
          error instanceof Error ? error.message : "Озвучка недоступна",
        );
      }
    },
    [disposeAudio, getContext],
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

  return {
    micState,
    micError,
    aliceState,
    aliceError,
    speakEnabled,
    micAnalyser,
    aliceAnalyser,
    enableMic,
    disableMic,
    toggleSpeak,
    speak,
    stop,
  };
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
