"""Проверка инкрементального распознавания: совпадает ли с полным.

Зачем. Инкрементальный путь перечитывает только изменившуюся область и
добавляет к ней строки из прошлого результата. Если в склейке есть ошибка,
модель получит неверный текст — и ошибка будет молчаливой: агент будет кликать
по словам, которых на экране нет. Поэтому результат сравнивается с полным
проходом на том же кадре.

Запуск:

    "%LOCALAPPDATA%\\IXI\\runtime\\venvs\\ocr\\Scripts\\python.exe" \\
        services\\desktop\\ocr_incremental_check.py

Скрипт снимает экран дважды, прогоняет оба пути и печатает расхождения.
"""

import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import rapidocr_worker as worker  # noqa: E402


def grab_bgra():
    """Снять экран и вернуть буфер BGRA, как его ждёт воркер."""
    import numpy as np
    from PIL import ImageGrab

    shot = ImageGrab.grab()
    rgb = np.asarray(shot.convert("RGB"))
    bgr = rgb[:, :, ::-1]
    alpha = np.full(bgr.shape[:2], 255, dtype=np.uint8)
    bgra = np.dstack([bgr, alpha])
    return bgra.tobytes(), bgra.shape[1], bgra.shape[0]


def texts(words):
    """Множество распознанных строк."""
    return {word["text"].strip() for word in words if word["text"].strip()}


def by_position(words):
    """Строки по вертикали: (центр y, центр x, текст).

    Сравнивать надо по строкам и их местам, а не по буквам: перечитанный кроп
    читается тем же движком, но на другом куске кадра, и отдельная строка
    может отличаться на символ (двойная «l» вместо одной). Это шум
    распознавания, а не ошибка склейки. А вот исчезнувшая или появившаяся
    строка — уже настоящая ошибка.
    """
    rows = []
    for word in words:
        text = word["text"].strip()
        if not text:
            continue
        rows.append(
            (
                word["y"] + word["height"] / 2.0,
                word["x"] + word["width"] / 2.0,
                text,
            )
        )
    rows.sort()
    return rows


def inside_region(y, x, region):
    """Находится ли точка внутри вырезанной области."""
    if region is None:
        return False
    left, top, right, bottom = region
    return top <= y <= bottom and left <= x <= right


def compare_rows(reference, merged):
    """Разобрать два списка строк: сначала по тексту, остатки — по позиции.

    Порядок важен: у односимвольных строк позиция в кропе «плавает» на
    несколько пикселей, и при сравнении только по месту они перекрещиваются.
    Сначала вычитаем совпавшие тексты, потом среди остатков ищем пары по
    вертикали — это и есть «прочитано иначе».
    """
    remaining_reference = list(reference)
    remaining_merged = list(merged)
    matched = 0

    # 1. Точное совпадение текста.
    for item in list(remaining_reference):
        for other in list(remaining_merged):
            if other[2] == item[2]:
                remaining_reference.remove(item)
                remaining_merged.remove(other)
                matched += 1
                break

    # 2. Остатки: пара по вертикали — та же строка, прочитанная иначе.
    differing = []
    for item in list(remaining_reference):
        best = None
        for index, other in enumerate(remaining_merged):
            if abs(other[0] - item[0]) <= 8.0:
                best = index
                break
        if best is None:
            continue
        other = remaining_merged.pop(best)
        remaining_reference.remove(item)
        differing.append((item[2], other[2]))

    missing = remaining_reference
    extra = remaining_merged
    return matched, differing, missing, extra


def paste_patch(frame, width, height):
    """Вклеить кусок текста в другое место кадра.

    Нужен предсказуемый случай: меняется маленькая область, значит
    инкрементальный путь обязан сработать, а результат — совпасть с полным.
    """
    import numpy as np

    patched = np.frombuffer(frame, dtype=np.uint8).reshape(height, width, 4).copy()
    # Кусок из верхней части (там текст) вставляем в нижнюю левую.
    source_top, source_left = 260, 80
    patch_height, patch_width = 60, 420
    target_top, target_left = height - 140, 60
    patched[target_top : target_top + patch_height, target_left : target_left + patch_width] = (
        patched[source_top : source_top + patch_height, source_left : source_left + patch_width]
    )
    return patched.tobytes()


def paint_over_line(frame, width, height, words):
    """Изменить пиксели внутри настоящей строки.

    Вклейка в пустое место проверяет не главное: изменившаяся область не
    задевает ни одной строки, склейка проходит без перечитывания, и самый
    частый случай остаётся непроверенным. Здесь область попадает в строку —
    тогда она расширяется до строки целиком, и та перечитывается заново.
    """
    import numpy as np

    patched = np.frombuffer(frame, dtype=np.uint8).reshape(height, width, 4).copy()
    if not words:
        return patched.tobytes(), None
    word = max(words, key=lambda item: item["width"] * item["height"])
    top = int(word["y"]) + 2
    left = int(word["x"]) + 2
    bottom = min(height, top + 24)
    right = min(width, left + 60)
    patched[top:bottom, left:right, :3] = 255 - patched[top:bottom, left:right, :3]
    return patched.tobytes(), (left, top, right, bottom)


