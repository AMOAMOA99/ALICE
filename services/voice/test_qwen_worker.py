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

    def test_default_instruct_matches_language(self) -> None:
        russian = qwen_worker._default_instruct("Russian")
        english = qwen_worker._default_instruct("English")
        mixed_ru = qwen_worker._default_instruct("Auto", "Привет, Alice")
        mixed_en = qwen_worker._default_instruct("Auto", "Hello, Alice")
        self.assertEqual(russian, qwen_worker.DEFAULT_INSTRUCT_RU)
        self.assertEqual(mixed_ru, russian)
        self.assertEqual(mixed_en, english)
        # The Russian prompt is intentionally English: language is a separate
        # field, and "Speak English" is the wording that broke Russian speech.
        self.assertIn("low, deep, warm", russian)
        self.assertIn("Natural Russian pronunciation", russian)
        self.assertNotIn("Speak English", russian)
        self.assertNotIn("по-русски", english)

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

    def test_seed_changes_cache_key(self) -> None:
        engine = qwen_worker.Engine()
        engine.model_fingerprint = "test"
        common = ("Привет", "Russian", "prompt", 0.7, 2048, 1.0)
        without_seed = engine._cache_key(*common, None)
        seed_six = engine._cache_key(*common, 6)
        self.assertNotEqual(without_seed, seed_six)
        self.assertEqual(seed_six, engine._cache_key(*common, 6))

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


if __name__ == "__main__":
    unittest.main()
