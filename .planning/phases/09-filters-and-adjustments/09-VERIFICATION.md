---
phase: 09-filters-and-adjustments
verified: 2026-12-12T00:00:00Z
status: passed
score: 5/5 roadmap success criteria verified (6/6 requirements FILT-01..06 satisfied)
covered_files:
  - ".planning/phases/09-filters-and-adjustments/09-01-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-01-SUMMARY.md"
  - ".planning/phases/09-filters-and-adjustments/09-02-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-02-SUMMARY.md"
  - ".planning/phases/09-filters-and-adjustments/09-03-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-03-SUMMARY.md"
  - ".planning/phases/09-filters-and-adjustments/09-04-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-04-SUMMARY.md"
  - ".planning/phases/09-filters-and-adjustments/09-05-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-05-SUMMARY.md"
  - ".planning/phases/09-filters-and-adjustments/09-06-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-06-SUMMARY.md"
  - ".planning/phases/09-filters-and-adjustments/09-07-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-07-SUMMARY.md"
  - ".planning/phases/09-filters-and-adjustments/09-08-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-08-SUMMARY.md"
  - ".planning/phases/09-filters-and-adjustments/09-09-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-09-SUMMARY.md"
  - ".planning/phases/09-filters-and-adjustments/09-10-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-10-SUMMARY.md"
  - ".planning/phases/09-filters-and-adjustments/09-11-PLAN.md"
  - ".planning/phases/09-filters-and-adjustments/09-11-SUMMARY.md"
  - "crates/collage-core/src/filter.rs"
  - "crates/collage-core/src/render.rs"
  - "crates/dimuli-app/src/images.rs"
  - "crates/dimuli-app/src/state.rs"
  - "crates/dimuli-app/ui/filter-panel.slint"
  - "crates/dimuli-app/ui/value-slider.slint"
covered_digest: "v4:sha256:efa194c261522263a15c4b961d153be713f93134eff0bbbb57252a507b574c8e"
behavior_unverified: 0
overrides_applied: 0
accepted_residual_risk:
  - risk: "Real-finger double tap on a slider (SC 5, FILT-06) was not tested on a physical phone"
    basis: "Owner approved the end-of-phase check on 2026-12-12 knowing the phone was not attached. Touch-injected double tap verified on emulator-5554 (p9-09-fix-double-tap.png, p9-09-fix-slow-taps.png, p9-10 re-check)."
gaps: []
---

# Phase 9: Filters and Adjustments Verification Report

**Phase Goal:** Users can apply filter presets and fine-tune adjustments to the collage; preview and exported JPEG show the same result.
**Verified:** 2026-12-12 (working tree: commit e118856 plus uncommitted 09-09/09-10/09-11 changes)
**Status:** passed
**Re-verification:** No, initial verification

## Goal Achievement

