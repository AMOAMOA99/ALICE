"""Профиль OCR: где именно уходят секунды на настоящем экране.

Зачем. Замер на фикстуре (1000×300) даёт 381 мс и создаёт впечатление, что
движок быстрый. На реальном столе 2560×1440 тот же движок отдаёт текст через
2,6–5,0 с, и 64 слова за 4 с — это медленно для PP-OCR настолько, что
похоже на конкретную причину, а не на «тяжёлую модель». Пока непонятно, что
именно медленное, менять настройки вслепую нельзя.

Что делает скрипт:

* снимает экран сам (Pillow `ImageGrab`) — файл не нужен;
* собирает движок так же, как `rapidocr_worker.py`;
* меряет полный вызов и отдельные стадии (детекция → классификация → чтение);
* сравнивает варианты: строковый кадр против связного, классификация вкл/выкл,
  разные `Det.limit_side_len`.

Запуск:

    "%LOCALAPPDATA%\\IXI\\runtime\\venvs\\ocr\\Scripts\\python.exe" \\
        services\\desktop\\ocr_profile.py

Скрипт только читает экран и ничего не меняет.
"""

import json
import os
import sys
import time

MODELS_ENV = "IXI_OCR_MODELS"


def models_root():
    """Каталог с моделями — тот же поиск, что у воркера."""
    explicit = os.environ.get(MODELS_ENV)
    if explicit:
        return explicit
    local = os.environ.get("LOCALAPPDATA")
    if not local:
        return ""
    return os.path.join(local, "IXI", "runtime", "ocr")


def model_path(root, name):
    """Путь к модели: сначала `rapidocr/`, затем корень каталога."""
    for candidate in (os.path.join(root, "rapidocr", name), os.path.join(root, name)):
        if os.path.isfile(candidate):
            return candidate
    return ""


def base_params():
    """Параметры движка — как в `rapidocr_worker.py`."""
    root = models_root()
    keys = os.path.join(root, "cyrillic_dict.txt")
    if not os.path.isfile(keys):
        keys = os.path.join(root, "rapidocr", "cyrillic_dict.txt")
    return {
        "Global.log_level": "error",
        "Global.use_det": True,
        "Global.use_cls": True,
        "Global.use_rec": True,
        "Det.model_path": model_path(root, "PP-OCRv6_det_small.onnx"),
        "Cls.model_path": model_path(root, "ch_ppocr_mobile_v2.0_cls_mobile.onnx"),
        "Rec.model_path": model_path(root, "cyrillic_PP-OCRv5_rec_mobile.onnx"),
        "Rec.rec_keys_path": keys,
    }


def grab_screen():
    """Снять экран и вернуть (bgr, ширина, высота) как в воркере."""
    import numpy as np
    from PIL import ImageGrab

    shot = ImageGrab.grab()
    rgb = np.asarray(shot.convert("RGB"))
    bgr = rgb[:, :, ::-1]
    return np.ascontiguousarray(bgr), bgr.shape[1], bgr.shape[0]


def as_worker_view(bgr):
    """Повторить путь воркера: BGRA-буфер, из него — непрерывный срез BGR.

    Воркер отдаёт движку `frame.reshape(h, w, 4)[:, :, :3]`, то есть
    представление BGRA без альфы. Оно «шахматное», и часть библиотек на
    таком срезе медленнее. Проверяем, сколько это стоит.
    """
    import numpy as np

    height, width = bgr.shape[0], bgr.shape[1]
    bgra = np.zeros((height, width, 4), dtype=np.uint8)
    bgra[:, :, :3] = bgr
    return bgra[:, :, :3]


def timed(label, function, runs=2):
    """Выполнить функцию несколько раз и вернуть лучшее время в мс."""
    best = None
    result = None
    for _ in range(runs):
        started = time.perf_counter()
        result = function()
        elapsed = (time.perf_counter() - started) * 1000.0
        best = elapsed if best is None else min(best, elapsed)
    return label, best, result


def words_of(result):
    """Число распознанных строк в результате движка."""
    texts = getattr(result, "txts", None)
    if texts is None:
        return 0
    return len([text for text in texts if text])


class Timed:
    """Прокси вокруг стадии движка: считает её время."""

    def __init__(self, inner, name, sink):
        self.inner = inner
        self.name = name
        self.sink = sink

    def __call__(self, *args, **kwargs):
        started = time.perf_counter()
        result = self.inner(*args, **kwargs)
        self.sink[self.name] = self.sink.get(self.name, 0.0) + (
            time.perf_counter() - started
        ) * 1000.0
        return result

    def __getattr__(self, name):
        return getattr(self.inner, name)


def wrap_stages(engine, sink):
    """Обернуть стадии движка счётчиками времени.

    Стадии создаются лениво, поэтому сначала нужен один прогон, и только
    потом их можно обернуть.
    """
    import numpy as np

    engine(np.zeros((32, 32, 3), dtype="uint8"))
    for name in ("text_det", "text_cls", "text_rec"):
        inner = getattr(engine, name, None)
        if inner is not None and not isinstance(inner, Timed):
            setattr(engine, name, Timed(inner, name, sink))


def stage_times(engine, image):
    """Прогнать кадр и вернуть время по стадиям плюс число строк."""
    sink = {}
    wrap_stages(engine, sink)
    sink.clear()
    started = time.perf_counter()
    result = engine(image)
    total = (time.perf_counter() - started) * 1000.0
    return sink, total, words_of(result)


