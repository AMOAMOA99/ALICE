"""Резидентный OCR-воркер на RapidOCR (PP-OCR, ONNX Runtime).

Зачем. Tesseract на русском — узкое место: ~730 мс p50 и заметные ошибки на
кириллице. RapidOCR — это PP-OCR в ONNX Runtime: детекция, классификация
поворота и распознавание одной моделью семейства, без PaddlePaddle и без
компиляции. Модели лежат рядом (`runtime/ocr/rapidocr`), поэтому воркер
стартует без сети.

Протокол тот же, что у `tesseract_worker.py`, — один формат на оба движка,
чтобы ядро не заводило второй способ разговаривать с OCR:

    ядро → воркер:  {"cmd":"ocr","width":W,"height":H,"language":"rus+eng","len":N}\n
                    N байт BGRA, построчно сверху вниз, stride = W*4
    воркер → ядро:  {"ok":true,"len":M,"ms":123,"cached":false}\n
                    M байт JSON (UTF-8): {"text":…,"language":…,"words":[…]}
    ошибка:         {"ok":false,"error":"…"}\n

    ядро → воркер:  {"cmd":"shutdown"}\n

При старте: `{"type":"ready","engine":"rapidocr","det":…,"rec":…}` или
`{"type":"error","message":…}`.

Почему JSON, а не TSV. TSV — формат Tesseract, у него своя колончатая
структура. Здесь результат свой, и слова идут с координатами и уверенностью
явно: разбирать TSV ради того, чтобы тут же собрать структуру, — лишний шаг,
в котором теряются края рамок.

Гранулярность — строка, а не слово. PP-OCR отдаёт рамки строк; резать их на
слова по пропорции символов значило бы выдумывать геометрию. Строка с точной
рамкой честнее, а поиск по тексту всё равно работает по подстроке.

Кэш. Последний кадр по точному хешу пикселей и параметрам: побитово тот же
кадр не распознаётся повторно. Это второй уровень после кэша вызывающего.
"""

import hashlib
import json
import logging
import os
import sys
import time

#: Имя движка в отчёте о готовности.
ENGINE = "rapidocr"

#: Файлы моделей в каталоге `runtime/ocr/rapidocr`.
DET_FILE = "PP-OCRv6_det_small.onnx"
CLS_FILE = "ch_ppocr_mobile_v2.0_cls_mobile.onnx"
REC_FILE = "cyrillic_PP-OCRv5_rec_mobile.onnx"

#: Словарь символов для кириллической модели распознавания.
DICT_FILE = "cyrillic_dict.txt"


def models_root():
    """Каталог с моделями: `IXI_OCR_MODELS` или `%LOCALAPPDATA%\\IXI\\runtime\\ocr`."""
    explicit = os.environ.get("IXI_OCR_MODELS")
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


def fail(message):
    """Сообщить об ошибке и выйти, не оставляя полуживой воркер."""
    sys.stdout.buffer.write(
        (json.dumps({"type": "error", "message": message}) + "\n").encode("utf-8")
    )
    sys.stdout.buffer.flush()
    sys.exit(1)


def build_engine():
    """Загрузить модели один раз. Возвращает (engine, описание)."""
    root = models_root()
    det = model_path(root, DET_FILE)
    cls = model_path(root, CLS_FILE)
    rec = model_path(root, REC_FILE)
    keys = os.path.join(root, DICT_FILE)
    if not keys or not os.path.isfile(keys):
        keys = os.path.join(root, "rapidocr", DICT_FILE)
    missing = [
        name
        for name, path in ((DET_FILE, det), (CLS_FILE, cls), (REC_FILE, rec))
        if not path
    ]
    if not os.path.isfile(keys):
        missing.append(DICT_FILE)
    if missing:
        fail(
            "нет моделей OCR: "
            + ", ".join(missing)
            + " (ожидались в "
            + (root or "каталоге данных IXI")
            + ")"
        )

    from rapidocr import RapidOCR

    params = {
        "Global.log_level": "error",
        "Global.use_det": True,
        "Global.use_cls": True,
        "Global.use_rec": True,
        "Det.model_path": det,
        "Cls.model_path": cls,
        "Rec.model_path": rec,
        "Rec.rec_keys_path": keys,
        # Батч по одной строке: на CPU это быстрее и точнее. Модель считает
        # каждый кроп по ширине САМОГО широкого в батче, поэтому батч из шести
        # строк растягивает все шесть до ширины самой длинной; при батче 1
        # каждый кроп паддится по своей ширине, и данные не вытесняются из
        # кэша. Замер на экране 2560×1440 (73 строки): распознавание 1469 мс
        # при батче 1 против 2705 мс при батче 6.
        "Rec.rec_batch_num": 1,
        "Cls.cls_batch_num": 1,
    }
    engine = RapidOCR(params=params)
    return engine, {"det": os.path.basename(det), "rec": os.path.basename(rec)}


