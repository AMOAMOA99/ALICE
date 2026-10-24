# coding=utf-8
"""Проверка и замер быстрого цикла Qwen3-TTS против библиотечного.

    python -X utf8 services/voice/bench_tts_fast.py --runs 2

Скрипт ничего не меняет в системе: грузит ту же модель и тот же референс,
что и воркер, и сравнивает два пути — `qwen_tts` и `qwen3tts_fast`.

Критерий корректности — при greedy токены кодеков совпадают с библиотекой.
Скорость считается по кадрам: мс на кадр и RTF (кадр = 80 мс звука 12,5 Гц).
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import time
from pathlib import Path

import torch

sys.path.insert(0, str(Path(__file__).resolve().parent))

LOCAL = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local"))
MODEL_DIR = Path(
    os.environ.get(
        "ALICE_QWEN3_TTS",
        LOCAL / "ALICE" / "runtime" / "qwen3tts" / "Qwen3-TTS-12Hz-1.7B-Base",
    )
)
REFERENCE = Path(
    os.environ.get(
        "ALICE_QWEN3_REFERENCE",
        LOCAL / "ALICE" / "runtime" / "qwen3tts" / "voice-clone" / "reference.wav",
    )
)
TEXT = "Сейчас 02:14. Проверяю системы."
FRAME_MS = 80.0


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--text", default=TEXT)
    parser.add_argument("--runs", type=int, default=2)
    parser.add_argument("--json", type=Path, default=None)
    parser.add_argument("--frames", type=int, default=0, help="ограничить длину, 0 — до EOS")
    args = parser.parse_args()

    import numpy as np  # noqa: PLC0415
    from qwen_tts import Qwen3TTSModel  # noqa: PLC0415

    import qwen3tts_fast  # noqa: PLC0415

    model = Qwen3TTSModel.from_pretrained(
        str(MODEL_DIR),
        device_map="cuda:0",
        dtype=torch.bfloat16,
        attn_implementation="sdpa",
        local_files_only=True,
    )
    ref_text = REFERENCE.with_name("reference.txt").read_text(encoding="utf-8").strip()
    prompt_items = model.create_voice_clone_prompt(
        ref_audio=str(REFERENCE), ref_text=ref_text, x_vector_only_mode=False
    )
    talker = model.model.talker
    inner = model.model

    input_ids = model._tokenize_texts([model._build_assistant_text(args.text)])  # noqa: SLF001
    ref_ids = [model._tokenize_texts([model._build_ref_text(ref_text)])[0]]  # noqa: SLF001
    max_new_tokens = args.frames or 4096

    def run_library(do_sample: bool, subtalker_dosample: bool | None = None):
        torch.manual_seed(1234)
        kwargs = {}
        if subtalker_dosample is not None:
            kwargs["subtalker_dosample"] = subtalker_dosample
        started = time.perf_counter()
        codes_list, _ = inner.generate(
            input_ids=input_ids,
            ref_ids=ref_ids,
            voice_clone_prompt=model._prompt_items_to_voice_clone_prompt(prompt_items),  # noqa: SLF001
            languages=["Russian"],
            non_streaming_mode=True,
            do_sample=do_sample,
            temperature=0.7,
            max_new_tokens=max_new_tokens,
            **kwargs,
        )
        torch.cuda.synchronize()
        return codes_list[0].cpu(), (time.perf_counter() - started) * 1000.0

    def run_fast(do_sample: bool):
        torch.manual_seed(1234)
        started = time.perf_counter()
        wavs, sr = model.generate_voice_clone(
            text=args.text,
            language="Russian",
            voice_clone_prompt=prompt_items,
            non_streaming_mode=True,
            do_sample=do_sample,
            temperature=0.7,
            max_new_tokens=max_new_tokens,
        )
        torch.cuda.synchronize()
        return np.asarray(wavs[0], dtype=np.float32), (time.perf_counter() - started) * 1000.0

    lib_greedy, lib_ms = run_library(False, subtalker_dosample=False)
    fast_greedy_wav, fast_greedy_ms = run_fast(False)
    frames = int(lib_greedy.shape[0])
    print(
        json.dumps(
            {
                "mode": "greedy",
                "library_frames": frames,
                "library_ms": round(lib_ms, 1),
                "fast_ms": round(fast_greedy_ms, 1),
                "library_ms_per_frame": round(lib_ms / max(1, frames), 1),
                "fast_ms_per_frame": round(fast_greedy_ms / max(1, frames), 1),
                "library_rtf": round(lib_ms / (frames * FRAME_MS), 2),
                "fast_rtf": round(fast_greedy_ms / (frames * FRAME_MS), 2),
            },
            ensure_ascii=False,
        ),
        flush=True,
    )

    # Точное сравнение кодов: библиотечный путь против быстрого (greedy, без сэмплирования).
    qwen3tts_fast.install(talker)
    fast_codes, fast_codes_ms = run_library(False, subtalker_dosample=False)
    fast_frames = int(fast_codes.shape[0])
    same_len = fast_frames == frames
    same_codes = bool(same_len and torch.equal(fast_codes, lib_greedy))
    print(
        json.dumps(
            {
                "mode": "greedy-codes",
                "library_frames": frames,
                "fast_frames": fast_frames,
                "identical": same_codes,
                "library_ms": round(lib_ms, 1),
                "fast_ms": round(fast_codes_ms, 1),
                "speedup": round(lib_ms / max(1.0, fast_codes_ms), 2),
                "fast_ms_per_frame": round(fast_codes_ms / max(1, fast_frames), 1),
                "fast_rtf": round(fast_codes_ms / (fast_frames * FRAME_MS), 2),
            },
            ensure_ascii=False,
        ),
        flush=True,
    )

    for _ in range(max(1, args.runs)):
        _, sampling_lib_ms = run_library(True)
        _, sampling_fast_ms = run_fast(True)
        print(
            json.dumps(
                {
                    "mode": "sampling",
                    "library_ms": round(sampling_lib_ms, 1),
                    "fast_ms": round(sampling_fast_ms, 1),
                    "speedup": round(sampling_lib_ms / max(1.0, sampling_fast_ms), 2),
                },
                ensure_ascii=False,
            ),
            flush=True,
        )

    if args.json:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(
            json.dumps(
                {
                    "text": args.text,
                    "frames": frames,
                    "library_ms": round(lib_ms, 1),
                    "fast_ms": round(fast_greedy_ms, 1),
                    "identical_greedy": same_codes,
                },
                ensure_ascii=False,
                indent=2,
            ),
            encoding="utf-8",
        )
        print(f"json: {args.json}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
