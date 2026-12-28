#!/bin/bash
# Собирает APK для arm64-v8a без Gradle, как android/build.ps1, но на Linux (для CI).
# Нужны ANDROID_HOME (SDK с NDK, build-tools и platforms) и JAVA_HOME.
# Подпись: ключ из ANDROID_KEYSTORE (base64), ANDROID_KEYSTORE_PASSWORD и ANDROID_KEY_ALIAS.
# Без них APK подписывается временным отладочным ключом: такой годится только для проверки.
# Результат: target/apk/yamusic-rs-arm64-v8a.apk.
set -euo pipefail
cd "$(dirname "$0")/.."

: "${ANDROID_HOME:?ANDROID_HOME не задан}"
: "${JAVA_HOME:?JAVA_HOME не задан}"
umask 077
# Skia из Slint 1.19 собрана под libc++ из NDK r30: с libc++_shared.so из NDK постарше APK
# падает при запуске (нет std::__hash_memory).
NDK_VERSION=30.0.16248370
NDK="$ANDROID_HOME/ndk/$NDK_VERSION"
[ -d "$NDK" ] || { echo "Нет NDK $NDK_VERSION: sdkmanager \"ndk;$NDK_VERSION\"" >&2; exit 1; }
BT="$ANDROID_HOME/build-tools/35.0.0"
# Как targetSdkVersion в манифесте: у раннера самая новая платформа бывает предварительной.
PLATFORM="$ANDROID_HOME/platforms/android-35"
[ -x "$BT/aapt2" ] && [ -f "$PLATFORM/android.jar" ] || { echo "Нужны build-tools;35.0.0 и platforms;android-35" >&2; exit 1; }

ABI=arm64-v8a
TRIPLE=aarch64-linux-android
API=26
LLVM="$NDK/toolchains/llvm/prebuilt/linux-x86_64"
export CC_aarch64_linux_android="$LLVM/bin/$TRIPLE$API-clang"
export CXX_aarch64_linux_android="$LLVM/bin/$TRIPLE$API-clang++"
export AR_aarch64_linux_android="$LLVM/bin/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
export ANDROID_NDK_ROOT="$NDK" ANDROID_NDK="$NDK" ANDROID_NDK_HOME="$NDK"

TARGET="${CARGO_TARGET_DIR:-android/target}"
cargo build --locked --release --target "$TRIPLE" --manifest-path android/Cargo.toml --target-dir "$TARGET"

mkdir -p target/apk
OUT=$(mktemp -d target/apk/.build.XXXXXXXX)
trap 'rm -rf -- "$OUT"' EXIT
STAGE="$OUT/stage"
mkdir -p "$STAGE/lib/$ABI"
cp "$TARGET/$TRIPLE/release/libyamusic.so" "$STAGE/lib/$ABI/"
# В NDK r30 библиотека для Skia содержит ~8 МБ отладочных секций.
# Оставляем код, динамические символы и таблицы раскрутки стека. NDK не меняем.
"$LLVM/bin/llvm-strip" --strip-unneeded -o "$STAGE/lib/$ABI/libc++_shared.so" \
    "$LLVM/sysroot/usr/lib/$TRIPLE/libc++_shared.so"

UNSIGNED="$OUT/unsigned.apk"
"$BT/aapt2" compile --dir android/res -o "$OUT/res.zip"
"$BT/aapt2" link -o "$UNSIGNED" --manifest android/AndroidManifest.xml -I "$PLATFORM/android.jar" --java "$OUT/gen" "$OUT/res.zip"

# Оболочка NativeActivity, медиасервис и системные интеграции.
find android/java "$OUT/gen" -name '*.java' > "$OUT/sources.txt"
"$JAVA_HOME/bin/javac" --release 11 -nowarn -encoding UTF-8 -classpath "$PLATFORM/android.jar" -d "$OUT/classes" @"$OUT/sources.txt"
"$BT/d8" --release --min-api "$API" --lib "$PLATFORM/android.jar" --output "$STAGE" $(find "$OUT/classes" -name '*.class')

# В релизе стараемся сохранить неизменившиеся блоки DEFLATE из предыдущего
# подписанного APK. Без базы сборка по-прежнему требует только обычный zip.
if [ -n "${ANDROID_PATCH_BASE:-}" ]; then
    python3 tools/apk-native.py "$UNSIGNED" "$ANDROID_PATCH_BASE" "$STAGE"
else
    (cd "$STAGE" && zip -9 -q -r ../unsigned.apk .)
fi
"$BT/zipalign" -P 16 -f 4 "$UNSIGNED" "$OUT/aligned.apk"

APK="$OUT/yamusic-rs-$ABI.apk"
# Подпись v1 apksigner при minSdk 26 пропускает, а установщики некоторых оболочек без неё пишут «нет сертификата».
SIGN="--v1-signing-enabled true"
if [ -n "${ANDROID_SIGNING_DIR:-}" ]; then
  "$BT/apksigner" sign $SIGN --ks "$ANDROID_SIGNING_DIR/music.p12" --ks-pass "file:$ANDROID_SIGNING_DIR/release.pass" --ks-key-alias music --out "$APK" "$OUT/aligned.apk"
elif [ -n "${ANDROID_KEYSTORE:-}" ]; then
  : "${ANDROID_KEYSTORE_PASSWORD:?Не указан пароль ключа}" "${ANDROID_KEY_ALIAS:?Не указан псевдоним ключа}"
  KS="$OUT/release.keystore"
  printf '%s' "$ANDROID_KEYSTORE" | base64 -d > "$KS"
  "$BT/apksigner" sign $SIGN --ks "$KS" --ks-pass env:ANDROID_KEYSTORE_PASSWORD --ks-key-alias "$ANDROID_KEY_ALIAS" --out "$APK" "$OUT/aligned.apk"
  rm -f "$KS"
else
  echo "::warning::Нет ключа выпуска: APK подписан временным ключом, в релиз он не годится"
  KS="$OUT/debug.keystore"
  "$JAVA_HOME/bin/keytool" -genkeypair -keystore "$KS" -storepass android -alias debug -keypass android \
    -dname 'CN=Debug' -keyalg RSA -keysize 2048 -validity 30 >/dev/null
  "$BT/apksigner" sign $SIGN --ks "$KS" --ks-pass pass:android --out "$APK" "$OUT/aligned.apk"
fi
"$BT/apksigner" verify --verbose --print-certs "$APK" | tee "$OUT/verification.txt"
if [ -n "${ANDROID_SIGNING_DIR:-}${ANDROID_KEYSTORE:-}" ]; then
  expected=8736ea4d41f198b7db9f74451fdf1c47a88da6e86cb6d7ab86ffdc577741c053
  grep -Fxq "Signer #1 certificate SHA-256 digest: $expected" "$OUT/verification.txt" ||
    { echo "Подпись не совпадает с сертификатом выпуска 1.2"; exit 1; }
fi
"$BT/zipalign" -c -P 16 4 "$APK"
"$BT/aapt" dump badging "$APK" | grep -E '^(package:|application-label:|sdkVersion:|targetSdkVersion:|native-code:)'
for lib in "$STAGE"/lib/"$ABI"/*.so; do
  "$LLVM/bin/llvm-readelf" -lW "$lib" | awk '$1 == "LOAD" { count++; if ($NF !~ /^0x(4000|8000|10000)$/) bad=1 } END { exit(!count || bad) }' ||
    { echo "Библиотека $lib не выровнена на 16 КБ" >&2; exit 1; }
done
mv -f "$APK" "target/apk/yamusic-rs-$ABI.apk"
sha256sum "target/apk/yamusic-rs-$ABI.apk"