def compare(engine, first, second, width, height, label, first_words=None):
    """Сравнить полный и инкрементальный результат на двух кадрах."""
    started = time.perf_counter()
    reference = worker.recognize(engine, second, width, height, "rus+eng")["words"]
    reference_ms = (time.perf_counter() - started) * 1000.0

    full_first = (
        first_words
        if first_words is not None
        else worker.recognize(engine, first, width, height, "rus+eng")["words"]
    )
    state = {"frame": first, "words": full_first}
    started = time.perf_counter()
    merged, mode, region = worker.recognize_incremental(
        engine, second, width, height, "rus+eng", state
    )
    incremental_ms = (time.perf_counter() - started) * 1000.0

    reference_rows = by_position(reference)
    merged_rows = by_position(merged or [])
    matched, differing, missing, extra = compare_rows(reference_rows, merged_rows)

    print("\n[%s] режим: %s" % (label, mode))
    if mode == "full":
        # Откат к полному проходу — это правильное поведение, а не провал:
        # изменилось слишком много, склеивать опасно.
        print("  изменилось слишком много — откат к полному проходу")
        return True
    if mode != "incremental":
        print("  инкрементальный путь не сработал: %s" % mode)
        return False

    print(
        "  полный %.0f мс (%d строк) против инкрементального %.0f мс (%d строк)"
        % (reference_ms, len(reference), incremental_ms, len(merged or []))
    )
    print(
        "  строк на своих местах: %d, прочитано иначе: %d, пропало: %d, лишних: %d"
        % (matched, len(differing), len(missing), len(extra))
    )
    for text, other in differing[:10]:
        print("   иначе: %r против %r" % (text[:60], other[:60]))

    # Судит только то, что за пределами вырезки. Внутри вырезки оба пути
    # читают одни и те же свежие пиксели и потому расходятся как два разных
    # прогона одного движка: мелкая строка может быть найдена в кропе и
    # пропущена в полном кадре (вырезка читается в натуральном масштабе, весь
    # экран — нет). Это шум детекции, а не ошибка склейки.
    #
    # А вот строка, пропавшая или появившаяся ВНЕ вырезки, — это дефект:
    # там пиксели не менялись, и текст обязан совпасть один в один.
    lost = [item for item in missing if not inside_region(item[0], item[1], region)]
    phantoms = [item for item in extra if not inside_region(item[0], item[1], region)]
    for y, x, text in missing[:10]:
        print(
            "   пропало: %r%s"
            % (
                text[:100],
                " (внутри вырезки — шум детекции)"
                if inside_region(y, x, region)
                else " (ВНЕ вырезки — дефект)",
            )
        )
    for y, x, text in extra[:10]:
        print(
            "   лишнее: %r%s"
            % (
                text[:100],
                " (внутри вырезки — натуральный масштаб находит больше)"
                if inside_region(y, x, region)
                else " (ВНЕ вырезки — дефект)",
            )
        )
    return not lost and not phantoms


def main():
    engine, _ = worker.build_engine()

    print("снимаю экран…")
    first, width, height = grab_bgra()

    # 1. Предсказуемый случай: маленькая вклейка в большой кадр.
    second = paste_patch(first, width, height)
    region = worker.changed_region(first, second, width, height)
    if region is not None:
        left, top, right, bottom = region
        share = ((right - left) * (bottom - top)) / float(width * height)
        print(
            "изменилась область %s — это %.1f %% экрана"
            % (region, share * 100.0)
        )
    synthetic_ok = compare(engine, first, second, width, height, "вклейка")

    # 1б. Изменение внутри настоящей строки: область расширяется до строки,
    # и та перечитывается целиком.
    first_words = worker.recognize(engine, first, width, height, "rus+eng")["words"]
    patched, box = paint_over_line(first, width, height, first_words)
    print("\nизменение внутри строки: область %s" % (box,))
    over_line_ok = compare(
        engine, first, patched, width, height, "внутри строки", first_words
    )

    # 2. Живой случай: что реально меняется на экране за несколько секунд.
    print("\nжду изменений на экране (3 с)…")
    time.sleep(3.0)
    live, _, _ = grab_bgra()
    if live == first:
        print("экран не изменился")
        live_ok = True
    else:
        region = worker.changed_region(first, live, width, height)
        if region is None:
            print("различий не найдено")
            live_ok = True
        else:
            left, top, right, bottom = region
            share = ((right - left) * (bottom - top)) / float(width * height)
            print(
                "изменилась область %s — это %.1f %% экрана"
                % (region, share * 100.0)
            )
            live_ok = compare(engine, first, live, width, height, "живой экран")

    ok = synthetic_ok and over_line_ok and live_ok
    print("\nитог:", "совпадает" if ok else "расходится")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
