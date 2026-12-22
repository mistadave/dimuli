#!/usr/bin/env bash
# Run aggregate measurements locally. Personal photos must remain outside the repository.
set -euo pipefail

usage() {
    echo "usage: $0 --dataset DIR [--serial SERIAL] [--seconds 60] [--name NAME]" >&2
    exit 2
}
fail() { echo "MEASURE FAIL $1" >&2; exit 1; }

root=$(cd -- "$(dirname -- "$0")/.." && pwd)
repo=$(git -C "$root" rev-parse --show-toplevel)
repo=$(realpath -- "$repo")
dataset=
serial=
seconds=60
name=measurement
while (( $# )); do
    [[ $# -ge 2 ]] || usage
    case "$1" in
        --dataset) dataset=$2 ;;
        --serial) serial=$2 ;;
        --seconds) seconds=$2 ;;
        --name) name=$2 ;;
        *) usage ;;
    esac
    shift 2
done
[[ -n "$dataset" && "$seconds" =~ ^[1-9][0-9]*$ && "$name" =~ ^[a-zA-Z0-9_-]+$ ]] || usage
[[ -d "$dataset" ]] || fail 'dataset directory missing'
dataset=$(realpath -- "$dataset" 2>/dev/null) || fail 'cannot resolve dataset'
if [[ "$dataset" == "$repo" || "$dataset" == "$repo/"* ]]; then
    [[ "$dataset" == "$root/sample" ]] || fail 'dataset must be outside repository'
fi
for folder in group selfie landscape other; do
    [[ -d "$dataset/$folder" && ! -L "$dataset/$folder" ]] || fail "missing folder $folder"
    count=$(find "$dataset/$folder" -maxdepth 1 -type f \( -iname '*.jpg' -o -iname '*.jpeg' -o -iname '*.png' \) -printf '.' 2>/dev/null | wc -c)
    (( count > 0 )) || fail "no supported images in $folder"
    echo "$folder: $count"
done

results="$root/results"
mkdir -p -- "$results"
[[ ! -L "$results" && "$(realpath -- "$results")" == "$root/results" ]] || fail 'invalid results directory'
out="$results/$name"
mkdir -p -- "$out"
[[ ! -L "$out" && "$(realpath -- "$out")" == "$results/$name" ]] || fail 'invalid result directory'
# A fresh run avoids writing through existing links or leaving stale result files.
[[ -z "$(find "$out" -mindepth 1 -print -quit)" ]] || fail 'result name already exists'

cargo build --release --locked --manifest-path "$root/Cargo.toml" --target-dir "$root/target" > "$out/build.log" 2>&1 || fail 'build failed'
bench="$root/target/release/recognition-bench"
"$bench" report --dataset "$dataset" --models "$root/models" --out "$out" > "$out/report.log" 2>&1 || fail 'report failed'
"$bench" sizes --models "$root/models" > "$out/sizes.txt" 2>&1 || fail 'size measurement failed'
share=0.3
if [[ -f "$results/candidate-share.txt" ]]; then
    read -r share < "$results/candidate-share.txt"
fi
[[ "$share" =~ ^(0(\.[0-9]+)?|1(\.0+)?)$ ]] || fail 'invalid cascade candidate share'
printf '%s\n' "$share" > "$out/candidate-share.txt"
for variant in A B C; do
    for input in 320 416 512; do
        "$bench" time --models "$root/models" --input "$input" --threads 1,4 --seconds "$seconds" --variant "$variant" --candidate-share "$share" > "$out/host-$variant-$input.txt" 2>&1 || fail "host measurement $variant $input"
    done
done
if [[ -n "$serial" ]]; then
    for variant in A B C; do
        for input in 320 416 512; do
            "$root/scripts/run-on-device.sh" -s "$serial" -t "$seconds" -v "$variant" -i "$input" -c "$share" > "$out/device-$variant-$input.txt" 2>&1 || fail "device measurement $variant $input"
            if [[ "$variant" != C || "$input" != 512 ]]; then sleep 60; fi
        done
    done
fi

echo "MEASURE OK $name"
