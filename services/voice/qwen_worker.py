# coding=utf-8
# Copyright 2026 The A.L.I.C.E. project.
# SPDX-License-Identifier: MIT
"""Qwen3-TTS Base worker for A.L.I.C.E. (clone only).

The worker is intentionally small: it speaks a line-oriented JSON protocol on
stdin/stdout and keeps the heavy model in this process only.  The Rust side
owns timeouts, queueing, cancellation and playback.

Commands
--------
{"cmd": "status"}
{"cmd": "load"}
#### "cmd": "say", "text": "...", "language": "Russian|English|Auto",
//  "ref_audio": "...", "ref_text": "...", "x_vector_only": false,
//  "temperature": 0.7, "max_new_tokens": 2048,
//  "stream_chunks": false}
{"cmd": "cancel"}
{"cmd": "shutdown"}

Голос только один — клонированный из записи-референса
(`Qwen3-TTS-12Hz-1.7B-Base`, zero-shot). Если `ref_audio` не задан, `say`
возвращает ошибку: другого голоса (VoiceDesign/Silero) приложение не
подставляет. Клонировать можно только голос, на который у пользователя есть
права.

Events
------
{"type": "ready", ...}                  process is alive; model is lazy
{"type": "loaded", ...}                 model is in VRAM
{"type": "audio", "wav": "<base64>", ...}
{"type": "status", ...}
{"type": "cancelled"}
{"type": "error", "kind": "...", "message": "..."}

The model is loaded from a local directory only.  No text or audio is sent to
a network service; HF/Transformers offline mode is forced before import.
"""

from __future__ import annotations

import base64
import gc
import hashlib
import json
import os
import re
import sys
import tempfile
import time
import traceback
from pathlib import Path
from typing import Any

# Must be set before transformers / huggingface_hub are imported.  A local
# model directory is used, but this also protects against accidental lookups.
os.environ.setdefault("HF_HUB_OFFLINE", "1")
os.environ.setdefault("TRANSFORMERS_OFFLINE", "1")
os.environ.setdefault("HF_DATASETS_OFFLINE", "1")
os.environ.setdefault("TOKENIZERS_PARALLELISM", "false")

DEFAULT_MODEL_DIR = (
    Path(os.environ.get("LOCALAPPDATA", tempfile.gettempdir()))
    / "ALICE"
    / "runtime"
    / "qwen3tts"
    / "Qwen3-TTS-12Hz-1.7B-Base"
)

# Клонирование использует Base-веса (`tts_model_type` = base). Прямой путь можно
# переопределить `ALICE_QWEN3_TTS_CLONE`, затем общим `ALICE_QWEN3_TTS`.
MODEL_DIR = Path(
    os.environ.get(
        "ALICE_QWEN3_TTS_CLONE",
        os.environ.get("ALICE_QWEN3_TTS", str(DEFAULT_MODEL_DIR)),
    )
)

MODEL_NAME = "Qwen3-TTS-12Hz-1.7B-Base"
CACHE_DIR = Path(
    os.environ.get(
        "ALICE_QWEN3_CACHE",
        str(
            Path(os.environ.get("LOCALAPPDATA", tempfile.gettempdir()))
            / "ALICE"
            / "cache"
            / "tts"
            / "qwen3"
        ),
    )
)

# Keep the allocator below the whole card.  The desktop, LLM and CV modules
# share the same RTX 3060; 8 GiB is a configurable default, not a hard promise.
VRAM_BUDGET_GB = float(os.environ.get("ALICE_QWEN3_VRAM_GB", "8.0"))

# Быстрый цикл генерации (StaticCache + CUDA Graphs, `qwen3tts_fast.py`).
# По умолчанию включён: живой замер воркера дал RTF 0,96 против 3,30 на
# библиотечном пути. `ALICE_QWEN3_FAST=0` возвращает эталонный путь (он же
# используется для сравнительных замеров).
FAST_PATH = os.environ.get("ALICE_QWEN3_FAST", "1").strip().lower() not in {
    "0",
    "false",
    "no",
    "off",
}

