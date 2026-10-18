"""Иконка ALICE: гранёный кристалл «A» в наклонной орбите.

Рисуется с 4-кратным суперсэмплингом, чтобы мелкие размеры (16×16)
оставались чистыми. Палитра совпадает с интерфейсом:
фиолетовый градиент ядра, циановая орбита, белый блик.

Запуск: python scripts/make_icon.py
Результат: assets/alice.png (256), assets/alice.ico (16…256).
"""

from __future__ import annotations

import math
import os
from PIL import Image, ImageDraw, ImageFilter

OUT_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "assets")
SIZE = 1024
SS = 4  # суперсэмплинг

VIOLET = (167, 139, 250)
VIOLET_DARK = (72, 48, 140)
CORE_DARK = (24, 16, 48)
CYAN = (103, 232, 249)
WHITE = (255, 255, 255)


def lerp(a: tuple[int, int, int], b: tuple[int, int, int], t: float) -> tuple[int, int, int]:
    t = max(0.0, min(1.0, t))
    return tuple(int(round(a[i] + (b[i] - a[i]) * t)) for i in range(3))


def draw_icon(size: int) -> Image.Image:
    """Нарисовать иконку заданного размера с прозрачным фоном."""
    work = size * SS
    img = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    c = work / 2.0
    radius = work * 0.385

    # 1. Короткое свечение у ободка (широкая аура делала значок бледным).
    aura = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    ad = ImageDraw.Draw(aura)
    for step in range(10, 0, -1):
        r = radius * (1.0 + step * 0.010)
        alpha = int(4 + 20 * (1.0 - step / 10.0))
        ad.ellipse([c - r, c - r, c + r, c + r], fill=(*VIOLET, alpha))
    aura = aura.filter(ImageFilter.GaussianBlur(work * 0.008))
    img.alpha_composite(aura)

    # 2. Ядро: от почти чёрного центра к насыщенному фиолетовому краю.
    draw = ImageDraw.Draw(img)
    steps = 110
    for step in range(steps, 0, -1):
        t = step / steps
        r = radius * t
        if t < 0.60:
            color = lerp((10, 7, 20), (46, 28, 96), t / 0.60)
        elif t < 0.88:
            color = lerp((46, 28, 96), (96, 66, 190), (t - 0.60) / 0.28)
        else:
            color = lerp((96, 66, 190), (150, 116, 240), (t - 0.88) / 0.12)
        dx = -radius * 0.16 * (1.0 - t)
        dy = -radius * 0.18 * (1.0 - t)
        draw.ellipse(
            [c - r + dx, c - r + dy, c + r + dx, c + r + dy],
            fill=(*color, 255),
        )

    # 3. Ободок: циан сверху, фиолетовый снизу. Тонкий и яркий.
    ring = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    rd = ImageDraw.Draw(ring)
    count = 900
    for step in range(count):
        angle = step / count * math.tau
        x = c + math.cos(angle) * radius * 0.99
        y = c + math.sin(angle) * radius * 0.99
        color = lerp(CYAN, VIOLET, (math.sin(angle - math.pi / 2) + 1) / 2)
        rr = work * 0.011
        rd.ellipse([x - rr, y - rr, x + rr, y + rr], fill=(*color, 235))
    ring = ring.filter(ImageFilter.GaussianBlur(work * 0.0018))
    img.alpha_composite(ring)

    # 4. Наклонная орбита с разрывом (как у ядра в интерфейсе).
    orbit = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    od = ImageDraw.Draw(orbit)
    tilt = 0.34
    orbit_r = radius * 1.14
    width = max(1.5, work * 0.0085)
    segments = 900
    for step in range(segments):
        t = step / segments
        if 0.02 < t < 0.09:
            continue
        angle = t * math.tau
        x = c + math.cos(angle) * orbit_r
        y = c + math.sin(angle) * orbit_r * tilt
        alpha = int(150 + 90 * (0.5 + 0.5 * math.sin(angle)))
        od.ellipse([x - width, y - width, x + width, y + width], fill=(*CYAN, alpha))
    img.alpha_composite(orbit)

    # 5. Спутник на орбите — маленькая яркая точка.
    sat_angle = -0.62
    sx = c + math.cos(sat_angle) * orbit_r
    sy = c + math.sin(sat_angle) * orbit_r * tilt
    draw = ImageDraw.Draw(img)
    for k in range(4):
        rr = work * (0.026 - k * 0.0055)
        alpha = 110 + k * 45
        draw.ellipse([sx - rr, sy - rr, sx + rr, sy + rr], fill=(*CYAN, min(255, alpha)))

    # 6. Кристалл «A»: белые стойки, циановая перекладина, фиолетовое свечение.
    h = radius * 0.60
    w = radius * 0.38
    top = (c, c - h)
    left = (c - w, c + h * 0.80)
    right = (c + w, c + h * 0.80)
    thickness = work * 0.082

    glow = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    gd = ImageDraw.Draw(glow)
    gd.line([top, left], fill=(*VIOLET, 255), width=int(thickness * 2.2))
    gd.line([top, right], fill=(*VIOLET, 255), width=int(thickness * 2.2))
    glow = glow.filter(ImageFilter.GaussianBlur(work * 0.020))
    img.alpha_composite(glow)

    draw = ImageDraw.Draw(img)
    draw.line([top, left], fill=(*WHITE, 255), width=int(thickness))
    draw.line([top, right], fill=(*WHITE, 255), width=int(thickness))
    bar_y = c + h * 0.12
    draw.line(
        [(c - w * 0.44, bar_y), (c + w * 0.44, bar_y)],
        fill=(*CYAN, 255),
        width=int(thickness * 0.80),
    )

    # 7. Блик на вершине.
    for k in range(3):
        rr = work * (0.019 - k * 0.0055)
        draw.ellipse(
            [top[0] - rr, top[1] - rr, top[0] + rr, top[1] + rr],
            fill=(*WHITE, 235 - k * 55),
        )

    return img.resize((size, size), Image.LANCZOS)


def main() -> int:
    os.makedirs(OUT_DIR, exist_ok=True)

    big = draw_icon(SIZE)
    png_path = os.path.join(OUT_DIR, "alice.png")
    big.resize((256, 256), Image.LANCZOS).save(png_path, "PNG")
    print(f"сохранено: {png_path}")

    # Многоразмерный .ico: Windows выбирает подходящий под DPI.
    sizes = [16, 24, 32, 48, 64, 128, 256]
    frames = [draw_icon(s) for s in sizes]
    ico_path = os.path.join(OUT_DIR, "alice.ico")
    frames[-1].save(ico_path, format="ICO", sizes=[(s, s) for s in sizes])
    sizes_text = ", ".join(f"{s}x{s}" for s in sizes)
    print(f"сохранено: {ico_path} ({sizes_text})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
