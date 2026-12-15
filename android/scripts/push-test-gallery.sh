#!/usr/bin/env bash
# Push only synthetic test photos to an Android emulator and wait for MediaStore.
# Usage: android/scripts/push-test-gallery.sh [-s SERIAL] DIR
set -euo pipefail
shopt -s nullglob

usage() { echo "usage: $0 [-s SERIAL] DIR" >&2; exit 2; }
fail() { echo "GALLERY PUSH FAIL: $1" >&2; exit 1; }
SERIAL=""
while getopts "s:" opt; do
    case "$opt" in
        s) SERIAL="$OPTARG" ;;
        *) usage ;;
    esac
done
shift "$((OPTIND - 1))"
[ "$#" -eq 1 ] || usage
SOURCE="$(cd -- "$1" && pwd -P)" || fail "invalid gallery directory"
BUCKETS=("DCIM/Camera" "Pictures/WhatsApp Images" "Pictures/Screenshots" "Pictures/dimuli")
URI="content://media/external_primary/images/media"
BUCKET_SELECTION="relative_path IN ('DCIM/Camera/', 'Pictures/WhatsApp Images/', 'Pictures/Screenshots/', 'Pictures/dimuli/')"

if [ -z "$SERIAL" ]; then
    SERIAL="$(adb devices | awk '$1 ~ /^emulator-[0-9]+$/ && $2=="device" {print $1; exit}')"
fi
[[ "$SERIAL" =~ ^emulator-[0-9]+$ ]] || fail "choose a local emulator serial"
ADB=(adb -s "$SERIAL")
[[ "$("${ADB[@]}" shell getprop ro.kernel.qemu | tr -d '\r')" = "1" ]] \
    || fail "$SERIAL is not a running emulator"

expected=0
favorites=0
for bucket in "${BUCKETS[@]}"; do
    [[ ! -L "$SOURCE/$bucket" ]] || fail "symlinked gallery bucket: $bucket"
    for path in "$SOURCE/$bucket"/dt-*.jpg; do
        name="${path##*/}"
        [[ -f "$path" && ! -L "$path" && "$name" =~ ^dt-(fav-)?[0-9]+\.jpg$ ]] \
            || fail "invalid test photo: $path"
        ((expected += 1))
        if [[ "$name" == dt-fav-* ]]; then
            ((favorites += 1))
        fi
    done
done
((expected > 0)) || fail "no test photos in $SOURCE"

for bucket in "${BUCKETS[@]}"; do
    target="/sdcard/$bucket"
    "${ADB[@]}" shell "mkdir -p '$target' && rm -f '$target'/dt-*.jpg"
    photos=("$SOURCE/$bucket"/dt-*.jpg)
    # Keep the adb command under host argument limits for larger galleries.
    for ((start = 0; start < ${#photos[@]}; start += 200)); do
        "${ADB[@]}" push "${photos[@]:start:200}" "$target/"
    done
done

indexed_count() {
    local selection="$1" rows
    rows="$("${ADB[@]}" shell "content query --uri $URI --projection _id --where \"$BUCKET_SELECTION AND ($selection)\"")" \
        || return 1
    awk '/^Row: [0-9]+ / {count++} END {print count+0}' <<<"$rows"
}

wait_for_count() {
    local deadline="$1"
    while ((SECONDS < deadline)); do
        indexed="$(indexed_count "_display_name LIKE 'dt-%'")" || return 1
        if ((indexed == expected)); then
            return 0
        fi
        sleep 1
    done
    return 1
}

deadline=$((SECONDS + 120))
indexed=0
# scan_volume is private Android plumbing. Check the row count before trusting it.
"${ADB[@]}" shell 'content call --uri content://media --method scan_volume --arg external_primary' \
    || fail "could not request a volume scan"
wait_for_count "$deadline" || fail "indexed $indexed of $expected photos"
echo "SCAN scan_volume"

if ((favorites > 0)); then
    if ! "${ADB[@]}" shell "content update --uri $URI --where \"$BUCKET_SELECTION AND _display_name LIKE 'dt-fav-%'\" --bind is_favorite:i:1" \
        || ! favorite_count="$(indexed_count "_display_name LIKE 'dt-fav-%' AND is_favorite = 1")" \
        || ((favorite_count != favorites)); then
        echo "Warning: MediaStore did not confirm all $favorites favorite updates" >&2
    fi
fi
echo "INDEXED $indexed"
