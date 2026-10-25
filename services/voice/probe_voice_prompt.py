# -*- coding: utf-8 -*-
"""Подбор голосовой инструкции, не ломающей арифметику.

Проблема: с текущим `VOICE_RULES` Qwen3.5-9B на «17 × 23» отвечает
«Семьсот тринадцать». Без инструкции — верно (391). Значит модель не
считает хуже, её сбивает формулировка; замер бенчмарка это маскировал.
"""

import json
import urllib.request

PORT = 18700

VOICE_RULES = (
    "Сейчас идёт голосовой диалог: ответ прозвучит вслух. "
    "Ответь одной короткой фразой, максимум двумя, до 12 слов. "
    "Без списков, без markdown, без эмодзи, без ссылок, без представления себя. "
    "Время и дату бери из строк ниже, не придумывай. "
    "Дату и день недели произноси только если спросили именно их. "
    "Если нужно действие — выполни его инструментом и одной фразой скажи, что сделано."
)
CLOCK = "Локальное время машины: 14:32.\nСегодня: воскресенье, 25 октября 2026."

FIX_ARITH = (
    VOICE_RULES
    + " Если просят посчитать — посчитай в уме точно и назови только результат числом."
)
FIX_SHORT = (
    "Сейчас идёт голосовой диалог: ответ прозвучит вслух. "
    "Ответь коротко, по-русски. "
    "Без списков, без markdown, без эмодзи, без ссылок, без представления себя. "
    "Время и дату бери из строк ниже, не придумывай. "
    "Если просят посчитать — посчитай точно и назови результат числом."
)

CASES = {
    "текущий VOICE_RULES": VOICE_RULES,
    "VOICE_RULES + «посчитай точно»": FIX_ARITH,
    "короткая переработка": FIX_SHORT,
}

QUESTIONS = [
    ("17*23", "Сколько будет 17 умножить на 23? Ответь кратко."),
    ("19*17", "Сколько будет 19 умножить на 17? Ответь кратко."),
    ("23*13", "Сколько будет 23 умножить на 13? Ответь кратко."),
    ("привет", "Привет! Как дела?"),
    ("действие", "Открой YouTube в браузере."),
]

EXPECTED = {"17*23": "391", "19*17": "323", "23*13": "299"}


def ask(system: str, question: str) -> str:
    payload = {
        "model": "local",
        "messages": [
            {"role": "system", "content": system + "\n" + CLOCK},
            {"role": "user", "content": question},
        ],
        "stream": False,
        "max_tokens": 160,
        "temperature": 0.0,
        "chat_template_kwargs": {"enable_thinking": False},
    }
    request = urllib.request.Request(
        f"http://127.0.0.1:{PORT}/v1/chat/completions",
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=300) as response:
        data = json.loads(response.read().decode("utf-8"))
    return data["choices"][0]["message"]["content"].strip()


def words(text: str) -> int:
    return len(text.split())


def main() -> int:
    for name, system in CASES.items():
        print(f"\n=== {name} ===")
        correct = 0
        total = 0
        for label, question in QUESTIONS:
            answer = ask(system, question)
            note = ""
            if label in EXPECTED:
                total += 1
                ok = EXPECTED[label] in answer
                correct += int(ok)
                note = "  ВЕРНО" if ok else f"  ОШИБКА (ждали {EXPECTED[label]})"
            print(f"  {label:8s} {words(answer):2d} слов  {answer!r}{note}")
        if total:
            print(f"  арифметика: {correct}/{total}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