def read_exact(stream, size):
    """Прочитать ровно `size` байт или None, если поток закрылся."""
    chunks = []
    remaining = size
    while remaining > 0:
        chunk = stream.read(remaining)
        if not chunk:
            return None
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def recognize(engine, body, width, height, language):
    """Распознать кадр BGRA и вернуть структуру результата."""
    import numpy as np

    frame = np.frombuffer(body, dtype=np.uint8)
    if frame.size != width * height * 4:
        raise ValueError(
            "кадр %d байт, ожидалось %d" % (frame.size, width * height * 4)
        )
    # PP-OCR работает с BGR без альфы: альфа-канал только мешает детекции.
    image = frame.reshape((height, width, 4))[:, :, :3]
    return to_result(engine(image), language)


def to_result(result, language):
    """Разобрать ответ движка в слова с координатами и уверенностью.

    Координаты — целые пиксели. Движок отдаёт их вещественными, но дальше по
    ним режутся кадры: вещественная граница в срезе — ошибка, а не округление.
    """
    words = []
    boxes = getattr(result, "boxes", None)
    texts = getattr(result, "txts", None)
    scores = getattr(result, "scores", None)
    if boxes is not None and texts is not None:
        for index, text in enumerate(texts):
            if not text:
                continue
            box = boxes[index]
            xs = [float(point[0]) for point in box]
            ys = [float(point[1]) for point in box]
            left = int(round(min(xs)))
            top = int(round(min(ys)))
            score = float(scores[index]) if scores is not None else 0.0
            words.append(
                {
                    "text": str(text),
                    "x": left,
                    "y": top,
                    "width": int(round(max(xs))) - left,
                    "height": int(round(max(ys))) - top,
                    "conf": max(0.0, min(100.0, score * 100.0)),
                }
            )
    return {
        "text": " ".join(word["text"] for word in words),
        "language": language,
        "words": words,
    }


#: Размер блока, по которому сравниваются кадры (в пикселях).
BLOCK = 32

#: Какая доля экрана может измениться, чтобы верить инкрементальному пути.
#: Больше — перечитываем весь кадр: значит, изменилось слишком много, и
#: склейка прежних строк с новыми рискует ошибиться.
MAX_CHANGED_SHARE = 0.25

#: Поля вокруг изменившейся области: строка может начинаться чуть по краю.
MARGIN = 24


def changed_region(old, new, width, height):
    """Область изменившихся пикселей или None, если кадры совпали.

    Сравнение идёт блоками: любое отличие байта внутри блока помечает блок
    изменённым. Это гарантия, а не эвристика: если блок совпал побайтно,
    текст в нём не мог измениться.

    Остаток кадра, который не влезает в целые блоки (до 31 пикселя справа и
    снизу), тоже сравнивается: иначе изменение внизу экрана выдавало бы себя
    за «кадр не изменился» и возвращало устаревший текст. Поэтому кадр
    дополняется нулями до кратного блока — нули одинаковы в обоих кадрах и
    изменением не считаются.
    """
    import numpy as np

    if old is None or len(old) != len(new):
        return None
    previous = np.frombuffer(old, dtype=np.uint8).reshape(height, width, 4)
    current = np.frombuffer(new, dtype=np.uint8).reshape(height, width, 4)
    rows = (height + BLOCK - 1) // BLOCK
    columns = (width + BLOCK - 1) // BLOCK
    if rows == 0 or columns == 0:
        return None
    padding_h = rows * BLOCK - height
    padding_w = columns * BLOCK - width
    if padding_h or padding_w:
        previous = np.pad(previous, ((0, padding_h), (0, padding_w), (0, 0)))
        current = np.pad(current, ((0, padding_h), (0, padding_w), (0, 0)))
    old_blocks = previous.reshape(rows, BLOCK, columns, BLOCK, 4)
    new_blocks = current.reshape(rows, BLOCK, columns, BLOCK, 4)
    changed = (old_blocks != new_blocks).any(axis=(1, 3, 4))
    changed_rows = np.where(changed.any(axis=1))[0]
    changed_columns = np.where(changed.any(axis=0))[0]
    if len(changed_rows) == 0:
        return None
    return (
        int(changed_columns[0]) * BLOCK,
        int(changed_rows[0]) * BLOCK,
        int(changed_columns[-1] + 1) * BLOCK,
        int(changed_rows[-1] + 1) * BLOCK,
    )


