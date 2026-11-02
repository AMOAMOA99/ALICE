# -*- coding: utf-8 -*-
"""Проверка прироста от speculative decoding и его зависимости от точности KV.

Замеряет accept rate (доля принятых draft-токенов) и скорость декодирования
для разных сочетаний:
  * точность KV основной модели (f16 / q8_0);
  * точность KV draft-модели (f16 / q8_0);
  * длина draft-пачки (--spec-draft-n-max);
  * минимальная доля принятия (--spec-draft-p-min).

Вывод: не «на глаз», а по числу принятых токенов, которое llama.cpp
сообщает в /props или в логе сервера.

Использование:
    python -X utf8 services/voice/bench_spec.py --port 18400
"""

from __future__ import annotations

import argparse
import json
import os
import re
import statistics
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

RUNTIME = Path(os.environ.get("LOCALAPPDATA", "")) / "IXI" / "runtime"
MODELS = RUNTIME / "models"
SERVER = RUNTIME / "cuda" / "llama-server.exe"
TARGET = MODELS / "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf"
DRAFT = MODELS / "Huihui-Qwen3.5-4B-abliterated.Q4_K_M.gguf"

LONG_PROMPT = (
    "Подробно объясни, как операционная система Windows разрешает доменные "
    "имена в IP-адреса и зачем нужен локальный кэш DNS. Ответь на русском, "
    "несколько абзацев."
)


def wait_ready(port: int, timeout: float = 90.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=3) as response:
                if response.status == 200:
                    return True
        except (urllib.error.URLError, OSError, TimeoutError):
            time.sleep(0.3)
    return False


def generate(port: int, prompt: str, max_tokens: int = 400) -> dict[str, Any]:
    """Один запрос с измерением чистого декодирования."""
    payload = {
        "model": "local",
        "messages": [
            {"role": "system", "content": "Отвечай подробно по-русски."},
            {"role": "user", "content": prompt},
        ],
        "stream": False,
        "max_tokens": max_tokens,
        "temperature": 0.0,
        "chat_template_kwargs": {"enable_thinking": False},
    }
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
    )
    started = time.perf_counter()
    with urllib.request.urlopen(request, timeout=600) as response:
        data = json.loads(response.read().decode("utf-8"))
    elapsed = time.perf_counter() - started
    tokens = data.get("usage", {}).get("completion_tokens", 0)
    return {
        "tokens": tokens,
        "seconds": elapsed,
        "tps": tokens / elapsed if elapsed else 0.0,
    }


def parse_draft_stats(log_text: str) -> dict[str, int]:
    """Достать статистику draft из лога llama-server.

    В логе встречаются строки вида:
      drafted: 5/5 (100.0%), accepted: 4
    или n_drafted / n_drafted_total.
    """
    stats = {"drafted": 0, "accepted": 0}
    for line in log_text.splitlines():
        drafted = re.search(r"drafted[:=]\s*(\d+)", line)
        accepted = re.search(r"accepted[:=]\s*(\d+)", line)
        if drafted:
            stats["drafted"] += int(drafted.group(1))
        if accepted:
            stats["accepted"] += int(accepted.group(1))
    return stats


