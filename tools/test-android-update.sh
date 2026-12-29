#!/bin/bash
# Проверяем Android PackageManager на отдельном пакете с одноразовыми тестовыми сертификатами.
# Ключ выпуска не нужен. В Android устанавливается только тестовая оболочка.
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
: "${ANDROID_HOME:?Нужен Android SDK}" "${JAVA_HOME:?Нужна Java}"
BT="$ANDROID_HOME/build-tools/35.0.0"
PLATFORM="$ANDROID_HOME/platforms/android-35/android.jar"
ADB="$ANDROID_HOME/platform-tools/adb"
if [[ $# -ge 1 ]]; then export ANDROID_SERIAL="$1"; fi
d=$(mktemp -d)
pkg="app.local.yandexmusicrs.verify.p$$"
installed=false
cleanup() {
  if "$installed"; then "$ADB" uninstall "$pkg" >/dev/null || echo "Не удалось удалить тестовый пакет $pkg" >&2; fi
  rm -rf -- "$d"
}
trap cleanup EXIT
mkdir -p "$d/assets" "$d/classes" "$d/dex"
for key in first second; do
  "$JAVA_HOME/bin/keytool" -genkeypair -keystore "$d/$key.p12" -storepass android -alias debug -keypass android \
    -dname "CN=Update Test $key" -keyalg RSA -keysize 2048 -validity 1 >/dev/null
done
sign_test() {
  "$BT/apksigner" sign --v4-signing-enabled false --ks "$d/$1.p12" --ks-pass pass:android --out "$3" "$2"
}
for app in "$pkg" "$pkg.other"; do
  cat > "$d/AndroidManifest.xml" <<EOF
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="$app" android:versionCode="2">
  <uses-sdk android:minSdkVersion="26" android:targetSdkVersion="35"/>
  <application android:hasCode="false" android:allowBackup="false"/>
</manifest>
EOF
  "$BT/aapt2" link -I "$PLATFORM" --manifest "$d/AndroidManifest.xml" -o "$d/$app.apk"
done
cp "$d/$pkg.apk" "$d/assets/unsigned.apk"
if [[ -n "${TEST_ALPHA_APK:-}" ]];then cp "$TEST_ALPHA_APK" "$d/assets/alpha.apk";fi
sign_test first "$d/$pkg.apk" "$d/assets/next.apk"
sign_test second "$d/$pkg.apk" "$d/assets/other-key.apk"
sign_test first "$d/$pkg.other.apk" "$d/assets/other-package.apk"
cat > "$d/AndroidManifest.xml" <<EOF
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="$pkg" android:versionCode="1">
  <uses-sdk android:minSdkVersion="26" android:targetSdkVersion="35"/>
  <uses-permission android:name="android.permission.POST_NOTIFICATIONS"/>
  <queries><package android:name="app.local.yandexmusicbld"/></queries>
  <application android:allowBackup="false" android:label="Проверка обновлений">
    <provider android:name="app.local.yamusicrs.likes.UpdateProvider" android:authorities="$pkg.updates" android:exported="false" android:grantUriPermissions="true"/>
    <receiver android:name="app.local.yamusicrs.likes.UpdateInstaller" android:exported="false"/>
  </application>
  <instrumentation android:name="app.local.yamusicrs.likes.TestAndroidUpdate" android:targetPackage="$pkg"/>
</manifest>
EOF
"$BT/aapt2" link -I "$PLATFORM" --manifest "$d/AndroidManifest.xml" -A "$d/assets" -o "$d/unsigned.apk"
"$JAVA_HOME/bin/javac" --release 11 -nowarn -encoding UTF-8 -classpath "$PLATFORM" -d "$d/classes" \
  android/java/app/local/yamusicrs/likes/{AlphaInstall,AlphaRelease,UpdateProvider,UpdatePatch,UpdateDownload,UpdateInstaller,MusicActivity,MusicLinks,ReleaseJob,ReleaseInfo,SystemBars}.java tools/TestAndroidUpdate.java tools/TestReleaseInfo.java
"$BT/d8" --release --min-api 26 --lib "$PLATFORM" --output "$d/dex" "$d"/classes/app/local/yamusicrs/likes/*.class
(cd "$d/dex" && zip -q ../unsigned.apk classes.dex)
"$BT/zipalign" -f 4 "$d/unsigned.apk" "$d/aligned.apk"
sign_test first "$d/aligned.apk" "$d/test.apk"
# Отдельный сценарий с уведомлением включаем только на тестовом устройстве.
install=()
instrument=()
if [[ "${TEST_UPDATE_NOTICE:-}" == 1 ]]; then
  install=(-g)
  instrument=(-e notice true)
fi
if [[ -n "${TEST_ALPHA_APK:-}" ]];then instrument+=(-e alpha true);fi
"$ADB" install --no-streaming "${install[@]}" "$d/test.apk"
installed=true
"$ADB" shell am instrument -w "${instrument[@]}" "$pkg/app.local.yamusicrs.likes.TestAndroidUpdate" | tee "$d/log"
if [[ "${TEST_UPDATE_NOTICE:-}" == 1 ]]; then grep -q 'notice=dismissed' "$d/log"; fi
if [[ -n "${TEST_ALPHA_APK:-}" ]];then grep -q 'alpha=verified' "$d/log";fi
grep -q 'INSTRUMENTATION_CODE: -1' "$d/log"
