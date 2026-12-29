#!/usr/bin/env bash
# APK gate: 16 KB zip/ELF alignment, exact permissions, SDK levels, label, the model assets,
# only the bundled Swiss place data, and for a release APK the production place pack address
# and the size.
# Usage: android/scripts/check-apk.sh [APK]
# MAX_RELEASE_BYTES_OVERRIDE=<bytes> lowers the release size limit (never raises it).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ANDROID_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
APK="${1:-$ANDROID_DIR/app/build/outputs/apk/debug/app-debug.apk}"

PKG="ch.staeheli.dimuli"
BUILD_TOOLS="${ANDROID_HOME:-}/build-tools/37.0.0"
ZIPALIGN="$BUILD_TOOLS/zipalign"
AAPT2="$BUILD_TOOLS/aapt2"
READELF="${ANDROID_NDK_HOME:-}/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-readelf"
LIBS_DIR="$ANDROID_DIR/build/apk-libs"
MODELS_MANIFEST="$ANDROID_DIR/../crates/dimuli-app/models/manifest.tsv"
# D-02: the release APK may grow by at most 40000000 bytes over the size measured before the models
# were added (10.2-05: 37271799 bytes). Raised from 30000000 with the owner's approval on 2026-12-22,
# recorded in 10.2-DECISION.md.
MAX_RELEASE_BYTES=77271799
PLACE_PACK_URL="https://dimuli.dstaeheli.ch/places"

fail() {
    echo "APK CHECK FAIL: $1"
    exit 1
}

