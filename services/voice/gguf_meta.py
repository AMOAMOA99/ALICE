# -*- coding: utf-8 -*-
"""Чтение метаданных GGUF: число слоёв, размер файла, тип кванта.

Нужно, чтобы считать `-ngl` (сколько слоёв выгрузить на GPU) по реальной
свободной VRAM: число слоёв в каталоге хранится данными, а не догадкой.

Использование:
    python -X utf8 services/voice/gguf_meta.py <путь.gguf> [...]
"""

from __future__ import annotations

import json
import struct
import sys
from pathlib import Path
from typing import Any

# Типы значений GGUF (подмножество, нужное для метаданных модели).
_SCALARS = {
    0: ("B", 1),
    1: ("b", 1),
    2: ("H", 2),
    3: ("h", 2),
    4: ("I", 4),
    5: ("i", 4),
    6: ("f", 4),
    7: ("?", 1),
    10: ("Q", 8),
    11: ("q", 8),
    12: ("d", 8),
}


def _read(f, fmt: str, size: int) -> Any:
    raw = f.read(size)
    if len(raw) != size:
        raise EOFError("файл обрезан")
    return struct.unpack(fmt, raw)[0]


def _read_value(f, vtype: int) -> Any:
    if vtype == 8:  # строка
        length = _read(f, "<Q", 8)
        return f.read(length).decode("utf-8", "replace")
    if vtype == 9:  # массив
        elem_type = _read(f, "<I", 4)
        count = _read(f, "<Q", 8)
        if elem_type == 8:
            return [_read_value(f, 8) for _ in range(count)]
        if elem_type not in _SCALARS:
            raise ValueError(f"неподдерживаемый тип массива: {elem_type}")
        fmt, size = _SCALARS[elem_type]
        return [_read(f, fmt, size) for _ in range(count)]
    if vtype not in _SCALARS:
        raise ValueError(f"неподдерживаемый тип: {vtype}")
    fmt, size = _SCALARS[vtype]
    return _read(f, fmt, size)


def read_metadata(path: Path) -> dict[str, Any]:
    """Ключевые поля метаданных GGUF."""
    with path.open("rb") as f:
        magic = f.read(4)
        if magic != b"GGUF":
            raise ValueError("не GGUF")
        version = _read(f, "<I", 4)
        tensor_count = _read(f, "<Q", 8)
        kv_count = _read(f, "<Q", 8)

        meta: dict[str, Any] = {"version": version, "tensor_count": tensor_count}
        for _ in range(kv_count):
            key_len = _read(f, "<Q", 8)
            key = f.read(key_len).decode("utf-8", "replace")
            vtype = _read(f, "<I", 4)
            try:
                meta[key] = _read_value(f, vtype)
            except (EOFError, ValueError):
                break

        # Считаем слои по именам тензоров: blk.<N>.attn_norm.weight
        max_block = -1
        for _ in range(tensor_count):
            name_len = _read(f, "<Q", 8)
            name = f.read(name_len).decode("utf-8", "replace")
            n_dims = _read(f, "<I", 4)
            dims = [_read(f, "<Q", 8) for _ in range(n_dims)]
            vtype = _read(f, "<I", 4)
            offset = _read(f, "<Q", 8)
            meta.setdefault("_tensors", []).append((name, dims, vtype, offset))
            if name.startswith("blk."):
                try:
                    max_block = max(max_block, int(name.split(".")[1]))
                except (IndexError, ValueError):
                    pass
        meta["block_count"] = max_block + 1 if max_block >= 0 else 0
        meta["file_size"] = path.stat().st_size
        meta.pop("_tensors", None)
        return meta


def main() -> int:
    if len(sys.argv) < 2:
        print("usage: gguf_meta.py <file.gguf> [...]", file=sys.stderr)
        return 1
    for raw in sys.argv[1:]:
        path = Path(raw)
        try:
            meta = read_metadata(path)
        except (OSError, ValueError, EOFError) as error:
            print(f"{path.name}: ошибка — {error}", file=sys.stderr)
            continue
        interesting = {
            key: meta.get(key)
            for key in (
                "general.architecture",
                "general.name",
                "general.file_type",
                "block_count",
                "file_size",
                "tensor_count",
            )
        }
        print(json.dumps({"file": path.name, **interesting}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
