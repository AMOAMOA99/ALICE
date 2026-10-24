import {
  MessagesSquare,
  Mic,
  MicOff,
  Square,
  Volume2,
  VolumeX,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { VoiceController } from "../hooks/useVoice";

type Source = "idle" | "user" | "alice";
type Tone = Source | "error";

interface VoiceEqualizerProps {
  voice: VoiceController;
  compact?: boolean;
}

/**
 * Эквалайзер под командной строкой.
 *
 * Полосы строятся по реальному спектру: cyan — микрофон пользователя,
 * violet — воспроизводимый WAV A.L.I.C.E. В тишине остаётся спокойная
 * декоративная линия, а не «танец под музыку», которого нет.
 */
export function VoiceEqualizer({ voice, compact = false }: VoiceEqualizerProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [source, setSource] = useState<Source>("idle");
  const sourceRef = useRef<Source>("idle");

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const context = canvas.getContext("2d");
    if (!context) {
      return;
    }

    const micAnalyser = voice.micAnalyser;
    const aliceAnalyser = voice.aliceAnalyser;
    const micTime: Uint8Array<ArrayBuffer> | null = micAnalyser
      ? new Uint8Array(new ArrayBuffer(micAnalyser.fftSize))
      : null;
    const aliceTime: Uint8Array<ArrayBuffer> | null = aliceAnalyser
      ? new Uint8Array(new ArrayBuffer(aliceAnalyser.fftSize))
      : null;
    const micFrequency: Uint8Array<ArrayBuffer> | null = micAnalyser
      ? new Uint8Array(new ArrayBuffer(micAnalyser.frequencyBinCount))
      : null;
    const aliceFrequency: Uint8Array<ArrayBuffer> | null = aliceAnalyser
      ? new Uint8Array(new ArrayBuffer(aliceAnalyser.frequencyBinCount))
      : null;

    let width = 1;
    let height = 1;
    let frame = 0;

    const resize = () => {
      const rect = canvas.getBoundingClientRect();
      const ratio = Math.min(window.devicePixelRatio || 1, 2);
      width = Math.max(1, Math.round(rect.width));
      height = Math.max(1, Math.round(rect.height));
      canvas.width = Math.max(1, Math.round(width * ratio));
      canvas.height = Math.max(1, Math.round(height * ratio));
      context.setTransform(ratio, 0, 0, ratio, 0, 0);
    };
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(canvas);

    const bars = 44;
    const gap = 3;

    const draw = (now: number) => {
      const micLevel = rms(micAnalyser, micTime);
      const aliceLevel = rms(aliceAnalyser, aliceTime);

      let next: Source = "idle";
      if (aliceAnalyser && aliceLevel > 0.012) {
        next = "alice";
      } else if (micAnalyser && micLevel > 0.012) {
        next = "user";
      } else if (sourceRef.current === "alice" && aliceLevel > 0.005) {
        next = "alice";
      } else if (sourceRef.current === "user" && micLevel > 0.005) {
        next = "user";
      }
      if (next !== sourceRef.current) {
        sourceRef.current = next;
        setSource(next);
      }

      context.clearRect(0, 0, width, height);
      const barWidth = Math.max(2, (width - gap * (bars - 1)) / bars);
      const mid = height / 2;
      const data = next === "alice" ? aliceFrequency : micFrequency;
      const gradient = context.createLinearGradient(0, 0, 0, height);
      if (next === "user") {
        gradient.addColorStop(0, "#67e8f9");
        gradient.addColorStop(0.55, "#38bdf8");
        gradient.addColorStop(1, "#0ea5e9");
      } else if (next === "alice") {
        gradient.addColorStop(0, "#ddd6fe");
        gradient.addColorStop(0.5, "#a78bfa");
        gradient.addColorStop(1, "#7c3aed");
      }

      for (let index = 0; index < bars; index += 1) {
        let magnitude: number;
        if (next === "idle" || !data) {
          magnitude = 0.045 + 0.028 * Math.sin(now / 760 + index * 0.55);
        } else {
          magnitude = spectrumValue(data, index, bars);
        }
        const level = Math.max(0.025, Math.min(1, magnitude * 1.35));
        const barHeight = Math.max(2.5, level * (height - 8));
        const x = index * (barWidth + gap);
        const y = mid - barHeight / 2;
        context.fillStyle =
          next === "idle" ? "rgba(196, 181, 253, 0.15)" : gradient;
        context.beginPath();
        if (typeof context.roundRect === "function") {
          context.roundRect(x, y, barWidth, barHeight, barWidth / 2);
        } else {
          context.rect(x, y, barWidth, barHeight);
        }
        context.fill();
      }

      frame = requestAnimationFrame(draw);
    };

    frame = requestAnimationFrame(draw);
    return () => {
      cancelAnimationFrame(frame);
      observer.disconnect();
    };
  }, [voice.micAnalyser, voice.aliceAnalyser]);

  const tone = resolveTone(voice, source);
  const label = resolveLabel(voice, source);
  const detail = resolveDetail(voice, source);
  const busy =
    voice.aliceState === "synthesizing" || voice.aliceState === "speaking";
  const micOn = voice.micState === "on";
  const micBusy = voice.micState === "connecting";

  return (
    <section
      className={`voicebar voicebar--${tone}${compact ? " voicebar--compact" : ""}`}
      aria-label="Голосовая активность"
    >
      <div className="voicebar__status">
        <span className={`voicebar__dot voicebar__dot--${tone}`} aria-hidden="true" />
        <div className="voicebar__text">
          <strong>{label}</strong>
          <span title={detail}>{detail}</span>
        </div>
      </div>

      <canvas
        ref={canvasRef}
        className="voicebar__canvas"
        aria-hidden="true"
        title="Реальный уровень микрофона и синтеза речи"
      />

      <div className="voicebar__actions">
        <button
          type="button"
          className={`voicebar__btn${voice.conversation ? " voicebar__btn--on" : ""}`}
          aria-pressed={voice.conversation}
          aria-label={
            voice.conversation
              ? "Выключить голосовой диалог"
              : "Включить голосовой диалог"
          }
          title={
            voice.conversation
              ? "Голосовой диалог: слушаю вас, ответы озвучиваются"
              : "Голосовой диалог: речь → распознавание → ответ → озвучка"
          }
          onClick={voice.toggleConversation}
        >
          <MessagesSquare size={14} />
        </button>

        <button
          type="button"
          className={`voicebar__btn${micOn ? " voicebar__btn--on" : ""}`}
          aria-pressed={micOn}
          aria-label={micOn ? "Выключить микрофон" : "Включить микрофон"}
          title={
            micOn
              ? "Выключить микрофон"
              : voice.micState === "error"
                ? "Повторить доступ к микрофону"
                : "Включить микрофон (разрешение запросит Windows)"
          }
          disabled={micBusy}
          onClick={() => {
            if (!voice.conversation) {
              // Микрофон — часть диалога: включение «микрофона» при выключенном
              // диалоге должно запускать весь диалог, а не молча открывать поток.
              voice.toggleConversation();
            } else if (micOn) {
              voice.disableMic();
            } else {
              void voice.enableMic();
            }
          }}
        >
          {micOn ? <Mic size={14} /> : <MicOff size={14} />}
        </button>

        <button
          type="button"
          className={`voicebar__btn${voice.speakEnabled ? " voicebar__btn--on" : ""}`}
          aria-pressed={voice.speakEnabled}
          aria-label={
            voice.speakEnabled ? "Выключить озвучку ответов" : "Озвучивать ответы"
          }
          title={
            voice.speakEnabled
              ? "Озвучка ответов включена (Qwen3-TTS Base)"
              : "Озвучивать ответы голосом A.L.I.C.E."
          }
          onClick={voice.toggleSpeak}
        >
          {voice.speakEnabled ? <Volume2 size={14} /> : <VolumeX size={14} />}
        </button>

        {busy ? (
          <button
            type="button"
            className="voicebar__btn voicebar__btn--stop"
            aria-label="Остановить озвучку"
            title="Остановить озвучку"
            onClick={voice.stop}
          >
            <Square size={12} />
          </button>
        ) : null}
      </div>
    </section>
  );
}

