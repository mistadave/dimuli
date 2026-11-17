---
phase: 09-filters-and-adjustments
plan: 02
subsystem: collage-core
tags: [filter, export, presets]
requires: []
provides: [Adjustments, FilterLuts, apply_adjustments, FilterSlider, Preset, Collage::adjustments]
affects: [render::compose]
key-files:
  created:
    - crates/collage-core/src/filter.rs
  modified:
    - crates/collage-core/src/collage.rs
    - crates/collage-core/src/render.rs
    - crates/collage-core/src/lib.rs
requirements-completed: []
commits: 0
duration: ~2 min (rust-coder)
completed: 2026-11-17
---

# Phase 9 Plan 02: Filter model and colour pipeline — Summary

One `Adjustments` value on `Collage`, one shared `apply_adjustments` (tone LUT → saturation → white balance + fade channel LUT), the export filters image cells only, nine-slider order and 8 presets with intensity scaling.

## What was built

- `filter.rs` (new): `SLIDER_MAX`, `Adjustments` (`is_neutral`, `sanitized`, `get`, `with`, `scaled` rounding half away from zero), `FilterSlider` (`ALL`, `range`), `Preset` (`ALL`, `adjustments`), `FilterLuts::new`, `apply_adjustments`; private tuning constants at plan values; 18 tests. Buffer length checked in u64 via `checked_mul` (also when neutral); neutral filter touches no byte; pixel loop via `as_chunks_mut::<4>()` without indexing.
- `collage.rs`: field `adjustments` (neutral default), `adjustments()`, `set_adjustments()` (clamps via `sanitized()`); `apply_template`/`set_aspect` unchanged (D-03); 3 tests.
- `render.rs`: `compose` builds `FilterLuts` only when not neutral; `apply_adjustments` runs between `render_cell` and `blit_rounded`; background not filtered (D-02); 2 tests.
- `lib.rs`: `pub mod filter;` and re-exports.

## Gates (re-run by orchestrator)

- `cargo fmt --check` ✓, `cargo clippy --all-targets -- -D warnings` ✓
- `cargo test --workspace`: collage-core 132, dimuli-app 210, 0 failed ✓
- No Cargo manifest / `Cargo.lock` change ✓
- All plan acceptance criteria reported pass by rust-coder (filter tests 18 ≥ 13, `adjustments` 7 ≥ 4, preset/slider 5, tracer 6 ≥ 3)

## Deviations from Plan

None. No tuning constant changed. The clarity (`sharpness`) slider has no pixel effect yet — added in 09-03 as planned. ARCHITECTURE.md update deferred to 09-10 as planned.

## Self-Check: PASSED

Code by rust-coder; orchestrator ran the gates. No commit.
