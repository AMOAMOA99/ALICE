"""Иконка ALICE: фирменный «глаз в контуре» (эмблема из интерфейса).

Повторяет знак NeuralCore: внешний контур SCP-эмблемы, внутреннее кольцо,
три стрелки к центру и глаз A.L.I.C.E. Геометрия берётся из тех же путей,
что и в `ui/src/components/NeuralCore.tsx`; палитра — фиолетовая.

Тёмный скруглённый квадрат с сеткой и свечением. Рисуется с 4-кратным
суперсэмплингом, глаз увеличен и подсвечен, чтобы читаться на 16–32 px.

Запуск: python scripts/make_icon.py
Результат: assets/alice.png (256), assets/alice.ico (16…256).
"""

from __future__ import annotations

import math
import os
import re
from PIL import Image, ImageChops, ImageDraw, ImageFilter

OUT_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "assets")
SIZE = 1024
SS = 4  # суперсэмплинг

# Геометрия эмблемы — как в NeuralCore.tsx (viewBox 0 0 135 135).
OUTER = (
    "m51.9 11.9h31.7l3.07 11.4.944.391c19.4 8.03 32 26.9 32 47.9 0 2.26-.149 4.53"
    "-.445 6.77l-.133 1.01 8.37 8.37-15.8 27.4-11.4-3.06-.809.623c-9.06 6.95-20.2"
    " 10.7-31.6 10.7-11.4 6e-5-22.5-3.77-31.6-10.7l-.81-.623-11.4 3.06-15.8-27.4"
    " 8.37-8.37-.133-1.01c-.296-2.25-.445-4.51-.445-6.77.000141-21 12.6-39.9 32-47.9"
    "l.944-.391z"
)
ARROW = (
    "m64.7 30.6v24h-5.08l8.08 14 8.08-14h-5.08l-.000265-24h-5.99"
)
EYE = "M49.7 71.5 Q67.7 56.5 85.7 71.5 Q67.7 86.5 49.7 71.5 Z"
VIEW = 135.0
CENTER = (67.7, 71.5)

# Палитра знака из global.css.
BG_TOP = (18, 13, 30)
BG_BOTTOM = (8, 6, 16)
BLOOM = (109, 70, 190)
GRID = (167, 139, 250)
LAVENDER = (196, 181, 253)
WHITE = (245, 243, 255)

TOKEN_RE = re.compile(r"[MmLlHhVvCcSsQqTtZz]|[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?")


def flatten_path(data: str, steps: int = 24) -> list[tuple[float, float]]:
    """Разобрать SVG-путь (M/L/H/V/C/Q/Z) в ломаную."""
    tokens = TOKEN_RE.findall(data)
    points: list[tuple[float, float]] = []
    current = (0.0, 0.0)
    start = (0.0, 0.0)
    command = None
    index = 0

    def take(count: int) -> list[float]:
        nonlocal index
        values = [float(token) for token in tokens[index : index + count]]
        index += count
        return values

    while index < len(tokens):
        token = tokens[index]
        if token.isalpha():
            command = token
            index += 1
        if command is None:
            raise ValueError("путь начинается не с команды")
        relative = command.islower()
        kind = command.upper()

        if kind == "M":
            x, y = take(2)
            current = (current[0] + x, current[1] + y) if relative else (x, y)
            start = current
            points.append(current)
            command = "l" if relative else "L"
        elif kind == "L":
            x, y = take(2)
            current = (current[0] + x, current[1] + y) if relative else (x, y)
            points.append(current)
        elif kind == "H":
            (x,) = take(1)
            current = (current[0] + x, current[1]) if relative else (x, current[1])
            points.append(current)
        elif kind == "V":
            (y,) = take(1)
            current = (current[0], current[1] + y) if relative else (current[0], y)
            points.append(current)
        elif kind == "C":
            x1, y1, x2, y2, x, y = take(6)
            if relative:
                c1 = (current[0] + x1, current[1] + y1)
                c2 = (current[0] + x2, current[1] + y2)
                end = (current[0] + x, current[1] + y)
            else:
                c1, c2, end = (x1, y1), (x2, y2), (x, y)
            x0, y0 = current
            for step in range(1, steps + 1):
                t = step / steps
                u = 1.0 - t
                px = u**3 * x0 + 3 * u**2 * t * c1[0] + 3 * u * t**2 * c2[0] + t**3 * end[0]
                py = u**3 * y0 + 3 * u**2 * t * c1[1] + 3 * u * t**2 * c2[1] + t**3 * end[1]
                points.append((px, py))
            current = end
        elif kind == "Q":
            x1, y1, x, y = take(4)
            if relative:
                control = (current[0] + x1, current[1] + y1)
                end = (current[0] + x, current[1] + y)
            else:
                control, end = (x1, y1), (x, y)
            x0, y0 = current
            for step in range(1, steps + 1):
                t = step / steps
                u = 1.0 - t
                px = u**2 * x0 + 2 * u * t * control[0] + t**2 * end[0]
                py = u**2 * y0 + 2 * u * t * control[1] + t**2 * end[1]
                points.append((px, py))
            current = end
        elif kind == "Z":
            points.append(start)
            current = start
        else:
            raise ValueError(f"неподдерживаемая команда пути: {command}")

    return points