function resolveTone(voice: VoiceController, source: Source): Tone {
  if (voice.aliceState === "synthesizing" || voice.aliceState === "speaking") {
    return "alice";
  }
  if (source === "alice") {
    return "alice";
  }
  if (voice.aliceState === "error" || voice.micState === "error") {
    return "error";
  }
  return source;
}

function resolveLabel(voice: VoiceController, source: Source): string {
  if (voice.conversation) {
    if (voice.turn === "transcribing") {
      return "Распознавание";
    }
    if (voice.turn === "thinking") {
      return "A.L.I.C.E.";
    }
    if (voice.turn === "speaking") {
      return "A.L.I.C.E.";
    }
    if (voice.turn === "listening") {
      return voice.heard ? "Вы" : "Диалог";
    }
  }
  if (voice.aliceState === "synthesizing") {
    return "A.L.I.C.E.";
  }
  if (voice.aliceState === "speaking" || source === "alice") {
    return "A.L.I.C.E.";
  }
  if (voice.aliceState === "error") {
    return "Голос A.L.I.C.E.";
  }
  if (voice.micState === "error") {
    return "Микрофон";
  }
  if (source === "user") {
    return "Вы";
  }
  return "Тишина";
}

function resolveDetail(voice: VoiceController, source: Source): string {
  if (voice.conversation) {
    switch (voice.turn) {
      case "transcribing":
        return "распознаю речь…";
      case "thinking":
        return voice.aliceState === "synthesizing"
          ? "готовит голос…"
          : "формирую ответ…";
      case "speaking":
        return "говорит — можно перебить";
      case "listening":
        return voice.asrError ?? "слушаю вас";
      default:
        break;
    }
  }
  if (voice.aliceState === "synthesizing") {
    return "готовит голос…";
  }
  if (voice.aliceState === "speaking" || source === "alice") {
    return "говорит";
  }
  if (voice.aliceState === "error") {
    return voice.aliceError ?? "озвучка недоступна";
  }
  if (voice.micState === "error") {
    return voice.micError ?? "нет доступа к микрофону";
  }
  if (voice.micState === "connecting") {
    return "запрашиваю доступ…";
  }
  if (source === "user") {
    return "микрофон активен";
  }
  if (voice.micState === "on") {
    return "микрофон слушает";
  }
  return voice.speakEnabled
    ? "микрофон выключен · ответы озвучиваются"
    : "микрофон выключен · озвучка выключена";
}

function rms(
  analyser: AnalyserNode | null,
  data: Uint8Array<ArrayBuffer> | null,
): number {
  if (!analyser || !data) {
    return 0;
  }
  analyser.getByteTimeDomainData(data);
  let sum = 0;
  for (let index = 0; index < data.length; index += 1) {
    const value = ((data[index] ?? 128) - 128) / 128;
    sum += value * value;
  }
  return Math.sqrt(sum / data.length);
}

function spectrumValue(
  data: Uint8Array<ArrayBuffer>,
  index: number,
  bars: number,
): number {
  const ratioStart = index / bars;
  const ratioEnd = (index + 1) / bars;
  const start = Math.floor(Math.pow(ratioStart, 1.8) * data.length * 0.72);
  const end = Math.max(
    start + 1,
    Math.floor(Math.pow(ratioEnd, 1.8) * data.length * 0.72),
  );
  let sum = 0;
  for (let bin = start; bin < end && bin < data.length; bin += 1) {
    sum += data[bin] ?? 0;
  }
  return sum / Math.max(1, end - start) / 255;
}
