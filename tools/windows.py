#!/usr/bin/env python3
"""Сборка комплекта Windows x64. Python 3.11+, Rust MSVC и NSIS 3.11+."""

import argparse
import hashlib
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import tomllib
import zipfile


ROOT = Path(__file__).resolve().parents[1]
PACKAGE = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]
VERSION = PACKAGE["version"]
# Как в build.rs. Для проверки обновления FileVersion остаётся полной.
DISPLAY_VERSION = VERSION.removesuffix(".0") if VERSION.count(".") == 2 else VERSION
NUMERIC_VERSION = VERSION.partition("-")[0].partition("+")[0] + ".0"
EXE = PACKAGE["name"] + ".exe"
TARGET = "x86_64-pc-windows-msvc"


RUNTIME = ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll")


def runtime_files(folder: Path | None) -> dict[str, Path]:
    """Рядом с плеером ставим только нужные библиотеки из x64 Redist."""
    roots = []
    if folder:
        roots.append(folder)
    else:
        for var in ("VCToolsRedistDir", "VC_REDIST_DIR"):
            if os.getenv(var):
                roots.append(Path(os.environ[var]))
        for var in ("ProgramFiles", "ProgramFiles(x86)"):
            if not os.getenv(var):
                continue
            vs = Path(os.environ[var]) / "Microsoft Visual Studio"
            roots.extend(sorted(vs.glob("*/*/VC/Redist/MSVC/*"), reverse=True))
    for root in roots:
        for path in [root, *sorted(root.glob("x64/Microsoft.VC*.CRT"), reverse=True)]:
            files = {name: path / name for name in RUNTIME}
            if all(p.is_file() for p in files.values()):
                for p in files.values():
                    ensure_win64(p, dll=True)
                return files
    raise SystemExit("Укажи --redist-dir с библиотеками Microsoft.VC143.CRT для x64")


def ensure_win64(path: Path, *, dll: bool = False) -> None:
    with path.open("rb") as file:
        mz = file.read(64)
        if len(mz) < 64 or mz[:2] != b"MZ":
            raise ValueError(f"{path} не является программой Windows")
        file.seek(struct.unpack_from("<I", mz, 60)[0])
        pe = file.read(96)
        if (len(pe) < 96 or pe[:6] != b"PE\0\0\x64\x86" or pe[24:26] != b"\x0b\x02"
                or (not dll and pe[92:94] != b"\x02\x00") or bool(pe[23] & 0x20) != dll):
            raise ValueError(f"Неверный формат Windows x64 в {path}")


def sha256(path: Path) -> str:
    with path.open("rb") as fp:
        return hashlib.file_digest(fp, "sha256").hexdigest()


