# -*- coding: utf-8 -*-
"""Замер выигрыша от маршрутизации: основная модель против малой.

Скрипт отвечает на один вопрос: **стоит ли отправлять короткую реплику на
малую модель** на этой машине, с этими двумя GGUF, при этом контексте.

Что измеряется
--------------
1. Холодный старт малой модели — время от запуска процесса до `/health`.
   Это и есть цена переключения: ровно столько ждёт пользователь, если малая
   модель не была загружена.
2. TTFT и полное время ответа на каждом промпте — на обеих моделях, в
   одинаковых условиях (тот же системный текст, `temperature 0`, поток).
3. Точка окупаемости: сколько реплик подряд должна обслужить малая модель,
   чтобы её загрузка перестала быть убытком.

Зачем это нужно
---------------
`ixi_ai::routing` по умолчанию разрешает маршрутизацию только на **уже
загруженную** малую модель: загрузка с диска ради одного короткого ответа
дороже самого ответа. Это утверждение — гипотеза, и она проверяется здесь.
Если на вашей машине холодный старт дешёвый, а выигрыш большой, включите
`IXI_AI_ROUTING=warm`; цифры для решения печатает этот скрипт.

Чего скрипт не делает
---------------------
Он не оценивает качество. Малая модель может ответить быстро и неправильно —
особенно на просьбах с действиями. Скорость здесь только одна половина
решения; вторая половина — тесты `ixi_ai::routing` и глаза.

Использование:
    python -X utf8 services/voice/bench_routing.py
    python -X utf8 services/voice/bench_routing.py --turns 4
    python -X utf8 services/voice/bench_routing.py --main Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf \\
        --fast Huihui-Qwen3.5-4B-abliterated.Q4_K_M.gguf --context 4096 --repeats 3
"""

from __future__ import annotations

import argparse
import json
import math
import os
import statistics
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

# Переиспользуем замеры и запуск сервера из соседнего скрипта: два разных
# способа мерить TTFT дали бы две разные правды.
from bench_kv_cache import (
    MODELS,
    SERVER,
    SYSTEM_VOICE,
    gpu_used_mb,
    stream_request,
    wait_ready,
    wait_vram_settle,
)

# Промпты подобраны по границам классификатора: короткая реплика, действие,
# разбор. Метка в скобках — ожидаемое решение `ixi_ai::routing::classify`.
PROMPTS: list[tuple[str, str]] = [
    ("привет (малая)", "Привет! Как дела?"),
    ("время (малая)", "Сколько сейчас времени?"),
    ("анекдот (малая)", "Расскажи короткий анекдот."),
    ("действие (основная)", "Открой YouTube в браузере."),
    ("разбор (основная)", "Почему в Windows вообще нужно кэшировать DNS?"),
    (
        "план (основная)",
        "Составь план на день: три встречи, обед и дорога домой. Учти пробки.",
    ),
]


