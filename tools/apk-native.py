#!/usr/bin/env python3
"""Упаковать DEX и .so до zipalign и подписи, сохраняя блоки из прошлого APK.

В готовом APK остаётся обычный ZIP/DEFLATE. Старому клиенту достаточно YMP1,
для обновления не нужны распаковка библиотек или повторное сжатие на телефоне.
"""
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo
import zlib

LIMIT = 128 * 1024 * 1024


def spans(blocks, packed, previous, current):
    """Совпасть должен и блок, и вся доступная ему история LZ77 (32 КиБ)."""
    indexes = subprocess.check_output([blocks], input=packed).splitlines()
    points = [tuple(map(int, row.split())) for row in indexes]
    result = []
    offset = 0
    radius = min(4 << 20, (1 << 20) + abs(len(current) - len(previous)))
    for (a, start), (b, end) in zip(points, points[1:]):
        if end - start < 4096 or b <= a:
            continue
        left = max(0, a - 32768)
        segment = previous[left:b]
        # В ELF длинные области обычно смещаются как единое целое.
        # Локальный поиск ограничивает время на полностью новой библиотеке.
        if left + offset < 0 or not current.startswith(segment, left + offset):
            i = current.find(previous[a:min(a + 192, b)], max(0, a - radius), a + radius)
            if i < 0 or i - a + left < 0 or not current.startswith(segment, i - a + left):
                continue
            offset = i - a
        lo, hi = a + offset, b + offset
        if result and result[-1][1] == lo and result[-1][3] == start:
            result[-1] = (result[-1][0], hi, result[-1][2], end)
        elif start % 2 == 0 and (not result or lo >= result[-1][1]):
            result.append((lo, hi, start, end))
    return result


def copy_blocks(output, source, start, end):
    """Сохранить положение битов (RFC 1951 §3.2), чтобы YMP1 копировал байты."""
    # Один пустой незавершающий блок с фиксированными кодами занимает
    # 10 бит (010 и 7 нулей EOB). От 0 до 3 блоков дают сдвиг 0/2/4/6.
    shift = start % 8
    count = shift // 2
    prefix = sum(2 << (10 * i) for i in range(count))
    output.extend(prefix.to_bytes((count * 10 + 7) // 8, "little"))
    first = start // 8
    if shift:
        output[-1] |= source[first] & (0xff << shift)
        first += 1
    output.extend(source[first:end // 8])
    if end % 8:
        output.append(source[end // 8] & ((1 << (end % 8)) - 1))
    # Пустой stored-блок для перехода к следующему потоку zlib:
    # три нулевых бита заголовка, выравнивание, LEN и NLEN.
    if end % 8 == 0 or end % 8 > 5:
        output.append(0)
    output.extend(b"\x00\x00\xff\xff")


def encode(data, finish):
    stream = zlib.compressobj(9, zlib.DEFLATED, -15)
    return stream.compress(data) + stream.flush(zlib.Z_FINISH if finish else zlib.Z_SYNC_FLUSH)


def repack(blocks, packed, previous, current):
    matches = spans(blocks, packed, previous, current)
    if not matches:
        return None
    output = bytearray()
    last = 0
    for lo, hi, start, end in matches:
        if lo != last:
            output.extend(encode(current[last:lo], False))
        copy_blocks(output, packed, start, end)
        last = hi
    output.extend(encode(current[last:], True))
    check = zlib.decompressobj(-15)
    if (check.decompress(output, len(current) + 1) != current
            or not check.eof or check.unused_data or check.unconsumed_tail):
        raise ValueError("Повторная распаковка изменила содержимое библиотеки")
    return output


class Precompressed:
    """Однократная запись через zipfile. Заголовки и CRC вычисляет zipfile."""
    def __init__(self, data):
        self.data = data

    def compress(self, _original):
        return self.data

    def flush(self):
        return b""


def pack(apk, base, stage):
    if apk.resolve() == base.resolve():
        raise ValueError("Для сборки и предыдущего APK нужны разные файлы")
    if base.stat().st_size > LIMIT:
        raise ValueError("Слишком большой исходный APK")
    files = sorted(path for path in stage.rglob("*") if path.is_file())
    with tempfile.TemporaryDirectory() as work:
        blocks = Path(work) / "blocks"
        subprocess.run(["cc", "-O2", Path(__file__).with_name("deflate-blocks.c"),
                        "-lz", "-o", blocks], check=True)
        with ZipFile(base) as old, base.open("rb") as stream, ZipFile(apk, "a", ZIP_DEFLATED) as out:
            for path in files:
                name = path.relative_to(stage).as_posix()
                if name in out.namelist():
                    raise ValueError(f"Дублируется {name}")
                if path.suffix != ".so" or name not in old.namelist():
                    out.write(path, name, compresslevel=9)
                    continue
                entry = old.getinfo(name)
                if entry.file_size > LIMIT or entry.compress_type != ZIP_DEFLATED:
                    out.write(path, name, compresslevel=9)
                    continue
                stream.seek(entry.header_offset + 26)
                n, extra = struct.unpack("<HH", stream.read(4))
                stream.seek(n + extra, 1)
                packed = stream.read(entry.compress_size)
                raw = path.read_bytes()
                delta = repack(blocks, packed, old.read(entry), raw)
                if delta is None:
                    out.write(path, name, compresslevel=9)
                    continue
                info = ZipInfo.from_file(path, name)
                info.compress_type = ZIP_DEFLATED
                with out.open(info, "w") as member:
                    # zipfile не предоставляет публичного API для готового DEFLATE.
                    # При другой реализации Python остаётся штатное сжатие.
                    if hasattr(member, "_compressor"):
                        member._compressor = Precompressed(delta)
                    member.write(raw)
    with ZipFile(apk) as result:
        for path in files:
            if result.read(path.relative_to(stage).as_posix()) != path.read_bytes():
                raise ValueError(f"Не совпадают данные {path.name} в APK")


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit("apk-native.py unsigned.apk previous.apk stage")
    pack(*map(Path, sys.argv[1:]))
