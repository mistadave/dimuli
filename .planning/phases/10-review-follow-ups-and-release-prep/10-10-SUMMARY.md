---
phase: 10-review-follow-ups-and-release-prep
plan: 10
subsystem: verification
tags: [emulator, selection, restart-notice, preview-budget, release, r8]
requires: [10-04, 10-08, 10-09]
provides: [emulator proof of SEL-01..06, FILT-07, POLI-03, REL-02 on API 33, 36, 37]
key-files:
  created: []
  modified:
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/ui/start-screen.slint
requirements-completed: [SEL-01, SEL-02, SEL-03, SEL-04, SEL-05, SEL-06, FILT-07, POLI-03, REL-02]
commits: 0
duration: two sessions (first run paused by the owner, resumed)
completed: 2026-12-13
---

# Phase 10 Plan 10: Emulator proof of selection, restart notice, preview budget and release build - Summary

The selection flow (keep, remove, append with URI dedupe, new collage), the restart notice, the 9 + 27 preview budget (VmHWM 649 296 kB) and the R8 release APK (test key, 14 bridge members, save, share, forget) all pass on the emulators; no defect was found in Phase 10 code.

## Results

### Task 1: API 36, debug APK (evidence `android/build/smoke/p10-10-*`)

| Check | Result | Evidence |
|-------|--------|----------|
| `SMOKE OK emulator-5554` | PASS | `p10-10-smoke.txt` |
| pick 3 -> `collage ready: 3 images` | PASS | `p10-10-flow-logcat.txt` |
| remove middle thumbnail -> `forgot 1 cached images` | PASS | flow-logcat, `p10-10-overview-2.png` |
| add p9-01..05 with 01 and 03 already selected -> `skipped 2 images that are already selected`, `images added: 3 new`, `collage ready: 5 images`, editor keeps Warm and 4:5 | PASS | flow-logcat, `p10-10-editor-5.png` (4:5 canvas visible; Warm is not readable from that shot, so it was re-checked in a fresh debug run: Filter panel shows Warm selected after an add, `p10-10-rel-dbg-warm4-panel.png`) |
| Neue Collage -> `forgot 5 cached images` | PASS | flow-logcat, `p10-10-new-dialog.png` |
| cache listings after pick / remove / add / new collage = 3 / 2 / 5 / 0 | PASS | `p10-10-ls.txt` |
| restart: process killed with a retained selection, relaunch logs `collage lost on restart: true`, notice banner shown | PASS | `p10-10-restart-logcat.txt`, `p10-10-restart.png` |
| 9 + 27 photos with Warm: `collage ready: 36 images`, `previews shrunk for the new count: 9` | PASS | flow-logcat, `p10-10-editor-36.png`, `p10-10-overview-36.png` ("Bilder hinzufügen" disabled) |
| VmHWM < 1 GiB | PASS: VmHWM 649 296 kB, VmRSS 503 356 kB | `p10-10-mem-36.txt` |
| crash buffer without RustPanic / FATAL EXCEPTION | PASS (empty) | `p10-10-crash.txt` |
| FILT-07 (slider double tap shows Original), POLI-03 (share dialog buttons padded) | PASS by screenshot | `p10-10-filt07.png`, `p10-10-share-dialog.png` |

Memory next to Phase 9 (09-09): 9 photos Phase 9 615 316 kB; 36 photos Phase 9 586 804 kB (fresh process, one 36-photo pick). Now 9 + 27 in one process with the shrink: 649 296 kB, about 62 MB above the Phase 9 36-photo run (peak includes the 9 full-size previews before they were shrunk) and 399 MB below the 1 GiB limit.

### Task 2: matrix and release

Matrix (`p10-10-matrix.txt`; per-API log, crash and screenshots `p10-10-matrix-<api>-*`, smoke `p10-10-smoke-33.txt`, `p10-10-smoke-37.txt`):

```text
API 33: smoke OK, flow OK, cache after new collage 0
API 37: smoke OK, flow OK, cache after new collage 0
```

Flow per API: pick 3, Zurück, remove one (`forgot 1`), add one (`collage ready: 3 images` twice, cache 3), Zurück, Neue Collage, Verwerfen (`forgot 3`, cache 0); crash buffers empty.

