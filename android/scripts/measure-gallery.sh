#!/usr/bin/env bash
# D-19 measurement: gallery scan timings, peak memory (VmHWM) and ANR check on an emulator.
# Usage: android/scripts/measure-gallery.sh [-s SERIAL] [-r RUNS] [-k]
# -k: after each run, stop the app, start it again with its data kept and print one `RESTART ...` line: the
# stored results should make this start analyse (nearly) nothing: at most 1 % of the known photos.
# Prerequisites: debuggable debug APK installed, test gallery pushed (push-test-gallery.sh).
# Each run: force-stop, pm clear, preset the consent in the private settings file (run-as), grant the
# gallery permissions, start the app, wait for the scan to finish, read the numbers.
# The scan ends with the first "gallery: scan done complete=true" line (only scan passes report one, not
# thumbnail requests); later ones come from resume rescans. It only counts together with the
# "scan: stage2 analysed=N" line (N > 0) of the same run, otherwise the run fails.
# Output: one `RUN ...` line per run, then `D19 OK` or `D19 FAIL <reason>` (exit 1).
# Never sends scroll/mouse-wheel input (Slint's Android backend panics on it).
set -euo pipefail

PKG="ch.staeheli.dimuli"
SERIAL=""
RUNS=3
# D-19 targets.
MAX_FIRST_MS=2000
# First scan limit, raised by the owner from 30 s (scan_limit_s: 180 in the phase 10.2 decision, 10.2-DECISION.md).
MAX_SCAN_MS=180000
MAX_VMHWM_KB=409600
WAIT_SECONDS=600

KEEP=""
# The stored results count as written once no further `store: saved` line appears for this long.
SETTLE_SECONDS=10

usage() { echo "usage: $0 [-s SERIAL] [-r RUNS] [-k]" >&2; exit 2; }
while getopts "s:r:k" opt; do
    case "$opt" in
        s) SERIAL="$OPTARG" ;;
        r) RUNS="$OPTARG" ;;
        k) KEEP=yes ;;
        *) usage ;;
    esac
done
shift $((OPTIND - 1))
[ "$#" -eq 0 ] || usage
[[ "$RUNS" =~ ^[1-9][0-9]*$ ]] || usage

if [ -z "$SERIAL" ]; then
    SERIAL="$(adb devices | awk '$1 ~ /^emulator-[0-9]+$/ && $2=="device" {print $1; exit}')"
fi
fail() { echo "D19 FAIL $1"; exit 1; }
[[ "$SERIAL" =~ ^emulator-[0-9]+$ ]] || fail "choose a local emulator serial"
ADB=(adb -s "$SERIAL")

# Same format as AppSettings::to_text; the app reads it from <internal data path>/settings.txt.
# Unknown or missing keys keep their defaults, so only the consent keys are written.
PRESET='version=1\nsuggestions=on\ngallery_location=granted\ngallery_asked=true\nphotos_consent_version=1\nlocation_consent_version=1\ngallery_storage=allowed\n'

# Waits until the writes of the finished run are done: the colour analysis can outlast the scan.
wait_for_store() {
    local count previous=-1 quiet=0
    for _ in $(seq 1 "$WAIT_SECONDS"); do
        count="$("${ADB[@]}" logcat -d -s dimuli 2>/dev/null | grep -c 'store: saved' || true)"
        if [ "$count" = "$previous" ] && ((count > 0)); then
            quiet=$((quiet + 1))
            ((quiet < SETTLE_SECONDS)) || return 0
        else
            quiet=0
        fi
        previous="$count"
        sleep 1
    done
    return 1
}

# Second start with the data kept: prints the RESTART line.
measure_restart() {
    local run="$1" logs="" done_line="" stage2_line="" first scan analysed known
    wait_for_store || fail "run $run: no 'store: saved' line"
    "${ADB[@]}" shell am force-stop "$PKG"
    "${ADB[@]}" logcat -c
    "${ADB[@]}" shell am start -W -n "$PKG/.MainActivity" >/dev/null || fail "relaunch"
    for _ in $(seq 1 "$WAIT_SECONDS"); do
        logs="$("${ADB[@]}" logcat -d -s dimuli 2>/dev/null || true)"
        done_line="$(grep 'gallery: scan done complete=true' <<<"$logs" | head -n 1 || true)"
        stage2_line="$(grep 'scan: stage2 analysed=' <<<"$logs" | head -n 1 || true)"
        first="$(sed -n 's/.*gallery: first suggestions after \([0-9]*\) ms.*/\1/p' <<<"$logs" | head -n 1)"
        [ -z "$done_line" ] || [ -z "$stage2_line" ] || [ -z "$first" ] || break
        sleep 1
    done
    scan="$(sed -n 's/.*gallery: scan done .* after \([0-9]*\) ms.*/\1/p' <<<"$done_line")"
    analysed="$(sed -n 's/.*scan: stage2 analysed=\([0-9]*\).*/\1/p' <<<"$stage2_line")"
    known="$(sed -n 's/.*scan: stage2 .* known=\([0-9]*\).*/\1/p' <<<"$stage2_line")"
    [[ "$first" =~ ^[0-9]+$ && "$scan" =~ ^[0-9]+$ && "$analysed" =~ ^[0-9]+$ && "$known" =~ ^[0-9]+$ ]] \
        || fail "run $run: incomplete restart log"
    echo "RESTART first_suggestions_ms=$first scan_ms=$scan analysed=$analysed known=$known"
    ((first < MAX_FIRST_MS)) || failures+=("run $run restart first suggestions $first ms >= $MAX_FIRST_MS")
    ((known > 0)) || failures+=("run $run restart knows no photo")
    ((analysed * 100 <= known)) \
        || failures+=("run $run restart analysed $analysed, more than 1 % of $known known photos")
}

