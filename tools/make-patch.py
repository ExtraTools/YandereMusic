#!/usr/bin/env python3
"""Собрать патч двух соседних подписанных APK. Нужны aapt и apksigner из build-tools."""
import argparse
import gzip
import hashlib
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile
from zipfile import ZipFile


def metadata(path):
    badging = subprocess.check_output(["aapt", "dump", "badging", path], text=True)
    package = re.search(r"package: name='app\.local\.yamusicrs\.likes' versionCode='(\d+)'", badging)
    if not package or "native-code: 'arm64-v8a'" not in badging:
        raise ValueError(f"Не подходит пакет или архитектура {path}")
    cert = subprocess.check_output(["apksigner", "verify", "--print-certs", path], text=True)
    signatures = re.findall(r"Signer #\d+ certificate SHA-256 digest: (\w+)", cert)
    if len(signatures) != 1:
        raise ValueError(f"Нужна одна подпись {path}")
    return int(package[1]), signatures[0]


def ranges(apk, data):
    # Смещение сжатых данных из локального заголовка ZIP. Подпись и каталог
    # восстанавливаем без перепаковки, чтобы не изменить ни байта.
    with ZipFile(apk) as archive:
        for item in sorted(archive.infolist(), key=lambda entry: entry.header_offset):
            if item.compress_size < 128:
                continue
            name, extra = struct.unpack_from("<HH", data, item.header_offset + 26)
            start = item.header_offset + 30 + name + extra
            yield item.filename, start, start + item.compress_size


def build(old, new, output):
    if output.resolve() in (old.resolve(), new.resolve()):
        raise ValueError("Укажи отдельный файл патча")
    first, signer = metadata(old)
    second, next_signer = metadata(new)
    if first + 1 != second or signer != next_signer:
        raise ValueError("Нужны соседние сборки с одинаковой подписью")
    base, target = old.read_bytes(), new.read_bytes()
    if len(target) > 128 * 1024 * 1024:
        raise ValueError("Превышен предел размера APK")
    entries = {name: (a, b) for name, a, b in ranges(old, base)}
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        path = Path(temp) / "update.ympatch"
        with path.open("wb") as out:
            out.write(struct.pack(">4sIII", b"YMP1", first, second, len(target)))
            out.write(hashlib.sha256(base).digest())
            out.write(hashlib.sha256(target).digest())
            with gzip.GzipFile(fileobj=out, mode="wb", mtime=0) as patch:
                cursor = 0
                for name, start, end in ranges(new, target):
                    if name not in entries:
                        continue
                    a, b = entries[name]
                    if base[a:b] != target[start:end]:
                        continue
                    if cursor < start:
                        patch.write(struct.pack(">ii", -1, start - cursor))
                        patch.write(target[cursor:start])
                    patch.write(struct.pack(">ii", a, end - start))
                    cursor = end
                if cursor < len(target):
                    patch.write(struct.pack(">ii", -1, len(target) - cursor))
                    patch.write(target[cursor:])
        os.replace(path, output)
    print(f"{first} → {second} · {output.stat().st_size:,} / {len(target):,} байт")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    build(args.old, args.new, args.output)
