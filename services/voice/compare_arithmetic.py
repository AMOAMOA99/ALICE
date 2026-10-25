# -*- coding: utf-8 -*-
"""Сверка арифметики между моделями: 9B против 4B.

Цель — честно ответить на вопрос «9B лучше 4B по качеству?». Одного
вопроса мало: модель может ошибаться изредка, а отличия видны только на
серии. Скрипт гоняет одинаковый набор по всем поднятым серверам и печатает
сводку: сколько ответов верных и какие задания провалились.
"""

import json
import sys
import urllib.request

# Пороги серверов: порт -> подпись.
SERVERS = [
    (18961, "Qwen3.5-9B"),
    (18960, "Qwen3-4B"),
]

# (вопрос, ожидаемый ответ)
TASKS = [
    ("Сколько будет 17 умножить на 23? Ответь только числом.", "391"),
    ("Сколько будет 19 умножить на 17? Ответь только числом.", "323"),
    ("Сколько будет 23 умножить на 13? Ответь только числом.", "299"),
    ("Сколько будет 47 умножить на 6? Ответь только числом.", "282"),
    ("Сколько будет 128 плюс 364? Ответь только числом.", "492"),
    ("Сколько будет 1000 минус 387? Ответь только числом.", "613"),
    ("Сколько будет 56 умножить на 78? Ответь только числом.", "4368"),
    ("Сколько будет 91 плюс 809? Ответь только числом.", "900"),
    ("Сколько будет 144 умножить на 12? Ответь только числом.", "1728"),
    ("Сколько будет 2000 минус 1256? Ответь только числом.", "744"),
]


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


def ask(port: int, question: str, voice: bool = False) -> str:
    system = (VOICE_RULES + "\n" + CLOCK) if voice else "Отвечай кратко, по-русски."
    payload = {
        "model": "local",
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": question},
        ],
        "stream": False,
        "max_tokens": 48,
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


def digits(text: str) -> str:
    return "".join(char for char in text if char.isdigit())


def main() -> int:
    for port, label in SERVERS:
        for voice in (False, True):
            mode = "голос" if voice else "текст"
            print(f"\n=== {label} · {mode} (порт {port}) ===")
            correct = 0
            for question, expected in TASKS:
                answer = ask(port, question, voice)
                got = digits(answer)
                ok = got == expected
                correct += int(ok)
                if not ok:
                    print(f"  {question[:46]:48s} -> {answer!r} (ждали {expected}) ОШИБКА")
            print(f"  итог: {correct}/{len(TASKS)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
