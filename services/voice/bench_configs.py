# -*- coding: utf-8 -*-
"""Сравнение конфигураций запуска llama.cpp для Qwen3.5-9B.

Скрипт сам поднимает сервер с заданными флагами, снимает метрики и
гасит процесс. Никаких «приблизительных» сравнений: каждый вариант
измеряется на одном и том же наборе запросов, в одинаковом состоянии.

Использование:
    python -X utf8 services/voice/bench_configs.py
    python -X utf8 services/voice/bench_configs.py --only spec
"""

from __future__ import annotations

import argparse
import json
import os
import statistics
import subprocess
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

RUNTIME = Path(os.environ.get("LOCALAPPDATA", "")) / "IXI" / "runtime"
MODELS = RUNTIME / "models"
SERVER = RUNTIME / "cuda" / "llama-server.exe"

SYSTEM_VOICE = (
    "Ты IXI, локальный ассистент на Windows. Отвечай кратко, по-русски. "
    "Ответь одной короткой фразой, максимум двумя, до 12 слов."
)

PROMPTS: list[tuple[str, str]] = [
    ("voice_short", "Сколько сейчас времени?"),
    ("voice_greeting", "Привет! Как дела?"),
    ("action", "Открой YouTube в браузере."),
    ("medium", "Сколько будет 17 умножить на 23? Ответь кратко."),
    (
        "long",
        "Объясни простыми словами, зачем в Windows кэшировать DNS. "
        "Ответь тремя фразами.",
    ),
]

# Длинная генерация: только на ней видно разницу в скорости декодирования
# (speculative decoding экономит время на длинных ответах).
LONG_PROMPT = (
    "Подробно объясни, как операционная система Windows разрешает доменные "
    "имена в IP-адреса и зачем нужен локальный кэш DNS. Ответь на русском, "
    "несколько абзацев."
)


@dataclass
class Config:
    """Одна конфигурация запуска."""

    name: str
    args: list[str] = field(default_factory=list)
    model: str = "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf"
    port: int = 18200

    def command(self) -> list[str]:
        return [
            str(SERVER),
            "-m",
            str(MODELS / self.model),
            "--host",
            "127.0.0.1",
            "--port",
            str(self.port),
            *self.args,
        ]


def base_args(context: int, ngl: str = "99") -> list[str]:
    """Флаги, общие для всех вариантов (проверено замером 2026-10-25)."""
    return [
        "-c",
        str(context),
        "-ngl",
        ngl,
        "-np",
        "1",
        "-t",
        "8",
        "-tb",
        "8",
        "--flash-attn",
        "on",
        "--cache-type-k",
        "q8_0",
        "--cache-type-v",
        "q8_0",
        "--jinja",
        "--reasoning",
        "off",
    ]


def configs() -> list[Config]:
    """Набор сравниваемых конфигураций."""
    draft = MODELS / "Huihui-Qwen3.5-4B-abliterated.Q4_K_M.gguf"
    items = [
        Config("cuda-c4096", base_args(4096)),
        Config("cuda-c8192", base_args(8192)),
        Config("cuda-c4096-nmax3", base_args(4096) + ["-md", str(draft), "--spec-draft-n-max", "3", "-ngld", "99"]),
        Config("cuda-c4096-nmax5", base_args(4096) + ["-md", str(draft), "--spec-draft-n-max", "5", "-ngld", "99"]),
        Config("cuda-c4096-nmax8", base_args(4096) + ["-md", str(draft), "--spec-draft-n-max", "8", "-ngld", "99"]),
        Config("cuda-c2048", base_args(2048)),
    ]
    return items


