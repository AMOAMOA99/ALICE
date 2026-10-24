# coding=utf-8
"""Живой вход голосового диалога: WAV → Vosk (ASR) → транскрипт.

Прогоняет `asr_worker.py` на реальном WAV, читает распознанный текст и
возвращает его как «реплику пользователя». Это входная половина диалога;
выходная (TTS-ответ) измеряется отдельно.

    python -X utf8 services/voice/measure_dialog_input.py
    python -X utf8 services/voice/measure_dialog_input.py --wav path.wav --json
"""
from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKER = ROOT / "services" / "voice" / "asr_worker.py"
DEFAULT_WAV = ROOT / "docs/audit/voice/qwen3-ru.wav"

PY = Path(sys.executable)


def pcm16_mono16k(path: Path) -> bytes:
    import wave

    import numpy as np

    with wave.open(str(path), "rb") as w:
        params = w.getparams()
        raw = w.readframes(params.nframes)
    samples = np.frombuffer(raw, dtype=np.int16).astype(np.float32)
    if params.nchannels > 1:
        samples = samples.reshape(-1, params.nchannels).mean(axis=1)
    if params.framerate != 16000:
        samples = resample(samples, params.framerate, 16000)
    return samples.astype(np.int16).tobytes()


def resample(samples, from_rate: int, to_rate: int):
    """Ресемплинг с антиалиасингом: polyphase, иначе линейная интерполяция."""
    import math

    import numpy as np

    try:
        from scipy.signal import resample_poly

        divisor = math.gcd(int(from_rate), int(to_rate))
        return resample_poly(samples, to_rate // divisor, from_rate // divisor).astype(
            np.float32
        )
    except ImportError:
        n_out = int(len(samples) * to_rate / from_rate)
        x_old = np.linspace(0, 1, len(samples))
        x_new = np.linspace(0, 1, n_out)
        return np.interp(x_new, x_old, samples).astype(np.float32)


def recognise(wav: Path) -> dict:
    pcm = pcm16_mono16k(wav)
    vosk_root = Path(os.environ["LOCALAPPDATA"]) / "ALICE/runtime/vosk"
    model = vosk_root / "vosk-model-small-ru-0.22"
    lib = vosk_root / "wheel/vosk"

    started = time.perf_counter()
    p = subprocess.Popen(
        [
            str(PY),
            "-u",
            str(WORKER),
            "--lib",
            str(lib),
            "--model",
            str(model),
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env={**os.environ, "PYTHONIOENCODING": "utf-8", "PYTHONUTF8": "1"},
    )

    transcript = None
    ready_at = None
    parts: list[str] = []
    events = 0

    # Запись PCM — в отдельном потоке: воркер одновременно пишет частичные
    # результаты в stdout. Если писать из основного потока, переполнится
    # pipe и обе стороны встанут (взаимная блокировка).
    def pump() -> None:
        try:
            p.stdin.write(pcm)
        finally:
            try:
                p.stdin.close()
            except OSError:
                pass

    writer = threading.Thread(target=pump, daemon=True)

    for raw in p.stdout:
        line = raw.strip()
        if not line:
            continue
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        events += 1
        kind = event.get("type")
        if kind == "ready" and ready_at is None:
            ready_at = time.perf_counter()
            writer.start()
        elif kind == "partial":
            text = (event.get("text") or "").strip()
            if text:
                parts.append(text)
        elif kind in ("final", "result"):
            text = (event.get("text") or event.get("result") or "").strip()
            if text:
                parts.append(text)
        elif kind == "done":
            break
        elif kind == "error":
            p.wait(timeout=10)
            raise SystemExit(f"ASR worker: {event.get('message')}")
    p.wait(timeout=30)
    writer.join(timeout=5)
    done_at = time.perf_counter()

    stderr = p.stderr.read().decode("utf-8", "replace").strip()
    if parts:
        transcript = " ".join(parts).strip()

    return {
        "source_wav": str(wav),
        "asr_transcript": transcript,
        "asr_ready": transcript is not None,
        "events": events,
        "ready_ms": None if ready_at is None else round((ready_at - started) * 1000, 1),
        "total_ms": round((done_at - started) * 1000, 1),
        "exit_code": p.returncode,
        "stderr": stderr[-400:] or None,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--wav", type=Path, default=DEFAULT_WAV)
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()

    if not WORKER.is_file():
        print("asr_worker не найден:", WORKER)
        return 2
    if not args.wav.is_file():
        print("WAV не найден:", args.wav)
        return 2

    result = recognise(args.wav)
    if args.json:
        print(json.dumps(result, ensure_ascii=False))
    else:
        print(f"вход: {result['source_wav']}")
        print(f"распознано: {result['asr_transcript']!r}")
        print(f"готовность модели: {result['ready_ms']} мс")
        print(f"всего: {result['total_ms']} мс")
    return 0 if result["asr_ready"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