Release (test key `android/build/test-signing/test-release.jks`, both ABIs):

| Check | Result | Evidence |
|-------|--------|----------|
| `assembleRelease` | exit 0 | `p10-10-release-build.txt` |
| `check-apk.sh` on the release APK | `APK CHECK OK` | `p10-10-check-apk-release.txt` |
| all 14 bridge members in the release dex (incl. `forgetPicked`) | PASS | `p10-10-release-dex.txt` |
| smoke of the release APK | `SMOKE OK emulator-5554` | `p10-10-smoke-release.txt` |
| release flow on API 36: pick 3, save (`saved to gallery: true`), Teilen (saved file shared directly, `share sheet opened: true`, chooser closed with back), Zurück, remove (`forgot 1`), edit, Zurück, Neue Collage (`forgot 2`) | PASS, no `cannot register native methods`, `NoSuchMethodError`, RustPanic or FATAL EXCEPTION | `p10-10-release-logcat.txt` (includes crash buffer), `p10-10-rel-*.png` |
| debug APK installed again on dimuli_api36 | `SMOKE OK emulator-5554`, package debuggable | `p10-10-smoke-debug-final.txt` |

### Gates

fmt ok, `cargo clippy --workspace --all-targets -D warnings` ok, `cargo test --workspace`: collage-core 152, dimuli-app 327, 0 failed; Android clippy (x86_64) ok.

## Deviations / fixes

1. **Mid-run change by the stopped first run (not part of the plan).** After 10-09 had finished, the first run edited `crates/dimuli-app/ui/start-screen.slint` (17:18) and `crates/dimuli-app/src/state.rs` (17:23). With all Phase 10 work uncommitted there is no baseline diff, so the exact edit could not be recovered. Reading the code against the 10-06..10-09 summaries and the screenshots, the slint edit is the start-screen overview layout: the layout alignment is `stretch` with a collage (`center` otherwise), the grid has `vertical-stretch: 1` and `min-height: Theme.selection-thumb`, and the three buttons `vertical-stretch: 0`, so the grid fills the free height and the buttons stay at the bottom (`p10-10-overview-3.png`, `-36.png` show this working). The state.rs edit most likely belongs to the restart notice: `show_restart_notice` (logs the error and shows `texts::RESTARTED` as a persistent `MessageKind::Error`) plus the two tests `restart_notice_is_a_persistent_error_on_the_start_screen` and `restart_notice_is_not_hidden_by_the_success_timer` at the top of `state::tests` (only `Success` messages expire). This is stated as an inference, not proven. Its behaviour is proven on the emulator (`p10-10-restart.png`: notice shown, `collage lost on restart: true`) and by the passing tests; I changed nothing in it. The two tests sit before `use super::*` in the test module, which compiles but is unusual placement.
2. No code fix was needed in this run.
3. Environment: the first boot of dimuli_api33 and dimuli_api37 showed a "System UI isn't responding" dialog (host under load) and smoke failed with "back did not close the app". A cold boot (`-no-snapshot`) or waiting fixed it; not an app defect. Smoke was then repeated and passed.
4. Layout differences between API levels for the scripted taps: API 33 has no top inset (thumbnail badge 69 px higher); API 37 uses a different photo picker (bottom sheet, "Done" button, banner), so the tiles and the confirm button were located by `uiautomator dump`. No app impact.
5. Extra evidence files beyond the plan list: `p10-10-smoke-33.txt`, `-37.txt`, `-smoke-debug-final.txt`, `p10-10-matrix-<api>-*`, `p10-10-rel-*.png`, `p10-10-release-build.txt`.

## Left for the owner

- Human look at the screenshots listed in the plan (`p10-10-filt07.png`, `-share-dialog.png`, `-overview-3.png`, `-overview-2.png`, `-editor-2.png`, `-editor-5.png`, `-new-dialog.png`, `-restart.png`, `-overview-36.png`); I viewed `filt07`, `share-dialog`, `overview-3`, `overview-36`, `restart`, `new-dialog` and the release screens, not every image in detail.
- dimuli_api36 is running with the debug APK installed.

## Self-Check: PASSED

Nothing committed. Throwaway test key only.
