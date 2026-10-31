"""Бенчмарк faster-whisper (гейт D5): RTF и текст на тестовой записи.

Запуск:
    runtime/venv/Scripts/python.exe scripts/bench_faster_whisper.py [wav] [--models tiny,base,small]

Печатает для каждой модели: длительность аудио, время распознавания,
RTF (аудио/время), число сегментов и текст. Модели качаются из Hugging Face
при первом запуске и кэшируются в %LOCALAPPDATA%.
"""

from __future__ import annotations

import argparse
import sys
import time
import wave
from pathlib import Path


def audio_duration(path: Path) -> float:
    with wave.open(str(path), "rb") as handle:
        return handle.getnframes() / float(handle.getframerate())


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "wav",
        nargs="?",
        default="docs/audit/voice/qwen3-ru.wav",
        help="тестовая запись (по умолчанию русская TTS-запись аудита)",
    )
    parser.add_argument(
        "--models",
        default="base,small",
        help="модели через запятую (tiny, base, small)",
    )
    parser.add_argument(
        "--compute",
        default="int8",
        help="тип вычислений (int8 на CPU, float16 на GPU)",
    )
    arguments = parser.parse_args()

    try:
        from faster_whisper import WhisperModel
    except ImportError:
        print("faster-whisper не установлен: runtime/venv/Scripts/pip install faster-whisper")
        return 2

    path = Path(arguments.wav)
    if not path.is_file():
        print(f"нет файла: {path}")
        return 2

    duration = audio_duration(path)
    print(f"аудио: {path} ({duration:.1f} с, compute={arguments.compute})")

    failures: list[str] = []
    for name in arguments.models.split(","):
        name = name.strip()
        if not name:
            continue
        started = time.perf_counter()
        try:
            model = WhisperModel(name, device="cpu", compute_type=arguments.compute)
        except Exception as error:  # noqa: BLE001 - отчёт по каждой модели отдельно
            failures.append(f"{name}: {error}")
            continue
        load_seconds = time.perf_counter() - started

        started = time.perf_counter()
        segments, info = model.transcribe(str(path), language="ru", vad_filter=False)
        parts = [segment.text.strip() for segment in segments]
        took = time.perf_counter() - started
        text = " ".join(part for part in parts if part)

        rtf = duration / took if took > 0 else 0.0
        print(f"\n[{name}] загрузка {load_seconds:.1f} с, распознавание {took:.1f} с, "
              f"RTF={rtf:.2f}x ({'быстрее реального времени' if rtf >= 1 else 'медленнее реального времени'})")
        print(f"[{name}] сегментов: {len(parts)}")
        print(f"[{name}] текст: {text[:400]}")

    for failure in failures:
        print(f"ошибка: {failure}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
