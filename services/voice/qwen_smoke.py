# coding=utf-8
"""Реальный прогон клонированного голоса Qwen3-TTS через JSON-протокол.

Скрипт не подменяет движок и не выдумывает метрики: он запускает тот же
`qwen_worker.py`, который использует Rust, ждёт `audio`/`error`, сохраняет
полученный WAV и печатает фактические load/synth/RTF/VRAM.

Другого голоса у приложения нет: без записи-референса прогон не имеет смысла.
Клонировать можно только голос, на который есть права.

Запуск (Python из venv qwen3tts):
    python services/voice/qwen_smoke.py --out docs/audit/voice

По умолчанию берётся `%LOCALAPPDATA%\\ALICE\\runtime\\qwen3tts\\voice-clone\\`
(`reference.wav` + `reference.txt`).
"""

from __future__ import annotations

import argparse
import base64
import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path

WORKER = Path(__file__).with_name("qwen_worker.py")
DEFAULT_PYTHON = (
    Path(os.environ.get("LOCALAPPDATA", Path.home()))
    / "ALICE"
    / "runtime"
    / "venvs"
    / "qwen3tts"
    / "Scripts"
    / "python.exe"
)
DEFAULT_REFERENCE = (
    Path(os.environ.get("LOCALAPPDATA", Path.home()))
    / "ALICE"
    / "runtime"
    / "qwen3tts"
    / "voice-clone"
    / "reference.wav"
)

PHRASES = [
    (
        "ru",
        "Привет. Меня зовут A.L.I.C.E. Я говорю естественным, мягким и тёплым "
        "голосом. Это проверка русской речи.",
        "Russian",
    ),
    (
        "en",
        "Hello. My name is A.L.I.C.E. This is a check of the English voice: "
        "natural, soft, and warm.",
        "English",
    ),
]


def _send(process: subprocess.Popen[str], payload: dict) -> None:
    assert process.stdin is not None
    process.stdin.write(json.dumps(payload, ensure_ascii=False) + "\n")
    process.stdin.flush()


def _read_until(process: subprocess.Popen[str], kinds: set[str], timeout: float) -> dict:
    assert process.stdout is not None
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        line = process.stdout.readline()
        if not line:
            raise RuntimeError("воркер закрыл stdout")
        line = line.strip()
        if not line.startswith("{"):
            # SoX/transformers могут писать предупреждения в stdout.
            print(f"[worker] {line}", file=sys.stderr)
            continue
        event = json.loads(line)
        if event.get("type") in kinds:
            return event
        print(f"[event] {event.get('type')}", file=sys.stderr)
    raise TimeoutError(f"нет ответа {kinds} за {timeout:.0f} с")


def run(
    python: Path,
    out_dir: Path,
    timeout: float,
    reference: Path,
    ref_text: str | None,
    x_vector_only: bool,
    temperature: float,
) -> int:
    if not python.is_file():
        print(f"Python не найден: {python}", file=sys.stderr)
        return 2
    if not WORKER.is_file():
        print(f"Воркер не найден: {WORKER}", file=sys.stderr)
        return 2
    if not reference.is_file():
        print(f"Референс не найден: {reference}", file=sys.stderr)
        return 2

    out_dir.mkdir(parents=True, exist_ok=True)
    environment = dict(os.environ)
    environment.setdefault("ALICE_QWEN3_DEBUG", "1")
    process = subprocess.Popen(
        [str(python), "-u", str(WORKER)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=None,
        text=True,
        encoding="utf-8",
        env=environment,
    )
    watchdog = threading.Timer(timeout, process.kill)
    watchdog.start()
    failures = 0
    try:
        ready = _read_until(process, {"ready"}, 60)
        print(json.dumps({"event": "ready", **ready}, ensure_ascii=False))

        for tag, text, language in PHRASES:
            started = time.perf_counter()
            request: dict = {
                "cmd": "say",
                "text": text,
                "language": language,
                "ref_audio": str(reference),
                "x_vector_only": x_vector_only,
                "temperature": temperature,
                "max_new_tokens": 2048,
                "volume": 1.0,
            }
            if ref_text and not x_vector_only:
                request["ref_text"] = ref_text
            _send(process, request)
            event = _read_until(process, {"audio", "error", "cancelled"}, timeout)
            elapsed = (time.perf_counter() - started) * 1000.0
            if event.get("type") != "audio":
                failures += 1
                print(
                    json.dumps(
                        {
                            "language": language,
                            "ok": False,
                            "elapsed_ms": round(elapsed, 1),
                            "error": event,
                        },
                        ensure_ascii=False,
                    )
                )
                continue
            wav = base64.b64decode(event["wav"])
            target = out_dir / f"qwen3-clone-{tag}.wav"
            target.write_bytes(wav)
            print(
                json.dumps(
                    {
                        "language": language,
                        "ok": True,
                        "model": event.get("model"),
                        "wav": str(target),
                        "wav_bytes": len(wav),
                        "sample_rate": event.get("sample_rate"),
                        "load_ms": event.get("load_ms"),
                        "synth_ms": event.get("synth_ms"),
                        "duration_ms": event.get("duration_ms"),
                        "rtf": event.get("rtf"),
                        "vram_peak_mb": event.get("vram_peak_mb"),
                        "cached": event.get("cached"),
                        "elapsed_ms": round(elapsed, 1),
                    },
                    ensure_ascii=False,
                )
            )
        _send(process, {"cmd": "shutdown"})
        return 0 if failures == 0 else 1
    finally:
        watchdog.cancel()
        if process.poll() is None:
            process.kill()
        process.wait(timeout=10)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--python",
        type=Path,
        default=Path(os.environ.get("ALICE_QWEN_PYTHON", DEFAULT_PYTHON)),
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=Path(os.environ.get("TEMP", ".")) / "alice-qwen-smoke",
    )
    parser.add_argument(
        "--reference",
        type=Path,
        default=Path(os.environ.get("ALICE_QWEN3_REFERENCE", DEFAULT_REFERENCE)),
        help="запись-референс (WAV/FLAC/MP3, 5–20 с чистой речи)",
    )
    parser.add_argument(
        "--ref-text",
        default=None,
        help="точный транскрипт референса; по умолчанию reference.txt рядом",
    )
    parser.add_argument(
        "--x-vector",
        action="store_true",
        help="только тембр (x-vector), без текста референса",
    )
    parser.add_argument("--temperature", type=float, default=0.7)
    parser.add_argument("--timeout", type=float, default=360.0)
    arguments = parser.parse_args()

    reference = arguments.reference
    ref_text = arguments.ref_text
    if ref_text is None and not arguments.x_vector:
        text_file = reference.with_name("reference.txt")
        if text_file.is_file():
            ref_text = text_file.read_text(encoding="utf-8").strip() or None
    return run(
        arguments.python,
        arguments.out,
        arguments.timeout,
        reference,
        ref_text,
        arguments.x_vector,
        arguments.temperature,
    )


if __name__ == "__main__":
    raise SystemExit(main())
