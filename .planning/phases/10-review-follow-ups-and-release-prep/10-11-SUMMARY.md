---
phase: 10-review-follow-ups-and-release-prep
plan: 11
subsystem: dimuli-app, android build, docs
tags: [review, fixes, gates, docs]
requires: [10-10]
provides: [10-REVIEW.md, review fixes, final gate run, Phase 10 design docs]
affects: [state::confirm_new_collage, state::apply_reloads, platform/android with_activity, build.gradle.kts signing, view::selection_images]
key-files:
  created:
    - .planning/phases/10-review-follow-ups-and-release-prep/10-11-SUMMARY.md
  modified:
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/src/view.rs
    - crates/dimuli-app/src/platform/android.rs
    - android/app/build.gradle.kts
    - docs/ARCHITECTURE.md
    - docs/PLAN.md
    - docs/CODING_GUIDELINES.md
requirements-completed: []
commits: 0
completed: 2026-12-13
---

# Phase 10 Plan 11: Review, fixes, final gates, docs - Summary

The code-reviewer found no critical issue; the two important findings and four notes are fixed, every gate is green on the final build (both ABIs), and the design docs describe Phase 10 as built (milestone 13 stays unticked).

## Review findings (10-REVIEW.md)

| Finding | Disposition |
|---|---|
| Wichtig 1: `confirm_new_collage` without open dialog | Fixed: `state.rs` guard (no-op unless the dialog is open); 5 tests now call `request_back` + `request_new_collage` first; new test `confirm_without_open_dialog_changes_nothing` |
| Wichtig 2: incomplete `keystore.properties` shadows complete env vars | Fixed: `build.gradle.kts` evaluates `fileSigning` and `envSigning` separately, first complete one wins; messages unchanged (no values) |
| Hinweis 1: selection model vs cell indices | Fixed: `view.rs` `debug_assert_eq!` in `selection_images` |
| Hinweis 6: JNI local frame 16 vs up to 38 refs | Fixed: `platform/android.rs` `LOCAL_FRAME_CAPACITY = 64` (usize, jni 0.22 signature) |
| Hinweis 7: stale filter job after `replace_preview` | Fixed: `state.rs` `apply_reloads` sets `neutral_seq = filter_seq` then bumps `filter_seq`; test `filter_result_started_before_a_preview_replacement_is_dropped` (first attempt set `neutral_seq` after the bump and hung the existing refilter test; corrected) |
| Hinweis 10: restart-notice tests before `use super::*;` | Fixed: moved below the imports in `state::tests`, `super::` paths shortened |
| Hinweis 2 (instant remove, no confirm) | Left for owner (UX trade-off, D-conform) |
| Hinweis 3 (`buildRust` inputs: toolchain/cargo-ndk version, `.cargo/config.toml`, wide `fileTree`) | Left for owner |
| Hinweis 4 (`storeFile` existence not checked early) | Left for owner (AGP fails in `validateSigningRelease`; seen once with a relative path) |
| Hinweis 5 (passwords in configuration-cache entry) | Left for owner (encrypted, acceptable) |
| Hinweis 8 (silent URI dedupe, no message) | Left for owner (UX) |
| Hinweis 9 | No finding |
| Hinweis 11 (CLAUDE.md lacks release commands) | Left for owner (CLAUDE.md is off limits) |

## Gradle re-verification

- No signing data: `assembleRelease` exit 1, message names the four `DIMULI_*` variables, `keystore.properties` and `docs/STORE_PLAN.md`, no `buildRust` task, no secret (`p10-11-nosign.txt`).
- Incomplete `keystore.properties` (only `storeFile=CHANGE_ME`) plus complete `DIMULI_*` variables with a fresh throwaway key (`android/build/test-signing/test-release-11.jks`, git-ignored, password not secret): `assembleRelease -PrustAbis=x86_64` exit 0, signed APK, test password absent from the log (`p10-11-release.txt`). The temporary properties file was removed. (The earlier 10-04 test key password was not recorded, hence a new throwaway key.)

## Gates

- fmt OK; clippy `--all-targets -D warnings` OK; `cargo test --workspace`: collage-core 152, dimuli-app 329 (was 327), 0 failed
- Android clippy (x86_64, platform 33) OK
- `scripts/update-licenses.sh --check`: up to date; Cargo manifests, lock file, root Gradle files and wrapper identical to f1e5051
- `assembleDebug` both ABIs OK; `check-apk.sh`: `APK CHECK OK` (`p10-11-check-apk.txt`); `smoke.sh -u -s emulator-5554`: `SMOKE OK emulator-5554` (`p10-11-smoke-5554.txt`)
- Device 8200fcc9 not in `adb devices`: device smoke not run. The current both-ABI debug APK is the build output.

## Docs

- `ARCHITECTURE.md`: module rows (state, images, view, controller), `forget_images` comment, Android cache `img-<n>` with `forgetPicked`, share file `dimuli-<millis>.jpg`, start overview with the dialog stacking, lifecycle flag, back keeps everything, fail-safe start (ANDR-09), new section Release-Build, FILT-07, preview budget on add with VmHWM 649 296 kB, TalkBack deferred. Stale share name and old back-with-confirm sentence gone.
- `PLAN.md`: Verifikation line "Auswahl bearbeiten im Emulator ..."; milestone 13 text already matched, still unticked.
- `CODING_GUIDELINES.md` section 5: Kotlin delete rule and `jni-bridge.keep` public-method rule.
- `CLAUDE.md` and `.claude/agents` unchanged.

## Deviations from Plan

1. The 10-10 emulator flow (remove, add, Neue Collage, memory) was not re-run: the fixes do not change the normal flow (the dialog always opens before confirming; the larger JNI frame and the filter seq change are internal). Unit tests and the smoke cover them; the owner's 10-13 run will exercise the flow on the final build.
2. A new throwaway signing key was generated (see above).

## Self-Check: PASSED

Code by rust-coder (this agent); no commit.