failures=()
for run in $(seq 1 "$RUNS"); do
    "${ADB[@]}" shell am force-stop "$PKG"
    "${ADB[@]}" shell pm clear "$PKG" >/dev/null || fail "pm clear"
    "${ADB[@]}" shell "run-as $PKG sh -c 'mkdir -p files && printf \"$PRESET\" > files/settings.txt'" \
        || fail "consent preset (is the APK a debug build?)"
    "${ADB[@]}" shell pm grant "$PKG" android.permission.READ_MEDIA_IMAGES || fail "grant READ_MEDIA_IMAGES"
    "${ADB[@]}" shell pm grant "$PKG" android.permission.ACCESS_MEDIA_LOCATION || fail "grant ACCESS_MEDIA_LOCATION"
    "${ADB[@]}" logcat -c
    "${ADB[@]}" shell am start -W -n "$PKG/.MainActivity" >/dev/null || fail "launch"

    logs=""
    done_line=""
    stage2_line=""
    for _ in $(seq 1 "$WAIT_SECONDS"); do
        logs="$("${ADB[@]}" logcat -d -s dimuli 2>/dev/null || true)"
        done_line="$(grep 'gallery: scan done complete=true' <<<"$logs" | head -n 1 || true)"
        stage2_line="$(grep 'scan: stage2 analysed=' <<<"$logs" | head -n 1 || true)"
        [ -z "$done_line" ] || [ -z "$stage2_line" ] || break
        sleep 1
    done
    [ -n "$done_line" ] || fail "run $run: no 'scan done complete=true' within ${WAIT_SECONDS} s"
    [ -n "$stage2_line" ] || fail "run $run: no 'scan: stage2' line within ${WAIT_SECONDS} s"
    analysed="$(sed -n 's/.*scan: stage2 analysed=\([0-9]*\).*/\1/p' <<<"$stage2_line")"
    [[ "$analysed" =~ ^[0-9]+$ ]] && ((analysed > 0)) || fail "run $run: stage 2 analysed no photos"

    # VmHWM after the real end of the scan (stage 2 included); a preview may still be rendering, which is part of the peak.
    pid="$("${ADB[@]}" shell pidof "$PKG" | tr -d '\r' | awk '{print $1}')"
    [ -n "$pid" ] || fail "run $run: app process is gone (crash?)"
    vmhwm="$("${ADB[@]}" shell "grep VmHWM /proc/$pid/status" | tr -d '\r' | awk '{print $2}')"
    [[ "$vmhwm" =~ ^[0-9]+$ ]] || fail "run $run: cannot read VmHWM"

    first="$(sed -n 's/.*gallery: first suggestions after \([0-9]*\) ms.*/\1/p' <<<"$logs" | head -n 1)"
    preview="$(sed -n 's/.*gallery: first preview after \([0-9]*\) ms.*/\1/p' <<<"$logs" | head -n 1)"
    scan="$(sed -n 's/.*gallery: scan done .* after \([0-9]*\) ms.*/\1/p' <<<"$done_line")"
    # The preview line can come after the scan line; give it a moment before reading it as missing.
    if [ -z "$preview" ]; then
        for _ in $(seq 1 10); do
            sleep 1
            preview="$("${ADB[@]}" logcat -d -s dimuli 2>/dev/null \
                | sed -n 's/.*gallery: first preview after \([0-9]*\) ms.*/\1/p' | head -n 1)"
            [ -z "$preview" ] || break
        done
    fi
    [[ "$first" =~ ^[0-9]+$ ]] || fail "run $run: no 'first suggestions' line"
    [[ "$preview" =~ ^[0-9]+$ ]] || fail "run $run: no 'first preview' line"
    [[ "$scan" =~ ^[0-9]+$ ]] || fail "run $run: cannot parse scan time"

    anr="no"
    if "${ADB[@]}" logcat -d 2>/dev/null | grep -q "ANR in $PKG"; then
        anr="yes"
    fi

    echo "RUN first_suggestions_ms=$first first_preview_ms=$preview scan_ms=$scan analysed=$analysed vmhwm_kb=$vmhwm anr=$anr"

    ((first < MAX_FIRST_MS)) || failures+=("run $run first suggestions $first ms >= $MAX_FIRST_MS")
    ((scan < MAX_SCAN_MS)) || failures+=("run $run scan $scan ms >= $MAX_SCAN_MS")
    # A run without working recognition would be fast and small, so it must not pass.
    grep -q 'recognition: ready' <<<"$logs" || failures+=("run $run no 'recognition: ready' line")
    unknown="$(sed -n 's/.*scan: stage2 .* unknown=\([0-9]*\).*/\1/p' <<<"$stage2_line")"
    if ! [[ "$unknown" =~ ^[0-9]+$ ]]; then
        failures+=("run $run no unknown= in the 'scan: stage2' line")
    elif ((unknown * 100 > analysed)); then
        failures+=("run $run unknown $unknown is more than 1 % of $analysed")
    fi
    ((vmhwm < MAX_VMHWM_KB)) || failures+=("run $run VmHWM $vmhwm kB >= $MAX_VMHWM_KB")
    [ "$anr" = "no" ] || failures+=("run $run ANR")
    [ -z "$KEEP" ] || measure_restart "$run"
done

if [ "${#failures[@]}" -gt 0 ]; then
    echo "D19 FAIL ${failures[*]}"
    exit 1
fi
echo "D19 OK"