_CYRILLIC = re.compile(r"[А-Яа-яЁё]")
_LATIN = re.compile(r"[A-Za-z]")
_TAG = re.compile(r"<[^>]*>")
_SPACES = re.compile(r"[ \t]+")
# The product name is written in Latin, but VoiceDesign may switch to English
# or spell it letter by letter in a Russian sentence.  Replace only the known
# name; a general transliteration would damage technical terms.
_ALICE_NAME = re.compile(r"\bA\.?\s*L\.?\s*I\.?\s*C\.?\s*E\b", re.IGNORECASE)

# Original stdout for the JSON protocol.  `main()` may redirect `sys.stdout`
# to stderr to keep third-party prints out of the protocol.
_PROTOCOL = sys.stdout


def _json_line(payload: dict[str, Any]) -> None:
    # `_PROTOCOL` is the original stdout.  Third-party libraries may print
    # banners/warnings to stdout; `main()` redirects `sys.stdout` to stderr
    # after the first "ready" line so only our JSON reaches the Rust parser.
    _PROTOCOL.write(json.dumps(payload, ensure_ascii=False) + "\n")
    _PROTOCOL.flush()


def _error(kind: str, message: str) -> None:
    _json_line({"type": "error", "kind": kind, "message": message})


def _plain_text(text: str) -> str:
    """Strip SSML/HTML tags without changing the dialogue itself.

    Only the copy sent to the acoustic model is changed.  The original text in
    the chat and memory layers is untouched.
    """
    text = _TAG.sub(" ", text)
    text = (
        text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", '"')
        .replace("&apos;", "'")
    )
    return _SPACES.sub(" ", text).strip()


def _detect_language(text: str) -> str:
    cyrillic = len(_CYRILLIC.findall(text))
    latin = len(_LATIN.findall(text))
    if cyrillic and not latin:
        return "Russian"
    if latin and not cyrillic:
        return "English"
    # Mixed text: let the model decide.  A later normalizer can split runs.
    return "Auto"


def _normalize_for_tts(text: str, language: str) -> str:
    """Replace the Latin product name in Russian speech.

    `A.L.I.C.E.` in a Russian phrase made the model switch to English or spell
    the letters; the real 44.56 s RU WAV was such a failure.  Only the known
    name is replaced, not technical Latin terms in general.
    """
    if language == "Russian" or (language == "Auto" and _CYRILLIC.search(text)):
        return _ALICE_NAME.sub("Алиса", text)
    return text


# VoiceDesign can ramble on long Russian input.  The default 240 keeps a normal
# short phrase (the 110-char smoke text) as one request; the Rust layer already
# splits at 420.  Longer text is chunked to limit runaway.  Tunable for
# experiments with ALICE_QWEN3_MAX_CHARS.
MAX_QWEN_CHARS = max(40, int(os.environ.get("ALICE_QWEN3_MAX_CHARS", "240")))
_SENTENCE_SPLIT = re.compile(r"(?<=[.!?…])\s+")


def _hard_split(text: str, max_chars: int) -> list[str]:
    """Split a punctuation-free run at word boundaries."""
    if len(text) <= max_chars:
        return [text]
    pieces: list[str] = []
    current = ""
    for word in text.split():
        if current and len(current) + 1 + len(word) > max_chars:
            pieces.append(current)
            current = word
        else:
            current = f"{current} {word}".strip()
    if current:
        pieces.append(current)
    return pieces or [text]


def _split_for_qwen(text: str, max_chars: int = MAX_QWEN_CHARS) -> list[str]:
    """Split normalized text into sentence-sized chunks.

    The model is asked for one WAV per chunk; the worker concatenates them with
    a short pause.  This avoids the long-input rambling seen in the smoke test
    without changing the public protocol.  Timbre consistency across chunks is
    checked separately (VoiceDesign samples each call).
    """
    text = text.strip()
    if not text:
        return []
    parts = [part.strip() for part in _SENTENCE_SPLIT.split(text) if part.strip()]
    chunks: list[str] = []
    current = ""
    for part in parts:
        for piece in _hard_split(part, max_chars):
            if current and len(current) + 1 + len(piece) > max_chars:
                chunks.append(current)
                current = piece
            else:
                current = f"{current} {piece}".strip()
    if current:
        chunks.append(current)
    return chunks