size_limit="$MAX_RELEASE_BYTES"
if [ -n "${MAX_RELEASE_BYTES_OVERRIDE+set}" ]; then
    # At most 18 digits, so the comparison cannot overflow.
    [[ "$MAX_RELEASE_BYTES_OVERRIDE" =~ ^[0-9]{1,18}$ ]] || fail "MAX_RELEASE_BYTES_OVERRIDE is not a number"
    ((10#$MAX_RELEASE_BYTES_OVERRIDE <= MAX_RELEASE_BYTES)) \
        || fail "MAX_RELEASE_BYTES_OVERRIDE may only lower the limit of $MAX_RELEASE_BYTES"
    size_limit=$((10#$MAX_RELEASE_BYTES_OVERRIDE))
fi

[ -f "$APK" ] || fail "apk missing: $APK"
for tool in "$ZIPALIGN" "$AAPT2" "$READELF"; do
    [ -x "$tool" ] || fail "tool missing: $tool"
done
command -v unzip >/dev/null 2>&1 || fail "tool missing: unzip"

# (a) zip entries are 16 KB aligned.
zip_out="$("$ZIPALIGN" -c -P 16 -v 4 "$APK" 2>&1)" || {
    echo "$zip_out" | tail -n 5
    fail "zipalign -c -P 16"
}
[ "$(printf '%s\n' "$zip_out" | tail -n 1)" = "Verification successful" ] || {
    echo "$zip_out" | tail -n 5
    fail "zipalign -c -P 16 (no 'Verification successful')"
}

# (b) every LOAD segment of libdimuli.so is aligned to 0x4000, for both ABIs.
rm -rf "$LIBS_DIR"
mkdir -p "$LIBS_DIR"
unzip -q -o "$APK" 'lib/*/libdimuli.so' -d "$LIBS_DIR" || fail "unzip libdimuli.so"
for abi in arm64-v8a x86_64; do
    so="$LIBS_DIR/lib/$abi/libdimuli.so"
    [ -f "$so" ] || fail "libdimuli.so missing for $abi"
    load_lines="$("$READELF" -Wl "$so" | grep -E '^[[:space:]]*LOAD' || true)"
    [ -n "$load_lines" ] || fail "no LOAD segments in $abi libdimuli.so"
    while IFS= read -r line; do
        # The segment alignment is the last column of the program header line.
        [[ "$line" =~ 0x4000[[:space:]]*$ ]] || {
            echo "$line"
            fail "LOAD segment in $abi libdimuli.so not aligned to 0x4000"
        }
    done <<< "$load_lines"
done

# (c) the merged manifest requests exactly the three media permissions and Internet for place packs.
perms="$("$AAPT2" dump permissions "$APK" 2>&1)" || fail "aapt2 dump permissions"
permission_lines="$(printf '%s\n' "$perms" | sed -n '/^[[:space:]]*uses-permission[^:]*:/p')"
actual="$(printf '%s\n' "$permission_lines" | sed -E "s/^[[:space:]]*uses-permission[^:]*:[[:space:]]+name='([^']+)'.*/\1/" | LC_ALL=C sort -u)"
expected="$(printf '%s\n' \
    android.permission.ACCESS_MEDIA_LOCATION \
    android.permission.INTERNET \
    android.permission.READ_MEDIA_IMAGES \
    android.permission.READ_MEDIA_VISUAL_USER_SELECTED)"
if [ "$actual" != "$expected" ]; then
    printf 'Actual permissions:\n%s\nExpected permissions:\n%s\n' "${actual:-<none>}" "$expected"
    fail "APK permissions differ from the allowed set"
fi

# (d) package, SDK levels and label.
badging="$("$AAPT2" dump badging "$APK" 2>&1)" || fail "aapt2 dump badging"
for needle in \
    "package: name='$PKG'" \
    "minSdkVersion:'33'" \
    "targetSdkVersion:'37'" \
    "application-label:'dimuli'"; do
    printf '%s\n' "$badging" | grep -qF -- "$needle" || fail "badging lacks $needle"
done

# (e) the assets under models/ are exactly the manifest and the files it names, each once and unchanged;
# no other model file is anywhere in the APK.
[ -f "$MODELS_MANIFEST" ] || fail "model manifest missing"
expected_models=("assets/models/manifest.tsv")
model_hashes=()
while IFS=$'\t' read -r _ file sha _ || [ -n "$file" ]; do
    [[ "$file" =~ ^[a-zA-Z0-9_-]+\.(onnx|bin|tsv)$ && "$sha" =~ ^[0-9a-f]{64}$ ]] \
        || fail "invalid row in the model manifest"
    expected_models+=("assets/models/$file")
    model_hashes+=("$sha")
done < <(tail -n +2 "$MODELS_MANIFEST")
((${#model_hashes[@]} > 0)) || fail "model manifest names no files"
entries="$(unzip -Z1 "$APK")" || fail "cannot list the apk"
actual_models="$(grep -E '^assets/models/|\.([Oo][Nn][Nn][Xx]|[Bb][Ii][Nn])$' <<<"$entries" | LC_ALL=C sort || true)"
wanted_models="$(printf '%s\n' "${expected_models[@]}" | LC_ALL=C sort)"
if [ "$actual_models" != "$wanted_models" ]; then
    printf 'Actual model files:\n%s\nExpected model files:\n%s\n' "${actual_models:-<none>}" "$wanted_models"
    fail "model files in the APK differ from the manifest"
fi
unzip -p "$APK" assets/models/manifest.tsv | cmp -s - "$MODELS_MANIFEST" \
    || fail "model manifest in the APK differs from the project"
for index in "${!model_hashes[@]}"; do
    name="${expected_models[index + 1]}"
    sum="$(unzip -p "$APK" "$name" | sha256sum)" || fail "cannot extract $name"
    [ "${sum%% *}" = "${model_hashes[index]}" ] || fail "checksum mismatch for $name"
done

# (f) the only place data is the bundled Swiss file; the published packs never ship with the app.
place_files="$(grep -E '^assets/places/|\.[Dd][Aa][Tt]$|(^|/)catalog\.tsv$' <<<"$entries" || true)"
if [ "$place_files" != "assets/places/CH.dat" ]; then
    printf 'Actual place files:\n%s\n' "${place_files:-<none>}"
    fail "place data in the APK differs from the bundled Swiss file"
fi

# (g) a release (not debuggable) APK carries the production address, not a test address.
if ! grep -q '^application-debuggable' <<<"$badging"; then
    for abi in arm64-v8a x86_64; do
        grep -qaF -- "$PLACE_PACK_URL" "$LIBS_DIR/lib/$abi/libdimuli.so" \
            || fail "release APK lacks the production place pack address ($abi)"
    done
fi

# (h) size; the limit applies to release (not debuggable) APKs only.
size="$(stat -c %s "$APK")" || fail "cannot read the apk size"
echo "APK SIZE $size"
if ! grep -q '^application-debuggable' <<<"$badging"; then
    ((size <= size_limit)) || fail "release APK has $size bytes, limit $size_limit"
fi

echo "APK CHECK OK"
