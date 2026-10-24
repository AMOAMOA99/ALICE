# coding=utf-8
"""Разбор скорости Qwen3-TTS по стадиям: talker vs декодер, варианты настроек.

Зачем: жалоба «голос генерируется слишком долго» требует не догадок, а замера,
из чего складывается время. Здесь один и тот же текст синтезируется несколько
раз в разных режимах, и для каждого хода отдельно измеряются:

  * `talker` — авторегрессионная генерация акустических кодов (12 Гц);
  * `decode` — речевой декодер/вокодер, который превращает коды в звук;
  * `decode_new` — только новые коды, без префикса референса (сейчас декодер
    каждый раз переваривает и референс, а потом его отрезает).

Модель и референс — те же, что у боевого воркера, поэтому цифры относятся к
реальному пути, а не к синтетическому примеру.

    python -X utf8 services/voice/bench_tts_speed.py --runs 2 --json out.json

Ничего не меняет в системе: только читает модель и пишет WAV в temp, если
попросить `--wav-dir`.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import time
from pathlib import Path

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
DEFAULT_TEXT = "Сейчас 02:14. Проверяю системы."


def _sync() -> None:
    import torch  # noqa: PLC0415

    torch.cuda.synchronize()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--text", action="append", default=None)
    parser.add_argument("--runs", type=int, default=2)
    parser.add_argument("--json", type=Path, default=None)
    parser.add_argument("--wav-dir", type=Path, default=None)
    parser.add_argument("--temperature", type=float, default=0.7)
    args = parser.parse_args()

    texts = args.text or [DEFAULT_TEXT]
    if not MODEL_DIR.is_dir():
        print(f"нет модели: {MODEL_DIR}", file=sys.stderr)
        return 2
    if not REFERENCE.is_file():
        print(f"нет референса: {REFERENCE}", file=sys.stderr)
        return 2

    import numpy as np  # noqa: PLC0415
    import soundfile as sf  # noqa: PLC0415
    import torch  # noqa: PLC0415
    from qwen_tts import Qwen3TTSModel  # noqa: PLC0415

    print(
        json.dumps(
            {
                "device": torch.cuda.get_device_name(0),
                "torch": torch.__version__,
                "model_dir": str(MODEL_DIR),
                "reference": str(REFERENCE),
            },
            ensure_ascii=False,
        ),
        flush=True,
    )

    load_started = time.perf_counter()
    model = Qwen3TTSModel.from_pretrained(
        str(MODEL_DIR),
        device_map="cuda:0",
        dtype=torch.bfloat16,
        attn_implementation="sdpa",
        local_files_only=True,
    )
    load_ms = (time.perf_counter() - load_started) * 1000.0
    print(json.dumps({"load_ms": round(load_ms, 1)}, ensure_ascii=False), flush=True)

    ref_text = None
    ref_txt_path = REFERENCE.with_name("reference.txt")
    if ref_txt_path.is_file():
        ref_text = ref_txt_path.read_text(encoding="utf-8").strip() or None

    prompt_items = model.create_voice_clone_prompt(
        ref_audio=str(REFERENCE),
        ref_text=ref_text,
        x_vector_only_mode=ref_text is None,
    )
    prompt = model._prompt_items_to_voice_clone_prompt(prompt_items)  # noqa: SLF001
    ref_codes = prompt.get("ref_code")
    ref_frames = int(ref_codes[0].shape[0]) if ref_codes else 0
    print(
        json.dumps({"ref_frames": ref_frames, "icl": ref_text is not None}, ensure_ascii=False),
        flush=True,
    )

    inner = model.model
    tokenizer = inner.speech_tokenizer
    timings: dict[str, float] = {}

    orig_generate = inner.generate
    orig_decode = tokenizer.decode

    def timed_generate(*a, **kw):
        _sync()
        started = time.perf_counter()
        out = orig_generate(*a, **kw)
        _sync()
        timings["talker_ms"] = (time.perf_counter() - started) * 1000.0
        return out

    def timed_decode(*a, **kw):
        _sync()
        started = time.perf_counter()
        out = orig_decode(*a, **kw)
        _sync()
        timings["decode_ms"] = (time.perf_counter() - started) * 1000.0
        return out

    inner.generate = timed_generate
    tokenizer.decode = timed_decode

    def run(text: str, *, label: str, do_sample: bool, non_streaming: bool) -> dict:
        timings.clear()
        torch.cuda.reset_peak_memory_stats()
        _sync()
        started = time.perf_counter()
        wavs, sr = model.generate_voice_clone(
            text=text,
            language="Russian",
            voice_clone_prompt=prompt_items,
            non_streaming_mode=non_streaming,
            do_sample=do_sample,
            temperature=args.temperature,
            max_new_tokens=2048,
        )
        _sync()
        total_ms = (time.perf_counter() - started) * 1000.0
        wav = np.asarray(wavs[0], dtype=np.float32).reshape(-1)
        duration_ms = wav.size / sr * 1000.0
        if args.wav_dir:
            args.wav_dir.mkdir(parents=True, exist_ok=True)
            sf.write(
                str(args.wav_dir / f"{label}.wav"),
                wav,
                sr,
                subtype="PCM_16",
            )
        result = {
            "label": label,
            "text": text,
            "total_ms": round(total_ms, 1),
            "talker_ms": round(timings.get("talker_ms", 0.0), 1),
            "decode_ms": round(timings.get("decode_ms", 0.0), 1),
            "duration_ms": round(duration_ms, 1),
            "rtf": round(total_ms / duration_ms, 3) if duration_ms > 0 else None,
            "vram_peak_mb": round(torch.cuda.max_memory_allocated() / (1024**2), 1),
        }
        print(json.dumps(result, ensure_ascii=False), flush=True)
        return result

    variants = [
        ("baseline", True, True),
        ("greedy", False, True),
        ("stream_text", True, False),
    ]

    results: list[dict] = []
    for text in texts:
        # Первый прогон на тексте — холодный для этого текста (префикс/кэши).
        for label, do_sample, non_streaming in variants:
            for index in range(max(1, args.runs)):
                results.append(
                    run(
                        text,
                        label=f"{label}-{index}",
                        do_sample=do_sample,
                        non_streaming=non_streaming,
                    )
                )

    # Раздельный замер декодера: с префиксом референса (как сейчас) и без него.
    print("-- decoder breakdown --", flush=True)
    decode_rows = []
    ref_ids = (
        [model._tokenize_texts([model._build_ref_text(ref_text)])[0]]  # noqa: SLF001
        if ref_text
        else None
    )
    for text in texts:
        codes_list, _ = inner.generate(
            input_ids=model._tokenize_texts([model._build_assistant_text(text)]),  # noqa: SLF001
            ref_ids=ref_ids,
            voice_clone_prompt=prompt,
            languages=["Russian"],
            non_streaming_mode=True,
            do_sample=True,
            temperature=args.temperature,
            max_new_tokens=2048,
        )
        codes = codes_list[0]
        new_frames = int(codes.shape[0])
        torch.cuda.reset_peak_memory_stats()
        _sync()
        started = time.perf_counter()
        with torch.inference_mode():
            tokenizer.decode([{"audio_codes": codes.to(codes.device)}])
        _sync()
        decode_new_ms = (time.perf_counter() - started) * 1000.0
        same_text_full_ms = timings.get("talker_ms", 0.0)
        decode_rows.append(
            {
                "text": text,
                "new_frames": new_frames,
                "ref_frames": ref_frames,
                "decode_new_ms": round(decode_new_ms, 1),
                "talker_ms": round(same_text_full_ms, 1),
                "decode_per_frame_ms": (
                    round(decode_new_ms / new_frames, 2) if new_frames else None
                ),
            }
        )
        print(json.dumps(decode_rows[-1], ensure_ascii=False), flush=True)

    payload = {
        "load_ms": round(load_ms, 1),
        "ref_frames": ref_frames,
        "results": results,
        "decoder": decode_rows,
        "device": torch.cuda.get_device_name(0),
        "torch": torch.__version__,
    }
    if args.json:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"json: {args.json}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
