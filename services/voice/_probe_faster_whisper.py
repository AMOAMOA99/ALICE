# coding=utf-8
"""Помощник для bench_stt_faster_whisper.py: прогон faster-whisper."""
from __future__ import annotations

import json
import os
import time
from pathlib import Path

WAV = Path(os.environ["FWM_WAV"])
model_name = os.environ.get("FWM_MODEL", "small")
device = os.environ.get("FWM_DEVICE", "cpu")

import wave  # noqa: E402
import numpy as np  # noqa: E402
from faster_whisper import WhisperModel  # noqa: E402

with wave.open(str(WAV), "rb") as w:
    rate = w.getframerate()
    ch = w.getnchannels()
    raw = w.readframes(w.getnframes())
samples = np.frombuffer(raw, dtype=np.int16).astype(np.float32) / 32768.0
if ch > 1:
    samples = samples.reshape(-1, ch).mean(axis=1)
if rate != 16000:
    from scipy.signal import resample_poly
    import math
    g = math.gcd(rate, 16000)
    samples = resample_poly(samples, 16000 // g, rate // g).astype(np.float32)
audio_array = samples.astype(np.float32)

started = time.perf_counter()
model = WhisperModel(model_name, device=device, compute_type="int8")
load_ms = (time.perf_counter() - started) * 1000

started = time.perf_counter()
segments, info = model.transcribe(audio_array, language="ru", beam_size=5)
text = " ".join(seg.text.strip() for seg in segments).strip()
transcribe_ms = (time.perf_counter() - started) * 1000

print(
    json.dumps({
        "engine": "faster-whisper",
        "model": model_name,
        "device": device,
        "load_ms": round(load_ms, 1),
        "transcribe_ms": round(transcribe_ms, 1),
        "text": text,
        "duration_ms": round(info.duration * 1000, 1),
    }),
    flush=True,
)
