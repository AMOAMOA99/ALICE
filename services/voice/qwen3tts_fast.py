# coding=utf-8
"""Быстрый цикл генерации Qwen3-TTS: статический кэш + CUDA Graphs.

Почему так
----------
Замеры (`docs/audit/TTS_LATENCY_AUDIT.md`, §7) показали, что на кадр 80 мс
звука уходит ~230 мс, при этом GPU занят только ~30% времени. Остальное —
обвязка: ~8 000 запусков CUDA-ядер на кадр, потому что каждая RMSNorm, каждый
поворот RoPE и каждый шаг предсказателя — это отдельные мелкие операции,
которые Python отправляет на GPU по одной.

Что здесь сделано
-----------------
* KV-кэш фиксированного размера (`StaticCache`) — все формы тензоров
  постоянны, поэтому шаг можно один раз записать в CUDA-граф;
* шаг talker (28 слоёв) и шаг предсказателя кодеков (5 слоёв) снимаются в
  графы и дальше исполняются одним `replay()` на шаг;
* предсказатель кодеков крутится своим циклом, без `transformers.generate`
  на каждый кадр;
* сэмплирование, штраф за повторы, подавление служебных токенов и
  `min_new_tokens` повторяют параметры библиотеки, поэтому при greedy коды
  совпадают с библиотечным путём;
* модель, веса и референс — те же: голос не меняется.

Включается по умолчанию; `ALICE_QWEN3_FAST=0` возвращает библиотечный путь
(он же эталон для сравнительных замеров). Воркер сам снимает графы при
загрузке модели (`warmup`) и откатывается на библиотечный путь, если захват
не удался.
"""
from __future__ import annotations

from dataclasses import dataclass
from typing import Any

import torch
from torch.nn import functional as F

# Потолок длины кэша в кадрах (80 мс каждый): 1024 кадра ≈ 82 с звука.
MAX_FRAMES = 1024
# Предсказатель кодеков живёт ровно один кадр: 2 токена префилла + 15 шагов.
PREDICTOR_LEN = 17


@dataclass
class FastResult:
    """Совместимый с `generate()` результат: коды по кадрам и скрытые состояния."""

    hidden_states: list[tuple[tuple[torch.Tensor, ...], torch.Tensor]]


def _filtered_probs(
    logits: torch.Tensor,
    top_k: int,
    top_p: float,
    temperature: float,
) -> torch.Tensor:
    """То же, что `Temperature`/`TopK`/`TopP` из transformers."""
    logits = logits.float() / max(temperature, 1e-5)
    if top_k and top_k > 0:
        k = min(int(top_k), logits.shape[-1])
        threshold = torch.topk(logits, k).values[:, [-1]]
        logits = logits.masked_fill(logits < threshold, float("-inf"))
    probs = F.softmax(logits, dim=-1)
    if top_p and top_p < 1.0:
        sorted_probs, sorted_idx = torch.sort(probs, descending=True, dim=-1)
        cumulative = torch.cumsum(sorted_probs, dim=-1)
        drop = cumulative - sorted_probs > top_p
        sorted_probs = sorted_probs.masked_fill(drop, 0.0)
        probs = torch.zeros_like(probs).scatter(1, sorted_idx, sorted_probs)
        probs = probs / probs.sum(dim=-1, keepdim=True)
    return probs


def _apply_repetition_penalty(
    logits: torch.Tensor, generated: list[int], penalty: float
) -> torch.Tensor:
    if not generated or penalty == 1.0:
        return logits
    index = torch.tensor(sorted(set(generated)), device=logits.device, dtype=torch.long)
    picked = logits[:, index]
    picked = torch.where(picked < 0, picked * penalty, picked / penalty)
    return logits.index_copy(1, index, picked)


def _pick(logits: torch.Tensor, *, do_sample: bool, top_k: int, top_p: float, temperature: float) -> torch.Tensor:
    if do_sample:
        return torch.multinomial(_filtered_probs(logits, top_k, top_p, temperature), num_samples=1)
    return torch.argmax(logits, dim=-1, keepdim=True)


def _warm_stream(fn, times: int = 3) -> None:
    stream = torch.cuda.Stream()
    stream.wait_stream(torch.cuda.current_stream())
    with torch.cuda.stream(stream), torch.inference_mode():
        for _ in range(times):
            fn()
    torch.cuda.current_stream().wait_stream(stream)
    torch.cuda.synchronize()


class _Graph:
    """Один снятый шаг: статические входы + граф + статический выход."""

    def __init__(self, build, output_getter) -> None:
        _warm_stream(build)
        self._graph = torch.cuda.CUDAGraph()
        with torch.cuda.graph(self._graph), torch.inference_mode():
            result = build()
        self._output = output_getter(result)

    def replay(self) -> torch.Tensor:
        self._graph.replay()
        return self._output


