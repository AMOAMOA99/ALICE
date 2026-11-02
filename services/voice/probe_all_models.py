# -*- coding: utf-8 -*-
"""Проверка размещения моделей в VRAM по реальным файлам GGUF.

До исправления парсера (`bool` в GGUF занимает 1 байт, а не 4) файлы
Qwen3/Qwen2.5 не разбирались: число слоёв и словарь читались как мусор,
из-за чего `-ngl` выбирался неверно.

Скрипт поднимает llama-server на каждой модели с `-ngl 99` и смотрит,
сколько слоёв сервер положил на GPU (`/props`), и отвечает ли модель.
"""

import json
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

RUNTIME = Path.home() / "AppData" / "Local" / "IXI" / "runtime"
SERVER = RUNTIME / "cuda" / "llama-server.exe"
MODELS = RUNTIME / "models"

TARGETS = [
    "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf",
    "Huihui-Qwen3.5-4B-abliterated.Q4_K_M.gguf",
    "Qwen3-8B-Q4_K_M.gguf",
    "huihui-ai.Qwen3-4B-abliterated.Q4_K_M.gguf",
    "Qwen2.5-1.5B-Instruct-abliterated.Q4_K_M.gguf",
]


def wait_ready(port: int, timeout: float = 180.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(
                f"http://127.0.0.1:{port}/health", timeout=3
            ) as response:
                if response.status == 200:
                    return True
        except (urllib.error.URLError, OSError, TimeoutError):
            time.sleep(0.5)
    return False


def props(port: int) -> dict:
    with urllib.request.urlopen(f"http://127.0.0.1:{port}/props", timeout=30) as response:
        return json.loads(response.read().decode("utf-8"))


def gpu_layers_from_log(log: Path) -> int | None:
    """Число слоёв на GPU из журнала запуска llama-server.

    `/props` в этой сборке не отдаёт `n_gpu_layers`, но сервер пишет его
    при загрузке модели: `load_tensors: offloaded X/Y layers to GPU`.
    """
    try:
        text = log.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None
    match = re.search(r"offloaded (\d+)/(\d+) layers to GPU", text)
    if match:
        return int(match.group(1))
    match = re.search(r"n_gpu_layers\s*=\s*(\d+)", text)
    return int(match.group(1)) if match else None


def vram_used_mb() -> int | None:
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


def ask(port: int, question: str) -> str:
    payload = {
        "model": "local",
        "messages": [{"role": "user", "content": question}],
        "stream": False,
        "max_tokens": 32,
        "temperature": 0.0,
        "chat_template_kwargs": {"enable_thinking": False},
    }
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/v1/chat/completions",
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=300) as response:
        data = json.loads(response.read().decode("utf-8"))
    return data["choices"][0]["message"]["content"].strip()


def probe(name: str, port: int) -> dict:
    path = MODELS / name
    args = [
        str(SERVER),
        "-m", str(path),
        "--host", "127.0.0.1",
        "--port", str(port),
        "-c", "4096",
        "-ngl", "99",
        "-np", "1",
        "-t", "8",
        "-tb", "8",
        "--flash-attn", "on",
        "--jinja",
        "--reasoning", "off",
    ]
    log = Path.home() / "AppData" / "Local" / "Temp" / "opencode" / f"probe-{port}.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    with log.open("w", encoding="utf-8") as handle:
        process = subprocess.Popen(
            args,
            stdout=handle,
            stderr=subprocess.STDOUT,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
    try:
        if not wait_ready(port):
            return {"model": name, "error": "сервер не поднялся"}
        info = props(port)
        vram = vram_used_mb()
        answer = ask(port, "Сколько будет 17 умножить на 23? Ответь только числом.")
        return {
            "model": name,
            "n_gpu_layers": gpu_layers_from_log(log),
            "vram_mb": vram,
            "n_ctx": info.get("default_generation_settings", {}).get("n_ctx"),
            "answer": answer,
        }
    finally:
        process.terminate()
        try:
            process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            process.kill()
        time.sleep(1.0)


def main() -> int:
    if not SERVER.is_file():
        print(f"Нет runtime: {SERVER}")
        return 1
    print(f"{'модель':38s}{'VRAM, МБ':>10s}{'контекст':>10s}  ответ")
    print("-" * 92)
    for index, name in enumerate(TARGETS):
        if not (MODELS / name).is_file():
            print(f"{name:38s}нет файла")
            continue
        result = probe(name, 18900 + index)
        if "error" in result:
            print(f"{name:38s}{result['error']:>14s}")
            continue
        layers = result["vram_mb"]
        layers_text = str(layers) if layers is not None else "?"
        print(
            f"{name:38s}{layers_text:>10}"
            f"{result['n_ctx']:>10}  {result['answer']!r}"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
