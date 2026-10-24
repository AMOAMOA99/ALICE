#!/usr/bin/env python3
"""ASR-воркер ALICE: Vosk + локальная модель, поток PCM через stdin.

Зачем отдельный процесс: распознавание — это ИИ-интеграция, а по архитектуре
ALICE (гибридное ядро) такие компоненты живут в Python. Ядро при этом не
зависит от Python-библиотек и может честно сообщить `Unavailable`, если
интерпретатор, библиотека или модель не установлены.

Протокол (построчный JSON в stdout, UTF-8):
  {"type":"ready","sample_rate":16000,"model":"..."}
  {"type":"partial","text":"..."}      — частичная транскрипция
  {"type":"final","text":"..."}        — итоговая фраза
  {"type":"error","message":"..."}     — ошибка (после неё процесс завершается)

stdin: сырой PCM — signed 16-bit little-endian, mono, 16 кГц, кусками по
100 мс. EOF означает конец фразы: выдаётся final и процесс завершается.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import struct
import sys
from typing import Any

CHUNK_SECONDS = 0.1
SAMPLE_RATE = 16000
CHUNK_BYTES = int(SAMPLE_RATE * CHUNK_SECONDS) * 2


def emit(payload: dict[str, Any]) -> None:
    sys.stdout.write(json.dumps(payload, ensure_ascii=True) + "\n")
    sys.stdout.flush()


def fail(message: str, code: int = 2) -> None:
    emit({"type": "error", "message": message})
    print(message, file=sys.stderr)
    raise SystemExit(code)


def load_library(library_dir: str) -> ctypes.CDLL:
    if not os.path.isdir(library_dir):
        fail(f"каталог библиотеки Vosk не найден: {library_dir}")
    candidate = os.path.join(library_dir, "libvosk.dll")
    if not os.path.isfile(candidate):
        candidate = os.path.join(library_dir, "libvosk.so")
    if not os.path.isfile(candidate):
        fail(f"libvosk не найдена в {library_dir}")

    if hasattr(os, "add_dll_directory"):
        os.add_dll_directory(library_dir)
    os.environ["PATH"] = library_dir + os.pathsep + os.environ.get("PATH", "")
    try:
        library = ctypes.CDLL(candidate)
    except OSError as error:
        fail(f"не удалось загрузить libvosk: {error}")

    library.vosk_set_log_level.argtypes = [ctypes.c_int]
    library.vosk_set_log_level(-1)
    library.vosk_model_new.argtypes = [ctypes.c_char_p]
    library.vosk_model_new.restype = ctypes.c_void_p
    library.vosk_model_free.argtypes = [ctypes.c_void_p]
    library.vosk_recognizer_new.argtypes = [ctypes.c_void_p, ctypes.c_float]
    library.vosk_recognizer_new.restype = ctypes.c_void_p
    library.vosk_recognizer_free.argtypes = [ctypes.c_void_p]
    library.vosk_recognizer_accept_waveform.argtypes = [
        ctypes.c_void_p,
        ctypes.c_char_p,
        ctypes.c_int,
    ]
    library.vosk_recognizer_accept_waveform.restype = ctypes.c_int
    library.vosk_recognizer_result.argtypes = [ctypes.c_void_p]
    library.vosk_recognizer_result.restype = ctypes.c_char_p
    library.vosk_recognizer_partial_result.argtypes = [ctypes.c_void_p]
    library.vosk_recognizer_partial_result.restype = ctypes.c_char_p
    library.vosk_recognizer_final_result.argtypes = [ctypes.c_void_p]
    library.vosk_recognizer_final_result.restype = ctypes.c_char_p
    return library


def text_of(raw: bytes | None, key: str) -> str:
    if not raw:
        return ""
    try:
        value = json.loads(raw.decode("utf-8", "replace"))
    except json.JSONDecodeError:
        return ""
    return str(value.get(key, "")).strip()


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    if hasattr(sys.stderr, "reconfigure"):
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description="ALICE Vosk ASR worker")
    parser.add_argument("--lib", required=True, help="каталог с libvosk")
    parser.add_argument("--model", required=True, help="каталог модели Vosk")
    parser.add_argument("--sample-rate", type=int, default=SAMPLE_RATE)
    args = parser.parse_args()

    if not os.path.isdir(args.model):
        fail(f"каталог модели не найден: {args.model}")

    library = load_library(args.lib)
    model = library.vosk_model_new(os.fsencode(args.model))
    if not model:
        fail(f"модель Vosk не загрузилась: {args.model}")

    recognizer = library.vosk_recognizer_new(model, float(args.sample_rate))
    if not recognizer:
        library.vosk_model_free(model)
        fail("распознаватель Vosk не создан")

    emit(
        {
            "type": "ready",
            "sample_rate": args.sample_rate,
            "model": os.path.basename(os.path.normpath(args.model)),
        }
    )

    stdin = sys.stdin.buffer
    any_final = False
    try:
        while True:
            header = stdin.read(4)
            if len(header) < 4:
                break
            size = struct.unpack("<I", header)[0]
            if size == 0:
                # Конец реплики: финализируем текущий отрезок и начинаем новый
                # распознаватель на той же модели. Процесс и модель живут.
                final_text = text_of(
                    library.vosk_recognizer_final_result(recognizer), "text"
                )
                if final_text:
                    emit({"type": "final", "text": final_text})
                elif not any_final:
                    # Явный признак «речи не было».
                    emit({"type": "final", "text": ""})
                any_final = False
                library.vosk_recognizer_free(recognizer)
                recognizer = library.vosk_recognizer_new(model, float(args.sample_rate))
                if not recognizer:
                    fail("распознаватель не пересоздан")
                continue
            chunk = stdin.read(size)
            if len(chunk) < size:
                break
            accepted = library.vosk_recognizer_accept_waveform(
                recognizer, chunk, len(chunk)
            )
            if accepted:
                text = text_of(
                    library.vosk_recognizer_result(recognizer), "text"
                )
                if text:
                    emit({"type": "final", "text": text})
                    any_final = True
            else:
                partial = text_of(
                    library.vosk_recognizer_partial_result(recognizer),
                    "partial",
                )
                if partial:
                    emit({"type": "partial", "text": partial})
    finally:
        library.vosk_recognizer_free(recognizer)
        library.vosk_model_free(model)
    return 0


if __name__ == "__main__":
    sys.exit(main())
