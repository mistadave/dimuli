---
phase: 09-filters-and-adjustments
plan: 10
subsystem: review-and-docs
tags: [code-review, gates, docs, architecture]
requires: [09-09]
provides: [09-REVIEW.md with all warnings fixed; green gates on the reviewed build; design docs describe filters as built]
affects: [09-11]
key-files:
  created:
    - .planning/phases/09-filters-and-adjustments/09-REVIEW.md
  modified:
    - crates/dimuli-app/src/images.rs
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/ui/value-slider.slint
    - crates/dimuli-app/ui/slider-row.slint
    - crates/dimuli-app/ui/filter-panel.slint
    - crates/dimuli-app/ui/choice-row.slint
    - crates/dimuli-app/ui/compare-button.slint
    - crates/dimuli-app/ui/texts.slint
    - crates/dimuli-app/ui/theme.slint
    - docs/ARCHITECTURE.md
    - docs/PLAN.md
    - docs/CODING_GUIDELINES.md
decisions:
  - "Double tap on a slider is detected in ValueSlider itself and is opt-in (reset-on-double-tap), because TouchArea.double-clicked never fires on Android touch"
  - "Compact buttons keep a 36 px visual with a 48 px touch area"
  - "Milestone 12 stays unticked until the owner check in 09-11"
metrics:
  duration: ~1 h (review, fixes, gates, docs)
  completed: 2026-12-12
status: complete
actuals:
  tokens: 40000
  tasks: 2
  commits: 0
plan_head_before: e118856b6d849764c5dfbb4844fb9493cd65b631
plan_head_after: e118856b6d849764c5dfbb4844fb9493cd65b631
---

# Phase 9 Plan 10: Code review, gates and design docs Summary

The code-reviewer found 0 critical issues, 3 warnings and 5 notes in the Phase 9 changes. All warnings and the local notes were fixed by rust-coder, every gate is green on the final build, and `docs/ARCHITECTURE.md`, `docs/PLAN.md` and `docs/CODING_GUIDELINES.md` now describe filters as built. Nothing was committed (`commits: 0`, project rule: no commit without an explicit request from the owner); the fixes and docs sit in the working tree. Milestone 12 is not ticked.

## Task 1 - Review and gates (done by the orchestrator)

The review report is saved verbatim in `09-REVIEW.md`: 0 critical, 3 warnings, 5 notes.

Before the review, the 09-09 double-tap defect was fixed: `value-slider.slint` detects the double tap in `pointer-event` via `animation-tick()`, because Slint's `double-clicked` never fires on Android touch.

| # | Finding | Disposition |
|---|---------|-------------|
| W1 | Double-tap detection in `value-slider.slint` also hit sliders that must emit on every down | Fixed: opt-in `reset-on-double-tap` (only the filter sliders; style panel and settings unchanged); thresholds `Theme.double-tap-time` 500 ms and `Theme.double-tap-slop` 10 px |
| W2 | `images.rs next_to_filter` always picked the first unfiltered image, so a long drag refreshed only the first image | Fixed: picks the image with the smallest `filtered_seq` (round robin); test `filter_job_round_robin_during_continuous_drag` |
| W3 | Compare button and "Stil / Filter" toggle (36 px) below the 48 px touch target | Fixed: 36 px visual, 48 px touch area (layout +12 px per row) |
| N1 | `Custom` was set although nothing changed (double tap on a neutral slider under "Original") | Fixed: only a real change selects `Custom`; test `resetting_a_neutral_slider_keeps_the_filter_choice` |
| N2 | `texts.slint` comment above the wrong list | Fixed (moved) |
| N3 | Magic number `64px` in `compare-button.slint` | Fixed: `Theme.compare-button-min-width` |
| N4 | `preset_thumbnails` copy loop | Fixed: `copy_from_slice` with a length guard |
| N5 | Memory with filter (source plus filtered preview per image) | Documented in `ARCHITECTURE.md` (limits section) |
| N6 | `begin_filter` allocates the `order` Vec per update | Accepted, harmless (gesture moves do not reach it) |

