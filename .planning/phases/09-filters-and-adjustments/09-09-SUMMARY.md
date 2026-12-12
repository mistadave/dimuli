---
phase: 09-filters-and-adjustments
plan: 09
subsystem: android-verification
tags: [emulator, filters, memory, anr, smoke]
requires: [09-08]
provides: [emulator evidence for FILT-04 and FILT-06 with 9 and 36 photos; double-tap defect on touch]
affects: [09-10, 09-11]
status: complete-with-defect
key-files:
  created: []
  modified: []
decisions: []
metrics:
  duration: ~25 min
  completed: 2026-12-12
actuals:
  tokens: 0
  tasks: 2
  commits: 0
plan_head_before: e118856b6d849764c5dfbb4844fb9493cd65b631
plan_head_after: e118856b6d849764c5dfbb4844fb9493cd65b631
---

# Phase 9 Plan 09: Emulator verification of the live filter (9 and 36 photos) Summary

On dimuli_api36 (emulator-5554) the filter with 9 and 36 real-sized 12 MP photos converges in 2.4-3.4 s, compares, exports and survives a 3 s live slider drag without ANR and with peak memory about 590-615 MB (gate 1 GiB). All automated gates pass. One functional defect was found: the double tap on a slider does not reset it when injected as touch (see Defects).

No source file was changed and nothing was committed (evidence is gitignored under `android/build/smoke/`).

## Automated gates

| Gate | Result |
|------|--------|
| T1 smoke (`SMOKE OK emulator-5554`) | PASS |
| T1 9-photo log (picked 9 / collage ready 9 / filtered previews ready 9 / saved to gallery true, no panic, crash buffer empty) | PASS |
| T1 consecutive screenshots differ (panel, filtered, compare, released, reset) | PASS |
| T1 VmHWM < 1 GiB | PASS (615316 kB) |
| T2 36-photo log (picked 36, collage ready 36, 2 x filtered previews ready 36, saved true, no panic, crash buffer empty) | PASS |
| T2 no ANR for dimuli | PASS (`p9-09-36-anr.txt` empty) |
| T2 screenshots differ, mid-drag screenshot present | PASS |
| T2 VmHWM < 1 GiB | PASS (586804 kB) |

The "reset" screenshot gate is satisfied only because the label changed to "Benutzerdefiniert" (first tap of the double tap moved the slider); the slider itself was not reset (Defect 1).

## Memory and timing

Host-measured seconds (poll interval 0.5 s). Phase 8 baseline: 12-25 photos without filter, VmHWM 485932 kB, VmRSS about 394 MB; 9 photos without filter about 500 MB (plan text).

| Scenario | VmHWM (kB) | VmRSS (kB) | Load (Done -> collage ready) s | Filter convergence s | Export s |
|----------|-----------|-----------|-------------------------------|----------------------|----------|
| 9 photos, "Dramatisch" (with clarity), compare, save | 615316 | 509636 | 13.6 | 2.4 | 14.8 |
| 36 photos, "Lebendig" then 3 s Sättigung drag, save | 586804 | 503284 | 33.2 | 3.4 (preset); 3.3 after drag end | 39.9 |
| Phase 8 baseline, 25 photos, no filter | 485932 | 396500 | 28.1-28.3 | - | 25.3-25.6 |

Memory with an active filter: +about 115 MB VmHWM over the Phase 8 figure with 9 photos, +about 100 MB with 36 photos; inside the research budget (+115-160 MB) and far below 1 GiB. Export with 36 photos takes about 40 s (25 photos without filter: 25 s).

## Research assumptions

- A4 (Android 1.5-3x slower than host): not compared against host figures here. Absolute emulator convergence is 2.4 s (9 photos) and 3.4 s (36 photos), the UI stays responsive, and no ANR occurs, so no row-parallel colour pass is needed on the emulator. The owner judges the lag on the device in 09-11. Treated as confirmed as acceptable, not as measured ratio.
- A5 (compare re-copy 30-60 ms on the UI thread): not measured precisely. Pressing and holding "Vorher" showed the original photos within the 1 s wait and releasing restored the filter; no hitch, ANR or crash was observed. Not refuted; exact cost unmeasured.
- Pitfall 6 (memory with filtered previews): confirmed within budget (see table).

## Deviations from Plan

### Auto-fixed Issues

None (no code change).

### Executor workarounds (not code)

