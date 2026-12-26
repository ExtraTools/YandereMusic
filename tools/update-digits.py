"""Пересоздание атласа номера выпуска. Для сборки APK этот скрипт не нужен.

Запуск: python3 tools/update-digits.py Oswald.woff2
Для генерации нужны Pillow, fonttools и brotli. Исходный Oswald Bold (SIL OFL):
https://fonts.gstatic.com/s/oswald/v57/TK3_WkUHHAIjg75cFRf3bXL8LICs1xZosUZiZQ.woff2
"""
import hashlib
import io
import sys
from pathlib import Path

from fontTools.ttLib import TTFont
from PIL import Image, ImageDraw, ImageFont

source = Path(sys.argv[1]).read_bytes()
if hashlib.sha256(source).hexdigest() != 'aae665c75af89ea7cb7d8ccc8b0911ea72267442ebcd84f6e3efa041ad3b3c16':
    sys.exit('Ожидается латинское начертание Oswald Bold v57')
font = TTFont(io.BytesIO(source))
font.flavor = None
stream = io.BytesIO()
font.save(stream)

# Три цвета в одной текстуре. Для быстрой прокрутки внизу — узкие копии
# с вертикальным размытием. Skia не выделяет поверхность для фильтра на каждом кадре.
sheet = Image.new('RGBA', (336, 2500))
for row, digit in enumerate('0123456789'):
    for small in (False, True):
        size = 103 if small else 206
        face = ImageFont.truetype(io.BytesIO(stream.getvalue()), size)
        w, h = (56, 100) if small else (112, 200)
        mask = Image.new('L', (w, h))
        draw = ImageDraw.Draw(mask)
        draw.text((0, h * .915), digit, font=face, anchor='ls', fill=255)
        x1, _, x2, _ = mask.getbbox()
        offset = (w - x1 - x2) // 2
        y = 2000 + row // 2 * h if small else row * h
        if small:
            # Вертикальная выдержка в пикселях уменьшенной ячейки.
            alpha = mask.tobytes()
            weights = [1, 3, 5, 7, 8, 7, 5, 3, 1]
            mask.putdata([sum(a * alpha[i + w * j] for j, a in enumerate(weights, -4)
                               if 0 <= i + w * j < w * h) // sum(weights)
                          for i in range(w * h)])
        for col, color in enumerate(('#fff7e6', '#ffe700', '#64f5ac')):
            x = col * 112 + (row % 2 * w if small else 0)
            cell = Image.new('RGBA', (w, h), color)
            centered = Image.new('L', (w, h))
            centered.paste(mask, (offset, 0))
            cell.putalpha(centered)
            sheet.paste(cell, (x, y))
sheet.save(Path(__file__).resolve().parents[1] / 'android/ui/update-digits.png', optimize=True)