Gates after the fixes, all green: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace` (144 + 253 passed), Android clippy (`cargo ndk -t x86_64`), full both-ABI `assembleDebug`, `APK CHECK OK` (`android/build/smoke/p9-10-check-apk.txt`), `SMOKE OK emulator-5554` (`p9-10-smoke-5554.txt`). Device 8200fcc9 was not attached, so the device smoke was skipped (the plan makes it conditional).

Emulator re-check after the fixes (2 photos): a double tap on neutral "Helligkeit" under Original keeps "Original"; two taps 1.5 s apart keep the thumb; a double tap returns it to the centre; no panic.

## Task 2 - Design docs as built (executor)

Changed only what Phase 9 made untrue or added; German prose in each document's style.

- `docs/ARCHITECTURE.md`
  - Overview box names "Filter"; Leitentscheidung 4 is now "Eine Zuschnitt- und eine Filterfunktion" (`apply_adjustments`, filter after resizing, no preset-specific pixel code).
  - collage-core table: new `filter` row (`Adjustments`, `FilterSlider`, 8 `Preset`s as slider values, `FilterLuts`, `apply_adjustments`, `detail_px_for_crop`); `render` row: cells are filtered before blending, the background never.
  - Data model: `adjustments` in `Collage`, `adjustments()`/`set_adjustments()`, signature of `apply_adjustments` with a comment.
  - dimuli-app table: `state.rs` (`filter_choice`, `filter_intensity`, `comparing`, `filter_seq`, filter/thumbnail transitions), `images.rs` (unfiltered `source`, `filtered`/`filtered_seq`, `filter_preview`, `preset_thumbnails`, `next_to_filter`), `controller.rs` (threads `filter` and `thumbnails` after every `update`), `view.rs` (filtered or unfiltered cell image, filter models).
  - Editor screen: "Stil | Filter" toggle and filter panel (presets with thumbnails, intensity, 9 sliders, "Vorher").
  - New flow paragraph **Filtern** (one job in flight, round robin, stale/neutral/unknown results dropped, gestures never start a job, thumbnail job, export per cell with `detail_px_for_crop`, accepted clamp-to-edge difference, no persistence).
  - New subsection **Filter-Regler und Touch-Ziele**: own double-tap detection in `ValueSlider` (why: `double-clicked` does not fire on Android touch; `Theme.double-tap-time` 500 ms / `Theme.double-tap-slop` 10 px; `gesture-reset`; opt-in `reset-on-double-tap`, only the 9 filter sliders) and the 36 px visual / 48 px touch area pattern (`ChoiceRow.button-height`, `CompareButton`).
  - Limits: new rows `DETAIL_SIGMA_REL` (0.005, owner-confirmed in 09-08), `SLIDER_MAX` (100), `PRESET_THUMB_PX` (168); a memory paragraph with the 09-09 figures.
  - "Bewusst nicht in v1": "Filter" removed; Vignette, per-image filters and a default filter in settings listed as not built.
- `docs/PLAN.md`: milestone 12 text matches the build (final preset names, panel, live preview, before/after, no persistence, owner-tuned values, emulator figures, finger check still open), still unticked; Verifikation gets the line `Filter mit 9 und 36 Fotos im Emulator (Live-Regler, Vorher/Nachher, Doppeltipp, Speicher), Gerät mit dem Finger.`
- `docs/CODING_GUIDELINES.md` section 3 "Performance und Speicher": filtered previews exist only while a filter is active; the unfiltered preview stays the only source; one image is filtered per background job.
- `CLAUDE.md` unchanged.

Memory figures used (from 09-09): `VmHWM` 615316 kB with 9 photos ("Dramatisch"), 586804 kB with 36 photos ("Lebendig" plus a 3 s drag), against 485932 kB for 25 photos without a filter in Phase 8 (+100 to +115 MB); filter convergence 2.4 s and 3.4 s; export of 36 photos about 40 s.

### Verify results (Task 2)

| Check | Result |
|-------|--------|
| `apply_adjustments`, `DETAIL_SIGMA_REL`, `begin_filter` each at least once in ARCHITECTURE.md | PASS |
| `^| .filter. |` row in the module table | PASS |
| `Text/Sticker, Filter,` no longer present | PASS |
| `Filter mit 9 und 36 Fotos im Emulator` in PLAN.md, `Gefilterte Vorschauen` in CODING_GUIDELINES.md | PASS |
| No `- [x] 12.` in PLAN.md and `git diff --quiet e674295 -- CLAUDE.md` | PASS |

## Deviations from Plan

None - Task 2 executed as written; additions beyond the plan's list are the documentation of the double-tap handling and the 36/48 px touch pattern, which the orchestrator requested after the review.

## Known Stubs

None.

## Threat Flags

None.

## Self-Check: PASSED

`09-REVIEW.md`, `docs/ARCHITECTURE.md`, `docs/PLAN.md` and `docs/CODING_GUIDELINES.md` exist and contain the described changes (the five verify commands above pass); no commit was made, so there is no hash to check (HEAD unchanged at e118856). STATE.md and ROADMAP.md were deliberately not updated and milestone 12 was not ticked, as instructed.