def nsis() -> str:
    candidates = [os.getenv("MAKENSIS"), shutil.which("makensis")]
    for name in ("ProgramFiles(x86)", "ProgramFiles"):
        if os.getenv(name):
            candidates.append(str(Path(os.environ[name]) / "NSIS" / "makensis.exe"))
    for item in candidates:
        if item and Path(item).is_file():
            return item
    raise SystemExit("Укажи путь к makensis в MAKENSIS или добавь NSIS в PATH")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, help="Уже собранный EXE проигрывателя")
    parser.add_argument("--setup-plugin", type=Path, help="Уже собранная библиотека rssetup.dll")
    parser.add_argument("--output", type=Path, default=ROOT / "target" / "windows")
    parser.add_argument("--skia-license", type=Path, help="LICENSE_SKIA из той же сборки Skia")
    parser.add_argument("--redist-dir", type=Path, help="Каталог x64/Microsoft.VC143.CRT из Visual Studio")
    args = parser.parse_args()
    runtime = runtime_files(args.redist_dir)
    args.output = args.output.resolve()
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    release = target / TARGET / "release"
    compiler = nsis()

    if args.binary:
        binary = args.binary.resolve(strict=True)
    else:
        subprocess.run(["cargo", "build", "--release", "--locked", "--target", TARGET,
                        "-p", PACKAGE["name"]], cwd=ROOT, check=True)
        binary = release / EXE
    ensure_win64(binary)
    if binary.name != EXE:
        raise SystemExit(f"Ожидался файл {EXE}")
    skia = args.skia_license or next(release.glob("build/skia-bindings*/**/LICENSE_SKIA"), None)
    if not skia or not skia.is_file():
        raise SystemExit("Укажи --skia-license с LICENSE_SKIA используемой сборки Skia")

    ui = ROOT / "packaging/windows/setup-ui"
    if args.setup_plugin:
        plugin = args.setup_plugin.resolve(strict=True)
    else:
        # On a fresh Windows install the private VC runtime has not been
        # extracted yet. The UI must have no VC runtime dependency itself.
        subprocess.run(["cargo", "rustc", "--release", "--locked", "--target", TARGET,
                        "--manifest-path", str(ui / "Cargo.toml"), "--target-dir", str(target),
                        "--", "-C", "target-feature=+crt-static"],
                       cwd=ROOT, check=True)
        plugin = release / "rssetup.dll"
    ensure_win64(plugin, dll=True)
    data = plugin.read_bytes().lower()
    if any(item.encode("ascii") + b"\0" in data for item in RUNTIME):
        raise SystemExit("Для модуля установки требуется статическая сборка среды выполнения")
    args.output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="rs-", dir=args.output) as work:
        stage = Path(work)
        files = {
            EXE: binary,
            **runtime,
            "GPL-3.0.txt": ROOT / "LICENSE",
            "Manrope-OFL.txt": ROOT / "ui/fonts/OFL.txt",
            "Skia-LICENSE.txt": skia,
        }
        for name, path in files.items():
            shutil.copyfile(path, stage / name)
        readme = (ROOT / "packaging/windows/README.txt").read_text(encoding="utf-8")
        (stage / "README.txt").write_text(readme, encoding="utf-8-sig", newline="\r\n")
        shutil.copyfile(ROOT / "icons/app.ico", stage / "app.ico")
        # NSIS-only resources stay out of Portable.zip and the installation folder.
        (stage / "plugins").mkdir()
        shutil.copyfile(plugin, stage / "plugins/rssetup.dll")
        shutil.copyfile(ui / "assets/wave.jpg", stage / "wave.jpg")
        stem = f"YandexMusicRS-{DISPLAY_VERSION}-Windows-x64"
        setup = stage / f"{stem}-Setup.exe"
        portable = stage / f"{stem}-Portable.zip"
        switch = "/" if os.name == "nt" else "-"
        # Один список для распаковки, транзакции обновления и удаления в NSIS.
        # Только константные имена, без путей и подстановок из каталога сборки.
        entries = [*files.keys(), "README.txt"]
        manifest = ["!macro EachFile ACTION"]
        manifest.extend(f'    !insertmacro ${{ACTION}} "{name}"' for name in entries)
        manifest.append("!macroend")
        (stage / "files.nsh").write_text("\n".join(manifest) + "\n", encoding="utf-8")
        size = sum((stage / name).stat().st_size for name in entries)
        defines = {
            "VER": VERSION, "DISPLAY_VER": DISPLAY_VERSION, "NUMERIC_VER": NUMERIC_VERSION,
            "STAGE": stage, "PACKAGE": setup, "SIZE_BYTES": size, "SIZE_KB": (size >> 10) + 192,
        }
        subprocess.run([compiler, switch + "V2", switch + "INPUTCHARSET", "UTF8",
                        *[f"{switch}D{k}={v}" for k, v in defines.items()],
                        str(ROOT / "packaging/windows/installer.nsi")], check=True)
        ensure_win64(setup)
        with zipfile.ZipFile(portable, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=8) as z:
            for name in entries:
                z.write(stage / name, f"YandexMusicRS/{name}")
            z.writestr("YandexMusicRS/portable.flag", "YandexMusicRS\n")
        with zipfile.ZipFile(portable) as z:
            if z.testzip() is not None:
                raise RuntimeError("Повреждён ZIP")
            with z.open(f"YandexMusicRS/{EXE}") as member:
                if hashlib.file_digest(member, "sha256").hexdigest() != sha256(binary):
                    raise RuntimeError("Содержимое EXE в ZIP отличается от исходного")

        # Только эти файлы попадают в релиз. Не переносим Data, настройки или секреты.
        outputs = [setup, portable, stage / EXE]
        (stage / "SHA256SUMS").write_text("".join(f"{sha256(p)}  {p.name}\n" for p in outputs), encoding="utf-8", newline="\n")
        for p in [*outputs, stage / "SHA256SUMS"]:
            p.replace(args.output / p.name)
            print(args.output / p.name)


if __name__ == "__main__":
    main()
