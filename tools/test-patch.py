#!/usr/bin/env python3
"""Проверка упаковки APK и диапазонов YMP1 без SDK, сети и ключа."""
import random
from pathlib import Path
import runpy
import tempfile
import unittest
from zipfile import ZipFile, ZIP_DEFLATED
import zlib

packing = runpy.run_path(Path(__file__).with_name("apk-native.py"))
patching = runpy.run_path(Path(__file__).with_name("make-patch.py"))


class NativePatch(unittest.TestCase):
    def test_all_supported_bit_offsets(self):
        # Между префиксом и суффиксом вставляем непустой фиксированный
        # блок: байт 'A' = 0x71 в битовом порядке кодов RFC 1951.
        for start in range(0, 8, 2):
            for copies in range(1, 5):
                with self.subTest(start=start, copies=copies):
                    output = bytearray(packing["encode"](b"prefix", False))
                    block = 2 | (int("01110001"[::-1], 2) << 3)
                    data = sum(block << (start + 18 * i) for i in range(copies))
                    end = start + copies * 18
                    packing["copy_blocks"](output, data.to_bytes(16, "little"), start, end)
                    output.extend(packing["encode"](b"suffix", True))
                    self.assertEqual(zlib.decompress(output, -15), b"prefix" + b"A" * copies + b"suffix")

    def test_shifted_elf_and_replacement_are_byte_exact(self):
        rng = random.Random(23)
        same = rng.randbytes(1_000_000)
        so = "lib/arm64-v8a/libyamusic.so"
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            old, new, stage = root / "base.apk", root / "candidate.apk", root / "stage"
            (stage / so).parent.mkdir(parents=True)
            original = b"before" * 8192 + same + b"old tail" * 4096
            with ZipFile(old, "w", ZIP_DEFLATED) as z:
                z.writestr(so, original)
                z.writestr("lib/other.so", rng.randbytes(80000))
                z.writestr("res/raw/page", b"resource" * 60000)
            base = old.read_bytes()
            updated = rng.randbytes(65555) + same + b"new tail" * 2000
            (stage / so).write_bytes(updated)
            (stage / "classes.dex").write_bytes(b"new")
            (stage / "lib/other.so").write_bytes(rng.randbytes(80000))
            with ZipFile(new, "w", ZIP_DEFLATED) as z:
                z.writestr("res/raw/page", b"resource" * 60000)
            packing["pack"](new, old, stage)
            with ZipFile(new) as z:
                self.assertIsNone(z.testzip())
                self.assertEqual(z.read(so), updated)
                self.assertEqual(z.read("classes.dex"), b"new")
            self.assertEqual(old.read_bytes(), base)
            target = new.read_bytes()
            rebuilt = bytearray()
            cursor = copied = 0
            for i, end, j in patching["copy_ranges"](old, base, new, target):
                self.assertGreaterEqual(i, cursor)
                self.assertGreater(end, i)
                rebuilt.extend(target[cursor:i])
                rebuilt.extend(base[j:j + end - i])
                cursor = end
                copied += end - i
            rebuilt.extend(target[cursor:])
            self.assertGreater(copied, 800000)
            self.assertEqual(rebuilt, target)
            with self.assertRaises(ValueError):
                packing["pack"](old, old, stage)
            self.assertEqual(old.read_bytes(), base)


if __name__ == "__main__":
    unittest.main()
