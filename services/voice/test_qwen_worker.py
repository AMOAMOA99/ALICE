# coding=utf-8
"""Быстрые тесты нормализации воркера Qwen3-TTS.

Тесты не загружают torch и модель: проверяются только чистые функции,
поэтому верхняя граница времени — 2 секунды на весь набор.
"""

from __future__ import annotations

import tempfile
import time
import unittest
from pathlib import Path

import qwen_worker


class WorkerUnitTests(unittest.TestCase):
    def setUp(self) -> None:
        self.started = time.perf_counter()

    def tearDown(self) -> None:
        elapsed = time.perf_counter() - self.started
        self.assertLess(elapsed, 2.0, f"тест занял {elapsed:.3f} с")

    def test_ssml_is_removed(self) -> None:
        text = qwen_worker._plain_text(
            "<speak><prosody rate=\"95%\">Привет &amp; пока</prosody></speak>"
        )
        self.assertEqual(text, "Привет & пока")

    def test_language_detection(self) -> None:
        self.assertEqual(qwen_worker._detect_language("Привет, мир"), "Russian")
        self.assertEqual(qwen_worker._detect_language("Hello, world"), "English")
        self.assertEqual(qwen_worker._detect_language("Привет, Alice"), "Auto")

    def test_alice_name_is_localized_for_russian(self) -> None:
        self.assertEqual(
            qwen_worker._normalize_for_tts("Привет, A.L.I.C.E.", "Russian"),
            "Привет, Алиса.",
        )
        self.assertEqual(
            qwen_worker._normalize_for_tts("Привет, Alice", "Auto"),
            "Привет, Алиса",
        )
        self.assertEqual(
            qwen_worker._normalize_for_tts("Hello, A.L.I.C.E.", "English"),
            "Hello, A.L.I.C.E.",
        )

    def test_long_text_is_split_into_short_chunks(self) -> None:
        text = (
            "Привет. Меня зовут Алиса. Я говорю естественным, мягким и тёплым "
            "голосом. Это проверка русской речи."
        )
        self.assertEqual(len(qwen_worker._split_for_qwen(text)), 1)
        chunks = qwen_worker._split_for_qwen(text, max_chars=40)
        self.assertGreater(len(chunks), 1)
        self.assertTrue(all(len(chunk) <= 40 for chunk in chunks), chunks)
        self.assertEqual(" ".join(chunks), text)

    def test_reference_changes_cache_key(self) -> None:
        engine = qwen_worker.Engine()
        engine.model_fingerprint = "test"
        common = ("Привет", "Russian", 0.7, 2048, 1.0)
        first = engine._cache_key(*common, "ref:1:2", False)
        again = engine._cache_key(*common, "ref:1:2", False)
        other_reference = engine._cache_key(*common, "ref:9:9", False)
        x_vector = engine._cache_key(*common, "ref:1:2", True)
        self.assertEqual(first, again)
        self.assertNotEqual(first, other_reference)
        self.assertNotEqual(first, x_vector)

    def test_fingerprint_changes_with_content(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            first = Path(directory) / "a.bin"
            second = Path(directory) / "b.bin"
            first.write_bytes(b"one")
            second.write_bytes(b"two")
            self.assertNotEqual(
                qwen_worker._model_fingerprint(first),
                qwen_worker._model_fingerprint(second),
            )

    def test_clone_without_reference_is_rejected(self) -> None:
        engine = qwen_worker.Engine()
        # Модель не грузится: проверяется валидация аргументов до CUDA.
        with self.assertRaises(ValueError):
            engine.synthesize(
                text="Привет",
                language="Russian",
                ref_audio=None,
                temperature=0.7,
                max_new_tokens=256,
                volume=1.0,
            )


if __name__ == "__main__":
    unittest.main()
