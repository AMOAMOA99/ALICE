"""Silero TTS worker для ALICE.

Голоса Kira (xenia/kseniya/baya) — это публичные модели Silero, не код Kira.
Лицензия российских голосов Silero: CC BY-NC 4.0 (некоммерческое
использование). Модель `v5_5_ru.pt` (или `v5_ru.pt`) и PyTorch лежат вне
репозитория.

Протокол: построчный JSON. Вход: {"cmd":"say","text":...,"speaker":...,
"sample_rate":48000,"rate":1.0,"volume":1.0,"ssml":false}. Если `ssml` истинно,
`text` — разметка SSML (v5_5): паузы `<break>`, темп и тон `<prosody>`.
Выход: WAV в base64.
"""

import base64
import html
import io
import json
import os
import re
import sys
import wave


def send(payload):
    sys.stdout.write(json.dumps(payload, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def strip_ssml(text):
    """Убрать SSML-разметку: нужна движкам и случаям без поддержки SSML."""
    plain = re.sub(r"<break[^>]*/>", " ", text, flags=re.IGNORECASE)
    plain = re.sub(r"<[^>]+>", " ", plain)
    return " ".join(html.unescape(plain).split())


def known_ssml_latin_failure(error):
    """Silero v5_5 падает на латинице: в SSML-ветке ``ext_alph`` равен None.

    Модель вызывает ``self.ext_alph.keys()`` до проверки языка. Ошибка не
    означает, что текст плохой: обычный синтез без SSML его принимает (латиница
    при этом отбрасывается штатным фильтром модели). Поэтому для такого сбоя
    честно повторяем синтез без разметки, не подменяя латиницу и не уходя с
    Silero на другой движок.
    """
    message = str(error)
    return "Failed to parse SSML" in message and (
        "NoneType" in message or "ext_alph" in message
    )


def model_root():
    root = os.environ.get("ALICE_SILERO")
    if root:
        return root
    base = os.environ.get("LOCALAPPDATA") or os.environ.get("TEMP") or "."
    return os.path.join(base, "ALICE", "runtime", "silero")


def model_path():
    """Путь к модели: явный выбор, затем v5_5 (SSML), затем v5_ru."""
    explicit = os.environ.get("ALICE_SILERO_MODEL")
    if explicit:
        if os.path.isabs(explicit):
            return explicit
        return os.path.join(model_root(), explicit)
    for name in ("v5_5_ru.pt", "v5_ru.pt"):
        candidate = os.path.join(model_root(), name)
        if os.path.isfile(candidate):
            return candidate
    return os.path.join(model_root(), "v5_5_ru.pt")


def main():
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except Exception:
            pass
    try:
        import torch
    except Exception as error:
        send({"type": "error", "message": f"torch недоступен: {error}"})
        return 1
    path = model_path()
    if not os.path.isfile(path):
        send({"type": "error", "message": f"модель Silero не найдена: {path}"})
        return 1
    try:
        torch.set_num_threads(max(1, min(4, os.cpu_count() or 1)))
        model = torch.package.PackageImporter(path).load_pickle("tts_models", "model")
        model.to(torch.device("cpu"))
    except Exception as error:
        send({"type": "error", "message": f"загрузка Silero: {error}"})
        return 1
    send({"type": "ready", "version": os.path.basename(path)})

    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
        except Exception as error:
            send({"type": "error", "message": f"некорректный JSON: {error}"})
            continue
        command = request.get("cmd")
        try:
            if command == "shutdown":
                return 0
            if command != "say":
                send({"type": "error", "message": f"неизвестная команда: {command}"})
                continue
            text = str(request.get("text", "")).strip()
            if not text:
                send({"type": "error", "message": "пустой текст"})
                continue
            speaker = request.get("speaker") or "xenia"
            sample_rate = int(request.get("sample_rate") or 48000)
            rate = float(request.get("rate") or 1.0)
            volume = float(request.get("volume") or 1.0)
            if sample_rate not in (8000, 24000, 48000):
                send({"type": "error", "message": f"частота не поддержана: {sample_rate}"})
                continue
            import torch

            options = {
                "speaker": speaker,
                "sample_rate": sample_rate,
                "put_accent": bool(request.get("accent", True)),
                "put_yo": bool(request.get("yo", True)),
            }
            wants_ssml = bool(request.get("ssml"))
            if wants_ssml and "v5_5" in os.path.basename(path):
                try:
                    audio = model.apply_tts(ssml_text=text, **options)
                except Exception as error:
                    if not known_ssml_latin_failure(error):
                        raise
                    plain = strip_ssml(text)
                    if not plain:
                        raise
                    audio = model.apply_tts(text=plain, **options)
            else:
                # Старая модель SSML не понимает: разметку убираем, текст читаем.
                plain = strip_ssml(text) if wants_ssml else text
                audio = model.apply_tts(text=plain, **options)
            if isinstance(audio, tuple):
                audio = audio[0]
            audio = audio.detach().to(torch.float32).flatten()
            if rate != 1.0:
                # Простое изменение темпа через ресемплинг.
                source = max(1, int(len(audio) / rate))
                index = torch.linspace(0, len(audio) - 1, source).long()
                audio = audio[index]
            if volume != 1.0:
                audio = torch.clamp(audio * volume, -1.0, 1.0)
            samples = (audio * 32767.0).clamp(-32768, 32767).to(torch.int16)
            raw = samples.numpy().tobytes()
            buffer = io.BytesIO()
            with wave.open(buffer, "wb") as wav:
                wav.setnchannels(1)
                wav.setsampwidth(2)
                wav.setframerate(sample_rate)
                wav.writeframes(raw)
            send(
                {
                    "type": "wav",
                    "speaker": speaker,
                    "sample_rate": sample_rate,
                    "bytes": len(raw),
                    "wav": base64.b64encode(buffer.getvalue()).decode("ascii"),
                }
            )
        except Exception as error:
            import traceback

            traceback.print_exc(file=sys.stderr)
            send({"type": "error", "message": f"{command}: {error}"})
    return 0


if __name__ == "__main__":
    sys.exit(main())
