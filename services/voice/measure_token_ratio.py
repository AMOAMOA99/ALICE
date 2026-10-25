# -*- coding: utf-8 -*-
"""Замер реального отношения «символов на токен» на живом llama-server.

Нужен, чтобы проверить, не врёт ли консервативная оценка `chars_per_token`
в `alice_ai::context`: если реальное отношение ниже, оценка занижает число
токенов и запрос выходит за окно контекста сервера.
"""

import json
import urllib.request

SAMPLES = {
    "русский голосовой": (
        "Сейчас идёт голосовой диалог: ответ прозвучит вслух. "
        "Ответь одной короткой фразой, максимум двумя, до 12 слов."
    ),
    "русский вопрос": "Объясни простыми словами, зачем в Windows кэшировать DNS. Ответь тремя фразами.",
    "русский разговор": "Привет! Как дела? Расскажи, что нового ты умеешь делать сегодня.",
    "английский": "Explain in simple terms why Windows caches DNS.",
    "код": 'fn main() { println!("hello"); }',
    "json": '{"tool": "window.list", "args": {"limit": 10}}',
}


def tokens(port: int, text: str) -> int:
    payload = json.dumps({"content": text}).encode("utf-8")
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}/tokenize",
        data=payload,
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=60) as response:
        data = json.loads(response.read().decode("utf-8"))
    return len(data.get("tokens", []))


def main() -> int:
    port = 18700
    print(f"{'образец':22s}{'символов':>10s}{'токенов':>9s}{'симв/токен':>12s}")
    print("-" * 53)
    for name, text in SAMPLES.items():
        count = tokens(port, text)
        ratio = len(text) / count if count else 0.0
        print(f"{name:22s}{len(text):>10d}{count:>9d}{ratio:>12.2f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
