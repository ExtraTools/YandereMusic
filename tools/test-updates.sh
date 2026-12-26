#!/bin/bash
# APK и патчи лежат в ветке releases. Проверке не нужны сеть и ключ подписи.
set -euo pipefail
cd "$(dirname "$0")/.."
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
# В обычном клоне берём архив из удалённой ветки, не меняя рабочее дерево.
# Для проверки до публикации можно передать путь к локальному архиву.
if (( $# > 1 )); then echo "Использование: $0 [папка архива]" >&2; exit 2; fi
archive=${1:-}
if [[ -z "$archive" ]]; then
    ref=refs/remotes/origin/releases
    if ! git rev-parse --verify -q "$ref^{commit}" >/dev/null; then
        ref=refs/heads/releases
        if ! git rev-parse --verify -q "$ref^{commit}" >/dev/null; then
            echo "Нужна ветка releases. Выполни git fetch origin releases:refs/remotes/origin/releases или укажи папку архива." >&2
            exit 1
        fi
    fi
    archive="$d/archive"
    mkdir "$archive"
    git archive "$ref" apk patches SHA256SUMS | tar -xf - -C "$archive"
fi
shopt -s nullglob
patches=("$archive"/patches/Music-*-to-*-arm64.ympatch)
(( ${#patches[@]} > 0 )) || { echo "В архиве нет патчей" >&2; exit 1; }
(
    cd "$archive"
    # Исходники и JAR для эталонной проверки не нужны. Сверяем каждый входной файл.
    awk '$2 ~ /^(apk|patches)\// {print}' SHA256SUMS | sha256sum --strict --check
    for file in apk/*.apk patches/*.ympatch; do
        awk -v file="$file" '$2 == file {n++} END {exit n != 1}' SHA256SUMS ||
            { echo "Нужна ровно одна контрольная сумма для $file" >&2; exit 1; }
    done
)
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
# Название версии может повторяться. В YMP1 после сигнатуры идут два
# 32-битных номера сборки в сетевом порядке байтов.
version='[0-9]+[.][0-9]+([.][0-9]+)?'
for patch in "${patches[@]}"; do
    pair=${patch##*/Music-}
    pair=${pair%-arm64.ympatch}
    read -r magic installed target < <(od -An --endian=big -tu4 -N12 "$patch")
    (( magic == 0x594d5031 && installed > 0 && target == installed + 1 )) ||
        { echo "Неверный заголовок YMP1 в $patch" >&2; exit 1; }
    # При повторе пары версий архивный файл можно уточнить номером цели.
    pair=${pair%-build"$target"}
    [[ "$pair" =~ ^${version}-to-${version}$ ]]
    from="$archive/apk/Music-${pair%%-to-*}-build$installed-arm64.apk"
    to="$archive/apk/Music-${pair#*-to-}-build$target-arm64.apk"
    [[ -f "$from" ]] || { echo "Не найден исходный APK $from" >&2; exit 1; }
    [[ -f "$to" ]] || { echo "Не найден целевой APK $to" >&2; exit 1; }
    hash=$(awk -v apk="apk/${to##*/}" '$2 == apk {print $1}' "$archive/SHA256SUMS")
    echo "Проверка $patch"
    run_test TestUpdatePatch "$from" "$installed" "$patch" "$to"
    output="$d/from-$installed.apk"
    java -jar "$d/ApplyPatch.jar" "$from" "$patch" "$hash" "$output"
    cmp "$to" "$output"
    if java -jar "$d/ApplyPatch.jar" "$from" "$patch" "$hash" "$output" 2>/dev/null; then
        echo "Ошибка защиты от перезаписи" >&2
        exit 1
    fi
    if java -jar "$d/ApplyPatch.jar" "$from" "$patch" "$(printf '%064d' 0)" "$output.invalid" 2>/dev/null; then
        echo "Принята неверная контрольная сумма" >&2
        exit 1
    fi
    test ! -f "$output.invalid"
done
