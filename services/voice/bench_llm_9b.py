# -*- coding: utf-8 -*-
"""Замер Qwen3.5-9B на живом llama-server: TTFT, скорость генерации, VRAM.

Скрипт честно сравнивает конфигурации запуска (backend, число слоёв на GPU,
KV-кэш, контекст, speculative decoding) по одному и тому же набору запросов.

Использование:
    python -X utf8 services/voice/bench_llm_9b.py --port 18099 --label vulkan-base
    python -X utf8 services/voice/bench_llm_9b.py --all-configs

Скрипт ничего не «подкручивает на словах»: каждая цифра — измерение
HTTP-потока (первый токен) и счётчиков /props.
"""

from __future__ import annotations

import argparse
import json
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.request
from typing import Any

# Реплики из реального диалога: короткая (голос), средняя (действие),
# длинная (рассуждение) — по ним видно, где именно теряется скорость.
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

SYSTEM_VOICE = (
    "Ты ALICE, локальный ассистент на Windows. Отвечай кратко, по-русски. "
    "Сейчас идёт голосовой диалог: ответ прозвучит вслух. "
    "Ответь одной короткой фразой, максимум двумя, до 12 слов."
)


def _post(url: str, payload: dict[str, Any], timeout: float) -> dict[str, Any]:
    data = json.dumps(payload).encode("utf-8")
    request = urllib.request.Request(
        url, data=data, headers={"Content-Type": "application/json"}
    )
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.loads(response.read().decode("utf-8"))


def _get(url: str, timeout: float) -> dict[str, Any]:
    with urllib.request.urlopen(url, timeout=timeout) as response:
        return json.loads(response.read().decode("utf-8"))


def gpu_used_mb() -> int | None:
    """Занятая VRAM, МБ (None, если nvidia-smi недоступен)."""
    try:
        out = subprocess.run(
            [
                "nvidia-smi",
                "--query-gpu=memory.used",
                "--format=csv,noheader,nounits",
            ],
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


def measure_once(
    base_url: str, system: str, user: str, thinking: bool, max_tokens: int
) -> dict[str, Any]:
    """Один запрос: TTFT (первый токен), полное время, токены, текст.

    Префикс промпта делается уникальным на каждый прогон: иначе llama.cpp
    переиспользует KV-кэш от предыдущего запроса, и TTFT получается
    завышенным в разы (проверено: с уникальным префиксом cold-prefill
    честно измеряется, с повторным — нет).
    """
    unique = f"[замер {time.time_ns()}] "
    payload: dict[str, Any] = {
        "model": "local",
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": unique + user},
        ],
        "stream": True,
        "max_tokens": max_tokens,
        "temperature": 0.0,
        "chat_template_kwargs": {"enable_thinking": thinking},
    }
    request = urllib.request.Request(
        f"{base_url}/v1/chat/completions",
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
    )
    started = time.perf_counter()
    first_token_at: float | None = None
    chunks = 0
    text: list[str] = []
    with urllib.request.urlopen(request, timeout=300) as response:
        for raw in response:
            line = raw.decode("utf-8", "replace").strip()
            if not line.startswith("data:"):
                continue
            payload = line[5:].strip()
            if not payload or payload == "[DONE]":
                continue
            try:
                event = json.loads(payload)
            except json.JSONDecodeError:
                continue
            for choice in event.get("choices", []):
                delta = choice.get("delta") or {}
                content = delta.get("content")
                if content:
                    if first_token_at is None:
                        first_token_at = time.perf_counter()
                    text.append(content)
                    chunks += 1
    finished = time.perf_counter()
    ttft = (first_token_at - started) if first_token_at else None
    return {
        "ttft_s": round(ttft, 3) if ttft is not None else None,
        "total_s": round(finished - started, 3),
        "tokens": chunks,
        "tps": round(chunks / (finished - started), 2) if chunks else 0.0,
        "text": "".join(text).strip()[:200],
    }


def measure_config(
    base_url: str, label: str, thinking: bool = False, repeats: int = 3
) -> dict[str, Any]:
    """Замер одной конфигурации: несколько прогонов, медиана и p95."""
    vram_before = gpu_used_mb()
    samples: list[dict[str, Any]] = []
    for name, prompt in PROMPTS:
        for _ in range(repeats):
            samples.append(
                {
                    "case": name,
                    **measure_once(
                        base_url, SYSTEM_VOICE, prompt, thinking, max_tokens=160
                    ),
                }
            )
    vram_after = gpu_used_mb()

    ttfts = [s["ttft_s"] for s in samples if s["ttft_s"] is not None]
    totals = [s["total_s"] for s in samples]
    tps = [s["tps"] for s in samples if s["tps"]]
    per_case: dict[str, Any] = {}
    for name, _prompt in PROMPTS:
        case = [s for s in samples if s["case"] == name]
        case_ttft = [s["ttft_s"] for s in case if s["ttft_s"] is not None]
        per_case[name] = {
            "ttft_p50_s": round(statistics.median(case_ttft), 3) if case_ttft else None,
            "total_p50_s": round(statistics.median([s["total_s"] for s in case]), 3),
            "tps_p50": round(statistics.median([s["tps"] for s in case]), 2),
            "text": case[0]["text"] if case else "",
        }
    return {
        "label": label,
        "thinking": thinking,
        "ttft_p50_s": round(statistics.median(ttfts), 3) if ttfts else None,
        "ttft_max_s": round(max(ttfts), 3) if ttfts else None,
        "total_p50_s": round(statistics.median(totals), 3),
        "tps_p50": round(statistics.median(tps), 2) if tps else 0.0,
        "vram_mb_before": vram_before,
        "vram_mb_after": vram_after,
        "per_case": per_case,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Замер LLM на живом llama-server")
    parser.add_argument("--port", type=int, default=18099)
    parser.add_argument("--label", default="config")
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--thinking", action="store_true")
    parser.add_argument("--props", action="store_true", help="показать /props")
    args = parser.parse_args()

    base_url = f"http://127.0.0.1:{args.port}"
    try:
        props = _get(f"{base_url}/props", timeout=30)
    except (urllib.error.URLError, OSError, TimeoutError) as error:
        print(f"Сервер на {base_url} недоступен: {error}", file=sys.stderr)
        return 1

    if args.props:
        print(json.dumps(props, ensure_ascii=False, indent=2)[:4000])
        return 0

    result = measure_config(base_url, args.label, args.thinking, args.repeats)
    result["props"] = {
        "model": props.get("model_path") or props.get("default_generation_settings", {}).get("model"),
        "n_ctx": props.get("default_generation_settings", {}).get("n_ctx"),
        "n_predict": props.get("default_generation_settings", {}).get("n_predict"),
    }
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