### Observable Truths (ROADMAP success criteria)

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | "Stil / Filter" toggle, 8 preset thumbnails from the first image, "Staerke" 0-100 %, 9 sliders; slider move shows "Benutzerdefiniert" and greys out Staerke; "Original" resets; double tap resets one slider; portrait and landscape | VERIFIED | `editor-screen.slint` has the toggle (`ChoiceRow` Stil/Filter) and both layouts (portrait Flickable capped by `filter-panel-max-height`, landscape side panel). `filter-panel.slint` shows preset name or `Texts.custom-filter`, `PresetBar`, intensity `SliderRow` (`enabled: Backend.filter-intensity-enabled`), 9 `SliderRow`s with `reset-on-double-tap: true`. `view.rs:538-549`: `active_preset` is -1 for `Custom`, intensity enabled only for a preset other than Original. `state.rs`: `select_filter_preset` (Original gives neutral adjustments), `set_filter_slider` / `reset_filter_slider` set `Custom` only on a real change. 9 sliders and 8 presets in `filter.rs` (`FilterSlider::ALL`, `Preset::ALL`). Texts only in `texts.slint`. Thumbnails: `images::preset_thumbnails` from `thumbnail_source` (first image), job in `controller.rs` thread "thumbnails". Tests: `filter_preset_*`, `filter_slider_change_switches_to_custom`, `filter_original_resets_everything`, `filter_slider_reset_sets_one_slider_to_neutral`, `resetting_a_neutral_slider_keeps_the_filter_choice` all pass. |
| 2 | Preview follows slider drag live without freezing UI (off UI thread, newest wins); "Vorher" shows unfiltered collage | VERIFIED | `controller.rs` `schedule_filter`: one named thread "filter" per job, `catch_unwind`, result posted back; `begin_filter` refuses while `filter_in_flight`; `finish_filter` drops stale/neutral/unknown results; `next_to_filter` picks smallest `filtered_seq` (round robin, review W2 fixed). Tests `filter_job_one_in_flight_and_newest_values_win`, `filter_job_round_robin_during_continuous_drag`, `filter_job_drops_stale_and_unknown_results`, `filter_compare_shows_unfiltered_previews` pass. `compare-button.slint` sends `compare-changed(true/false)` on down/up/cancel; `view.rs:282` `stored.shown(comparing)`. Emulator: 36-photo 3 s drag, no ANR (`p9-09-36-anr.txt` empty), convergence 2.4-3.4 s. |
| 3 | Export shows the same filter as the preview, Klarheit at any zoom (image-relative radius); background/spacing/padding keep colour; neutral filter exports exactly as before | VERIFIED | `render.rs:94-113`: LUTs built only when `!is_neutral()`, `apply_adjustments` runs per cell before `blit_rounded`, canvas background never filtered; sigma = `DETAIL_SIGMA_REL * detail_px_for_crop(crop, ..)` (`filter.rs:412-477`). Preview uses the same `apply_adjustments` with `min(w,h)` (`images.rs:210-225`). Tests pass: `export_filter_applies_to_cells_and_keeps_the_background`, `export_with_neutral_adjustments_skips_the_filter`, `sharpen_is_scale_invariant`, `export_clarity_adds_overshoot_at_a_zoomed_edge`, `detail_px_preview_and_export_agree`, `images::filter_preview_matches_export`. Known, documented clamp-to-edge difference at cell borders only. |
| 4 | Filter survives template/format changes, is not saved, every new collage starts at "Original" | VERIFIED | Adjustments live on `Collage` (D-03); tests `filter_choice_survives_template_and_aspect_change`, `filter_job_survives_template_aspect_and_gestures`, `filter_new_collage_starts_at_original`, `filter_job_reset_on_new_collage_and_back` pass. `settings.rs` has no filter field (grep: none), nothing persisted. |
| 5 | Emulator with 9 and 36 large photos: peak memory with active filter, compare and export below 1 GiB; real device finger double tap resets a slider | VERIFIED (emulator) + ACCEPTED RESIDUAL RISK (real finger) | `p9-09-mem-9.txt` VmHWM 615316 kB, `p9-09-mem-36.txt` 586804 kB (both under 1 GiB); no panic, no crash buffer entry. Double tap defect found in 09-09 (`TouchArea.double-clicked` does not fire on Android touch) was fixed in `value-slider.slint` (own detection via `animation-tick()`, `Theme.double-tap-time` 500 ms / `double-tap-slop` 10 px, opt-in `reset-on-double-tap`), re-checked with touch injection on emulator (centre restored; slow taps do not reset). The physical-finger test was not done; owner approved anyway (see Accepted Residual Risk). |

**Score:** 5/5 truths verified.

### Required Artifacts

| Artifact | Status | Details |
|----------|--------|---------|
| `crates/collage-core/src/filter.rs` | VERIFIED | 1062 lines; `Adjustments`, `FilterSlider`, `Preset`, `FilterLuts`, `apply_adjustments`, `detail_px_for_crop`, `DETAIL_SIGMA_REL`; real LUT/blur code, no stubs, no debt markers |
| `crates/collage-core/src/render.rs` | VERIFIED | per-cell filter wired into `compose` |
| `crates/dimuli-app/src/{state,images,controller,view}.rs` | VERIFIED | filter/thumbnail jobs, compare state, snapshot to Slint models all wired |
| `crates/dimuli-app/ui/{filter-panel,preset-bar,compare-button,slider-row,value-slider,choice-row,editor-screen,backend,texts,theme}.slint` | VERIFIED | wired through `Backend` callbacks to `controller.rs` (`on_filter_slider_changed`, `on_filter_slider_reset`, preset, intensity, compare) |
| `docs/ARCHITECTURE.md`, `docs/PLAN.md`, `docs/CODING_GUIDELINES.md` | VERIFIED | filters documented as built; PLAN milestone 12 ticked with owner approval and the open finger-test note |

### Key Link Verification

