# coding=utf-8
"""Сравнение голоса: библиотечный путь против быстрого цикла.

Одна фраза синтезируется двумя путями с одинаковым сидом. Сохраняются обе WAV
для прослушивания и считается суммарный модуль разницы (после синхронизации по
первому сэмплу). Референс-промпт (он несёт тембр) проверяется на идентичность:
он строится до цикла генерации и не зависит от пути исполнения.

Запуск:
    python -X utf8 services/voice/compare_voice_paths.py
"""
from __future__ import annotations

import json
import os
import sys
from pathlib import Path

import numpy as np
import torch

sys.path.insert(0, str(Path(__file__).resolve().parent))

LOCAL = Path(os.environ["LOCALAPPDATA"])
MODEL_DIR = LOCAL / "ALICE" / "runtime" / "qwen3tts" / "Qwen3-TTS-12Hz-1.7B-Base"
REFERENCE = LOCAL / "ALICE" / "runtime" / "qwen3tts" / "voice-clone" / "reference.wav"
TEXT = "Сейчас 02:14. Проверяю системы."
OUT = Path(os.environ.get("ALICE_VOICE_COMPARE_OUT", Path.cwd() / "voice_compare"))

from qwen_tts import Qwen3TTSModel  # noqa: E402

model = Qwen3TTSModel.from_pretrained(
    str(MODEL_DIR), device_map="cuda:0", dtype=torch.bfloat16,
    attn_implementation="sdpa", local_files_only=True,
)
ref_text = REFERENCE.with_name("reference.txt").read_text(encoding="utf-8").strip()
prompt_items = model.create_voice_clone_prompt(
    ref_audio=str(REFERENCE), ref_text=ref_text, x_vector_only_mode=False
)
talker = model.model.talker
inner = model.model


def synth_with(seed: int) -> np.ndarray:
    torch.manual_seed(seed)
    wavs, sr = model.generate_voice_clone(
        text=TEXT,
        language="Russian",
        voice_clone_prompt=prompt_items,
        non_streaming_mode=True,
        do_sample=True,
        temperature=0.7,
        max_new_tokens=2048,
    )
    return np.asarray(wavs[0], dtype=np.float32).reshape(-1), sr


# Библиотечный путь: пока быстрый цикл не установлен, `talker.generate` — это
# оригинальная генерация. Синтез идёт до любой установки.
wav_lib, sr = synth_with(1234)

# Быстрый цикл: переподмена на фаст-генерацию.
import qwen3tts_fast  # noqa: E402

qwen3tts_fast.warmup(talker)
qwen3tts_fast.install(talker)
wav_fast, sr2 = synth_with(1234)
assert sr == sr2

OUT.mkdir(parents=True, exist_ok=True)
import soundfile as sf  # noqa: PLC0415

sf.write(str(OUT / "library.wav"), wav_lib, sr, subtype="PCM_16")
sf.write(str(OUT / "fast.wav"), wav_fast, sr, subtype="PCM_16")

# Суммарный модуль разницы после синхронизации по началу.
n = min(wav_lib.size, wav_fast.size)
n = int(n / sr) * sr
diff = np.abs(wav_lib[:n] - wav_fast[:n]).sum()
energy = np.abs(wav_lib[:n]).sum()
print(
    json.dumps(
        {
            "size_sec": round(n / sr, 2),
            "library_duration_sec": round(wav_lib.size / sr, 2),
            "fast_duration_sec": round(wav_fast.size / sr, 2),
            "l1_diff_fraction_of_energy": round(float(diff / max(1e-9, energy)), 4),
            "same_sr": sr,
        },
        ensure_ascii=False,
    ),
    flush=True,
)
print(f"wav: {OUT / 'library.wav'} и {OUT / 'fast.wav'}", flush=True)
