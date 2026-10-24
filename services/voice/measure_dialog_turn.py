# coding=utf-8
"""Живой голосовой ход диалога через настоящее ядро ALICE.

Поднимает `alice-core-daemon.exe` (тот же процесс, что и у Command Center) и
проходит полный ход: WAV пользователя → `transcribe_audio` (Vosk) →
`send_command` (LLM) → `synthesize_speech` (Qwen3-TTS). Каждый этап
замеряется отдельно, чтобы видеть, где именно теряется время.

    python -X utf8 services/voice/measure_dialog_turn.py --wav user.wav --llm --tts
"""
from __future__ import annotations

import argparse
import base64
import json
import os
import subprocess
import sys
import time
import wave
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DAEMON = ROOT / "target" / "debug" / "alice-core-daemon.exe"


class Core:
    def __init__(self) -> None:
        self.proc = subprocess.Popen(
            [str(DAEMON)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            env={**os.environ, "PYTHONIOENCODING": "utf-8", "PYTHONUTF8": "1"},
        )
        self.next_id = 1
        self._wait_ready()

    def _read(self, timeout: float) -> dict:
        assert self.proc.stdout is not None
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            line = self.proc.stdout.readline()
            if not line:
                raise SystemExit("ядро закрыло поток")
            text = line.decode("utf-8", "replace").strip()
            if not text:
                continue
            try:
                return json.loads(text)
            except json.JSONDecodeError:
                continue
        raise SystemExit("ядро не ответило вовремя")

    def _wait_ready(self) -> None:
        while True:
            event = self._read(120)
            if event.get("event") == "core_ready" or "core_ready" in str(event):
                return

    def call(self, method: str, params: dict, timeout: float = 600) -> dict:
        request = {
            "jsonrpc": "2.0",
            "id": self.next_id,
            "method": method,
            "params": params,
        }
        self.next_id += 1
        assert self.proc.stdin is not None
        self.proc.stdin.write((json.dumps(request, ensure_ascii=False) + "\n").encode("utf-8"))
        self.proc.stdin.flush()
        while True:
            reply = self._read(timeout)
            if reply.get("id") != request["id"]:
                continue
            if "error" in reply:
                raise RuntimeError(reply["error"].get("message", "ошибка ядра"))
            return reply.get("result")

    def state(self) -> dict:
        return self.call("system_state", {})

    def close(self) -> None:
        try:
            assert self.proc.stdin is not None
            self.proc.stdin.close()
        except OSError:
            pass
        self.proc.terminate()
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()


def wav_pcm16k(path: Path) -> bytes:
    """PCM 16-бит моно 16 кГц из WAV (ресемплинг с антиалиасингом)."""
    import numpy as np

    with wave.open(str(path), "rb") as w:
        rate = w.getframerate()
        channels = w.getnchannels()
        raw = w.readframes(w.getnframes())
    samples = np.frombuffer(raw, dtype=np.int16).astype(np.float32)
    if channels > 1:
        samples = samples.reshape(-1, channels).mean(axis=1)
    if rate != 16000:
        from scipy.signal import resample_poly
        import math

        g = math.gcd(rate, 16000)
        samples = resample_poly(samples, 16000 // g, rate // g).astype(np.float32)
    return samples.astype(np.int16).tobytes()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--wav", type=Path, required=True)
    parser.add_argument("--llm", action="store_true", help="выполнить send_command")
    parser.add_argument("--tts", action="store_true", help="синтезировать ответ")
    parser.add_argument(
        "--voice",
        action="store_true",
        help="голосовой режим ответа: короткая фраза и реальные часы в инструкции",
    )
    parser.add_argument("--json", action="store_true")
    parser.add_argument(
        "--turns",
        type=int,
        default=1,
        help="сколько ходов подряд выполнить в одном процессе ядра",
    )
    parser.add_argument(
        "--hold",
        type=int,
        default=0,
        help="секунд подержать ядро живым после ходов (для замера VRAM)",
    )
    args = parser.parse_args()

    if not DAEMON.is_file():
        print(f"ядро не собрано: {DAEMON}")
        return 2

    pcm = wav_pcm16k(args.wav)
    result: dict = {
        "wav": str(args.wav),
        "audio_ms": round(len(pcm) / 2 / 16000 * 1000, 1),
        "turns": [],
    }

    core = Core()
    try:
        if args.llm:
            # Ждём готовности runtime (llama-server поднимается в фоне).
            deadline = time.monotonic() + 180
            while time.monotonic() < deadline:
                if core.state().get("core", {}).get("status") in ("ready", "degraded"):
                    break
                time.sleep(1)

        # UI греет нейроголос на старте диалога (`warm_voice`), поэтому холодный
        # синтез не мериется гейтом ресурсов: модель уже грузится/загружена.
        # Повторяем то же самое, иначе гейт честно откажет из-за VRAM,
        # занятой резидентной LLM, и замер не покажет реальный ход.
        if args.tts:
            core.call("warm_voice", {})
            time.sleep(1)

        for index in range(max(1, args.turns)):
            turn: dict = {"turn": index + 1}
            began = time.perf_counter()
            asr = core.call("transcribe_audio", {"pcm": base64.b64encode(pcm).decode()})
            turn["asr_ms"] = round((time.perf_counter() - began) * 1000, 1)
            turn["asr_text"] = asr.get("text")
            turn["asr_engine"] = asr.get("engine")

            if args.llm:
                began = time.perf_counter()
                answer = core.call(
                    "send_command",
                    {"text": asr.get("text") or "", "voice": args.voice},
                )
                turn["llm_ms"] = round((time.perf_counter() - began) * 1000, 1)
                turn["llm_ok"] = answer.get("ok")
                turn["llm_text"] = answer.get("text") or answer.get("error")

                if args.tts and answer.get("ok") and (answer.get("text") or "").strip():
                    began = time.perf_counter()
                    speech = core.call("synthesize_speech", {"text": answer["text"]})
                    turn["tts_ms"] = round((time.perf_counter() - began) * 1000, 1)
                    turn["tts_audio_ms"] = speech.get("durationMs")
                    turn["tts_engine"] = speech.get("engine")
                    # Кэш WAV отвечает мгновенно: такой ход нельзя выдавать
                    # за честный замер синтеза. Синтез 2 с звука физически не
                    # укладывается в 200 мс (RTF ≥ 3), порог безопасен.
                    turn["tts_cached"] = turn["tts_ms"] < 200
                    if turn.get("tts_audio_ms"):
                        turn["rtf"] = round(
                            turn["tts_ms"] / turn["tts_audio_ms"], 3
                        )
                        turn["turn_ms"] = round(
                            turn["asr_ms"] + turn["llm_ms"] + turn["tts_ms"], 1
                        )
            result["turns"].append(turn)
        if args.hold:
            time.sleep(args.hold)
    finally:
        core.close()

    if args.json:
        print(json.dumps(result, ensure_ascii=False))
    else:
        print(f"вход: {result['wav']} ({result['audio_ms']} мс)")
        for turn in result["turns"]:
            print(f"— ход {turn['turn']} —")
            print(
                f"ASR: {turn['asr_text']!r} за {turn['asr_ms']} мс "
                f"({turn.get('asr_engine')})"
            )
            if "llm_ms" in turn:
                print(f"LLM: {turn['llm_ms']} мс → {turn.get('llm_text')!r}")
            if "tts_ms" in turn:
                cached = " (кэш WAV, не замер синтеза)" if turn.get("tts_cached") else ""
                print(
                    f"TTS: {turn['tts_ms']} мс, звук {turn['tts_audio_ms']} мс, "
                    f"RTF {turn.get('rtf')}{cached}"
                )
                print(f"ход целиком: {turn['turn_ms']} мс")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
