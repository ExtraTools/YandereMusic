#!/bin/bash
# История Android и цифры версии на обеих платформах. Нужен только rustc.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT
export ANDROID_VERSION_NAME=$(awk -F'"' '/android:versionName=/{print $2;exit}' android/AndroidManifest.xml)
export ANDROID_VERSION_CODE=$(awk -F'"' '/android:versionCode=/{print $2;exit}' android/AndroidManifest.xml)
rustc --edition 2021 --test tools/test-versions.rs -o "$work/versions"
"$work/versions"