def wait_ready(port: int, timeout: float = 90.0) -> bool:
    """Дождаться готовности сервера."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=3) as response:
                if response.status == 200:
                    return True
        except (urllib.error.URLError, OSError, TimeoutError):
            time.sleep(0.3)
    return False


def gpu_used_mb() -> int | None:
    """Занятая VRAM, МБ."""
    try:
        out = subprocess.run(
            ["nvidia-smi", "--query-gpu=memory.used", "--format=csv,noheader,nounits"],
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
        if out.returncode != 0:
            return None
        return int(out.stdout.strip().splitlines()[0])
    except (OSError, ValueError, IndexError):
        return None


def stream_request(
    port: int, system: str, user: str, max_tokens: int, thinking: bool = False
) -> dict[str, Any]:
    """Запрос с потоковым чтением: TTFT по первому токену.

    Префикс уникален на каждый прогон: повторный промпт даёт llama.cpp
    готовый KV-кэш и завышает TTFT в разы.
    """
    payload = {
        "model": "local",
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": f"[замер {time.time_ns()}] {user}"},
        ],
        "stream": True,
        "max_tokens": max_tokens,
        "temperature": 0.0,
        "chat_template_kwargs": {"enable_thinking": thinking},
    }
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
    )
    started = time.perf_counter()
    first_at: float | None = None
    chunks = 0
    text: list[str] = []
    with urllib.request.urlopen(request, timeout=600) as response:
        for raw in response:
            line = raw.decode("utf-8", "replace").strip()
            if not line.startswith("data:"):
                continue
            body = line[5:].strip()
            if not body or body == "[DONE]":
                continue
            try:
                event = json.loads(body)
            except json.JSONDecodeError:
                continue
            for choice in event.get("choices", []):
                delta = choice.get("delta") or {}
                content = delta.get("content")
                if content:
                    if first_at is None:
                        first_at = time.perf_counter()
                    text.append(content)
                    chunks += 1
    finished = time.perf_counter()
    ttft = (first_at - started) if first_at else None
    return {
        "ttft_s": ttft,
        "total_s": finished - started,
        "tokens": chunks,
        "tps": chunks / (finished - started) if chunks else 0.0,
        "text": "".join(text).strip(),
    }


def measure(port: int, repeats: int) -> dict[str, Any]:
    """Снять метрики по всем репликам."""
    samples: list[dict[str, Any]] = []
    for name, prompt in PROMPTS:
        for _ in range(repeats):
            samples.append({"case": name, **stream_request(port, SYSTEM_VOICE, prompt, 160)})

    ttfts = [s["ttft_s"] for s in samples if s["ttft_s"] is not None]
    per_case: dict[str, Any] = {}
    for name, _ in PROMPTS:
        case = [s for s in samples if s["case"] == name]
        case_ttft = [s["ttft_s"] for s in case if s["ttft_s"] is not None]
        per_case[name] = {
            "ttft_p50_s": round(statistics.median(case_ttft), 3) if case_ttft else None,
            "total_p50_s": round(statistics.median([s["total_s"] for s in case]), 3),
            "tps_p50": round(statistics.median([s["tps"] for s in case]), 2),
        }

    # Длинная генерация — чистая скорость декодирования.
    long_runs = [
        stream_request(port, "Отвечай подробно по-русски.", LONG_PROMPT, 400)
        for _ in range(2)
    ]
    long_tps = statistics.median([run["tps"] for run in long_runs])
    long_tokens = statistics.median([run["tokens"] for run in long_runs])

    return {
        "ttft_p50_s": round(statistics.median(ttfts), 3) if ttfts else None,
        "total_p50_s": round(statistics.median([s["total_s"] for s in samples]), 3),
        "tps_p50": round(statistics.median([s["tps"] for s in samples]), 2),
        "long_tps_p50": round(long_tps, 2),
        "long_tokens_p50": long_tokens,
        "vram_mb": gpu_used_mb(),
        "per_case": per_case,
    }


def run_config(config: Config, repeats: int) -> dict[str, Any]:
    """Поднять сервер, замерить, погасить."""
    process = subprocess.Popen(
        config.command(),
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    try:
        if not wait_ready(config.port):
            return {"name": config.name, "error": "сервер не поднялся"}
        # Прогрев: первый запрос всегда холодный (инициализация CUDA-графов).
        stream_request(config.port, SYSTEM_VOICE, PROMPTS[0][1], 32)
        result = measure(config.port, repeats)
        return {"name": config.name, **result}
    finally:
        process.terminate()
        try:
            process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            process.kill()
        time.sleep(1.0)


def main() -> int:
    parser = argparse.ArgumentParser(description="Сравнение конфигураций 9B")
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--only", default="", help="подстрока имени конфигурации")
    args = parser.parse_args()

    if not SERVER.is_file():
        print(f"Не найден сервер: {SERVER}", flush=True)
        return 1

    chosen = [c for c in configs() if not args.only or args.only in c.name]
    results: list[dict[str, Any]] = []
    for index, config in enumerate(chosen):
        config.port = 18200 + index
        print(f"[{index + 1}/{len(chosen)}] {config.name} ...", flush=True)
        results.append(run_config(config, args.repeats))

    print()
    header = (
        f"{'конфигурация':<24}{'TTFT p50':>10}{'ход p50':>10}"
        f"{'tok/s':>9}{'длинн.':>9}{'VRAM МБ':>10}"
    )
    print(header)
    print("-" * len(header))
    for result in results:
        if "error" in result:
            print(f"{result['name']:<24}{result['error']:>10}")
            continue
        print(
            f"{result['name']:<24}"
            f"{result['ttft_p50_s'] * 1000:>9.0f}мс"
            f"{result['total_p50_s']:>10.3f}"
            f"{result['tps_p50']:>9.1f}"
            f"{result['long_tps_p50']:>9.1f}"
            f"{result['vram_mb'] or 0:>10}"
        )
    print()
    print(json.dumps(results, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
