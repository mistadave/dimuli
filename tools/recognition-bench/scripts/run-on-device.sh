#!/usr/bin/env bash
set -euo pipefail

usage() { echo "usage: $0 -s SERIAL [-a arm64-v8a|x86_64] [-t SECONDS] [-v A|B|C] [-i 320|416|512] [-c SHARE]" >&2; exit 2; }
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
serial=
abi=arm64-v8a
seconds=60
variant=
input=320
share=0.3
while getopts 's:a:t:v:i:c:' option; do
    case "$option" in
        s) serial=$OPTARG ;;
        a) abi=$OPTARG ;;
        t) seconds=$OPTARG ;;
        v) variant=$OPTARG ;;
        i) input=$OPTARG ;;
        c) share=$OPTARG ;;
        *) usage ;;
    esac
done
shift $((OPTIND - 1))
[[ $# -eq 0 && -n "$serial" && "$seconds" =~ ^[1-9][0-9]*$ ]] || usage
case "$input" in 320|416|512) ;; *) usage ;; esac
case "$variant" in ""|A|B|C) ;; *) usage ;; esac
[[ "$share" =~ ^(0(\.[0-9]+)?|1(\.0+)?)$ ]] || usage
case "$abi" in
    arm64-v8a) target=aarch64-linux-android ;;
    x86_64) target=x86_64-linux-android ;;
    *) usage ;;
esac

adb_cmd=(adb -s "$serial")
remote=/data/local/tmp/dimuli-bench
"${adb_cmd[@]}" get-state | grep -qx device
if [[ -z "$variant" ]]; then
    "$root/scripts/fetch-models.sh"
else
    (cd "$root/models" && sha256sum -c --status "$root/models.sha256")
fi
cargo ndk --manifest-path "$root/Cargo.toml" -t "$abi" --platform 33 build --release --target-dir "$root/target"

# Create a new directory; do not delete a directory belonging to another run.
"${adb_cmd[@]}" shell mkdir "$remote"
cleanup() { "${adb_cmd[@]}" shell rm -rf "$remote" >/dev/null; }
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
"${adb_cmd[@]}" push "$root/target/$target/release/recognition-bench" "$remote/recognition-bench" >/dev/null
"${adb_cmd[@]}" push "$root/models/face_detection_yunet_2026may.onnx" "$remote/face_detection_yunet_2026may.onnx" >/dev/null
case "$variant" in
    A|B) "${adb_cmd[@]}" push "$root/models/mobilenetv4-int8.onnx" "$remote/mobilenetv4-int8.onnx" >/dev/null ;;
esac
case "$variant" in
    A|C)
        for file in tinyclip-vision-int8.onnx scene-text.bin scene-classes.tsv; do
            "${adb_cmd[@]}" push "$root/models/$file" "$remote/$file" >/dev/null
        done ;;
esac
"${adb_cmd[@]}" shell chmod 700 "$remote/recognition-bench"
if [[ "$serial" == emulator-* ]]; then echo '(Emulator, kein Massstab)'; fi
args=(time --models "$remote" --input "$input" --threads 1,4 --seconds "$seconds")
if [[ -n "$variant" ]]; then args+=(--variant "$variant" --candidate-share "$share"); fi
"${adb_cmd[@]}" shell "$remote/recognition-bench" "${args[@]}"
cleanup
trap - EXIT INT TERM
echo "DEVICE OK $serial"
