---
phase: 09-filters-and-adjustments
plan: 04
subsystem: dimuli-app
tags: [filter, live-preview, threads, compare]
requires: [09-03]
provides: [filtered previews off the UI thread, compare state, Backend filter-sliders/filter-active/filter-slider-changed/filter-slider-reset/compare-changed]
affects: [view::cell_views (comparing param), controller::update]
key-files:
  created: []
  modified:
    - crates/dimuli-app/src/images.rs
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/src/controller.rs
    - crates/dimuli-app/src/view.rs
    - crates/dimuli-app/ui/backend.slint
    - crates/dimuli-app/ui/types.slint
requirements-completed: []
commits: 0
duration: ~4 min (rust-coder)
completed: 2026-11-17
---

# Phase 9 Plan 04: Live filtered previews (Rust side) — Summary

Slider values from the Backend change the collage; a short-lived `filter` thread re-filters one preview per job (one in flight, newest wins, stale dropped); cells show filtered previews, compare shows the unfiltered source.

## What was built

- `images.rs`: `StoredImage { source, filtered, filtered_seq }` (`source` shares the `preview` allocation, no copy) + `shown(comparing)`; `ImageStore::{next_to_filter, set_filtered, clear_filtered}`; `filter_preview` uses `apply_adjustments` with `detail_px = min(w, h)`. 4 tests.
- `state.rs`: `FilterJob`, `FilterResult`; fields `filter_seq`, `filter_in_flight`, `neutral_seq`, `comparing`; `set_filter_slider`, `reset_filter_slider`, `begin_filter`, `finish_filter` (log `filtered previews ready: N images`), `filter_spawn_failed`, `set_comparing`. `comparing` resets on export start, back dialog, confirm back, successful load and any adjustment change. 13+ tests.
- `controller.rs`: `update()` calls `schedule_filter()` after `refresh()`; named thread `filter`, job wrapped in `catch_unwind`; `finish_filter` → `update` schedules the next image; callbacks `on_filter_slider_changed`, `on_filter_slider_reset`, `on_compare_changed`. `update_gesture` unchanged.
- `view.rs`: `cell_views(_into)` take `comparing`; `filter_slider_views`, `Models.filter_sliders`, snapshot fields `filter_sliders`, `filter_active`. 3 tests.
- `backend.slint` / `types.slint`: properties/callbacks above, `struct FilterSliderView { value, minimum, maximum }`.

## Gates

- fmt ✓, clippy `--all-targets -D warnings` ✓ (re-run by orchestrator)
- `cargo test --workspace`: collage-core 144, dimuli-app 230 (was 210), 0 failed ✓
- Android lint (`cargo ndk -t x86_64 --platform 33 clippy …`) ✓ (rust-coder)
- `filter_` tests: 20 passed (≥ 17); preview vs export max difference at 9 sample points: 2 levels (tolerance 6); unfiltered differs ≥ 20 ✓
- No change to manifests, `Cargo.lock`, `platform/`, `android/` ✓; `update_gesture` has no `schedule_` ✓

## Deviations from Plan

1. `StoredImage::shown` / `cell_views` got the `comparing` parameter already in Task 1 (final Task 2 shape, skipping the intermediate step).
2. `confirm_back` does not clear `filter_in_flight` immediately; the flag ends when the running thread reports back (`finish_filter`), which keeps "at most one job" across a new collage. `neutral_seq` is set to `filter_seq`, so the late result is dropped.
3. Three extra tests: `filter_preview_of_neutral_adjustments_keeps_pixels`, `filter_store_follows_the_sequence_rules`, `filter_slider_input_is_sanitized` (NaN, ±Inf, invalid index; T-09-09).

## Self-Check: PASSED

Code by rust-coder; orchestrator ran the gates. No commit.