def to_pixels(points: list[tuple[float, float]], scale: float, work: int) -> list[tuple[float, float]]:
    center = work / 2.0
    return [
        (center + (x - CENTER[0]) * scale, center + (y - CENTER[1]) * scale)
        for x, y in points
    ]


def rotate_points(
    points: list[tuple[float, float]], angle_deg: float, work: int
) -> list[tuple[float, float]]:
    center = work / 2.0
    angle = math.radians(angle_deg)
    cos_a = math.cos(angle)
    sin_a = math.sin(angle)
    result = []
    for x, y in points:
        dx = x - center
        dy = y - center
        result.append((center + dx * cos_a - dy * sin_a, center + dx * sin_a + dy * cos_a))
    return result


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
            distance = math.hypot((x - small * 0.5) / small, (y - small * 0.46) / small)
            bloom = max(0.0, 1.0 - distance / 0.62)
            pixels[x, y] = lerp(base, BLOOM, bloom * bloom * 0.55)
    canvas = sample.resize((work, work), Image.BILINEAR).convert("RGBA")

    grid = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    gd = ImageDraw.Draw(grid)
    step = work / 13
    line_width = max(1, work // 1200)
    for index in range(1, 13):
        pos = index * step
        gd.line([(pos, 0), (pos, work)], fill=(*GRID, 7), width=line_width)
        gd.line([(0, pos), (work, pos)], fill=(*GRID, 7), width=line_width)
    canvas.alpha_composite(grid)

    result = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    result.paste(canvas, (0, 0), mask)
    return result


def emblem(work: int, pixel_size: int) -> Image.Image:
    """Эмблема: контур, кольцо, три стрелки, глаз."""
    layer = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    draw = ImageDraw.Draw(layer)
    center = work / 2.0
    scale = work / VIEW
    # На малых размерах радужка увеличивается: иначе глаз превращается в точку.
    iris_boost = 1.0 if pixel_size >= 64 else 1.0 + (64 - pixel_size) / 64.0

    # 1. Внешний контур.
    outer = to_pixels(flatten_path(OUTER), scale, work)
    draw.line(
        outer + [outer[0]],
        fill=(*LAVENDER, 255),
        width=max(2, round(4.2 * scale)),
        joint="curve",
    )

    # 2. Внутреннее кольцо.
    ring = 33.0 * scale
    draw.ellipse(
        [center - ring, center - ring, center + ring, center + ring],
        outline=(*LAVENDER, 255),
        width=max(2, round(5.6 * scale)),
    )

    # 3. Три стрелки к центру (0°, 120°, 240°).
    arrow = to_pixels(flatten_path(ARROW), scale, work)
    for angle in (0.0, 120.0, 240.0):
        draw.polygon(rotate_points(arrow, angle, work), fill=(*LAVENDER, 255))

    # 4. Глаз: тёмная склера с яркой радужкой.
    eye = to_pixels(flatten_path(EYE), scale, work)
    draw.polygon(eye, fill=(28, 17, 48, 246))

    iris = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    iris_draw = ImageDraw.Draw(iris)
    for radius, color in (
        (10.0, (121, 82, 205)),
        (8.4, (150, 110, 235)),
        (6.0, (176, 148, 250)),
        (3.4, (220, 208, 255)),
    ):
        r = radius * scale * iris_boost
        iris_draw.ellipse(
            [center - r, center - r, center + r, center + r], fill=(*color, 255)
        )
    pupil = 4.0 * scale * iris_boost
    iris_draw.ellipse(
        [center - pupil, center - pupil, center + pupil, center + pupil],
        fill=(5, 5, 10, 255),
    )
    glint = 2.0 * scale * iris_boost
    gx = center + 2.9 * scale * iris_boost
    gy = center - 3.2 * scale * iris_boost
    iris_draw.ellipse(
        [gx - glint, gy - glint, gx + glint, gy + glint], fill=(*WHITE, 250)
    )

    eye_mask = Image.new("L", (work, work), 0)
    ImageDraw.Draw(eye_mask).polygon(eye, fill=255)
    iris.putalpha(
        ImageChops.multiply(iris.getchannel("A"), eye_mask)
    )
    layer.alpha_composite(iris)

    # 5. Контур века поверх радужки.
    draw.line(
        eye + [eye[0]],
        fill=(*LAVENDER, 255),
        width=max(2, round(3.0 * scale)),
        joint="curve",
    )

    return layer


def scale_points(
    points: list[tuple[float, float]], factor: float
) -> list[tuple[float, float]]:
    return [
        (CENTER[0] + (x - CENTER[0]) * factor, CENTER[1] + (y - CENTER[1]) * factor)
        for x, y in points
    ]


def small_emblem(work: int) -> Image.Image:
    """Упрощённый знак для 16–32 px: контур, кольцо и крупный глаз."""
    layer = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    draw = ImageDraw.Draw(layer)
    center = work / 2.0
    scale = work / VIEW

    outer = to_pixels(scale_points(flatten_path(OUTER), 1.02), scale, work)
    draw.line(
        outer + [outer[0]],
        fill=(*LAVENDER, 255),
        width=max(2, round(5.6 * scale)),
        joint="curve",
    )

    # На малых размерах внутреннее кольцо убрано: оно сливается с контуром глаза.

    # Глаз заметно крупнее: на 24 px он должен читаться как глаз, а не как точка.
    eye = to_pixels(scale_points(flatten_path(EYE), 1.5), scale, work)
    draw.polygon(eye, fill=(32, 20, 54, 250))

    iris = Image.new("RGBA", (work, work), (0, 0, 0, 0))
    iris_draw = ImageDraw.Draw(iris)
    for radius, color in (
        (10.5, (121, 82, 205)),
        (8.8, (150, 110, 235)),
        (6.2, (176, 148, 250)),
        (3.5, (224, 214, 255)),
    ):
        r = radius * scale
        iris_draw.ellipse(
            [center - r, center - r, center + r, center + r], fill=(*color, 255)
        )
    pupil = 4.4 * scale
    iris_draw.ellipse(
        [center - pupil, center - pupil, center + pupil, center + pupil],
        fill=(5, 5, 10, 255),
    )
    glint = 2.4 * scale
    gx = center + 3.0 * scale
    gy = center - 3.4 * scale
    iris_draw.ellipse(
        [gx - glint, gy - glint, gx + glint, gy + glint], fill=(*WHITE, 250)
    )

    eye_mask = Image.new("L", (work, work), 0)
    ImageDraw.Draw(eye_mask).polygon(eye, fill=255)
    iris.putalpha(ImageChops.multiply(iris.getchannel("A"), eye_mask))
    layer.alpha_composite(iris)

    draw.line(
        eye + [eye[0]],
        fill=(*LAVENDER, 255),
        width=max(2, round(3.4 * scale)),
        joint="curve",
    )

    return layer


def draw_icon(size: int) -> Image.Image:
    """Нарисовать иконку заданного размера с прозрачным фоном."""
    work = size * SS
    mask = rounded_mask(work)
    canvas = background(work, mask)

    sign = small_emblem(work) if size <= 32 else emblem(work, size)
    glow = sign.filter(ImageFilter.GaussianBlur(work * 0.016))
    glow_alpha = glow.getchannel("A").point(lambda value: int(value * 0.7))
    glow.putalpha(glow_alpha)
    canvas.alpha_composite(glow)
    canvas.alpha_composite(sign)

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

    sizes = [16, 24, 32, 48, 64, 128, 256]
    frames = [draw_icon(s) for s in sizes]
    ico_path = os.path.join(OUT_DIR, "alice.ico")
    # append_images обязателен: иначе Pillow масштабирует один кадр 256
    # и теряет отдельные упрощённые рисунки для 16–32 px.
    frames[-1].save(
        ico_path,
        format="ICO",
        sizes=[(s, s) for s in sizes],
        append_images=frames[:-1],
    )
    sizes_text = ", ".join(f"{s}x{s}" for s in sizes)
    print(f"сохранено: {ico_path} ({sizes_text})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
