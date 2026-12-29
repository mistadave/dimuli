#!/usr/bin/env bash
# Signed release build (APK and AAB); the keystore password is typed at a prompt instead of stored in a file.
# Usage: android/scripts/build-release.sh [-k KEYSTORE]
# Keystore: -k, else DIMULI_STORE_FILE, else ~/Documents/security/dimuli/dimuli-upload.jks.
# Alias: DIMULI_KEY_ALIAS, else dimuli-upload. Store and key password are the same (PKCS12).
set +x # never trace the password, not even with "bash -x"
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ANDROID_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
PROPERTIES="$ANDROID_DIR/keystore.properties"
APK="$ANDROID_DIR/app/build/outputs/apk/release/app-release.apk"
AAB="$ANDROID_DIR/app/build/outputs/bundle/release/app-release.aab"
USAGE="usage: $0 [-k KEYSTORE]"

fail() {
    echo "RELEASE BUILD FAIL: $1" >&2
    exit 1
}

store_file="${DIMULI_STORE_FILE:-${HOME:-}/Documents/security/dimuli/dimuli-upload.jks}"
key_alias="${DIMULI_KEY_ALIAS:-dimuli-upload}"

while getopts "hk:" opt; do
    case "$opt" in
        h) echo "$USAGE"; exit 0 ;;
        k) store_file="$OPTARG" ;;
        *) echo "$USAGE" >&2; exit 2 ;;
    esac
done
shift $((OPTIND - 1))
(($# == 0)) || { echo "$USAGE" >&2; exit 2; }

# check-apk.sh needs both only after the long build.
for name in ANDROID_HOME ANDROID_NDK_HOME; do
    [ -n "${!name:-}" ] || fail "$name is not set"
    [ -d "${!name}" ] || fail "$name is not a directory: ${!name}"
done

# A release carries the built-in place pack address, never a test override.
unset DIMULI_PLACE_PACK_URL

# Gradle resolves relative paths against android/, not against the caller's directory.
[[ "$store_file" == /* ]] || store_file="$PWD/$store_file"
[ -f "$store_file" ] || fail "keystore missing: $store_file"

# build.gradle.kts prefers a complete keystore.properties over the DIMULI_* variables.
[ ! -e "$PROPERTIES" ] \
    || fail "$PROPERTIES exists and would override the prompted password; remove it or run gradlew directly"

# Same choice as gradlew: JAVA_HOME first, then PATH.
keytool="${JAVA_HOME:+$JAVA_HOME/bin/keytool}"
[ -x "$keytool" ] || keytool="$(command -v keytool || true)"
[ -n "$keytool" ] || fail "keytool not found; install a JDK or set JAVA_HOME"

[ -t 0 ] || fail "no terminal to prompt for the keystore password"
unset password # an inherited, exported variable of this name would leak the value to child processes
password=""
IFS= read -rsp "Keystore password: " password || true
echo >&2
[ -n "$password" ] || fail "empty password"

# The password reaches keytool through the environment, never as an argument.
list_keystore() {
    DIMULI_STORE_PASSWORD="$password" "$keytool" -list -keystore "$store_file" \
        -storepass:env DIMULI_STORE_PASSWORD "$@" 2>&1
}
output="$(list_keystore)" || {
    echo "$output" >&2
    fail "cannot open the keystore (wrong password or not a keystore)"
}
output="$(list_keystore -alias "$key_alias")" || {
    echo "$output" >&2
    fail "alias '$key_alias' not found in the keystore (set DIMULI_KEY_ALIAS)"
}

# No daemon and no configuration cache: the password must neither stay in a running process nor reach the disk.
DIMULI_STORE_FILE="$store_file" \
    DIMULI_STORE_PASSWORD="$password" \
    DIMULI_KEY_ALIAS="$key_alias" \
    DIMULI_KEY_PASSWORD="$password" \
    "$ANDROID_DIR/gradlew" -p "$ANDROID_DIR" --no-daemon --no-configuration-cache assembleRelease bundleRelease \
    || fail "gradle build"
unset password

"$SCRIPT_DIR/check-apk.sh" "$APK" || fail "check-apk.sh"
[ -f "$AAB" ] || fail "aab missing: $AAB"

echo "APK: $APK"
echo "AAB: $AAB"
