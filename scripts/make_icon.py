"""Иконка ALICE: фирменный «глаз в контуре» (как в интерфейсе и на эмблеме).

Тёмный скруглённый квадрат с фиолетовым свечением и сеткой, поверх — знак:
внешний контур-«радар» с боковым выступом, внутреннее кольцо, стрелка сверху,
две диагонали и глаз с бликом. Рисуется с 4-кратным суперсэмплингом.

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

BG_TOP = (18, 13, 30)
BG_BOTTOM = (11, 8, 20)
BLOOM = (109, 70, 190)
GRID = (167, 139, 250)
LAVENDER = (186, 166, 240)
DARK = (10, 7, 18)
WHITE = (245, 243, 255)


def lerp(
    a: tuple[int, int, int], b: tuple[int, int, int], t: float
) -> tuple[int, int, int]:
    t = max(0.0, min(1.0, t))
    return tuple(int(round(a[i] + (b[i] - a[i]) * t)) for i in range(3))


def rounded_mask(work: int) -> Image.Image:
    mask = Image.new("L", (work, work), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        [0, 0, work - 1, work - 1], radius=int(work * 0.22), fill=255
    )
    return mask


def background(work: int, mask: Image.Image) -> Image.Image:
    """Тёмный градиент, фиолетовое свечение и едва заметная сетка."""
    small = 96
    sample = Image.new("RGB", (small, small))
    pixels = sample.load()
    for y in range(small):
        for x in range(small):
            t = (x + y) / (2 * (small - 1))
            base = lerp(BG_TOP, BG_BOTTOM, t)
            # Свечение по центру, чуть выше середины.
            d = math.hypot((x - small * 0.5) / small, (y - small * 0.46) / small)
            bloom = max(0.0, 1.0 - d / 0.62)
            pixels[x, y] = lerp(base, BLOOM, bloom * bloom * 0.55)
    canvas = sample.resize((work, work), Image.BILINEAR).convert("RGBA")

    grid = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    gd = ImageDraw.Draw(grid)
    step = work / 13
    for index in range(1, 13):
        pos = index * step
        gd.line([(pos, 0), (pos, work)], fill=(*GRID, 7), width=max(1, work // 1200))
        gd.line([(0, pos), (work, pos)], fill=(*GRID, 7), width=max(1, work // 1200))
    canvas.alpha_composite(grid)

    result = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    result.paste(canvas, (0, 0), mask)
    return result


def lens_points(cx: float, cy: float, half_w: float, half_h: float, steps: int = 64):
    """Замкнутый контур «глаза»: два симметричных свода."""
    top = []
    bottom = []
    for index in range(steps + 1):
        t = -1.0 + 2.0 * index / steps
        y = half_h * (1.0 - abs(t) ** 1.7) ** 0.62
        x = cx + t * half_w
        top.append((x, cy - y))
        bottom.append((x, cy + y))
    return top + list(reversed(bottom))


def emblem(work: int) -> Image.Image:
    """Знак: контур-радар, кольцо, стрелка, диагонали и глаз."""
    layer = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    draw = ImageDraw.Draw(layer)
    c = work / 2
    stroke = work * 0.046
    radius = work * 0.360

    # 1. Внешний контур: кольцо с прямыми срезами и боковым выступом.
    draw.ellipse(
        [c - radius, c - radius, c + radius, c + radius],
        outline=(*LAVENDER, 255),
        width=int(stroke),
    )
    # Прямые срезы сверху-слева и снизу-слева: убираем дугу за хордой и
    # соединяем концы прямой — контур остаётся замкнутым.
    for angle in (math.radians(133), math.radians(227)):
        spread = math.radians(21)
        a1 = angle - spread
        a2 = angle + spread
        p1 = (c + math.cos(a1) * radius, c + math.sin(a1) * radius)
        p2 = (c + math.cos(a2) * radius, c + math.sin(a2) * radius)
        far1 = (c + math.cos(a1) * radius * 1.5, c + math.sin(a1) * radius * 1.5)
        far2 = (c + math.cos(a2) * radius * 1.5, c + math.sin(a2) * radius * 1.5)
        cut = Image.new("RGBA", (work, work), (0, 0, 0, 0))
        ImageDraw.Draw(cut).polygon(
            [p1, p2, far2, far1], fill=(0, 0, 0, 255)
        )
        layer = Image.composite(
            Image.new("RGBA", (work, work), (0, 0, 0, 0)),
            layer,
            cut.getchannel("A"),
        )
        draw = ImageDraw.Draw(layer)
        draw.line([p1, p2], fill=(*LAVENDER, 255), width=int(stroke))

    # Боковой выступ справа.
    tab_w = work * 0.085
    tab_h = work * 0.150
    draw.rounded_rectangle(
        [c + radius - stroke * 0.5, c - tab_h / 2, c + radius + tab_w, c + tab_h / 2],
        radius=work * 0.012,
        fill=(*LAVENDER, 255),
    )

    # 2. Внутреннее кольцо.
    inner = work * 0.205
    draw.ellipse(
        [c - inner, c - inner, c + inner, c + inner],
        outline=(*LAVENDER, 255),
        width=int(work * 0.026),
    )

    # 3. Стрелка сверху вниз: от верхней точки кольца к глазу.
    stem_top = c - inner
    stem_bottom = c - work * 0.075
    draw.line(
        [(c, stem_top), (c, stem_bottom)],
        fill=(*LAVENDER, 255),
        width=int(work * 0.042),
    )
    head = work * 0.078
    draw.polygon(
        [
            (c, c - work * 0.005),
            (c - head * 0.72, c - work * 0.088),
            (c + head * 0.72, c - work * 0.088),
        ],
        fill=(*LAVENDER, 255),
    )

    # 4. Диагонали к нижней части контура.
    for angle in (math.radians(142), math.radians(38)):
        start = (c + math.cos(angle) * work * 0.040, c + math.sin(angle) * work * 0.030)
        end = (c + math.cos(angle) * radius * 0.94, c + math.sin(angle) * radius * 0.94)
        draw.line([start, end], fill=(*LAVENDER, 255), width=int(work * 0.040))

    # 5. Глаз: тёмная склера, светлый контур, зрачок и блик.
    half_w = work * 0.098
    half_h = work * 0.046
    draw.polygon(lens_points(c, c, half_w, half_h), fill=(*DARK, 255))
    draw.line(
        lens_points(c, c, half_w, half_h) + [lens_points(c, c, half_w, half_h)[0]],
        fill=(*LAVENDER, 255),
        width=int(work * 0.011),
        joint="curve",
    )
    pupil = work * 0.030
    draw.ellipse([c - pupil, c - pupil, c + pupil, c + pupil], fill=(0, 0, 0, 255))
    glint = work * 0.009
    gx = c + work * 0.011
    gy = c - work * 0.012
    draw.ellipse([gx - glint, gy - glint, gx + glint, gy + glint], fill=(*WHITE, 245))

    return layer


def draw_icon(size: int) -> Image.Image:
    """Нарисовать иконку заданного размера с прозрачным фоном."""
    work = size * SS
    mask = rounded_mask(work)
    canvas = background(work, mask)

    sign = emblem(work)
    glow = sign.filter(ImageFilter.GaussianBlur(work * 0.018))
    glow_alpha = glow.getchannel("A").point(lambda value: int(value * 0.75))
    glow.putalpha(glow_alpha)
    canvas.alpha_composite(glow)
    canvas.alpha_composite(sign)

    # Тонкая рамка по краю скруглённого квадрата.
    border = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    ImageDraw.Draw(border).rounded_rectangle(
        [0, 0, work - 1, work - 1],
        radius=int(work * 0.22),
        outline=(*GRID, 60),
        width=max(2, int(work * 0.008)),
    )
    canvas.alpha_composite(border)

    return canvas.resize((size, size), Image.LANCZOS)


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
