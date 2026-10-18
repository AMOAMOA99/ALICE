"""Silero TTS worker для ALICE.

Голоса Kira (xenia/kseniya/baya) — это публичные модели Silero, не код Kira.
Лицензия российских голосов Silero: CC BY-NC 4.0 (некоммерческое
использование). Модель `v5_ru.pt` и PyTorch лежат вне репозитория.

Протокол: построчный JSON. Вход: {"cmd":"say","text":...,"speaker":...,
"sample_rate":48000,"rate":1.0,"volume":1.0}. Выход: WAV в base64.
"""

import base64
import io
import json
import os
import sys
import wave


def send(payload):
    sys.stdout.write(json.dumps(payload, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def model_root():
    root = os.environ.get("ALICE_SILERO")
    if root:
        return root
    base = os.environ.get("LOCALAPPDATA") or os.environ.get("TEMP") or "."
    return os.path.join(base, "ALICE", "runtime", "silero")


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
    path = os.path.join(model_root(), "v5_ru.pt")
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
    send({"type": "ready", "version": "silero-v5_ru"})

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

            audio = model.apply_tts(
                text=text,
                speaker=speaker,
                sample_rate=sample_rate,
                put_accent=bool(request.get("accent", True)),
                put_yo=bool(request.get("yo", True)),
            )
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
