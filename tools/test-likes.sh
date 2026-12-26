#!/bin/bash
# Модули APK, включая настоящий формат журнала. Сервер, Android и плеер заменены в тесте.
# Версии serde берём из уже загруженных зависимостей Android, доступ к сети не требуется.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
cp android/Cargo.lock "$d/"
cat >"$d/Cargo.toml" <<EOF
[package]
name = "music-queue-test"
version = "1.0.0"
edition = "2021"
[[bin]]
name = "queue"
path = "$root/tools/test-likes.rs"
[dependencies]
serde = { version = "1", features = ["derive", "rc"] }
serde_json = "1"
EOF
export CARGO_TARGET_DIR="$root/target/queue-tests"
export ANDROID_VERSION_NAME=$(awk -F'"' '/android:versionName=/{print $2;exit}' android/AndroidManifest.xml)
cd "$d"
cargo test --quiet --offline --bin queue -- --test-threads=1