def main():
    from rapidocr import RapidOCR

    # Секции выбираются аргументом: полный прогон занимает минуты, а нужна
    # обычно одна.
    wanted = {
        argument
        for argument in sys.argv[1:]
    } or {"call", "stages", "cls", "maxside", "batch", "threads", "arena"}

    def enabled(name):
        return name in wanted

    bgr, width, height = grab_screen()
    print("экран: %dx%d (%.1f Мпикс)" % (width, height, width * height / 1_048_576.0))

    view = as_worker_view(bgr)
    contiguous = bgr

    engine = RapidOCR(params=base_params())
    # Прогрев: первый вызов оплачивает ленивую инициализацию ONNX.
    engine(view)

    if enabled("call"):
        print("\n— полный вызов —")
        rows = []
        label, elapsed, result = timed(
            "шахматный срез BGRA (как в воркере)", lambda: engine(view)
        )
        rows.append((label, elapsed, words_of(result)))
        label, elapsed, result = timed("связный BGR", lambda: engine(contiguous))
        rows.append((label, elapsed, words_of(result)))
        for label, elapsed, count in rows:
            print("  %-42s %8.1f мс, строк %d" % (label, elapsed, count))

    if enabled("stages"):
        print("\n— по стадиям —")
        sink, total, count = stage_times(engine, view)
        print("  итого %8.1f мс, строк %d" % (total, count))
        for key in ("text_det", "text_cls", "text_rec"):
            if key in sink:
                print("  %-42s %8.1f мс" % (key, sink[key]))

    if enabled("cls"):
        print("\n— классификация выключена —")
        params = base_params()
        params["Global.use_cls"] = False
        without_cls = RapidOCR(params=params)
        without_cls(view)
        label, elapsed, result = timed("без классификации поворота", lambda: without_cls(view))
        print("  %-42s %8.1f мс, строк %d" % (label, elapsed, words_of(result)))

    if enabled("maxside"):
        print("\n— Global.max_side_len (вот где кадр режется на деле) —")
        for limit in (736, 960, 1280, 1600, 2000, 2560):
            params = base_params()
            params["Global.max_side_len"] = limit
            tuned = RapidOCR(params=params)
            tuned(view)
            sink, total, count = stage_times(tuned, view)
            print(
                "  max_side_len=%-5d %8.1f мс, строк %d  (det %.0f, rec %.0f)"
                % (
                    limit,
                    total,
                    count,
                    sink.get("text_det", 0.0),
                    sink.get("text_rec", 0.0),
                )
            )

    if enabled("det"):
        # Детектор по умолчанию (min/736) на кадре 2560×1440 не меняет масштаб
        # вовсе: меньшая сторона и так больше 736. Значит сеть видит кадр
        # 2560×1440 — вдвое крупнее того, на чём её учили, и платит за это
        # четырехкратно. `max` режет по большой стороне: детектор получает
        # привычный масштаб, а строки всё равно читаются с исходным
        # разрешением, потому что в чтение идут вырезки из полного кадра.
        print("\n— масштаб детектора (Det.limit_type/limit_side_len) —")
        for limit_type, limit in (
            ("min", 736),
            ("max", 736),
            ("max", 960),
            ("max", 1280),
            ("max", 1600),
            ("max", 2560),
        ):
            params = base_params()
            params["Det.limit_type"] = limit_type
            params["Det.limit_side_len"] = limit
            tuned = RapidOCR(params=params)
            tuned(view)
            sink, total, count = stage_times(tuned, view)
            print(
                "  %s/%-5d %8.1f мс, строк %d  (det %.0f, rec %.0f)"
                % (
                    limit_type,
                    limit,
                    total,
                    count,
                    sink.get("text_det", 0.0),
                    sink.get("text_rec", 0.0),
                )
            )

    if enabled("batch"):
        print("\n— Rec.rec_batch_num и Cls.cls_batch_num —")
        for batch in (1, 2, 3, 4, 6, 8):
            params = base_params()
            params["Rec.rec_batch_num"] = batch
            params["Cls.cls_batch_num"] = batch
            tuned = RapidOCR(params=params)
            tuned(view)
            sink, total, count = stage_times(tuned, view)
            parts = " ".join(
                "%s %.0f" % (key.replace("text_", ""), sink[key])
                for key in ("text_det", "text_cls", "text_rec")
                if key in sink
            )
            print(
                "  batch=%-3d %8.1f мс, строк %d   (%s)"
                % (batch, total, count, parts)
            )

    if enabled("threads"):
        print("\n— threads —")
        for threads in (1, 2, 4, 8):
            params = base_params()
            params["EngineConfig.onnxruntime.intra_op_num_threads"] = threads
            tuned = RapidOCR(params=params)
            tuned(view)
            sink, total, count = stage_times(tuned, view)
            print(
                "  intra_op=%-3d %8.1f мс, строк %d" % (threads, total, count)
            )

    if enabled("arena"):
        print("\n— память ONNX (arena) —")
        for arena in (False, True):
            params = base_params()
            params["EngineConfig.onnxruntime.enable_cpu_mem_arena"] = arena
            tuned = RapidOCR(params=params)
            tuned(view)
            sink, total, count = stage_times(tuned, view)
            print("  arena=%-6s %8.1f мс, строк %d" % (arena, total, count))

    print(json.dumps({"screen": [width, height]}, ensure_ascii=False))


if __name__ == "__main__":
    sys.exit(main())
