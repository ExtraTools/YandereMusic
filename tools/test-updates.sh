#!/bin/bash
# Проверяем все выпущенные патчи на локальных APK. Скрипту не нужен ключ подписи.
set -euo pipefail
cd "$(dirname "$0")/.."
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
j=android/java/app/local/yamusicrs/likes
mkdir "$d/classes" "$d/tests"
javac --release 17 -encoding UTF-8 -d "$d/classes" "$j/UpdatePatch.java" tools/ApplyPatch.java
jar --create --file "$d/ApplyPatch.jar" --main-class app.local.yamusicrs.likes.ApplyPatch -C "$d/classes" .
javac --release 17 -encoding UTF-8 -classpath "$d/classes" -d "$d/tests" \
    "$j"/{MusicLinks,UpdateDownload}.java tools/{TestMusicLinks,TestUpdateDownload,TestUpdatePatch}.java
run_test() {
    java -ea -cp "$d/classes:$d/tests" "app.local.yamusicrs.likes.$1" "${@:2}"
}
run_test TestMusicLinks
run_test TestUpdateDownload
(cd releases && sha256sum --check SHA256SUMS)
for patch in releases/Music-*-to-*-arm64.ympatch; do
    [[ "$patch" =~ /Music-([0-9.]+)-to-([0-9.]+)-arm64.ympatch$ ]]
    from=(releases/Music-"${BASH_REMATCH[1]}"-build*-arm64.apk)
    to=(releases/Music-"${BASH_REMATCH[2]}"-build*-arm64.apk)
    [[ ${#from[@]} == 1 && ${#to[@]} == 1 && -f "${from[0]}" && -f "${to[0]}" ]]
    [[ "${from[0]}" =~ -build([0-9]+)-arm64.apk$ ]]
    installed=${BASH_REMATCH[1]}
    hash=$(awk -v apk="$(basename "${to[0]}")" '$2 == apk {print $1}' releases/SHA256SUMS)
    echo "Проверка $patch"
    run_test TestUpdatePatch "${from[0]}" "$installed" "$patch" "${to[0]}"
    output="$d/from-$installed.apk"
    java -jar "$d/ApplyPatch.jar" "${from[0]}" "$patch" "$hash" "$output"
    cmp "${to[0]}" "$output"
    if java -jar "$d/ApplyPatch.jar" "${from[0]}" "$patch" "$hash" "$output" 2>/dev/null; then
        echo "Ошибка защиты от перезаписи" >&2
        exit 1
    fi
    if java -jar "$d/ApplyPatch.jar" "${from[0]}" "$patch" "$(printf '%064d' 0)" "$output.invalid" 2>/dev/null; then
        echo "Принята неверная контрольная сумма" >&2
        exit 1
    fi
    test ! -f "$output.invalid"
done
