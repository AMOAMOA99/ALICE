"""Document extraction worker для ALICE (Шаг 12.6.1.7).

Читает TXT/MD/PDF/DOCX локально, без облака. pypdf и python-docx —
внешние зависимости; при их отсутствии воркер сообщает `error`, а ядро
возвращает `Unavailable`.
"""

import json
import sys
from pathlib import Path

MAX_CHARS = 2_000_000


def send(payload):
    sys.stdout.write(json.dumps(payload, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def extract_pdf(path):
    from pypdf import PdfReader

    reader = PdfReader(str(path))
    pages = []
    for index, page in enumerate(reader.pages):
        text = page.extract_text() or ""
        pages.append({"page": index + 1, "text": text})
        if sum(len(item["text"]) for item in pages) > MAX_CHARS:
            break
    return pages


def extract_docx(path):
    import docx

    document = docx.Document(str(path))
    paragraphs = [p.text for p in document.paragraphs if p.text.strip()]
    text = "\n".join(paragraphs)
    return [{"page": 1, "text": text[:MAX_CHARS]}]


def extract_text(path):
    raw = path.read_bytes()
    for encoding in ("utf-8", "utf-16", "cp1251"):
        try:
            return [{"page": 1, "text": raw.decode(encoding)[:MAX_CHARS]}]
        except UnicodeDecodeError:
            continue
    raise ValueError("не удалось определить кодировку текста")


def main():
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except Exception:
            pass
    send({"type": "ready", "version": "documents"})
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            request = json.loads(line)
        except Exception as error:
            send({"type": "error", "message": f"некорректный JSON: {error}"})
            continue
        command = request.get("cmd")
        try:
            if command == "shutdown":
                return 0
            if command != "extract":
                send({"type": "error", "message": f"неизвестная команда: {command}"})
                continue
            path = Path(request["path"]).resolve()
            if not path.is_file():
                send({"type": "error", "message": f"файл не найден: {path}"})
                continue
            suffix = path.suffix.lower()
            if suffix == ".pdf":
                pages = extract_pdf(path)
            elif suffix == ".docx":
                pages = extract_docx(path)
            elif suffix in (".txt", ".md", ".log", ".json", ".csv", ".toml", ".rs", ".py"):
                pages = extract_text(path)
            else:
                send({"type": "error", "message": f"формат не поддержан: {suffix}"})
                continue
            send({"type": "extract", "path": str(path), "pages": pages})
        except Exception as error:
            send({"type": "error", "message": f"{command}: {error}"})
    return 0


if __name__ == "__main__":
    sys.exit(main())
