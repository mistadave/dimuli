---
phase: 10-review-follow-ups-and-release-prep
plan: 04
subsystem: android-build
tags: [release, signing, r8, jni, keep-rules, buildRust]
requires: []
provides: [signed R8 release build, fail-fast signing check, incremental buildRust, fail-safe android_main, smoke.sh -u]
affects: [android/app/build.gradle.kts, platform/android.rs, docs/STORE_PLAN.md]
key-files:
  created:
    - android/app/src/main/keepRules/jni-bridge.keep
    - android/keystore.properties.example
  modified:
    - crates/dimuli-app/src/platform/android.rs
    - android/app/build.gradle.kts
    - android/scripts/smoke.sh
    - .gitignore
    - docs/STORE_PLAN.md
    - README.md
requirements-completed: [REL-01, REL-02, REL-03, ANDR-09]
commits: 0
completed: 2026-12-13
---

# Phase 10 Plan 04: Signed R8 release build and fail-safe start - Summary

Release builds are signed (properties file or DIMULI_* variables), R8-shrunk, not debuggable, and stop early without signing data; `buildRust` is incremental; `android_main` finishes the activity if Slint or the JNI registration fails.

## What was built

- `android.rs`: `AndroidPlatform` is created first; `slint::android::init` error, `register_natives` error and `UI failed` log and call `close_app()` (the first two return). Doc comment describes the fail-safe start.
- `build.gradle.kts`: `releaseSigning` provider (file, else env; present only when all four values are non-empty), `signingConfigs.release`, `optimization { enable = true }`, `isDebuggable = false`, `requireReleaseSigning` (before `preReleaseBuild`, `buildRust` mustRunAfter; message names keys/variables only), `buildRust` inputs (`rustSources`, ABIs, NDK) and output dir.
- `jni-bridge.keep`: keeps `MainActivity` public and private native methods. `keystore.properties.example` (placeholders), `.gitignore` entry `/android/keystore.properties`.
- `smoke.sh -u`: uninstall before install.
- `docs/STORE_PLAN.md` S2 and `README.md` "Release-Build (signiert)" (German): keytool command, properties/variables, release commands, mapping.txt archiving.

## jni exception finding

A failed JNI call leaves its Java exception pending, but `with_activity` uses `JavaVM::attach_current_thread`, whose default policy (`PreReThrowPostCatch`) catches (clears) a pending exception on exit (jni 0.22.4 `vm/java_vm.rs`, `detach_impl` with `exception_catch`). So the following `close_app` call is legal and no extra code was needed in `with_activity`. Proven at run time: no `JNI DETECTED ERROR` in the keep-less run.

## Verification

- Tracer (no keep rule): logcat `cannot register native methods: No such method ... nativeBackPressed()V`, no `JNI DETECTED ERROR`, launcher is top resumed activity (app closed cleanly).
- With keep rule: `assembleRelease` BUILD SUCCESSFUL (first x86_64 release build 51 s incl. network/lint, both ABIs 26 s); check-apk `APK CHECK OK`; apksigner `CN=dimuli test`; no `application-debuggable`; `SMOKE OK emulator-5554`; no test password in build output.
- nosign / partial (only DIMULI_STORE_FILE): exit 1, message names `DIMULI_STORE_FILE` and docs/STORE_PLAN.md, no `buildRust` task line.
- Incremental: second `assembleDebug` `buildRust UP-TO-DATE`; probe file under `crates/` reran it; probe removed.
- AAB (`bundleRelease`) certificate `CN=dimuli test`; all 13 bridge members present in the release dex.
- `smoke.sh -u` with the debug APK: `SMOKE OK emulator-5554`. Emulator-5554 ends with the debug APK installed.
- `git check-ignore android/keystore.properties` OK; no tracked file contains the test password.
- fmt OK, clippy `--all-targets -D warnings` OK, `cargo test --workspace` 152 + 283 passed, 0 failed; Android clippy OK.
- Evidence under `android/build/smoke/p10-04-*` (git-ignored); throwaway key `android/build/test-signing/test-release.jks`.

## Deviations from Plan

- No change to `with_activity` (exception already cleared by `attach_current_thread`, see finding).
- The keep rule file was created before the tracer run and moved aside for the keep-less build, then restored (same effect as creating it afterwards).
- Signing data is read at configuration time into a nullable map (`signingData`) instead of `Provider.isPresent`, so incomplete data (not only absent) counts as missing.

## Left for the owner

Create the real upload key and `android/keystore.properties` (plan 10-12), see docs/STORE_PLAN.md S2.

Code by rust-coder. No commit.

## Self-Check: PASSED
