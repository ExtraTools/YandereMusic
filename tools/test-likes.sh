#!/bin/bash
# Запуск непосредственно тех модулей, которые собираются в APK. Реальных сетевых запросов нет.
set -euo pipefail
cd "$(dirname "$0")/.."
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
ANDROID_VERSION_NAME=$(awk -F'"' '/android:versionName=/{print $2;exit}' android/AndroidManifest.xml) \
    rustc --test --edition 2021 -Dwarnings tools/test-likes.rs -o "$d/queue"
(cd "$d" && ./queue --test-threads=1)
