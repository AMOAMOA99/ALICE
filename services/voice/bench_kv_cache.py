# -*- coding: utf-8 -*-
"""Замер VRAM KV-кэша: f16 / q8_0 / q4_0 на живом llama-server.

Скрипт отвечает на один вопрос: сколько VRAM освобождает переход между
типами квантования KV-кэша **на этой машине и этой модели**, и во что
обходится скорость.

Откуда берутся цифры
--------------------
1. `KV buffer size = N MiB` из лога llama-server — это фактический размер,
   который выделил сам llama.cpp. Не оценка, не «примерно».
2. `nvidia-smi memory.used` до старта и после загрузки — разница показывает
   полное потребление (веса + KV + буферы вычислений).
3. TTFT и токены/с — по HTTP-потоку, как в `bench_configs.py`.

Зачем сверять с оценкой
-----------------------
`ixi_ai::kv_cache` считает размер аналитически по метаданным GGUF. Если
оценка расходится с `KV buffer size`, значит арифметика врёт, и планировать
VRAM по ней нельзя. Скрипт печатает расхождение в процентах.

Важное предупреждение
---------------------
Квантованный V-кэш требует Flash Attention: без `--flash-attn on`
llama.cpp вообще не создаст контекст («quantized V cache requires
flash_attn to be enabled»). Скрипт всегда передаёт `--flash-attn on`,
поэтому режим `f16` тоже идёт с включённой Flash Attention — иначе
сравнение было бы нечестным.

Использование:
    python -X utf8 services/voice/bench_kv_cache.py
    python -X utf8 services/voice/bench_kv_cache.py --model Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf
    python -X utf8 services/voice/bench_kv_cache.py --context 4096 --repeats 3
"""

from __future__ import annotations

import argparse
import json
import os
import re
import statistics
import subprocess
import sys
import time
import urllib.error
import urllib.request
from dataclasses import dataclass
from pathlib import Path
from typing import Any

RUNTIME = Path(os.environ.get("LOCALAPPDATA", "")) / "IXI" / "runtime"
MODELS = RUNTIME / "models"
SERVER = RUNTIME / "cuda" / "llama-server.exe"

# Реплики из реального диалога: короткая (голос), действие, рассуждение.
PROMPTS: list[tuple[str, str]] = [
    ("voice_short", "Сколько сейчас времени?"),
    ("action", "Открой YouTube в браузере."),
    (
        "long",
        "Объясни простыми словами, зачем в Windows кэшировать DNS. "
        "Ответь тремя фразами.",
    ),
]

SYSTEM_VOICE = (
    "Ты IXI, локальный ассистент на Windows. Отвечай кратко, по-русски. "
    "Ответь одной короткой фразой, максимум двумя, до 12 слов."
)

# Типы KV-кэша в порядке убывания качества.
DTYPES = ["f16", "q8_0", "q4_0"]

# llama.cpp: "llama_kv_cache:      CUDA0 KV buffer size =   604.00 MiB"
KV_BUFFER_RE = re.compile(r"KV buffer size =\s*([\d.]+)\s*MiB")
# Признак того, что квантование реально применилось.
QUANT_HINT_RE = re.compile(r"enabling flash_attn since it is required for quantized V cache")
# Явный отказ llama.cpp создать контекст.
KV_ERROR_RE = re.compile(
    r"quantized V cache requires flash_attn|does not divide n_embd_head|Unsupported cache type"
)


@dataclass
class Case:
    """Одна конфигурация запуска."""

    dtype: str
    port: int

    def command(self, model: Path, context: int, threads: int) -> list[str]:
        args = [
            str(SERVER),
            "-m",
            str(model),
            "--host",
            "127.0.0.1",
            "--port",
            str(self.port),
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
            # Обязательно для квантованного V-кэша; для f16 — чтобы
            # сравнение шло в одинаковых условиях.
            "--flash-attn",
            "on",
            # Флаги именно --cache-type-k/-v: общего --kv-cache-dtype
            # в llama.cpp не существует.
            "--cache-type-k",
            self.dtype,
            "--cache-type-v",
            self.dtype,
        ]
        return args


def gpu_used_mb() -> int | None:
    """Занятая VRAM, МБ (None, если nvidia-smi недоступен)."""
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


