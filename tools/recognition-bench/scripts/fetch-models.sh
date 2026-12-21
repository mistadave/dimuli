#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "$0")/.." && pwd)
fetch() {
    local url=$1 sha=$2 destination=$3
    mkdir -p -- "$(dirname -- "$destination")"
    if [[ -f "$destination" ]] && printf '%s  %s\n' "$sha" "$destination" | sha256sum -c --status; then
        return
    fi
    rm -f -- "$destination" "$destination.part"
    if ! curl --fail --location --silent --show-error --user-agent 'Mozilla/5.0' --output "$destination.part" "$url"; then
        rm -f -- "$destination.part"
        return 1
    fi
    if ! printf '%s  %s\n' "$sha" "$destination.part" | sha256sum -c --status; then
        rm -f -- "$destination.part"
        echo 'Download checksum mismatch' >&2
        return 1
    fi
    mv -- "$destination.part" "$destination"
}

while read -r sha name; do
    [[ -n "$sha" && "$sha" != \#* ]] || continue
    fetch "https://github.com/opencv/opencv_zoo/raw/main/models/face_detection_yunet/$name" "$sha" "$root/models/$name"
done < "$root/models.sha256"

if [[ ${1-} == --sample ]]; then
    while IFS=$'\t' read -r url sha licence folder; do
        [[ -n "$url" && "$url" != \#* && "$url" != url ]] || continue
        case "$folder" in group|selfie|landscape|other) ;; *) exit 2 ;; esac
        [[ "$sha" =~ ^[0-9a-f]{64}$ ]] || exit 2
        fetch "$url" "$sha" "$root/sample/$folder/$sha.jpg"
    done < "$root/sample-images.tsv"
elif [[ $# -ne 0 ]]; then
    echo 'Usage: fetch-models.sh [--sample]' >&2
    exit 2
fi
