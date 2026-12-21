#!/usr/bin/env bash
set -euo pipefail

usage() { echo "usage: $0 -s SERIAL [-a arm64-v8a|x86_64] [-t SECONDS]" >&2; exit 2; }
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
serial=
abi=arm64-v8a
seconds=60
while getopts 's:a:t:' option; do
    case "$option" in
        s) serial=$OPTARG ;;
        a) abi=$OPTARG ;;
        t) seconds=$OPTARG ;;
        *) usage ;;
    esac
done
shift $((OPTIND - 1))
[[ $# -eq 0 && -n "$serial" && "$seconds" =~ ^[1-9][0-9]*$ ]] || usage
case "$abi" in
    arm64-v8a) target=aarch64-linux-android ;;
    x86_64) target=x86_64-linux-android ;;
    *) usage ;;
esac

adb_cmd=(adb -s "$serial")
remote=/data/local/tmp/dimuli-bench
"${adb_cmd[@]}" get-state | grep -qx device
"$root/scripts/fetch-models.sh"
cargo ndk --manifest-path "$root/Cargo.toml" -t "$abi" --platform 33 build --release --target-dir "$root/target"

# Create a new directory; do not delete a directory belonging to another run.
"${adb_cmd[@]}" shell mkdir "$remote"
cleanup() { "${adb_cmd[@]}" shell rm -rf "$remote" >/dev/null; }
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
"${adb_cmd[@]}" push "$root/target/$target/release/recognition-bench" "$remote/recognition-bench" >/dev/null
"${adb_cmd[@]}" push "$root/models/face_detection_yunet_2026may.onnx" "$remote/face_detection_yunet_2026may.onnx" >/dev/null
"${adb_cmd[@]}" shell chmod 700 "$remote/recognition-bench"
if [[ "$serial" == emulator-* ]]; then echo '(Emulator, kein Massstab)'; fi
"${adb_cmd[@]}" shell "$remote/recognition-bench" time --models "$remote" --input 320 --threads 1,4 --seconds "$seconds"
cleanup
trap - EXIT INT TERM
echo "DEVICE OK $serial"
