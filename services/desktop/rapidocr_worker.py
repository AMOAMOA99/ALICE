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
    result = engine(image)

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
            left, top = min(xs), min(ys)
            score = float(scores[index]) if scores is not None else 0.0
            words.append(
                {
                    "text": str(text),
                    "x": left,
                    "y": top,
                    "width": max(xs) - left,
                    "height": max(ys) - top,
                    "conf": max(0.0, min(100.0, score * 100.0)),
                }
            )
    return {
        "text": " ".join(word["text"] for word in words),
        "language": language,
        "words": words,
    }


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
        if cached is not None and cached[0] == key:
            payload = cached[1]
            hit = True
        else:
            try:
                payload = recognize(engine, body, width, height, language)
            except Exception as error:  # noqa: BLE001 — воркер обязан ответить
                sys.stdout.buffer.write(
                    (
                        json.dumps({"ok": False, "error": "OCR: %s" % error})
                        + "\n"
                    ).encode("utf-8")
                )
                sys.stdout.buffer.flush()
                continue
            cached = (key, payload)
            hit = False

        encoded = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        elapsed = int((time.perf_counter() - started) * 1000)
        sys.stdout.buffer.write(
            (
                json.dumps(
                    {"ok": True, "len": len(encoded), "ms": elapsed, "cached": hit}
                )
                + "\n"
            ).encode("utf-8")
        )
        sys.stdout.buffer.write(encoded)
        sys.stdout.buffer.flush()


if __name__ == "__main__":
    main()