def run_case(name: str, extra: list[str], port: int, log_path: Path) -> dict[str, Any]:
    """Поднять сервер с флагами, замерить, погасить."""
    args = [
        str(SERVER),
        "-m",
        str(TARGET),
        "--host",
        "127.0.0.1",
        "--port",
        str(port),
        "-c",
        "4096",
        "-ngl",
        "99",
        "-np",
        "1",
        "-t",
        "8",
        "-tb",
        "8",
        "--flash-attn",
        "on",
        "--jinja",
        "--reasoning",
        "off",
        *extra,
    ]
    log_path.parent.mkdir(parents=True, exist_ok=True)
    with log_path.open("w", encoding="utf-8") as log_file:
        process = subprocess.Popen(
            args,
            stdout=log_file,
            stderr=subprocess.STDOUT,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
    try:
        if not wait_ready(port):
            return {"name": name, "error": "сервер не поднялся"}
        # Прогрев: первый запрос холодный.
        generate(port, "Привет.", 16)
        runs = [generate(port, LONG_PROMPT) for _ in range(3)]
        tps = statistics.median([r["tps"] for r in runs])
        tokens = statistics.median([r["tokens"] for r in runs])
        return {
            "name": name,
            "tps": round(tps, 2),
            "tokens": int(tokens),
            "seconds": round(statistics.median([r["seconds"] for r in runs]), 3),
        }
    finally:
        process.terminate()
        try:
            process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            process.kill()
        time.sleep(0.8)


def main() -> int:
    parser = argparse.ArgumentParser(description="Замер speculative decoding")
    parser.add_argument("--port", type=int, default=18500)
    parser.add_argument("--log-dir", default=str(Path(os.environ.get("TEMP", ".")) / "opencode" / "spec-logs"))
    args = parser.parse_args()

    if not DRAFT.is_file():
        print(f"Нет draft-модели: {DRAFT}")
        return 1

    log_dir = Path(args.log_dir)
    cases: list[tuple[str, list[str]]] = [
        # Базовая линия без draft.
        ("без draft (q8_0 KV)", ["--cache-type-k", "q8_0", "--cache-type-v", "q8_0"]),
        ("без draft (f16 KV)", ["--cache-type-k", "f16", "--cache-type-v", "f16"]),
        # Draft с разной точностью KV.
        (
            "draft, KV f16/f16, nmax5",
            [
                "--cache-type-k", "f16", "--cache-type-v", "f16",
                "-md", str(DRAFT), "--spec-draft-n-max", "5", "-ngld", "99",
                "--spec-draft-type-k", "f16", "--spec-draft-type-v", "f16",
            ],
        ),
        (
            "draft, KV q8_0/q8_0, nmax5",
            [
                "--cache-type-k", "q8_0", "--cache-type-v", "q8_0",
                "-md", str(DRAFT), "--spec-draft-n-max", "5", "-ngld", "99",
                "--spec-draft-type-k", "q8_0", "--spec-draft-type-v", "q8_0",
            ],
        ),
        (
            "draft, KV f16/q8_0, nmax5",
            [
                "--cache-type-k", "f16", "--cache-type-v", "f16",
                "-md", str(DRAFT), "--spec-draft-n-max", "5", "-ngld", "99",
                "--spec-draft-type-k", "q8_0", "--spec-draft-type-v", "q8_0",
            ],
        ),
        (
            "draft, KV f16/f16, nmax2",
            [
                "--cache-type-k", "f16", "--cache-type-v", "f16",
                "-md", str(DRAFT), "--spec-draft-n-max", "2", "-ngld", "99",
                "--spec-draft-type-k", "f16", "--spec-draft-type-v", "f16",
            ],
        ),
        (
            "draft, KV f16/f16, nmax5, p-min 0.7",
            [
                "--cache-type-k", "f16", "--cache-type-v", "f16",
                "-md", str(DRAFT), "--spec-draft-n-max", "5", "-ngld", "99",
                "--spec-draft-type-k", "f16", "--spec-draft-type-v", "f16",
                "--spec-draft-p-min", "0.7",
            ],
        ),
    ]

    results: list[dict[str, Any]] = []
    for index, (name, extra) in enumerate(cases):
        port = args.port + index
        log_path = log_dir / f"case-{index}.log"
        print(f"[{index + 1}/{len(cases)}] {name} ...", flush=True)
        result = run_case(name, extra, port, log_path)
        stats = parse_draft_stats(log_path.read_text(encoding="utf-8", errors="replace"))
        if stats["drafted"]:
            result["accept_rate_pct"] = round(100.0 * stats["accepted"] / stats["drafted"], 1)
        results.append(result)
        print(f"    -> {result}", flush=True)

    print()
    print(f"{'вариант':<36}{'tok/s':>9}{'токенов':>10}{'accept %':>11}")
    print("-" * 66)
    for result in results:
        if "error" in result:
            print(f"{result['name']:<36}{result['error']:>9}")
            continue
        accept = result.get("accept_rate_pct")
        accept_text = f"{accept}" if accept is not None else "—"
        print(
            f"{result['name']:<36}"
            f"{result['tps']:>9.1f}"
            f"{result['tokens']:>10}"
            f"{accept_text:>11}"
        )
    print()
    print(json.dumps(results, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