def intersects(first, second):
    """Пересекаются ли два прямоугольника (x0, y0, x1, y1)."""
    return not (
        first[2] <= second[0]
        or first[0] >= second[2]
        or first[3] <= second[1]
        or first[1] >= second[3]
    )


def expand_to_lines(region, words):
    """Расширить область так, чтобы она накрывала прежние строки целиком.

    Измениться могла одна буква в середине строки: перечитать только
    изменившийся кусок — значит получить обрезанную строку. Поэтому в область
    входит вся строка, которую она задела.
    """
    left, top, right, bottom = region
    for word in words:
        box = (
            word["x"],
            word["y"],
            word["x"] + word["width"],
            word["y"] + word["height"],
        )
        if intersects(box, (left, top, right, bottom)):
            left = min(left, box[0])
            top = min(top, box[1])
            right = max(right, box[2])
            bottom = max(bottom, box[3])
    return (left, top, right, bottom)


def merge_words(previous, fresh, region, offset):
    """Склеить прежние строки и новые: прежние теряют те, что попали в область."""
    left, top, right, bottom = region
    offset_x, offset_y = offset
    kept = []
    for word in previous:
        box = (
            word["x"],
            word["y"],
            word["x"] + word["width"],
            word["y"] + word["height"],
        )
        if intersects(box, (left, top, right, bottom)):
            continue
        kept.append(word)
    for word in fresh:
        moved = dict(word)
        moved["x"] = word["x"] + offset_x
        moved["y"] = word["y"] + offset_y
        kept.append(moved)
    # Порядок — сверху вниз, слева направо: как его отдаёт полный проход.
    kept.sort(key=lambda word: (round(word["y"], 1), round(word["x"], 1)))
    return kept


#: Вырезка читается в своём масштабе: больше этого предела детектор кадр не
#: растягивает. Искусственно большое число — способ сказать «масштаб 1:1».
CROP_NATIVE_SIDE = 1_000_000


def recognize_crop(engine, crop, language):
    """Прочитать вырезку в её собственном масштабе.

    Детектор по умолчанию растягивает кадр так, чтобы меньшая сторона стала
    736 пикселей (`limit_type: min`). Для всего экрана это ничего не меняет —
    меньшая сторона и так больше. Для вырезки меняет всё: полоса 1200×90
    растягивается до 9800×736, то есть детектор получает в семь раз больше
    пикселей, чем от полного кадра, и текст высотой в 20 пикселей видит как
    160 — вне масштаба, на котором модель училась. Растягивать нечего:
    вырезка и так в натуральную величину.

    Правило возвращается прежним в `finally`: движок один на процесс, и
    полный проход обязан остаться таким, каким был.
    """
    detector = getattr(engine, "text_det", None)
    if detector is None:
        return to_result(engine(crop), language)["words"]
    saved_length = getattr(detector, "limit_side_len", None)
    saved_type = getattr(detector, "limit_type", None)
    detector.limit_type = "max"
    detector.limit_side_len = CROP_NATIVE_SIDE
    try:
        return to_result(engine(crop), language)["words"]
    finally:
        detector.limit_side_len = saved_length
        detector.limit_type = saved_type


def recognize_incremental(engine, body, width, height, language, state):
    """Распознать кадр, перечитывая только изменившуюся область.

    Полный проход стоит 2–4 с на настоящем столе, и почти всё это — чтение
    строк. Но на рабочем столе меняется обычно одно окно: перечитывать все
    строки ради одной изменившейся бессмысленно. Кадры сравниваются по
    блокам (побайтно), изменившаяся область перечитывается целиком, а
    остальные строки берутся из прошлого результата.

    `state` — словарь с ключами `frame` и `words`. Возвращает
    `(слова, режим, область)`, где режим — `incremental`, `unchanged` или
    `full`, а область — вырезанный прямоугольник (в режиме `full` — None).
    """
    import numpy as np

    previous_frame = state.get("frame")
    previous_words = state.get("words")
    if previous_frame is None or previous_words is None:
        return None, "full", None

    region = changed_region(previous_frame, body, width, height)
    if region is None:
        # Кадр не изменился вовсе: прошлый результат остаётся в силе.
        return previous_words, "unchanged", None

    left, top, right, bottom = region
    share = ((right - left) * (bottom - top)) / float(width * height)
    if share > MAX_CHANGED_SHARE:
        # Изменилось слишком много: склейка прежних строк с новыми рискует
        # ошибиться, поэтому перечитываем всё.
        return None, "full", None

    # Область вырезки: изменившееся плюс поля. Поля нужны, чтобы строка,
    # начинающаяся рядом с изменением, попала в кадр целиком.
    left = max(0, left - MARGIN)
    top = max(0, top - MARGIN)
    right = min(width, right + MARGIN)
    bottom = min(height, bottom + MARGIN)

    # Всё, что попало в вырезку, должно быть прочитано заново целиком:
    # расширяем область так, чтобы в неё входили прежние строки, которых она
    # касается. Иначе строка на краю вырезки была бы выброшена при слиянии и
    # не вернулась бы — потерянный текст без единой ошибки.
    region = expand_to_lines((left, top, right, bottom), previous_words)
    left = max(0, int(region[0]))
    top = max(0, int(region[1]))
    right = min(width, int(region[2]))
    bottom = min(height, int(region[3]))
    if right <= left or bottom <= top:
        return None, "full", None

    frame = np.frombuffer(body, dtype=np.uint8).reshape(height, width, 4)
    crop = np.ascontiguousarray(frame[top:bottom, left:right, :3])
    fresh = recognize_crop(engine, crop, language)
    merged = merge_words(previous_words, fresh, (left, top, right, bottom), (left, top))
    return merged, "incremental", (left, top, right, bottom)


