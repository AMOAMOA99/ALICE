# coding=utf-8
"""Baseline latency probe for Qwen3-TTS (этап 6 / TTS-latency spec).

Spawns qwen_worker.py, sends selftest/load/say and records timestamps around:
  t0  worker spawn
  t1  ready
  t2  load command sent
  t3  loaded event
  t4  say sent
  t5  audio event received (full response)
  t6  now (post-receive)
Reports cold start, load time, synth time and payload size.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKER = ROOT / "services" / "voice" / "qwen_worker.py"
PY = Path(
    Path(os.environ.get("LOCALAPPDATA", "")) / "ALICE/runtime/venvs/qwen3tts/Scripts/python.exe"
)
REF_AUDIO = Path(os.environ.get("LOCALAPPDATA", "")) / "ALICE/runtime/qwen3tts/voice-clone/reference.wav"
REF_TEXT = Path(os.environ.get("LOCALAPPDATA", "")) / "ALICE/runtime/qwen3tts/voice-clone/reference.txt"

TEXT = "Привет, Алиса! Напомни, пожалуйста, что нужно сделать сегодня."


def now_ms() -> float:
    return time.perf_counter() * 1000.0


def send(p: subprocess.Popen, cmd: dict) -> None:
    p.stdin.write((json.dumps(cmd, ensure_ascii=False) + "\n").encode("utf-8"))
    p.stdin.flush()


def read_event(p: subprocess.Popen, timeout: float = 300.0) -> tuple[dict, float]:
    deadline = time.time() + timeout
    while time.time() < deadline:
        line = p.stdout.readline()
        if not line:
            continue
        line = line.strip()
        if not line:
            continue
        try:
            return json.loads(line), now_ms()
        except json.JSONDecodeError:
            continue
    raise TimeoutError("no event within timeout")


def main() -> int:
    # Текст можно задать аргументом, чтобы мерить именно короткие ответы
    # голосового режима, а не только базовую фразу из отчёта.
    text = sys.argv[1] if len(sys.argv) > 1 else TEXT
    print(f"text: {text!r}")
    if not PY.is_file():
        print("venv python not found:", PY)
        return 2
    if not WORKER.is_file():
        print("worker not found:", WORKER)
        return 2
    if not REF_AUDIO.is_file():
        print("reference audio not found:", REF_AUDIO)
        return 2

    t0 = now_ms()
    p = subprocess.Popen(
        [str(PY), "-u", str(WORKER)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        env={**os.environ, "PYTHONIOENCODING": "utf-8", "PYTHONUTF8": "1"},
    )
    ev, t_ready = read_event(p, 60.0)
    print(f"spawn→ready: {t_ready - t0:.1f} ms  ({ev.get('type')})")

    send(p, {"cmd": "load"})
    t_loaded = now_ms()
    while True:
        ev, t_loaded = read_event(p, 300.0)
        if ev.get("type") == "fast_path":
            # Событие быстрого пути приходит при загрузке модели; печатаем его
            # отдельно, чтобы было видно, какой путь реально включился.
            print(f"fast_path: {ev}")
            continue
        break
    if ev.get("type") != "loaded":
        print("load failed:", ev)
        return 1
    print(f"load: {t_loaded - t_ready:.1f} ms  (vram_allocated_mb={ev.get('vram_allocated_mb')}, fast_path={ev.get('fast_path')})")

    ref_text = REF_TEXT.read_text(encoding="utf-8") if REF_TEXT.is_file() else None
    send(p, {
        "cmd": "say",
        "text": text,
        "language": "Auto",
        "ref_audio": str(REF_AUDIO),
        "ref_text": ref_text,
        "temperature": 0.7,
        "max_new_tokens": 2048,
        "x_vector_only": False,
    })
    ev, t_audio = read_event(p, 300.0)
    if ev.get("type") != "audio":
        print("say failed:", ev)
        return 1
    wav_b64 = ev.get("wav", "")
    synth_ms = ev.get("synth_ms")
    duration_ms = ev.get("duration_ms")
    rtf = ev.get("rtf")
    print(f"say→audio: {t_audio - t_loaded:.1f} ms  (synth_ms={synth_ms}, duration_ms={duration_ms}, rtf={rtf})")
    print(f"payload: base64 {len(wav_b64)} chars ≈ {len(wav_b64) * 3 // 4} bytes; chunks={ev.get('chunks')} chunk_ms={ev.get('chunk_ms')}")

    # Второй вопрос нужен, чтобы отделить разовую сборку промпта референса от
    # стоимости самой генерации: промпт кэшируется после первой фразы.
    if len(sys.argv) > 2:
        t_before = now_ms()
        send(p, {
            "cmd": "say",
            "text": sys.argv[2],
            "language": "Auto",
            "ref_audio": str(REF_AUDIO),
            "ref_text": ref_text,
            "temperature": 0.7,
            "max_new_tokens": 2048,
            "x_vector_only": False,
        })
        ev2, t_audio2 = read_event(p, 300.0)
        if ev2.get("type") == "audio":
            print(
                f"second say→audio: {t_audio2 - t_before:.1f} ms  "
                f"(synth_ms={ev2.get('synth_ms')}, duration_ms={ev2.get('duration_ms')}, "
                f"rtf={ev2.get('rtf')}, cached={ev2.get('cached')})"
            )
        else:
            print("second say failed:", ev2)

    send(p, {"cmd": "shutdown"})
    try:
        p.wait(timeout=5)
    except subprocess.TimeoutExpired:
        p.kill()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