def _model_fingerprint(path: Path) -> str:
    """Cheap fingerprint for cache invalidation (path + size + mtime).

    Hashing 3.8 GB on every load would delay the first phrase; size and mtime
    are enough to notice a replaced/corrupted checkpoint together with the
    absolute path.
    """
    stat = path.stat()
    return f"{path.resolve()}:{stat.st_size}:{stat.st_mtime_ns}"


def _model_name() -> str:
    """Имя модели для протокола и интерфейса."""
    return MODEL_NAME


def _reference_fingerprint(path: Path) -> str:
    """Отпечаток записи-референса для ключа кэша.

    Содержимое не хэшируется: путь, размер и mtime достаточно, чтобы заметить
    подменённый референс, а 20-секундный WAV читать на каждый запрос дорого.
    """
    stat = path.stat()
    return f"{path.resolve()}:{stat.st_size}:{stat.st_mtime_ns}"


class Engine:
    def __init__(self) -> None:
        self.model = None
        self.clone_prompt = None
        self.clone_prompt_key: str | None = None
        self.sr = 24000
        self.load_ms: float | None = None
        self.model_fingerprint = ""
        self.cancelled = False
        self.last_metrics: dict[str, Any] = {}
        # Быстрый цикл (StaticCache + CUDA Graphs) — только по флагу, чтобы
        # библиотечный путь оставался эталоном для сравнения.
        self.fast_path = False

    # -- model -------------------------------------------------------------
    def _check_files(self) -> None:
        required = [
            MODEL_DIR / "config.json",
            MODEL_DIR / "model.safetensors",
            MODEL_DIR / "speech_tokenizer" / "config.json",
            MODEL_DIR / "speech_tokenizer" / "model.safetensors",
        ]
        missing = [str(path) for path in required if not path.is_file()]
        if missing:
            raise FileNotFoundError(
                "Qwen3-TTS model files are missing: " + ", ".join(missing)
            )
        if (MODEL_DIR / "model.safetensors").stat().st_size < 1_000_000_000:
            raise ValueError(
                "Qwen3-TTS model.safetensors is incomplete: "
                f"{MODEL_DIR / 'model.safetensors'}"
            )

    def load(self) -> None:
        if self.model is not None:
            return
        self._check_files()

        import torch  # noqa: PLC0415
        from qwen_tts import Qwen3TTSModel  # noqa: PLC0415

        if not torch.cuda.is_available():
            raise RuntimeError(
                "CUDA is unavailable in this Python environment; "
                "Qwen3-TTS needs a CUDA build of torch"
            )

        total_gb = torch.cuda.get_device_properties(0).total_memory / (1024**3)
        fraction = max(0.1, min(1.0, VRAM_BUDGET_GB / total_gb))
        torch.cuda.set_per_process_memory_fraction(fraction, device=0)
        torch.cuda.empty_cache()
        torch.cuda.reset_peak_memory_stats()

        started = time.perf_counter()
        # sdpa is the native PyTorch backend; flash-attn is not required and is
        # not assumed to be installed on Windows.
        self.model = Qwen3TTSModel.from_pretrained(
            str(MODEL_DIR),
            device_map="cuda:0",
            dtype=torch.bfloat16,
            attn_implementation="sdpa",
            local_files_only=True,
        )
        self.load_ms = (time.perf_counter() - started) * 1000.0
        self.model_fingerprint = hashlib.sha256(
            _model_fingerprint(MODEL_DIR / "model.safetensors").encode("ascii")
        ).hexdigest()[:16]
        if FAST_PATH:
            self._enable_fast_path()
        allocated = torch.cuda.memory_allocated() / (1024**2)
        reserved = torch.cuda.memory_reserved() / (1024**2)
        _json_line(
            {
                "type": "loaded",
                "engine": "qwen3-tts",
                "model": _model_name(),
                "load_ms": round(self.load_ms, 1),
                "vram_allocated_mb": round(allocated, 1),
                "vram_reserved_mb": round(reserved, 1),
                "vram_budget_gb": VRAM_BUDGET_GB,
                "device": torch.cuda.get_device_name(0),
                "fast_path": self.fast_path,
            }
        )

    def _enable_fast_path(self) -> None:
        """Включить быстрый цикл (StaticCache + CUDA Graphs).

        Захват графов — разовая работа, поэтому он делается здесь, вместе с
        загрузкой модели. Любая ошибка не должна ломать синтез: воркер
        откатывается на библиотечный путь и сообщает об этом событием, чтобы
        деградация была видна, а не молчаливой.
        """
        try:
            import qwen3tts_fast  # noqa: PLC0415

            started = time.perf_counter()
            talker = self.model.model.talker
            qwen3tts_fast.warmup(talker)
            qwen3tts_fast.install(talker)
            self.fast_path = True
            _json_line(
                {
                    "type": "fast_path",
                    "enabled": True,
                    "capture_ms": round((time.perf_counter() - started) * 1000.0, 1),
                }
            )
        except Exception as error:  # noqa: BLE001
            self.fast_path = False
            _json_line(
                {
                    "type": "fast_path",
                    "enabled": False,
                    "message": f"{type(error).__name__}: {error}"[:400],
                }
            )

    def unload(self) -> None:
        self.model = None
        self.clone_prompt = None
        self.clone_prompt_key = None
        gc.collect()
        try:
            import torch  # noqa: PLC0415

            if torch.cuda.is_available():
                torch.cuda.empty_cache()
        except Exception:  # pragma: no cover - best effort cleanup
            pass

    # -- synthesis ---------------------------------------------------------
    def _cache_path(self, key: str) -> Path:
        return CACHE_DIR / f"{key}.wav"

    def _cache_key(
        self,
        text: str,
        language: str,
        temperature: float,
        max_new_tokens: int,
        volume: float,
        reference: str = "",
        x_vector_only: bool = False,
    ) -> str:
        payload = "|".join(
            [
                self.model_fingerprint or "unloaded",
                "fast" if self.fast_path else "lib",
                reference,
                "xvector" if x_vector_only else "icl",
                language,
                f"{temperature:.3f}",
                str(max_new_tokens),
                f"{volume:.3f}",
                str(MAX_QWEN_CHARS),
                text,
            ]
        )
        return hashlib.sha256(payload.encode("utf-8")).hexdigest()

    def _clone_prompt_for(self, ref_audio: str, ref_text: str | None, x_vector_only: bool):
        """Кэшировать эмбеддинг говорящего между фразами.

        Кодирование 15-секундной записи на каждую фразу было бы лишней работой;
        промпт зависит только от референса и режима.
        """
        path = Path(ref_audio)
        if not path.is_file():
            raise FileNotFoundError(f"reference audio not found: {ref_audio}")
        key = "|".join(
            [_reference_fingerprint(path), "xvector" if x_vector_only else "icl", ref_text or ""]
        )
        if self.clone_prompt is None or self.clone_prompt_key != key:
            self.clone_prompt = self.model.create_voice_clone_prompt(
                ref_audio=str(path),
                ref_text=None if x_vector_only else (ref_text or None),
                x_vector_only_mode=bool(x_vector_only),
            )
            self.clone_prompt_key = key
        return self.clone_prompt

    def _emit_fragment(
        self,
        chunk_wav: np.ndarray,
        sr: int,
        index: int,
        total: int,
        volume: float,
    ) -> None:
        """Отправить один готовый фрагмент аудио отдельным событием.

        Фрагмент нормализуется так же, как в не-потоковом режиме (DC, пик,
        громкость), а затем пишется во временный WAV и отдаётся base64. Для
        стыковки фрагментов между ними вставляется короткая пауза.
        """
        wav = chunk_wav
        import numpy as np  # noqa: PLC0415

        if wav.size:
            wav = wav - float(wav.mean())
            peak = float(np.max(np.abs(wav)))
            if peak > 0.99:
                wav = wav * (0.99 / peak)
            wav = wav * max(0.0, min(1.0, volume))
            if index + 1 < total:
                pause = np.zeros(max(1, int(sr * 0.10)), dtype=np.float32)
                wav = np.concatenate([wav, pause])
        CACHE_DIR.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as tmp:
            tmp_path = Path(tmp.name)
        import soundfile as sf  # noqa: PLC0415

        sf.write(str(tmp_path), wav, sr, subtype="PCM_16")
        data = tmp_path.read_bytes()
        tmp_path.unlink(missing_ok=True)
        _json_line(
            {
                "type": "audio",
                "fragment": index,
                "fragments": total,
                "last": index + 1 >= total,
                "wav": base64.b64encode(data).decode("ascii"),
                "sample_rate": sr,
                "engine": "qwen3-tts",
                "model": _model_name(),
            }
        )

    def synthesize(
        self,
        text: str,
        language: str,
        ref_audio: str | None,
        temperature: float,
        max_new_tokens: int,
        volume: float,
        ref_text: str | None = None,
        x_vector_only: bool = False,
        stream_chunks: bool = False,
    ) -> dict[str, Any]:
        # Голос только один — клонированный. Без референса синтез не
        # подменяется другим движком, а возвращает ошибку. Проверка стоит до
        # импорта torch: дешёвый отказ не должен тянуть CUDA-библиотеки.
        if not ref_audio:
            raise ValueError("clone-only voice: ref_audio is required")
        reference = _reference_fingerprint(Path(ref_audio))

        import numpy as np  # noqa: PLC0415
        import soundfile as sf  # noqa: PLC0415
        import torch  # noqa: PLC0415

        was_loaded = self.model is not None
        self.load()
        # Загрузка модели не входит в synth_ms/RTF: иначе первая фраза
        # выглядела бы в десятки раз медленнее последующих.
        load_ms = 0.0 if was_loaded or self.load_ms is None else self.load_ms
        started = time.perf_counter()

        text = _plain_text(text)
        if not text:
            raise ValueError("empty text")
        if not language or language.lower() == "auto":
            language = _detect_language(text)
        text = _normalize_for_tts(text, language)
        chunks = _split_for_qwen(text)
        if not chunks:
            raise ValueError("empty text")

        clone_prompt = self._clone_prompt_for(
            str(ref_audio), ref_text, bool(x_vector_only)
        )

        key = self._cache_key(
            text,
            language,
            temperature,
            max_new_tokens,
            volume,
            reference,
            bool(x_vector_only),
        )
        cached = self._cache_path(key)
        if cached.is_file():
            data = cached.read_bytes()
            return {
                "type": "audio",
                "wav": base64.b64encode(data).decode("ascii"),
                "sample_rate": self.sr,
                "engine": "qwen3-tts",
                "model": _model_name(),
                "language": language,
                "cached": True,
                "chunks": len(chunks),
                "chunk_ms": [],
                "load_ms": round(load_ms, 1),
                "synth_ms": 0.0,
                "duration_ms": round(len(data) / max(1, self.sr * 2) * 1000.0, 1),
                "rtf": 0.0,
            }

        torch.cuda.reset_peak_memory_stats()
        self.cancelled = False
        pieces: list[np.ndarray] = []
        chunk_ms: list[float] = []
        sr = self.sr
        with torch.inference_mode():
            for index, chunk in enumerate(chunks):
                # A short chunk does not need thousands of codec tokens; a hard
                # cap also limits runaway generation if EOS is missed.
                chunk_tokens = max(256, min(1024, len(chunk) * 6))
                limit = min(max(128, min(8192, max_new_tokens)), chunk_tokens)
                chunk_started = time.perf_counter()
                # ICL: промпт несёт и тембр, и манеру речи референса.
                wavs, sr = self.model.generate_voice_clone(
                    text=chunk,
                    language=language,
                    voice_clone_prompt=clone_prompt,
                    non_streaming_mode=True,
                    do_sample=True,
                    temperature=max(0.1, min(1.2, temperature)),
                    max_new_tokens=limit,
                )
                chunk_ms.append(round((time.perf_counter() - chunk_started) * 1000.0, 1))
                if self.cancelled:
                    return {"type": "cancelled"}
                chunk_wav = np.asarray(wavs[0], dtype=np.float32).reshape(-1)
                if stream_chunks:
                    # Инкрементальная выдача: каждый готовый фрагмент — отдельное
                    # событие `audio`. Это не имитация (разрезание готового WAV),
                    # а реальная передача отдельно сгенерированных фрагментов.
                    self._emit_fragment(chunk_wav, sr, index, len(chunks), volume)
                else:
                    pieces.append(chunk_wav)
                    if index + 1 < len(chunks):
                        pieces.append(
                            np.zeros(max(1, int(sr * 0.10)), dtype=np.float32)
                        )

        if stream_chunks:
            self.last_metrics = {
                "synth_ms": round((time.perf_counter() - started) * 1000.0, 1),
                "chunk_ms": chunk_ms,
                "vram_peak_mb": round(
                    torch.cuda.max_memory_allocated() / (1024**2), 1
                ),
            }
            return {"type": "stream_done", "chunks": len(chunks), "chunk_ms": chunk_ms}

        wav = np.concatenate(pieces) if pieces else np.zeros(0, dtype=np.float32)
        # Remove DC and normalise peaks conservatively; no artificial effects.
        if wav.size:
            wav = wav - float(wav.mean())
            peak = float(np.max(np.abs(wav)))
            if peak > 0.99:
                wav = wav * (0.99 / peak)
            wav = wav * max(0.0, min(1.0, volume))
        self.sr = int(sr)
        synth_ms = (time.perf_counter() - started) * 1000.0
        duration_ms = (wav.size / self.sr) * 1000.0
        rtf = synth_ms / duration_ms if duration_ms > 0 else 0.0

        CACHE_DIR.mkdir(parents=True, exist_ok=True)
        temporary = cached.with_suffix(".tmp.wav")
        sf.write(str(temporary), wav, self.sr, subtype="PCM_16")
        os.replace(temporary, cached)
        data = cached.read_bytes()

        self.last_metrics = {
            "synth_ms": round(synth_ms, 1),
            "duration_ms": round(duration_ms, 1),
            "rtf": round(rtf, 3),
            "vram_peak_mb": round(torch.cuda.max_memory_allocated() / (1024**2), 1),
        }
        return {
            "type": "audio",
            "wav": base64.b64encode(data).decode("ascii"),
            "sample_rate": self.sr,
            "engine": "qwen3-tts",
            "model": _model_name(),
            "language": language,
            "cached": False,
            "chunks": len(chunks),
            "chunk_ms": chunk_ms,
            "load_ms": round(load_ms, 1),
            **self.last_metrics,
        }

    def status(self) -> dict[str, Any]:
        info: dict[str, Any] = {
            "type": "status",
            "model": _model_name(),
            "model_dir": str(MODEL_DIR),
            "model_present": (MODEL_DIR / "model.safetensors").is_file(),
            "clone_prompt": self.clone_prompt is not None,
            "loaded": self.model is not None,
            "load_ms": None if self.load_ms is None else round(self.load_ms, 1),
            "vram_budget_gb": VRAM_BUDGET_GB,
            "last": self.last_metrics,
        }
        try:
            import torch  # noqa: PLC0415

            if torch.cuda.is_available():
                info["device"] = torch.cuda.get_device_name(0)
                info["vram_total_mb"] = round(
                    torch.cuda.get_device_properties(0).total_memory / (1024**2), 1
                )
                info["vram_allocated_mb"] = round(
                    torch.cuda.memory_allocated() / (1024**2), 1
                )
                info["vram_reserved_mb"] = round(
                    torch.cuda.memory_reserved() / (1024**2), 1
                )
                info["cuda"] = True
            else:
                info["cuda"] = False
        except Exception as error:  # pragma: no cover - diagnostics only
            info["cuda_error"] = str(error)
        return info


