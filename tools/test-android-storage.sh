#!/bin/bash
# Публикация реальных тестовых MP3/FLAC через MediaStore и проверка Android Keystore.
# Устанавливается отдельный временный APK без Интернета и разрешений на общие файлы.
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
: "${ANDROID_HOME:?Нужен Android SDK}" "${JAVA_HOME:?Нужна Java}"
BT="$ANDROID_HOME/build-tools/35.0.0"
PLATFORM="$ANDROID_HOME/platforms/android-35/android.jar"
ADB="$ANDROID_HOME/platform-tools/adb"
if [[ $# -ge 1 ]]; then export ANDROID_SERIAL="$1"; fi
API=$("$ADB" shell getprop ro.build.version.sdk | tr -d '\r')
[[ "$API" -ge 29 ]] || { echo "Для MediaStore с IS_PENDING нужен Android 10+" >&2; exit 1; }
d=$(mktemp -d)
pkg="app.local.yandexmusicrs.test.p$$"
installed=false
cleanup() {
  if "$installed"; then "$ADB" uninstall "$pkg" >/dev/null || echo "Не удалось удалить тестовый пакет $pkg" >&2; fi
  rm -rf -- "$d"
}
trap cleanup EXIT
mkdir -p "$d/assets" "$d/dex" "$d/classes"
cp crates/core/tests/fixtures/{silence.mp3,native.flac} "$d/assets/"
cat > "$d/AndroidManifest.xml" <<EOF
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="$pkg">
  <uses-sdk android:minSdkVersion="29" android:targetSdkVersion="35"/>
  <application android:allowBackup="false" android:label="Проверка хранилища"/>
  <instrumentation android:name="app.local.yamusicrs.likes.TestAndroidStorage" android:targetPackage="$pkg"/>
</manifest>
EOF
"$BT/aapt2" link -I "$PLATFORM" --manifest "$d/AndroidManifest.xml" -A "$d/assets" -o "$d/unsigned.apk"
"$JAVA_HOME/bin/javac" --release 11 -nowarn -encoding UTF-8 -classpath "$PLATFORM" -d "$d/classes" \
  android/java/app/local/yamusicrs/likes/{SessionSecrets,MusicStore}.java tools/TestAndroidStorage.java
"$BT/d8" --release --min-api 29 --lib "$PLATFORM" --output "$d/dex" "$d"/classes/app/local/yamusicrs/likes/*.class
(cd "$d/dex" && zip -q ../unsigned.apk classes.dex)
"$BT/zipalign" -f 4 "$d/unsigned.apk" "$d/test.apk"
"$JAVA_HOME/bin/keytool" -genkeypair -keystore "$d/debug.p12" -storepass android -alias debug -keypass android \
    -dname 'CN=Storage Test Only' -keyalg RSA -keysize 2048 -validity 1 >/dev/null
"$BT/apksigner" sign --ks "$d/debug.p12" --ks-pass pass:android "$d/test.apk"
"$ADB" install --no-streaming "$d/test.apk"
installed=true
"$ADB" shell am instrument -w "$pkg/app.local.yamusicrs.likes.TestAndroidStorage" | tee "$d/log"
grep -q 'INSTRUMENTATION_CODE: -1' "$d/log"