def recognize_frame(engine, body, width, height, language, state):
    """Распознать кадр целиком или по частям и обновить состояние."""
    words, mode, _region = recognize_incremental(
        engine, body, width, height, language, state
    )
    if mode == "full":
        words = recognize(engine, body, width, height, language)["words"]
    state["frame"] = body
    state["words"] = words
    return {
        "text": " ".join(word["text"] for word in words),
        "language": language,
        "words": words,
    }, mode


def main():
    # Диагностика библиотек не должна попадать в протокол: stdout занят
    # кадрами, поэтому весь logging уходит в stderr.
    logging.basicConfig(stream=sys.stderr, level=logging.ERROR)
    for name in list(logging.root.manager.loggerDict):
        logging.getLogger(name).setLevel(logging.ERROR)
    logging.getLogger().handlers = [logging.StreamHandler(sys.stderr)]

    engine, described = build_engine()
    sys.stdout.buffer.write(
        (
            json.dumps(
                {
                    "type": "ready",
                    "engine": ENGINE,
                    "det": described["det"],
                    "rec": described["rec"],
                }
            )
            + "\n"
        ).encode("utf-8")
    )
    sys.stdout.buffer.flush()

    cached = None
    state = {"frame": None, "words": None}
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            return
        try:
            request = json.loads(header.decode("utf-8"))
        except ValueError:
            sys.stdout.buffer.write(
                (json.dumps({"ok": False, "error": "заголовок не JSON"}) + "\n").encode(
                    "utf-8"
                )
            )
            sys.stdout.buffer.flush()
            continue

        command = request.get("cmd")
        if command == "shutdown":
            return
        if command != "ocr":
            sys.stdout.buffer.write(
                (
                    json.dumps({"ok": False, "error": "неизвестная команда: %s" % command})
                    + "\n"
                ).encode("utf-8")
            )
            sys.stdout.buffer.flush()
            continue

        length = int(request.get("len") or 0)
        body = read_exact(sys.stdin.buffer, length) if length > 0 else b""
        if body is None:
            return
        width = int(request.get("width") or 0)
        height = int(request.get("height") or 0)
        language = str(request.get("language") or "rus+eng")

        digest = hashlib.blake2b(body, digest_size=16).digest()
        key = (digest, width, height, language)
        started = time.perf_counter()
        mode = "cached"
        if cached is not None and cached[0] == key:
            payload = cached[1]
            hit = True
        else:
            try:
                payload, mode = recognize_frame(
                    engine, body, width, height, language, state
                )
            except Exception as error:  # noqa: BLE001 — воркер обязан ответить
                sys.stdout.buffer.write(
                    (
                        json.dumps({"ok": False, "error": "OCR: %s" % error})
                        + "\n"
                    ).encode("utf-8")
                )
                sys.stdout.buffer.flush()
                continue
            # Режим — часть результата, а не только служебного заголовка:
            # по времени ответа нельзя отличить «прочитано по частям» от
            # «прочитано целиком», а это разные гарантии точности.
            payload["mode"] = mode
            cached = (key, payload)
            hit = False

        encoded = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        elapsed = int((time.perf_counter() - started) * 1000)
        sys.stdout.buffer.write(
            (
                json.dumps(
                    {
                        "ok": True,
                        "len": len(encoded),
                        "ms": elapsed,
                        "cached": hit,
                        "mode": mode,
                        "lines": len(payload["words"]),
                    }
                )
                + "\n"
            ).encode("utf-8")
        )
        sys.stdout.buffer.write(encoded)
        sys.stdout.buffer.flush()


if __name__ == "__main__":
    main()
