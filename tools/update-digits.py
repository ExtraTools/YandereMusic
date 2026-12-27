"""Атлас номера версии «Контур» для Android и ПК.

Запуск: python3 tools/update-digits.py (Pillow с FreeType).
Manrope ExtraBold, © 2018 The Manrope Project Authors, SIL OFL 1.1.
Исходный шрифт и лицензия находятся в ui/fonts.
"""
from math import isqrt
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

ROOT = Path(__file__).resolve().parents[1]
WIDTH, HEIGHT = 128, 176
COLORS = ('#fff7e6', '#ffe700', '#64f5ac')
SCALE = 4
font = ImageFont.truetype(ROOT / 'ui/fonts/Manrope.ttf', HEIGHT * SCALE)
font.set_variation_by_name('ExtraBold')


def glyph(digit, stroke):
    mask = Image.new('L', (WIDTH * SCALE, HEIGHT * SCALE))
    draw = ImageDraw.Draw(mask)
    draw.text((mask.width / 2, mask.height * .86), digit, font=font, anchor='ms',
              fill=255, stroke_width=stroke)
    left, _, right, _ = mask.getbbox()
    mask = ImageChops.offset(mask, (mask.width - right - left) // 2, 0)
    return mask


def inset(mask, radius):
    # Отрицательный stroke_width во FreeType даёт шипы внутри «1» и «5».
    # Для внутренней границы сдвигаем маску по окружности и берём пересечение.
    result = mask
    for x in range(-radius, radius + 1):
        y = isqrt(radius * radius - x * x)
        for dy in (-y, y):
            result = ImageChops.darker(result, ImageChops.offset(mask, x, dy))
    return result


def resize(mask, scale=1):
    return mask.resize((WIDTH // scale, HEIGHT // scale), Image.Resampling.LANCZOS)


def cell(mask, color):
    image = Image.new('RGBA', mask.size, color)
    image.putalpha(mask)
    return image


# Три цвета в одной текстуре. Фильтры тени и размытия работают только здесь.
# Внизу — кадры для быстрой прокрутки и три ряда для свёрнутой шапки.
BLUR_Y = 10 * HEIGHT
COMPACT_Y = BLUR_Y + 5 * HEIGHT // 2
sheet = Image.new('RGBA', (len(COLORS) * WIDTH, COMPACT_Y + 3 * HEIGHT // 4))
for row, digit in enumerate('0123456789'):
    bold = resize(glyph(digit, round(font.size * .0125)))
    radius = round(font.size * .014)
    outer = resize(glyph(digit, radius))
    inner = resize(inset(glyph(digit, 0), radius))
    outline = ImageChops.subtract(outer, inner)
    glow = outline.filter(ImageFilter.GaussianBlur(HEIGHT * .06))
    outline = ImageChops.add(outline, glow.point(lambda p: p * .48))
    outline = ImageChops.add(outline, inner.point(lambda p: p * .05))

    compact = resize(bold, 4)
    for col, color in enumerate(COLORS):
        mask = outline if col else bold
        sheet.paste(cell(mask, color), (col * WIDTH, row * HEIGHT))
        sheet.paste(cell(compact, color), (col * WIDTH + row % 4 * compact.width,
                                           COMPACT_Y + row // 4 * compact.height))
        small = resize(mask, 2)
        weights = (1, 3, 5, 7, 8, 7, 5, 3, 1)
        alpha = small.tobytes()
        small.putdata([sum(a * alpha[i + small.width * j] for j, a in enumerate(weights, -4)
                           if 0 <= i + small.width * j < len(alpha)) // sum(weights)
                       for i in range(len(alpha))])
        x = col * WIDTH + row % 2 * small.width
        y = BLUR_Y + row // 2 * small.height
        sheet.paste(cell(small, color), (x, y))
sheet.save(ROOT / 'shared/ui/update-digits.png', optimize=True)
