"""Замер одной модели на OpenAI-совместимом сервере: скорость и качество.

Один и тот же сценарий для разных движков: llama-server ALICE (9B/4B) и
escha-сервер (Qwen3.8-27B-Escha-W2). Сравнение честное, потому что метрики
снимаются по HTTP, а не изнутри движка.

Скорость:
  * TTFT — время до первого токена стрима (тёплый прогон после холодного);
  * генерация — токены/с из usage стрима;
  * промпт-обработка — prompt_tokens / TTFT длинного промпта.

Качество — мини-оценка ``hard_tasks_ru.json``: задачи с точным ответом
(математика, логика, трассировка кода). Модель просим закончить строкой
«ОТВЕТ: <значение>», ответ извлекается и сравнивается с эталоном.

Запуск:
  python bench_model.py --base-url http://127.0.0.1:8791/v1 --label Qwen3.5-9B-q4
  python bench_model.py --base-url http://127.0.0.1:30000/v1 --model Qwen3.8-27B-Escha-W2 \
      --label 27B-W2 --max-tokens 4096

VRAM снимается nvidia-smi, если он доступен; иначе столбец пропускается.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

TASKS_PATH = Path(__file__).with_name("hard_tasks_ru.json")


def post_chat(base_url: str, model: str, messages: list[dict], max_tokens: int,
              stream: bool, timeout: float = 600.0):
    """POST /chat/completions; для стрима возвращает (генератор, запись-заглушку)."""
    body = json.dumps({
        "model": model,
        "messages": messages,
        "max_tokens": max_tokens,
        "temperature": 0.0,
        "stream": stream,
        **({"stream_options": {"include_usage": True}} if stream else {}),
    }).encode("utf-8")
    req = urllib.request.Request(
        f"{base_url.rstrip('/')}/chat/completions",
        data=body,
        headers={"Content-Type": "application/json"},
    )
    response = urllib.request.urlopen(req, timeout=timeout)
    if not stream:
        return json.loads(response.read())
    return response


def stream_one(base_url: str, model: str, prompt: str, max_tokens: int) -> dict:
    """Один запрос стримом: TTFT, токены, длительность генерации.

    TTFT — по первому токену любого типа: thinking-модели сначала шлют
    reasoning_content, и модель «отвечает» уже тогда. Отдельно считается
    время до первого видимого содержимого (content) — для thinking-моделей
    это сильно больше TTFT, и разница честно показывается в отчёте.
    """
    messages = [{"role": "user", "content": prompt}]
    response = post_chat(base_url, model, messages, max_tokens, stream=True)
    first_token: float | None = None
    first_content: float | None = None
    chunk_tokens = 0
    completion_tokens = 0
    end = start = time.perf_counter()
    for raw in response:
        line = raw.decode("utf-8").strip()
        if not line.startswith("data:"):
            continue
        payload = line[5:].strip()
        if payload == "[DONE]":
            break
        chunk = json.loads(payload)
        if chunk.get("usage"):
            completion_tokens = chunk["usage"].get("completion_tokens", completion_tokens)
        choices = chunk.get("choices") or []
        delta = (choices[0].get("delta") or {}) if choices else {}
        emitted = False
        if delta.get("reasoning_content"):
            emitted = True
        if delta.get("content"):
            emitted = True
            if first_content is None:
                first_content = time.perf_counter()
        if emitted:
            chunk_tokens += 1
            if first_token is None:
                first_token = time.perf_counter()
            end = time.perf_counter()
    tokens = completion_tokens or chunk_tokens
    if first_token is None:
        return {"ttft_ms": None, "tokens": 0, "gen_ms": None, "ttft_content_ms": None}
    return {
        "ttft_ms": (first_token - start) * 1000.0,
        "tokens": tokens,
        "gen_ms": (end - first_token) * 1000.0,
        "ttft_content_ms": (first_content - start) * 1000.0 if first_content else None,
    }


def gpu_vram_mib() -> float | None:
    """Вся занятая VRAM через nvidia-smi; None, если он недоступен."""
    try:
        out = subprocess.run(
            ["nvidia-smi", "--query-gpu=memory.used", "--format=csv,noheader,nounits"],
            capture_output=True, text=True, timeout=15, check=True,
        )
        return float(out.stdout.strip().splitlines()[0])
    except Exception:
        return None


def measure_speed(base_url: str, model: str, max_tokens: int) -> list[str]:
    lines = []

    short = "Объясни простыми словами, что такое DNS. " * 3
    long_prompt = (
        "Ниже длинный технический текст. Прочитай его целиком и ответь на вопрос в конце.\n"
        + "Ядро операционной системы планирует потоки, управляет виртуальной памятью "
        "и обеспечивает изоляцию процессов друг от друга. " * 130
        + "\nВопрос: перечисли три обязанности ядра одним предложением."
    )

    vram = gpu_vram_mib()

    # Холодный прогон — греть кеш движка и токенизатора; в таблицу не идёт.
    stream_one(base_url, model, short, 32)

    runs = [stream_one(base_url, model, short, max_tokens) for _ in range(2)]
    best = min((r for r in runs if r["ttft_ms"] is not None), key=lambda r: r["ttft_ms"])
    content_note = ""
    if best["ttft_content_ms"] is not None:
        content_note = f"; до видимого текста {best['ttft_content_ms']:.0f} мс"
    lines.append(
        f"короткий промпт: TTFT {best['ttft_ms']:.0f} мс{content_note}; "
        f"генерация {best['tokens']} ток за {best['gen_ms']:.0f} мс "
        f"= {best['tokens'] / (best['gen_ms'] / 1000.0):.1f} ток/с"
    )

    long_run = stream_one(base_url, model, long_prompt, max_tokens)
    if long_run["ttft_ms"] is not None:
        lines.append(
            f"длинный промпт (~2000 ток): TTFT {long_run['ttft_ms']:.0f} мс "
            f"(~{2000 / (long_run['ttft_ms'] / 1000.0):.0f} ток/с обработка промпта); "
            f"генерация {long_run['tokens'] / (long_run['gen_ms'] / 1000.0):.1f} ток/с"
        )

    if vram is not None:
        vram_after = gpu_vram_mib()
        lines.append(f"VRAM: {vram:.0f} МиБ до, {vram_after:.0f} МиБ под нагрузкой")
    return lines


# ─── мини-оценка качества ────────────────────────────────────────────────────

_NUM = re.compile(r"-?\d+(?:[.,]\d+)?")
_FRAC = re.compile(r"-?\d+\s*/\s*\d+")


def extract_answer(text: str, free_form: bool) -> str:
    """Вынуть «ОТВЕТ: …» (последнее вхождение) или последнее число."""
    marker = text.lower()
    positions = [m.end() for m in re.finditer(r"ответ\s*[:\-]?", marker)]
    tail = text[positions[-1]:] if positions else text.rsplit("\n", 1)[-1]
    # Срезаем мысли/пояснения: берём только первую строку после маркера.
    tail = tail.strip().split("\n")[0]
    if free_form:
        return _normalize(tail)
    fraction = _FRAC.search(tail)
    if fraction:
        return _normalize(fraction.group(0))
    number = _NUM.search(tail.replace(" ", ""))
    if number:
        return _normalize(number.group(0))
    return _normalize(tail)


def _normalize(text: str) -> str:
    text = text.lower().strip()
    # Десятичный разделитель между цифрами (запятая и точка) переживает
    # чистку пунктуации: «2,4»/«2.4» не должны превращаться в «2 4».
    text = re.sub(r"(?<=\d)[.,](?=\d)", "\x00", text)
    text = re.sub(r"[«»\"'—–\-.,!?;:()]+", " ", text)
    text = text.replace("\x00", ".")
    text = re.sub(r"\s+", " ", text)
    return text.strip()


def same_answer(expected: list[str], got: str) -> bool:
    for candidate in expected:
        want = _normalize(candidate)
        if got == want:
            return True
        try:
            if abs(float(got) - float(want)) < 1e-6:
                return True
        except ValueError:
            pass
        # Дробь «1/6» против «0.1667».
        if "/" in want:
            try:
                num, den = want.split("/")
                if abs(float(got) - float(num) / float(den)) < 1e-4:
                    return True
            except (ValueError, ZeroDivisionError):
                pass
    return False


def measure_quality(base_url: str, model: str, max_tokens: int) -> tuple[list[str], int, int]:
    tasks = json.loads(TASKS_PATH.read_text(encoding="utf-8"))["задачи"]
    rows: list[str] = []
    passed = total = 0
    for task in tasks:
        total += 1
        free_form = bool(task.get("свободная_форма"))
        try:
            response = post_chat(
                base_url, model,
                [{"role": "user", "content": task["промпт"]}],
                max_tokens, stream=False,
            )
            text = response["choices"][0]["message"]["content"] or ""
        except Exception as error:  # noqa: BLE001 — отчёт важнее типа ошибки
            rows.append(f"  [СБОЙ] {task['id']}: запрос не прошёл ({error})")
            continue
        # Мысли thinking-моделей вырезаем: ответ после закрывающего тега.
        text = re.sub(r"^.*?</think>", "", text, flags=re.DOTALL)
        got = extract_answer(text, free_form)
        ok = any(w in got for w in (_normalize(w0) for w0 in task["ответы"])) \
            if free_form else same_answer(task["ответы"], got)
        passed += int(ok)
        rows.append(f"  [{'верно' if ok else 'неверно'}] {task['id']}: {got[:60]}")
    return rows, passed, total


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base-url", required=True, help="например http://127.0.0.1:8791/v1")
    parser.add_argument("--model", default="default", help="имя модели для API")
    parser.add_argument("--label", default="модель", help="подпись в отчёте")
    parser.add_argument("--max-tokens", type=int, default=1024,
                        help="потолок генерации; thinking-моделям задавайте больше")
    parser.add_argument("--skip-speed", action="store_true")
    parser.add_argument("--skip-quality", action="store_true")
    args = parser.parse_args()

    print(f"=== {args.label} ({args.base_url}) ===")
    if not args.skip_speed:
        for line in measure_speed(args.base_url, args.model, args.max_tokens):
            print(line)
    if not args.skip_quality:
        rows, passed, total = measure_quality(args.base_url, args.model, args.max_tokens)
        for row in rows:
            print(row)
        print(f"итог качества: {passed}/{total} = {100.0 * passed / total:.0f}%")
    return 0


if __name__ == "__main__":
    sys.exit(main())