| From | To | Status |
|------|----|--------|
| `ValueSlider.reset` -> `SliderRow.reset` -> `Backend.filter-slider-reset` -> `controller on_filter_slider_reset` -> `reset_filter_slider` | WIRED |
| `PresetBar` click -> `Backend.preset-selected` -> `select_filter_preset` | WIRED |
| `CompareButton` -> `Backend.compare-changed` -> `set_comparing` -> `cell_views_into(.., comparing)` | WIRED |
| `update()` -> `schedule_filter` / `schedule_thumbnails` -> `finish_filter` / `finish_thumbnails` -> `Image::from_rgba8` -> cell images | WIRED |
| `Collage::adjustments` -> `render::compose` -> `apply_adjustments` (same fn as preview and thumbnails) | WIRED |

### Data-Flow Trace (Level 4)

Slider value -> `Collage.adjustments` -> `FilterLuts::new` -> pixels in a cloned `SharedPixelBuffer` (CoW, store untouched) -> `set_filtered` -> `shown(false)` -> cell image. Real data flows; no static fallbacks. Thumbnails come from real source pixels.

### Behavioral Spot-Checks

| Check | Result |
|-------|--------|
| `cargo test --workspace` | PASS: collage-core 144, dimuli-app 253, 0 failed |
| `cargo fmt --check` | PASS |
| `cargo clippy --all-targets -- -D warnings` | PASS (clean) |
| Named tests: round robin, neutral-reset keeps choice, scale invariance, export keeps background, neutral export skips filter, preview matches export | PASS (re-run individually) |
| Emulator evidence files `android/build/smoke/p9-09-*`, `p9-10-*`, `p9-11-*` | present (47 files); `p9-10-smoke-5554.txt` and `p9-11-smoke-5554.txt` end in `SMOKE OK emulator-5554`; p9-10 APK check present |

Android clippy and the both-ABI APK build were not re-run by this verifier (taken from the 09-10 evidence files and summary).

### Probe Execution

No probe scripts declared; SKIPPED.

### Requirements Coverage

| Requirement | Status | Evidence |
|-------------|--------|----------|
| FILT-01 one filter state on `Collage`, image pixels only, neutral bit-identical | SATISFIED | truths 3, 4 |
| FILT-02 Klarheit image-relative radius, scale-invariance tests | SATISFIED | `sharpen_is_scale_invariant`, `detail_px_*` |
| FILT-03 8 presets, Staerke, 9 sliders, Custom, Original, double-tap | SATISFIED | truth 1 |
| FILT-04 live off-thread preview, newest wins, not persisted | SATISFIED | truths 2, 4 |
| FILT-05 toggle, panel, thumbnails, portrait/landscape, Vorher | SATISFIED | truths 1, 2 |
| FILT-06 emulator 9 and 36 photos, memory < 1 GiB, export matches preview, finger double tap | SATISFIED (emulator); finger test = accepted residual risk | truth 5 |

No orphaned requirements.

### Anti-Patterns Found

None blocking. No `TBD`/`FIXME`/`XXX` in the phase's changed files. No `unwrap`/`expect` in production paths of `images.rs` (only in tests). 09-REVIEW found 0 critical and 3 warnings; all three plus the local notes were fixed (opt-in `reset-on-double-tap`, round-robin `next_to_filter`, 48 px touch areas with 36 px visuals).

### Deferred Items

None.

### Accepted Residual Risk (not an open human item)

- The real-finger double tap on a physical phone was not tested (device not attached). The owner approved the phase on 2026-12-12 with this knowledge. The detection logic is custom Slint code (`animation-tick()` based), proven with injected touch events on the emulator, not by an automated test; a physical finger could in principle differ (timing/slop). No concrete evidence of a defect was found.

## Gaps Summary

No gaps. The phase goal is achieved in the working tree: one shared pixel function drives preview, thumbnails and export; filtering runs off the UI thread with newest-wins semantics; UI, compare, reset and double-tap are wired end to end; memory stays at about 0.6 GB on the emulator; all gates are green.

### Non-blocking notes for the orchestrator (bookkeeping, not phase gaps)

1. `.planning/ROADMAP.md` still shows plans 09-09, 09-10, 09-11 unticked ("8/11 plans executed") and the Phase 9 list entry unticked.
2. `.planning/REQUIREMENTS.md` still lists FILT-01..06 as `[ ]` / "Pending".
3. All Phase 9 follow-up work (09-09 double-tap fix, 09-10 fixes, docs, 09-11 PLAN/VALIDATION edits) is uncommitted; the emulator memory/timing evidence (p9-09) predates the 09-10 round-robin change, which only reorders which image is filtered next (smoke after the change: `SMOKE OK` in p9-10 and p9-11).
4. Minor: `09-REVIEW.md` records 251 dimuli-app tests, current count is 253 (two tests added by the fixes).

---

_Verified: 2026-12-12_
_Verifier: Claude (gsd-verifier)_