def wait_ready(port: int, timeout: float = 120.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(
                f"http://127.0.0.1:{port}/health", timeout=3
            ) as response:
                if response.status == 200:
                    return True
        except (urllib.error.URLError, OSError, TimeoutError):
            time.sleep(0.3)
    return False


def wait_vram_settle(baseline: int | None, timeout: float = 30.0) -> None:
    """Дождаться, пока драйвер вернёт VRAM после остановки сервера.

    Без этого «до» следующего прогона окажется завышенным на остаток
    предыдущего, и разница покажет экономию, которой нет.
    """
    if baseline is None:
        time.sleep(2.0)
        return
    deadline = time.time() + timeout
    while time.time() < deadline:
        used = gpu_used_mb()
        if used is not None and used <= baseline + 128:
            return
        time.sleep(0.5)


def stream_request(port: int, prompt: str, max_tokens: int = 160) -> dict[str, Any]:
    """Один запрос с потоковым чтением: TTFT по первому токену.

    Префикс уникален на каждый прогон: повторный промпт получает готовый
    KV-кэш от предыдущего запроса и завышает TTFT в разы.
    """
    payload = {
        "model": "local",
        "messages": [
            {"role": "system", "content": SYSTEM_VOICE},
            {"role": "user", "content": f"[замер {time.time_ns()}] {prompt}"},
        ],
        "stream": True,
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
    first_at: float | None = None
    chunks = 0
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
                if delta.get("content"):
                    if first_at is None:
                        first_at = time.perf_counter()
                    chunks += 1
    finished = time.perf_counter()
    ttft = (first_at - started) if first_at else None
    return {
        "ttft_s": ttft,
        "total_s": finished - started,
        "tokens": chunks,
        "tps": chunks / (finished - started) if chunks else 0.0,
    }


def measure(case: Case, model: Path, context: int, threads: int, repeats: int) -> dict[str, Any]:
    """Поднять сервер с одним типом KV, замерить, погасить."""
    baseline = gpu_used_mb()
    log_path = Path(os.environ.get("TEMP", ".")) / "ixi-kv-bench" / f"{case.dtype}.log"
    log_path.parent.mkdir(parents=True, exist_ok=True)

    with log_path.open("w", encoding="utf-8") as log_file:
        process = subprocess.Popen(
            case.command(model, context, threads),
            stdout=log_file,
            stderr=subprocess.STDOUT,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )

    try:
        if not wait_ready(case.port):
            log_text = log_path.read_text(encoding="utf-8", errors="replace")
            reason = "сервер не поднялся"
            if KV_ERROR_RE.search(log_text):
                reason += " (llama.cpp отказал в KV-кэше — см. лог)"
            return {"dtype": case.dtype, "error": reason, "log": str(log_path)}

        loaded = gpu_used_mb()
        # Прогрев: первый запрос холодный (инициализация CUDA-графов).
        stream_request(case.port, PROMPTS[0][1], max_tokens=16)

        samples = [
            stream_request(case.port, prompt)
            for _name, prompt in PROMPTS
            for _ in range(repeats)
        ]
        after = gpu_used_mb()

        log_text = log_path.read_text(encoding="utf-8", errors="replace")
        buffers = [float(value) for value in KV_BUFFER_RE.findall(log_text)]
        kv_mib = sum(buffers) if buffers else None

        ttfts = [s["ttft_s"] for s in samples if s["ttft_s"] is not None]
        tps = [s["tps"] for s in samples if s["tps"]]
        return {
            "dtype": case.dtype,
            "kv_mib_reported": round(kv_mib, 1) if kv_mib is not None else None,
            "kv_buffers": len(buffers),
            "quantization_confirmed": bool(QUANT_HINT_RE.search(log_text)),
            "vram_mb_baseline": baseline,
            "vram_mb_loaded": loaded,
            "vram_mb_after_requests": after,
            "vram_delta_mb": (loaded - baseline)
            if loaded is not None and baseline is not None
            else None,
            "ttft_p50_ms": round(statistics.median(ttfts) * 1000, 1) if ttfts else None,
            "tps_p50": round(statistics.median(tps), 2) if tps else None,
            "log": str(log_path),
        }
    finally:
        process.terminate()
        try:
            process.wait(timeout=30)
        except subprocess.TimeoutExpired:
            process.kill()
        wait_vram_settle(baseline)


def estimate_mib(model: Path, context: int) -> dict[str, float] | None:
    """Аналитическая оценка из метаданных GGUF (для сверки с логом).

    Считает по тем же правилам, что `ixi_ai::kv_cache`: строка
    `kv_heads × head_dim` на слой, два тензора (K и V), блоки по 32 элемента.
    """
    sys.path.insert(0, str(Path(__file__).parent))
    try:
        from gguf_meta import read_metadata
    except ImportError:
        return None
    try:
        meta = read_metadata(model)
    except (OSError, ValueError, EOFError):
        return None

    arch = meta.get("general.architecture")
    if not isinstance(arch, str):
        return None
    kv_heads = meta.get(f"{arch}.attention.head_count_kv")
    head_count = meta.get(f"{arch}.attention.head_count")
    embedding = meta.get(f"{arch}.embedding_length")
    layers = meta.get("block_count")
    if not all(isinstance(v, int) and v > 0 for v in (kv_heads, head_count, embedding, layers)):
        return None

    head_dim = meta.get(f"{arch}.attention.key_length") or embedding // head_count
    row = kv_heads * head_dim

    def row_bytes(dtype: str) -> int:
        if dtype == "f16":
            return row * 2
        block = 34 if dtype == "q8_0" else 18
        return -(-row // 32) * block

    return {
        dtype: row_bytes(dtype) * context * layers * 2 / (1024 * 1024)
        for dtype in DTYPES
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Замер VRAM KV-кэша llama.cpp")
    parser.add_argument("--model", default="Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf")
    parser.add_argument("--context", type=int, default=4096)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--port", type=int, default=18600)
    parser.add_argument("--threads", type=int, default=8)
    parser.add_argument(
        "--dtypes", default=",".join(DTYPES), help="список через запятую"
    )
    args = parser.parse_args()

    if not SERVER.is_file():
        print(f"Не найден llama-server: {SERVER}", file=sys.stderr)
        return 1
    model = MODELS / args.model
    if not model.is_file():
        print(f"Не найдена модель: {model}", file=sys.stderr)
        return 1

    estimate = estimate_mib(model, args.context)
    chosen = [value.strip() for value in args.dtypes.split(",") if value.strip()]

    results: list[dict[str, Any]] = []
    for index, dtype in enumerate(chosen):
        case = Case(dtype=dtype, port=args.port + index)
        print(f"[{index + 1}/{len(chosen)}] KV {dtype} ...", flush=True)
        result = measure(case, model, args.context, args.threads, args.repeats)
        if estimate and "kv_mib_reported" in result and result["kv_mib_reported"]:
            expected = estimate.get(dtype)
            if expected:
                delta = (result["kv_mib_reported"] - expected) / expected * 100
                result["kv_mib_estimate"] = round(expected, 1)
                result["estimate_error_pct"] = round(delta, 1)
        results.append(result)

    print()
    header = (
        f"{'KV':<6}{'KV лог':>10}{'оценка':>10}{'Δ%':>7}"
        f"{'VRAM Δ':>10}{'TTFT p50':>11}{'tok/s':>8}{'fa':>5}"
    )
    print(header)
    print("-" * len(header))
    for item in results:
        if "error" in item:
            print(f"{item['dtype']:<6}{item['error']}")
            continue
        print(
            f"{item['dtype']:<6}"
            f"{_fmt(item.get('kv_mib_reported'), 'МиБ'):>10}"
            f"{_fmt(item.get('kv_mib_estimate'), 'МиБ'):>10}"
            f"{_fmt(item.get('estimate_error_pct'), '%'):>7}"
            f"{_fmt(item.get('vram_delta_mb'), 'МБ'):>10}"
            f"{_fmt(item.get('ttft_p50_ms'), 'мс'):>11}"
            f"{_fmt(item.get('tps_p50')):>8}"
            f"{'да' if item.get('quantization_confirmed') else '—':>5}"
        )

    print()
    print(json.dumps(results, ensure_ascii=False, indent=2))
    return 0


def _fmt(value: Any, suffix: str = "") -> str:
    if value is None:
        return "—"
    if isinstance(value, float):
        return f"{value:.1f}{suffix}"
    return f"{value}{suffix}"


if __name__ == "__main__":
    raise SystemExit(main())