def _use_utf8_stdio() -> None:
    """Force UTF-8 on the JSON pipe.

    On Windows the default stdio encoding is the ANSI code page (cp1251 on
    this host), while Rust and the probes write UTF-8 JSON.  Without this the
    worker receives mojibake and the model speaks gibberish; the bug is silent
    because the protocol itself is still valid JSON.
    """
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is None:
            continue
        try:
            reconfigure(encoding="utf-8", errors="replace")
        except (OSError, ValueError):
            pass


def main() -> int:
    global _PROTOCOL
    _use_utf8_stdio()
    _PROTOCOL = sys.stdout
    engine = Engine()
    _json_line(
        {
            "type": "ready",
            "engine": "qwen3-tts",
            "model_dir": str(MODEL_DIR),
            "model_present": (MODEL_DIR / "model.safetensors").is_file(),
            "cache_dir": str(CACHE_DIR),
        }
    )
    # From here on, only `_json_line` writes to stdout.  qwen_tts / transformers
    # banners and warnings go to stderr instead of corrupting the protocol.
    sys.stdout = sys.stderr if sys.stderr is not None else open(os.devnull, "w")

    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
        except json.JSONDecodeError as error:
            _error("protocol", f"invalid JSON: {error}")
            continue

        cmd = request.get("cmd")
        try:
            if cmd == "status":
                _json_line(engine.status())
            elif cmd == "load":
                engine.load()
            elif cmd == "say":
                ref_text = request.get("ref_text")
                result = engine.synthesize(
                    text=str(request.get("text", "")),
                    language=str(request.get("language", "Auto")),
                    ref_audio=(
                        str(request["ref_audio"]) if request.get("ref_audio") else None
                    ),
                    temperature=float(request.get("temperature", 0.7)),
                    max_new_tokens=int(request.get("max_new_tokens", 2048)),
                    volume=float(request.get("volume", 1.0)),
                    ref_text=None if ref_text is None else str(ref_text),
                    x_vector_only=bool(request.get("x_vector_only", False)),
                    stream_chunks=bool(request.get("stream_chunks", False)),
                )
                _json_line(result)
            elif cmd == "selftest":
                # Быстрая проверка нормализации без загрузки torch/модели.
                _json_line(
                    {
                        "type": "selftest",
                        "plain": _plain_text("<speak>Привет &amp; пока</speak>"),
                        "russian": _detect_language("Привет, мир"),
                        "english": _detect_language("Hello, world"),
                        "mixed": _detect_language("Привет, Alice"),
                        "model_present": (MODEL_DIR / "model.safetensors").is_file(),
                    }
                )
            elif cmd == "cancel":
                engine.cancelled = True
                _json_line({"type": "cancelled"})
            elif cmd == "unload":
                engine.unload()
                _json_line({"type": "unloaded"})
            elif cmd == "shutdown":
                engine.unload()
                return 0
            else:
                _error("protocol", f"unknown command: {cmd!r}")
        except FileNotFoundError as error:
            _error("model_missing", str(error))
        except Exception as error:  # noqa: BLE001 - the Rust side needs a reason
            if _is_oom(error):
                engine.unload()
                _error(
                    "oom",
                    "CUDA OOM while running Qwen3-TTS; the model was unloaded. "
                    f"Lower ALICE_QWEN3_VRAM_GB or free VRAM. Details: {error}",
                )
            else:
                _error("synthesis", f"{type(error).__name__}: {error}")
            if os.environ.get("ALICE_QWEN3_DEBUG"):
                traceback.print_exc(file=sys.stderr)
    return 0


def _is_oom(error: BaseException) -> bool:
    """Recognise CUDA OOM without importing torch in the happy path."""
    try:
        import torch  # noqa: PLC0415

        return isinstance(error, torch.cuda.OutOfMemoryError)
    except Exception:  # pragma: no cover - torch is always present in runtime
        return "out of memory" in str(error).lower()


if __name__ == "__main__":
    raise SystemExit(main())
