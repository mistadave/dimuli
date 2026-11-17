---
phase: 09-filters-and-adjustments
plan: 07
subsystem: dimuli-app
tags: [presets, thumbnails, threads]
requires: [09-06]
provides: [preset_thumbnails, PRESET_THUMB_PX, thumbnails thread, ImageStore.preset_thumbs]
affects: [controller::update, view snapshot preset_thumbs]
key-files:
  created: []
  modified:
    - crates/dimuli-app/src/images.rs
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/src/controller.rs
    - crates/dimuli-app/src/view.rs
requirements-completed: []
commits: 0
duration: ~2 min (rust-coder)
completed: 2026-11-17
---

# Phase 9 Plan 07: Preset thumbnails — Summary

The preset strip shows each preset applied to the first picked image, rendered once per collage in a short-lived `thumbnails` thread; results of a discarded collage are dropped.

## What was built

- `images.rs`: `PRESET_THUMB_PX = 168`; `preset_thumbnails(source)` (centred square via `crop_imm`, `Triangle` resize to `min(side, 168)`, one copy per `Preset::ALL` through `apply_adjustments` with `detail_px` = thumb edge, so clarity drops below the minimum sigma — Pitfall 2); zero size / invalid buffer → `InvalidImageSize`. `ImageStore.preset_thumbs: Option<(ImageId, Vec<Image>)>`, `thumbnail_source()` (lowest `ImageId`, stable under swap), `set_preset_thumbnails() -> bool` (installs only while the source is stored), `preset_thumbnails()`; `clear()` drops them.
- `state.rs`: `ThumbnailJob`, `ThumbnailResult`, `thumbnails_in_flight`, `thumbnails_failed`; `begin_thumbnails`, `finish_thumbnails` (clears flag first, `debug!` on dropped, `error!` + no retry on failure), `thumbnail_spawn_failed`. `confirm_back` leaves the flag to the returning thread.
- `controller.rs`: `schedule_thumbnails` (thread `thumbnails`, `catch_unwind`, `post`), called from `update()` after `schedule_filter()`; `update_gesture` unchanged.
- `view.rs`: snapshot uses store thumbnails once exactly one per preset exists, otherwise `Image::default()`.

## Gates

- fmt ✓, clippy ✓ (re-run by orchestrator); Android clippy ✓ (rust-coder)
- `cargo test --workspace`: 144 / 251 (was 243), 0 failed ✓; `filter_thumbnails` 8 (≥ 8), `filter_` 41 (≥ 37)
- `update_gesture` has no `schedule_` ✓; manifests/platform/Kotlin unchanged ✓; desktop start exit 124, no panic (`android/build/smoke/p9-07-*`) ✓

## Deviations from Plan

- Tasks 1 and 2 built in one pass; the Task 2 stale-result tests were not first run red against the Task 1 state.
- `set_preset_thumbnails` returns `bool` and checks the source already in Task 1 (final Task 2 shape).
- View test detects default images via `size().width == 0` (slint `Image` equality is unreliable).

## Left for visual / owner check (09-11)

Thumbnails appear shortly after loading; swapping cells does not change them; a new collage shows its own first photo.

## Self-Check: PASSED

Code by rust-coder; orchestrator ran the gates. No commit.