class _LayerCache:
    """StaticCache + маска «всё разрешено»: лишние слоты отсекает causal-маска."""

    def __init__(self, config, max_len: int, device, dtype) -> None:
        from transformers.cache_utils import StaticCache  # noqa: PLC0415

        self.cache = StaticCache(
            config=config,
            max_batch_size=1,
            max_cache_len=max_len,
            device=device,
            dtype=dtype,
        )
        self.mask = torch.ones(1, max_len, device=device, dtype=torch.long)
        self.max_len = max_len


class _FastPredictor:
    """Предсказатель кодеков: два графа (префилл 2 токена и шаг 1 токен)."""

    def __init__(self, predictor) -> None:
        self.predictor = predictor
        cfg = predictor.config
        device = next(predictor.parameters()).device
        dtype = next(predictor.parameters()).dtype
        self.steps = cfg.num_code_groups - 1
        self.cache = _LayerCache(cfg, PREDICTOR_LEN, device, dtype)

        self.prefill_embed = torch.zeros(1, 2, cfg.hidden_size, device=device, dtype=dtype)
        self.prefill_pos = torch.arange(2, device=device)
        self.prefill_graph = _Graph(
            lambda: self.predictor.model(
                inputs_embeds=self.prefill_embed,
                attention_mask=self.cache.mask,
                past_key_values=self.cache.cache,
                use_cache=True,
                cache_position=self.prefill_pos,
            ),
            lambda out: out.last_hidden_state,
        )

        self.step_embed = torch.zeros(1, 1, cfg.hidden_size, device=device, dtype=dtype)
        self.step_pos = torch.zeros(1, device=device, dtype=torch.long)
        self.step_graph = _Graph(
            lambda: self.predictor.model(
                inputs_embeds=self.step_embed,
                attention_mask=self.cache.mask,
                past_key_values=self.cache.cache,
                use_cache=True,
                cache_position=self.step_pos,
            ),
            lambda out: out.last_hidden_state,
        )

    def run(
        self,
        inputs_embeds: torch.Tensor,
        *,
        do_sample: bool,
        top_k: int,
        top_p: float,
        temperature: float,
    ) -> torch.Tensor:
        p = self.predictor
        with torch.inference_mode():
            self.prefill_embed.copy_(p.small_to_mtp_projection(inputs_embeds))
            hidden = self.prefill_graph.replay()[:, -1:]
            tokens: list[torch.Tensor] = []
            for step in range(self.steps):
                logits = p.lm_head[step](hidden)[:, -1, :]
                token = _pick(
                    logits, do_sample=do_sample, top_k=top_k, top_p=top_p, temperature=temperature
                )
                tokens.append(token)
                if step + 1 < self.steps:
                    self.step_embed.copy_(p.small_to_mtp_projection(p.get_input_embeddings()[step](token)))
                    self.step_pos.fill_(step + 2)
                    hidden = self.step_graph.replay()[:, -1:]
            return torch.cat(tokens, dim=-1)


class _FastTalker:
    """Кадровый цикл talker: префилл обычный, шаг — из CUDA-графа."""

    def __init__(self, talker) -> None:
        self.talker = talker
        device = next(talker.parameters()).device
        dtype = next(talker.parameters()).dtype
        self.dtype = dtype
        self.cache = _LayerCache(talker.config, MAX_FRAMES, device, dtype)
        self.predictor = _FastPredictor(talker.code_predictor)

        self.step_embed = torch.zeros(1, 1, talker.config.hidden_size, device=device, dtype=dtype)
        self.step_pos = torch.zeros(3, 1, 1, device=device, dtype=torch.long)
        self.step_cache_pos = torch.zeros(1, device=device, dtype=torch.long)
        self.graph = _Graph(
            lambda: talker.model(
                inputs_embeds=self.step_embed,
                attention_mask=self.cache.mask,
                position_ids=self.step_pos,
                past_key_values=self.cache.cache,
                use_cache=True,
                cache_position=self.step_cache_pos,
            ),
            lambda out: out.last_hidden_state,
        )

    def prefill(self, embeds: torch.Tensor, position_ids: torch.Tensor) -> torch.Tensor:
        length = embeds.shape[1]
        if length >= MAX_FRAMES:
            raise ValueError("prompt длиннее статического кэша")
        with torch.inference_mode():
            out = self.talker.model(
                inputs_embeds=embeds,
                attention_mask=self.cache.mask,
                position_ids=position_ids,
                past_key_values=self.cache.cache,
                use_cache=True,
                cache_position=torch.arange(length, device=embeds.device),
            )
        return out.last_hidden_state[:, -1:]

    def step(self, embeds: torch.Tensor, position: int) -> torch.Tensor:
        self.step_embed.copy_(embeds)
        self.step_pos.fill_(position)
        self.step_cache_pos.fill_(position)
        return self.graph.replay()[:, -1:]


