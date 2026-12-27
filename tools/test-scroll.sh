#!/bin/bash
# Запуск Android-разметки Slint на Linux без учётной записи и сети.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
mkdir "$d/src"
ln -s "$root"/{crates,vendor,shared} "$d/"
mkdir "$d/android"
ln -s "$root/android/ui" "$d/android/ui"
cp tools/test-scroll.rs "$d/src/main.rs"
cp android/src/blob.rs "$d/src/blob.rs"
# Собираем отдельную цель с теми же версиями, чтобы не подменить build.rs десктопа.
for file in Cargo.toml Cargo.lock; do
  sed 's/^name = "yamusic-rs"$/name = "music-scroll-test"/' "$file" > "$d/$file"
done
# Отправляем события пальца с теми же фазами и временем, что и Android.
# Только стенд напрямую использует уже подключённый движок Slint.
sed -i '/^\[dependencies\]$/a i-slint-core = { version = "=1.19.1", default-features = false }' "$d/Cargo.toml"
sed -i '/^name = "music-scroll-test"$/,/^\]$/ { /^ "image",$/i\ "i-slint-core",
}' "$d/Cargo.lock"
# Как и на Android, встраиваем фон волны в исполняемый файл.
cat > "$d/build.rs" <<'RS'
fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("android/ui/app.slint", config).unwrap();
}
RS
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
export SLINT_BACKEND=winit-skia-software SLINT_SCALE_FACTOR=1
cd "$d"
cargo build --offline --locked --profile fast --bin music-scroll-test
for size in "320 680" "390 842" "420 915"; do
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size return
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size panel
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size stability
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size smart
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size stop
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size updates
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size news
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size controls
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size wave
  xvfb-run -a -s '-screen 0 1280x1280x24' "$CARGO_TARGET_DIR/fast/music-scroll-test" $size signal
done
