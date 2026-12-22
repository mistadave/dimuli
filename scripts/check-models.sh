#!/usr/bin/env bash
# Verify all shipped model artifacts and their recorded licences.
set -euo pipefail

fail() { echo "MODELS FAIL $1" >&2; exit 1; }
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
(( $# <= 1 )) || fail 'usage: check-models.sh [DIR]'
directory=${1:-"$root/crates/dimuli-app/models"}
[[ -d "$directory" && -f "$directory/manifest.tsv" ]] || fail 'manifest missing'
manifest="$directory/manifest.tsv"
header=$'role\tfile\tsha256\tbytes\tlicence\tsource_url\tsource_sha256'
declare -A files roles
{
    IFS= read -r first || fail 'empty manifest'
    [[ "$first" == "$header" ]] || fail 'invalid manifest header'
    while IFS=$'\t' read -r role file sha bytes licence source source_sha extra || [[ -n "$role" ]]; do
        case "$role" in faces|scene_prefilter|scene|scene_text|scene_classes) ;; *) fail 'unknown role' ;; esac
        [[ -z "${roles[$role]+present}" ]] || fail 'duplicate role'
        [[ "$file" =~ ^[a-zA-Z0-9_-]+\.(onnx|bin|tsv)$ ]] || fail 'invalid file name'
        [[ "$file" != manifest.tsv && -z "${files[$file]+present}" ]] || fail 'duplicate file'
        [[ "$sha" =~ ^[0-9a-f]{64}$ && "$source_sha" =~ ^[0-9a-f]{64}$ && "$bytes" =~ ^[1-9][0-9]*$ && "$source" == https://* && -z "$extra" ]] || fail "invalid metadata for $file"
        case "$licence" in MIT|Apache-2.0|BSD-2-Clause|BSD-3-Clause|BSD) ;; *) fail "invalid licence for $file" ;; esac
        path="$directory/$file"
        [[ -f "$path" && ! -L "$path" ]] || fail "missing file $file"
        [[ "$(wc -c < "$path")" -eq "$bytes" ]] || fail "size mismatch for $file"
        printf '%s  %s\n' "$sha" "$path" | sha256sum -c --status || fail "checksum mismatch for $file"
        roles[$role]=1
        files[$file]=1
    done
} < "$manifest"
[[ -n "${roles[faces]+present}" ]] || fail 'face model missing'
# Scene classifier and both text artifacts form one inseparable set.
if [[ -n "${roles[scene]+present}" || -n "${roles[scene_text]+present}" || -n "${roles[scene_classes]+present}" ]]; then
    [[ -n "${roles[scene]+present}" && -n "${roles[scene_text]+present}" && -n "${roles[scene_classes]+present}" ]] || fail 'incomplete scene classifier'
fi
shopt -s nullglob dotglob
for path in "$directory"/*.onnx "$directory"/*.bin; do
    [[ -n "${files[${path##*/}]+present}" ]] || fail "unlisted file ${path##*/}"
done
echo "MODELS OK ${#files[@]}"
