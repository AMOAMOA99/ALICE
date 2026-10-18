"""Сгенерировать BMP-фикстуру для тестов OCR.

Запуск: `python scripts/gen_ocr_fixture.py`
Требуется Pillow (уже используется для служебных задач, в репозиторий не входит).
"""

from pathlib import Path

from PIL import Image, ImageDraw, ImageFont


def main() -> None:
    width, height = 1000, 300
    image = Image.new("RGB", (width, height), (255, 255, 255))
    draw = ImageDraw.Draw(image)
    draw.text(
        (30, 30),
        "HELLO ALICE 123",
        font=ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 64),
        fill=(0, 0, 0),
    )
    draw.text(
        (30, 150),
        "ПРИВЕТ АЛИСА",
        font=ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 64),
        fill=(0, 0, 0),
    )
    target = Path(__file__).resolve().parent.parent / "crates/alice-platform/tests/fixtures/ocr_hello.bmp"
    target.parent.mkdir(parents=True, exist_ok=True)
    image.save(target, "BMP")
    print(f"сохранено: {target} ({width}×{height})")


if __name__ == "__main__":
    main()
