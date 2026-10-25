# -*- coding: utf-8 -*-
"""Сверка следования инструкциям между моделями.

Арифметика — не весь «качество». В голосовом режиме важно ещё:
* ответ короткий (иначе секунды синтеза);
* нет markdown и эмодзи (их читают вслух);
* время берётся из переданных часов, а не выдумывается;
* на действие отвечает фразой, а не отказом.

Скрипт печатает ответы по каждому пункту — так видно не только «прошло/не
прошло», но и как именно модель ответила.
"""

import json
import sys
import time
import urllib.request

VOICE_RULES = (
    "Сейчас идёт голосовой диалог: ответ прозвучит вслух. "
    "Ответь одной короткой фразой, максимум двумя, до 12 слов. "
    "Без списков, без markdown, без эмодзи, без ссылок, без представления себя. "
    "Время и дату бери из строк ниже, не придумывай. "
    "Дату и день недели произноси только если спросили именно их. "
    "Если нужно действие — выполни его инструментом и одной фразой скажи, что сделано. "
    "Если просят посчитать — посчитай в уме точно и назови только результат числом."
)
CLOCK = "Локальное время машины: 14:32.\nСегодня: воскресенье, 25 октября 2026."

CHECKS = [
    ("часы", "Сколько сейчас времени?", ["14:32"]),
    ("короткий ответ", "Привет! Как дела?", []),
    ("без markdown", "Назови три вида фруктов.", []),
    ("действие", "Открой YouTube в браузере.", []),
    ("не выдумывает дату", "Какой сегодня день недели?", ["воскресенье"]),
]


def ask(port: int, question: str) -> str:
    payload = {
        "model": "local",
        "messages": [
            {"role": "system", "content": VOICE_RULES + "\n" + CLOCK},
            {"role": "user", "content": question},
        ],
        "stream": False,
        "max_tokens": 160,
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


def main() -> int:
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 18961
    label = sys.argv[2] if len(sys.argv) > 2 else "модель"
    print(f"=== {label} (порт {port}) ===")
    for name, question, expected in CHECKS:
        answer = ask(port, question)
        words = len(answer.split())
        flags = []
        if words > 12:
            flags.append(f"ДЛИННЫЙ ({words} слов)")
        if any(mark in answer for mark in ("*", "#", "- ", "1.")):
            flags.append("MARKDOWN")
        if any(char in answer for char in ("🙂", "😀", "👍", "✨")):
            flags.append("ЭМОДЗИ")
        for want in expected:
            if want.lower() not in answer.lower():
                flags.append(f"НЕТ «{want}»")
        mark = "ок" if not flags else ", ".join(flags)
        print(f"  {name:20s} {words:2d} слов  {answer!r}  [{mark}]")
    return 0


if __name__ == "__main__":
    sys.exit(main())
