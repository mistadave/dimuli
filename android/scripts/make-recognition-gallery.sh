#!/usr/bin/env bash
# Build an emulator test gallery: synthetic photos plus the free sample images of the recognition
# comparison, renamed to dt-<n>.jpg and stripped of EXIF so that they fall into the analysis window.
# Load the result with push-test-gallery.sh. Never prints the names of the sample images.
# Usage: android/scripts/make-recognition-gallery.sh --out DIR [--synthetic 300]
set -euo pipefail
shopt -s nullglob

usage() { echo "usage: $0 --out DIR [--synthetic N]" >&2; exit 2; }
fail() { echo "RECOGNITION GALLERY FAIL: $1" >&2; exit 1; }

OUT=""
SYNTHETIC=300
while [ "$#" -gt 0 ]; do
    case "$1" in
        --out) [ "$#" -ge 2 ] || usage; OUT="$2"; shift 2 ;;
        --synthetic) [ "$#" -ge 2 ] || usage; SYNTHETIC="$2"; shift 2 ;;
        *) usage ;;
    esac
done
[ -n "$OUT" ] || usage
[[ "$SYNTHETIC" =~ ^[1-9][0-9]{0,4}$ ]] || usage

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)"
samples=("$ROOT"/tools/recognition-bench/sample/*/*.jpg)
((${#samples[@]} > 0)) || fail "no sample images in tools/recognition-bench/sample"
command -v convert >/dev/null || fail "ImageMagick (convert) is required"
if [ -e "$OUT" ] || [ -L "$OUT" ]; then
    [ -d "$OUT" ] || fail "output is not a directory"
    [ -z "$(ls -A -- "$OUT")" ] || fail "output directory is not empty"
fi

"$ROOT/scripts/gen-test-gallery.py" --out "$OUT" --count "$SYNTHETIC" \
    || fail "synthetic gallery generation failed"

camera="$OUT/DCIM/Camera"
number="$SYNTHETIC"
for sample in "${samples[@]}"; do
    number=$((number + 1))
    printf -v name 'dt-%04d.jpg' "$number"
    # Apply the EXIF orientation before stripping it. ImageMagick errors name the input, so hide them.
    convert "$sample" -auto-orient -strip "$camera/$name" 2>/dev/null \
        || fail "cannot convert sample image number $((number - SYNTHETIC))"
    # Converted back to back, the samples would share a modification time and count as one burst.
    # 10 minutes apart keeps them distinct without spreading them over a month boundary.
    touch -d "@$(($(date +%s) - (number - SYNTHETIC) * 600))" "$camera/$name" \
        || fail "cannot set the time of sample image number $((number - SYNTHETIC))"
done
echo "RECOGNITION GALLERY OK synthetic=$SYNTHETIC samples=${#samples[@]}"
