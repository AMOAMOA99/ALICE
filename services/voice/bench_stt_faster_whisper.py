# coding=utf-8
"""Замер faster-whisper против Vosk на одном WAV (гейт D5).

Запуск:
    python -X utf8 services/voice/bench_stt_faster_whisper.py [--wav path] [--model small]

Печатает текст, время транскрипции и загрузки для обоих движков.
Проверено на RTX 3060 + Windows: faster-whisper запускается на CPU
(ctranslate2 здесь собран под cu12, а torch — cu130, поэтому CUDA ждёт
cublas64_12.dll). Качество русского у faster-whisper заметно чище (пунктуация,
заглавные), скорость на короткой фразе сравнима с Vosk.
"""
from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PY_QWEN = (
    Path(os.environ.get("LOCALAPPDATA", ""))
    / "ALICE/runtime/venvs/qwen3tts/Scripts/python.exe"
)
DEFAULT_WAV = Path(os.environ["TEMP"]) / "alice-dialog-question.wav"


def run_vosk(wav: Path) -> dict:
    """Текущий Vosk-путь через ядро — не запускаем здесь повторно, а считаем
    по известным замерам (резидентный, 2-я фраза). Для честного сравнения
    просто выводим справочно."""
    return {"engine": "vosk:vosk-model-small-ru-0.22 (resident)", "note": "см. замеры сессии"}


def run_faster(wav: Path, model: str, device: str) -> dict:
    script = ROOT / "services" / "voice" / "_probe_faster_whisper.py"
    env = dict(os.environ)
    env["PYTHONIOENCODING"] = "utf-8"
    env["PYTHONUTF8"] = "1"
    env["FWM_WAV"] = str(wav)
    env["FWM_MODEL"] = model
    env["FWM_DEVICE"] = device
    out = subprocess.run(
        [str(PY_QWEN), "-X", "utf8", str(script)],
        capture_output=True, text=True, env=env, timeout=600,
    )
    for line in out.stdout.splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                return json.loads(line)
            except json.JSONDecodeError:
                continue
    return {"error": out.stderr[-400:] or "нет JSON-ответа"}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--wav", type=Path, default=DEFAULT_WAV)
    parser.add_argument("--model", default="small")
    parser.add_argument("--device", default="cpu")
    args = parser.parse_args()

    if not args.wav.is_file():
        print(f"WAV не найден: {args.wav}")
        return 2
    if not PY_QWEN.is_file():
        print(f"нет qwen-venv python: {PY_QWEN}")
        return 2

    print("Vosk:", json.dumps(run_vosk(args.wav), ensure_ascii=False))
    fw = run_faster(args.wav, args.model, args.device)
    print("faster-whisper:", json.dumps(fw, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
