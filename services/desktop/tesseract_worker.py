"""Резидентный OCR-воркер: Tesseract через C API, без временных файлов.

Зачем. Раньше каждый кадр писался во временный BMP, для него запускался
`tesseract.exe`, а результат читался из временного TSV: три файловые операции
и загрузка языковой модели на каждый снимок. Здесь движок загружается один раз
и живёт, пока жив воркер, а изображение приходит по каналу байтами.

Протокол (по одному запросу за раз, порядок важен):

    ядро → воркер:  {"cmd":"ocr","width":W,"height":H,"language":"rus","len":N}\n
                    N байт BGRA, построчно сверху вниз, stride = W*4
    воркер → ядро:  {"ok":true,"len":M,"cached":false,"ms":123}\n
                    M байт TSV (UTF-8)
    ошибка:         {"ok":false,"error":"…"}\n

    ядро → воркер:  {"cmd":"shutdown"}\n

При старте воркер отвечает строкой `{"type":"ready",…}` или
`{"type":"error","message":"…"}`. Заголовок — JSON-строка, тело — ровно
объявленное число байт: так двоичные пиксели не кодируются в base64.

Кэш. Один последний кадр по точному хешу пикселей и параметрам: если кадр
побитово тот же (тот же ROI), распознавание не повторяется. Это второй
уровень после кэша вызывающего: сюда попадают и прямые вызовы `recognize`,
у которых своего кэша нет.
"""

import ctypes
import json
import os
import sys
import time

#: Имя страницы Tesseract «один блок текста» — то же, что у CLI (`--psm 6`).
PSM_SINGLE_BLOCK = 6

#: Имена DLL в установке Tesseract для Windows, от новой к старой.
DLL_NAMES = ("libtesseract-5.dll", "libtesseract.dll", "libtesseract-4.dll")


def _roots():
    """Каталоги, где искать libtesseract."""
    roots = []
    executable = os.environ.get("IXI_TESSERACT")
    if executable:
        roots.append(os.path.dirname(executable))
    program = os.environ.get("PROGRAMFILES") or r"C:\Program Files"
    roots.append(os.path.join(program, "Tesseract-OCR"))
    local = os.environ.get("LOCALAPPDATA")
    if local:
        roots.append(os.path.join(local, "IXI", "runtime", "tesseract"))
    return roots


def find_dll():
    """Путь к libtesseract или None."""
    explicit = os.environ.get("IXI_TESSERACT_DLL")
    if explicit:
        return explicit if os.path.isfile(explicit) else None
    for root in _roots():
        for name in DLL_NAMES:
            candidate = os.path.join(root, name)
            if os.path.isfile(candidate):
                return candidate
    return None


def default_tessdata(dll_path):
    """Каталог с языковыми моделями рядом с DLL или в установке Tesseract."""
    explicit = os.environ.get("IXI_TESSDATA")
    if explicit:
        return explicit
    root = os.path.dirname(dll_path)
    local = os.path.join(root, "tessdata")
    if os.path.isdir(local):
        return local
    program = os.environ.get("PROGRAMFILES") or r"C:\Program Files"
    return os.path.join(program, "Tesseract-OCR", "tessdata")