def _engine(talker) -> _FastTalker:
    """Графы живут ровно столько же, сколько сама модель.

    Держим движок на объекте talker, а не в модульном словаре: иначе после
    `unload()` словарь удерживал бы старую модель и VRAM не освобождалась.
    """
    engine = getattr(talker, "_alice_engine", None)
    if engine is None:
        engine = _FastTalker(talker)
        talker._alice_engine = engine
    return engine


@torch.inference_mode()
def fast_talker_generate(
    talker,
    inputs_embeds: torch.Tensor,
    attention_mask: torch.Tensor | None = None,
    trailing_text_hidden: torch.Tensor | None = None,
    tts_pad_embed: torch.Tensor | None = None,
    *,
    max_new_tokens: int = 4096,
    min_new_tokens: int = 2,
    do_sample: bool = True,
    top_k: int = 50,
    top_p: float = 1.0,
    temperature: float = 0.9,
    subtalker_dosample: bool = True,
    subtalker_top_k: int = 50,
    subtalker_top_p: float = 1.0,
    subtalker_temperature: float = 0.9,
    eos_token_id: int | None = None,
    repetition_penalty: float = 1.05,
    suppress_tokens: list[int] | None = None,
    **_ignored: Any,
) -> FastResult:
    cfg = talker.config
    eos = cfg.codec_eos_token_id if eos_token_id is None else eos_token_id
    engine = _engine(talker)
    device = inputs_embeds.device
    suppress = (
        torch.tensor(suppress_tokens, device=device, dtype=torch.long) if suppress_tokens else None
    )

    if attention_mask is None:
        attention_mask = torch.ones(inputs_embeds.shape[:2], device=device, dtype=torch.long)
    delta0 = (1 - attention_mask).sum(dim=-1).unsqueeze(1)
    position_ids, rope_deltas = talker.get_rope_index(attention_mask)
    # Сдвиг mrope для кадров после промпта (ровно как в библиотеке: rope_deltas - delta0).
    delta = int((rope_deltas - delta0).reshape(-1)[0].item())

    hidden = engine.prefill(inputs_embeds, position_ids)
    seq_len = inputs_embeds.shape[1]

    generated: list[int] = []
    frames: list[tuple[tuple[torch.Tensor, ...], torch.Tensor]] = []
    text_len = 0 if trailing_text_hidden is None else trailing_text_hidden.shape[1]

    for step in range(min(max_new_tokens, MAX_FRAMES - seq_len)):
        logits = talker.codec_head(hidden)[:, -1, :].float()
        if suppress is not None:
            logits[:, suppress] = float("-inf")
        logits = _apply_repetition_penalty(logits, generated, repetition_penalty)
        if step < min_new_tokens:
            logits[:, eos] = float("-inf")

        first = _pick(
            logits, do_sample=do_sample, top_k=top_k, top_p=top_p, temperature=temperature
        )
        token = int(first.item())
        generated.append(token)
        if token == eos and step >= min_new_tokens:
            break

        rest = engine.predictor.run(
            torch.cat((hidden, talker.get_input_embeddings()(first)), dim=1),
            do_sample=subtalker_dosample,
            top_k=subtalker_top_k,
            top_p=subtalker_top_p,
            temperature=subtalker_temperature,
        )
        codes = torch.cat((first, rest), dim=-1)

        embeds = talker.get_input_embeddings()(first)
        for index in range(engine.predictor.steps):
            embeds = embeds + talker.code_predictor.get_input_embeddings()[index](
                rest[:, index : index + 1]
            )
        if step < text_len:
            embeds = embeds + trailing_text_hidden[:, step].unsqueeze(1)
        elif tts_pad_embed is not None:
            embeds = embeds + tts_pad_embed

        seq_len += 1
        hidden = engine.step(embeds, seq_len - 1 + delta)
        frames.append(((hidden,), codes))

    return FastResult(hidden_states=frames)


def install(talker) -> None:
    """Подменить `generate` talker'а на быстрый цикл (идемпотентно)."""
    if getattr(talker, "_alice_fast", False):
        return

    def _generate(self, *args, **kwargs):  # noqa: ANN001, ANN002, ANN003
        return fast_talker_generate(self, *args, **kwargs)

    talker.generate = _generate.__get__(talker, type(talker))
    talker._alice_fast = True


def warmup(talker) -> None:
    """Снять графы заранее, чтобы первый синтез не платил за захват.

    Захват CUDA-графов — разовая работа (~1–3 с). Её место в прогреве
    голосовой подсистемы (`warm_voice`), а не в первом ответе.
    """
    if getattr(talker, "_alice_fast_warm", False):
        return
    _engine(talker)
    talker._alice_fast_warm = True
