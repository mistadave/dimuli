#!/usr/bin/env bash
# Builds the compact scene models from the downloaded weights. Needs python3.11.
# Runs can be repeated: the environment and the downloads are reused, and every
# generated file must match models.sha256.
set -euo pipefail

root=$(cd -- "$(dirname -- "$0")/.." && pwd)
venv=$root/.venv
requirements=$root/python/requirements.txt
models=$root/models
python=("$venv/bin/python" -I)
pip=("${python[@]}" -m pip --isolated --require-virtualenv --disable-pip-version-check
    install --only-binary :all:)

stamp=$venv/requirements.sha256
wanted=$(sha256sum < "$requirements")
if [[ ! -f "$stamp" || $(<"$stamp") != "$wanted" ]]; then
    [[ -x "$venv/bin/python" ]] || python3.11 -I -m venv "$venv"
    # torch and torchvision come from the CPU index only, without their
    # dependencies, so that no other package is taken from that index.
    mapfile -t torch < <(grep -E '^torch(vision)?==' "$requirements")
    "${pip[@]}" --no-deps --index-url https://download.pytorch.org/whl/cpu "${torch[@]}"
    # Allow a source build only for Pillow while its security fix is unreleased.
    "${pip[@]}" --no-binary pillow -r "$requirements"
    printf '%s\n' "$wanted" > "$stamp"
fi

"$root/scripts/fetch-models.sh"

mkdir -p -- "$root/build"
work=$(mktemp -d "$root/build/export.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

"${python[@]}" "$root/python/export_mobilenet.py" \
    --weights "$models/source/mobilenetv4/model.safetensors" \
    --out "$work/mobilenetv4-fp32.onnx"
"${python[@]}" "$root/python/export_tinyclip.py" \
    --weights "$models/source/tinyclip/model.safetensors" \
    --tokenizer "$models/source/tinyclip/tokenizer.json" \
    --prompts "$root/python/prompts.json" \
    --out-dir "$work"
"${python[@]}" "$root/python/pack_int8.py" "$work/mobilenetv4-fp32.onnx" "$work/mobilenetv4-int8.onnx"
"${python[@]}" "$root/python/pack_int8.py" "$work/tinyclip-vision-fp32.onnx" "$work/tinyclip-vision-int8.onnx"

failed=0
for name in mobilenetv4-int8.onnx tinyclip-vision-int8.onnx scene-text.bin scene-classes.tsv; do
    actual=$(sha256sum < "$work/$name")
    actual=${actual%% *}
    expected=$(awk -v name="$name" '$2 == name { print $1 }' "$root/models.sha256")
    if [[ "$actual" == "$expected" ]]; then
        mv -- "$work/$name" "$models/$name"
    else
        echo "Checksum mismatch for generated file: $actual  $name" >&2
        failed=1
    fi
done
exit "$failed"