def start_server(model: Path, port: int, context: int, threads: int) -> tuple[subprocess.Popen, float, Path]:
    """Поднять сервер и измерить холодный старт.

    Возвращает процесс, секунды до готовности и путь к логу. Холодный старт —
    это и есть цена переключения, поэтому он мерится от `Popen` до `/health`,
    а не оценивается по размеру файла.
    """
    log_path = Path(os.environ.get("TEMP", ".")) / "ixi-routing-bench" / f"{model.stem}.log"
    log_path.parent.mkdir(parents=True, exist_ok=True)
    command = [
        str(SERVER),
        "-m",
        str(model),
        "--host",
        "127.0.0.1",
        "--port",
        str(port),
        "-c",
        str(context),
        "-ngl",
        "99",
        "-np",
        "1",
        "-t",
        str(threads),
        "-tb",
        str(threads),
        "--jinja",
        "--reasoning",
        "off",
        "--flash-attn",
        "on",
        # Та же политика KV-кэша, что в рантайме для крупных моделей.
        "--cache-type-k",
        "q8_0",
        "--cache-type-v",
        "q8_0",
    ]
    with log_path.open("w", encoding="utf-8") as log_file:
        process = subprocess.Popen(
            command,
            stdout=log_file,
            stderr=subprocess.STDOUT,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
    started = time.perf_counter()
    ready = wait_ready(port)
    cold_start = time.perf_counter() - started
    if not ready:
        process.terminate()
        raise RuntimeError(f"сервер не поднялся: см. {log_path}")
    return process, cold_start, log_path


def measure_model(
    model: Path, port: int, context: int, threads: int, repeats: int
) -> dict[str, Any]:
    """Замерить одну модель на всём наборе промптов."""
    baseline = gpu_used_mb()
    process, cold_start, log_path = start_server(model, port, context, threads)
    try:
        loaded = gpu_used_mb()
        # Прогрев: первый запрос холодный (инициализация CUDA-графов), в
        # статистику он не идёт — иначе TTFT малой модели окажется завышенным.
        stream_request(port, "Прогрев.", max_tokens=8)
        samples: list[dict[str, Any]] = []
        for name, prompt in PROMPTS:
            runs = [stream_request(port, prompt) for _ in range(repeats)]
            ttfts = [run["ttft_s"] for run in runs if run["ttft_s"] is not None]
            totals = [run["total_s"] for run in runs]
            samples.append(
                {
                    "prompt": name,
                    "ttft_ms": round(statistics.median(ttfts) * 1000, 1) if ttfts else None,
                    "total_ms": round(statistics.median(totals) * 1000, 1),
                    "tps": round(
                        statistics.median([run["tps"] for run in runs if run["tps"]] or [0.0]),
                        2,
                    ),
                }
            )
        return {
            "model": model.name,
            "cold_start_s": round(cold_start, 2),
            "vram_delta_mb": (loaded - baseline)
            if loaded is not None and baseline is not None
            else None,
            "log": str(log_path),
            "samples": samples,
        }
    finally:
        process.terminate()
        try:
            process.wait(timeout=30)
        except subprocess.TimeoutExpired:
            process.kill()
        wait_vram_settle(baseline)


def main() -> int:
    parser = argparse.ArgumentParser(description="Замер выигрыша от маршрутизации моделей")
    parser.add_argument("--main", default="Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf")
    parser.add_argument("--fast", default="Huihui-Qwen3.5-4B-abliterated.Q4_K_M.gguf")
    parser.add_argument("--context", type=int, default=4096)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--turns", type=int, default=1, help="реплик подряд на малой модели")
    parser.add_argument("--port", type=int, default=18700)
    parser.add_argument("--threads", type=int, default=8)
    args = parser.parse_args()

    if not SERVER.is_file():
        print(f"Не найден llama-server: {SERVER}", file=sys.stderr)
        return 1
    main_model = MODELS / args.main
    fast_model = MODELS / args.fast
    for path in (main_model, fast_model):
        if not path.is_file():
            print(f"Не найдена модель: {path}", file=sys.stderr)
            return 1

    print(f"[1/2] основная: {main_model.name} ...", flush=True)
    main_result = measure_model(main_model, args.port, args.context, args.threads, args.repeats)
    print(f"[2/2] малая:    {fast_model.name} ...", flush=True)
    fast_result = measure_model(fast_model, args.port + 1, args.context, args.threads, args.repeats)

    cold_start = fast_result["cold_start_s"]
    print()
    header = f"{'промпт':<22}{'основная':>11}{'малая':>11}{'выигрыш':>10}{'окупается':>12}"
    print(header)
    print("-" * len(header))
    verdicts = []
    for main_sample, fast_sample in zip(main_result["samples"], fast_result["samples"]):
        saving_ms = (main_sample["total_ms"] or 0) - (fast_sample["total_ms"] or 0)
        # Сколько реплик подряд нужно, чтобы загрузка малой модели окупилась.
        break_even = (
            math.ceil(cold_start * 1000 / saving_ms) if saving_ms > 0 else None
        )
        verdicts.append(
            {
                "prompt": main_sample["prompt"],
                "main_total_ms": main_sample["total_ms"],
                "fast_total_ms": fast_sample["total_ms"],
                "saving_ms": round(saving_ms, 1),
                "break_even_turns": break_even,
            }
        )
        print(
            f"{main_sample['prompt']:<22}"
            f"{_fmt(main_sample['total_ms'], ' мс'):>11}"
            f"{_fmt(fast_sample['total_ms'], ' мс'):>11}"
            f"{_fmt(saving_ms, ' мс'):>10}"
            f"{_fmt(break_even, ' репл.'):>12}"
        )

    print()
    print(f"Холодный старт малой модели: {cold_start:.2f} с")
    print(f"Проверка политики при {args.turns} репл. подряд:")
    for verdict in verdicts:
        if verdict["saving_ms"] <= 0:
            print(f"  {verdict['prompt']}: малая модель медленнее — маршрутизировать нельзя")
            continue
        # Прибыль за N реплик должна покрыть одну загрузку.
        profitable = verdict["saving_ms"] * args.turns > cold_start * 1000
        print(
            f"  {verdict['prompt']}: {'да' if profitable else 'нет'} "
            f"(экономия {verdict['saving_ms']:.0f} мс × {args.turns} "
            f"против загрузки {cold_start * 1000:.0f} мс)"
        )

    print()
    print("Скорость — только половина решения: качество этот скрипт не мерит.")
    print(json.dumps({"main": main_result, "fast": fast_result, "verdicts": verdicts},
                     ensure_ascii=False, indent=2))
    return 0


def _fmt(value: Any, suffix: str = "") -> str:
    if value is None:
        return "—"
    if isinstance(value, float):
        return f"{value:.1f}{suffix}"
    return f"{value}{suffix}"


if __name__ == "__main__":
    raise SystemExit(main())
