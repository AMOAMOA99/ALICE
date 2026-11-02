"""Сгенерировать WAV-фикстуру для критерия распознавания речи.

Запуск: `python scripts/gen_voice_fixture.py`

Фикстура — фраза «Икси, открой браузер», синтезированная локальным голосом
Windows SAPI5 «Microsoft Irina Desktop» (ru-RU) и приведённая к 16 кГц /
моно / 16 бит линейной интерполяцией.

Зачем скрипт, а не готовая запись в репозитории: после переименования
ALICE → IXI запись осталась старой — в ней по-прежнему звучит «Алиса», —
а тест и README говорили об «Икси». Расхождение не ловилось ничем: файл
лежал в репозитории и читался как «правильный». Теперь фикстура
воспроизводится, и её содержимое можно проверить.

Требуется pywin32 (COM-мост к SAPI5) и numpy. В репозиторий не входят.
"""

from __future__ import annotations

import struct
import sys
import wave
from pathlib import Path

import numpy as np

PHRASE = "Икси, открой браузер"
VOICE = "Microsoft Irina Desktop - Russian"
TARGET = (
    Path(__file__).resolve().parent.parent
    / "crates/ixi-voice/tests/fixtures/ru_command_16k.wav"
)
SOURCE_RATE = 22050
TARGET_RATE = 16000


def synthesize(text: str, destination: Path) -> None:
    """Озвучить фразу голосом Windows и записать WAV 22,05 кГц моно."""
    import win32com.client  # noqa: PLC0415 — COM нужен только здесь

    voice = win32com.client.Dispatch("SAPI.SpVoice")
    matching = [
        token
        for token in voice.GetVoices()
        if token.GetDescription() == VOICE
    ]
    if not matching:
        available = [token.GetDescription() for token in voice.GetVoices()]
        raise SystemExit(
            f"голос {VOICE!r} не установлен; доступны: {available}"
        )
    voice.Voice = matching[0]

    # SAPI5 пишет поток в формате 22,05 кГц / 16 бит / моно.
    stream = win32com.client.Dispatch("SAPI.SpFileStream")
    stream.Format.Type = 22  # SAFT22kHz16BitMono
    # SAPI ждёт обычный путь Windows, а не file://-URI.
    target = str(destination.resolve())
    if Path(target).exists():
        Path(target).unlink()
    stream.Open(target, 3, False)  # SSFM_CREATE_FORWRITE
    voice.AudioOutputStream = stream
    voice.Speak(text)
    stream.Close()


def resample(samples: np.ndarray, source_rate: int, target_rate: int) -> np.ndarray:
    """Линейная интерполяция до целевой частоты."""
    if source_rate == target_rate:
        return samples
    count = int(round(len(samples) * target_rate / source_rate))
    positions = np.linspace(0.0, len(samples) - 1.0, count)
    return np.interp(positions, np.arange(len(samples)), samples).astype(np.int16)


def main() -> None:
    raw = TARGET.with_suffix(".raw.wav")
    try:
        synthesize(PHRASE, raw)

        with wave.open(str(raw), "rb") as source:
            if source.getnchannels() != 1:
                raise SystemExit(
                    f"ожидался моно-канал, получено {source.getnchannels()}"
                )
            frames = source.readframes(source.getnframes())
            rate = source.getframerate()
            width = source.getsampwidth()

        if width != 2:
            raise SystemExit(f"ожидалось 16 бит, получено {width * 8}")

        samples = np.frombuffer(frames, dtype="<i2").copy()
        resampled = resample(samples, rate, TARGET_RATE)

        TARGET.parent.mkdir(parents=True, exist_ok=True)
        with wave.open(str(TARGET), "wb") as out:
            out.setnchannels(1)
            out.setsampwidth(2)
            out.setframerate(TARGET_RATE)
            out.writeframes(resampled.astype("<i2").tobytes())

        seconds = len(resampled) / TARGET_RATE
        print(
            f"сохранено: {TARGET} ({TARGET_RATE} Гц, моно, 16 бит, "
            f"{len(resampled)} кадров, {seconds:.2f} с)"
        )
        print(f"фраза: {PHRASE!r}, голос: {VOICE}")
    finally:
        if raw.exists():
            raw.unlink()


if __name__ == "__main__":
    sys.exit(main())