class Engine:
    """Один живой TessBaseAPI: загрузка модели один раз на язык."""

    def __init__(self, dll_path, tessdata):
        self.tessdata = tessdata
        if os.name == "nt":
            # Зависимые DLL (leptonica, libgcc) лежат рядом с libtesseract.
            os.add_dll_directory(os.path.dirname(dll_path))
        self.lib = ctypes.CDLL(dll_path)
        self._bind()
        self.handle = self.lib.TessBaseAPICreate()
        if not self.handle:
            raise RuntimeError("TessBaseAPICreate вернул NULL")
        self.language = None
        self.last = None

    def _bind(self):
        lib = self.lib
        lib.TessBaseAPICreate.restype = ctypes.c_void_p
        lib.TessBaseAPICreate.argtypes = []
        lib.TessBaseAPIDelete.argtypes = [ctypes.c_void_p]
        lib.TessBaseAPIInit3.restype = ctypes.c_int
        lib.TessBaseAPIInit3.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_char_p]
        lib.TessBaseAPISetImage.argtypes = [
            ctypes.c_void_p,
            ctypes.c_void_p,
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_int,
        ]
        lib.TessBaseAPISetPageSegMode.argtypes = [ctypes.c_void_p, ctypes.c_int]
        lib.TessBaseAPIGetTsvText.restype = ctypes.c_void_p
        lib.TessBaseAPIGetTsvText.argtypes = [ctypes.c_void_p, ctypes.c_int]
        lib.TessDeleteText.argtypes = [ctypes.c_void_p]

    def _ensure_language(self, language):
        if self.language == language:
            return
        code = self.lib.TessBaseAPIInit3(
            self.handle, self.tessdata.encode("utf-8"), language.encode("ascii")
        )
        if code != 0:
            raise RuntimeError(
                "Tesseract не загрузил язык '%s' из %s (код %d)"
                % (language, self.tessdata, code)
            )
        self.lib.TessBaseAPISetPageSegMode(self.handle, PSM_SINGLE_BLOCK)
        self.language = language
        self.last = None

    def recognize(self, pixels, width, height, language):
        """Вернуть (tsv, cached)."""
        self._ensure_language(language)
        key = (hash(pixels), width, height, language)
        if self.last is not None and self.last[0] == key:
            return self.last[1], True
        # SetImage не копирует пиксели: буфер должен жить до конца разбора.
        buffer = (ctypes.c_ubyte * len(pixels)).from_buffer_copy(pixels)
        self.lib.TessBaseAPISetImage(
            self.handle,
            ctypes.cast(buffer, ctypes.c_void_p),
            width,
            height,
            4,
            width * 4,
        )
        pointer = self.lib.TessBaseAPIGetTsvText(self.handle, 0)
        if not pointer:
            raise RuntimeError("Tesseract не вернул TSV")
        try:
            tsv = ctypes.string_at(pointer).decode("utf-8", "replace")
        finally:
            self.lib.TessDeleteText(pointer)
        self.last = (key, tsv)
        return tsv, False

    def close(self):
        if self.handle:
            self.lib.TessBaseAPIDelete(self.handle)
            self.handle = None


def _respond(header, body=b""):
    out = sys.stdout.buffer
    out.write(json.dumps(header).encode("utf-8") + b"\n")
    if body:
        out.write(body)
    out.flush()


def main():
    dll_path = find_dll()
    if not dll_path:
        _respond({"type": "error", "message": "libtesseract не найден (задайте IXI_TESSERACT_DLL)"})
        return
    tessdata = default_tessdata(dll_path)
    try:
        engine = Engine(dll_path, tessdata)
    except Exception as error:  # noqa: BLE001 — воркер не должен падать молча
        _respond({"type": "error", "message": "движок OCR не загружен: %s" % error})
        return
    _respond({"type": "ready", "engine": "tesseract", "dll": dll_path, "tessdata": tessdata})

    stdin = sys.stdin.buffer
    try:
        while True:
            header = stdin.readline()
            if not header:
                break
            try:
                request = json.loads(header)
            except ValueError as error:
                _respond({"ok": False, "error": "некорректный заголовок: %s" % error})
                continue
            if request.get("cmd") == "shutdown":
                break
            if request.get("cmd") != "ocr":
                _respond({"ok": False, "error": "неизвестная команда: %r" % request.get("cmd")})
                continue
            width = int(request.get("width", 0))
            height = int(request.get("height", 0))
            length = int(request.get("len", 0))
            language = str(request.get("language", "rus"))
            if width <= 0 or height <= 0:
                _respond({"ok": False, "error": "пустое изображение для OCR"})
                continue
            if length != width * height * 4:
                _respond({"ok": False, "error": "len=%d не равен %dx%dx4" % (length, width, height)})
                continue
            pixels = stdin.read(length)
            if len(pixels) != length:
                _respond({"ok": False, "error": "кадр оборван: %d из %d байт" % (len(pixels), length)})
                continue
            started = time.perf_counter()
            try:
                tsv, cached = engine.recognize(pixels, width, height, language)
            except Exception as error:  # noqa: BLE001 — ошибка одного кадра не убивает воркер
                _respond({"ok": False, "error": "OCR не удался: %s" % error})
                continue
            elapsed = int((time.perf_counter() - started) * 1000)
            body = tsv.encode("utf-8")
            _respond(
                {"ok": True, "len": len(body), "cached": cached, "ms": elapsed},
                body,
            )
    finally:
        engine.close()


if __name__ == "__main__":
    main()