**1. [Rule 3 - Blocking] First asset push after emulator boot failed**
- Pushes to `/sdcard/Pictures` failed with "Operation not permitted" / "Bad address" (storage not ready); the 17 missing files and the stale p6/p8 removal were redone, then `scan_volume` and picker force-stop.
- The first 9-photo run was a dry run (logcat was cleared mid-run, losing the pick lines); the whole 9-photo flow was repeated from a clean log. Only the second run is the evidence.
- Picker expanded by a touch swipe on its handle (allowed); 36 photos selected by uiautomator-driven taps and picker swipes.
- The exported 9-photo collage was deleted from the emulator's `/sdcard/Pictures/dimuli` after being pulled to `p9-09-9-export.jpg`, so the 36 newest picker items are the p9 photos. The 36-photo export (`saved to gallery: true`) remains on the emulator.
- Presets beyond "Vintage" ("Dramatisch") need three horizontal touch swipes on the preset strip; the Sättigung slider needs one vertical touch swipe on the panel (started on a label, not a slider).

## Defects

### Defect 1 - double tap on a slider does not reset it on Android touch (FILT-06 / D-11)

- **Step:** Task 1 step 6, then repeated with variants.
- **Expected (plan):** double tap on the "Helligkeit" thumb resets it to the centre; label stays "Benutzerdefiniert".
- **Observed:** the label changes to "Benutzerdefiniert" (first tap emits a value) but the thumb stays where it was; `p9-09-9-reset.png` shows the thumb at the Dramatisch position (about -5), not at the centre. Repeated on a slider dragged to about 70 % (taps 70 ms apart, `input tap; input tap`): no reset. Also tried taps with `sleep 0.1`, two 30 ms `input swipe x y x y`, and two concurrent `input tap`: no reset in any variant. Tap spacing was measured at about 70 ms, well within Slint's 500 ms interval.
- **Evidence:** `android/build/smoke/p9-09-9-reset.png`, `p9-09-9-released.png`; the host test `filter_slider_reset_sets_one_slider_to_neutral` in `state.rs` covers the Rust side, so the callback chain `ValueSlider.reset -> SliderRow.reset -> Backend.filter-slider-reset -> controller.on_filter_slider_reset` is not reached by the injected touch.
- **Probable cause (read from i-slint-core 1.18.1, not verified by a fix):** on touch, `TouchEventState::process_ended` emits `Released` followed by `MouseEvent::Exit`. `WindowInner::process_mouse_input` then sees the top item change (`last_top_item != top_item_including_delayed`, window.rs ~l.1087) and calls `click_state.reset()`, so the second press restarts at `click_count = 0` and `TouchArea.double-clicked` (needs `click_count % 2 == 1`) never fires. `double-clicked` therefore appears not to work for touch input in this Slint version unless the Exit is delayed. `value-slider.slint` relies on exactly that callback.
- **Not fixed here:** code changes go through `rust-coder`; left for gap closure. Candidate fixes: detect the double tap in `value-slider.slint` itself (timestamp of the last `PointerEventKind.down` plus position tolerance, e.g. using the Slint animation tick / a `Timer`), or provide an alternative reset affordance. The owner should confirm on the real phone in 09-11 (the real finger may behave the same).

No other defects: no panic, no crash-buffer entry, no ANR, no failed copy.

## Evidence (gitignored, `android/build/smoke/`)

`p9-09-smoke-5554.txt`, `p9-09-9-{editor,panel,filtered,compare,released,reset,saved}.png`, `p9-09-9-export.jpg` (3000x3000), `p9-09-9-logcat.txt`, `p9-09-9-crash.txt`, `p9-09-mem-9.txt`, `p9-09-36-{editor,filtered,dragging,after-drag,saved}.png`, `p9-09-36-logcat.txt`, `p9-09-36-crash.txt`, `p9-09-36-anr.txt`, `p9-09-mem-36.txt`, `p9-09-times.txt`.

Note: `p9-09-36-logcat.txt` also contains an earlier `picked images: 0, failed copies: 0` (a cancelled picker visit before the real 36-photo pick); harmless.

Owner human-checks (compare, filtered looks, export vs preview, drag feel) are deferred to 09-11 as planned. The emulator was left running with the 36-photo editor open.

## Known Stubs

None.

## Threat Flags

None.

## Self-Check: PASSED

All named evidence files exist under `android/build/smoke/`; no source change; no commit made (`commits: 0`, HEAD unchanged at e118856).

## Defect fix (after the run, by the orchestrator via rust-coder)

- **Fix:** `crates/dimuli-app/ui/value-slider.slint` now detects the double tap itself in `pointer-event` (two left-button downs < 500 ms apart via `animation-tick()`, < 10 px apart) instead of `TouchArea.double-clicked`; `gesture-reset` suppresses `moved` emits for the rest of the reset gesture. `double-clicked` handler removed.
- **Re-check on emulator-5554 (2 photos, "Helligkeit"):** two taps 1.5 s apart at the same point keep the thumb right of centre (`p9-09-fix-slow-taps.png`); `input tap x y; input tap x y` returns the thumb to the centre and disables "Vorher" (`p9-09-fix-double-tap.png`). No panic in logcat.
- fmt, clippy, cargo test (host) pass. Real-finger double tap remains an owner check in 09-11.
