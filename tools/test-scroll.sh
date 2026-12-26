#!/bin/bash
# Запуск Android-разметки Slint на Linux без учётной записи и сети.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
mkdir "$d/src"
ln -s "$root"/{crates,vendor} "$d/"
ln -s "$root/android/ui" "$d/ui"
cp tools/test-scroll.rs "$d/src/main.rs"
cp android/src/blob.rs "$d/src/blob.rs"
# Собираем отдельную цель с теми же версиями, чтобы не подменить build.rs десктопа.
for file in Cargo.toml Cargo.lock; do
  sed 's/^name = "yamusic-rs"$/name = "music-scroll-test"/' "$file" > "$d/$file"
done
echo 'fn main() { slint_build::compile("ui/app.slint").unwrap(); }' > "$d/build.rs"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
export SLINT_BACKEND=winit-skia-software SLINT_SCALE_FACTOR=1
cd "$d"
cargo build --offline --locked --profile fast --bin music-scroll-test
for size in "320 680" "390 842" "420 915"; do
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size return
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size panel
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size controls
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size wave
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size signal
done
