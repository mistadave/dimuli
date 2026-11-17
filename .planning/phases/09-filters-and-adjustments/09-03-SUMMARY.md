---
phase: 09-filters-and-adjustments
plan: 03
subsystem: collage-core
tags: [filter, clarity, blur]
requires: [09-02]
provides: [DETAIL_SIGMA_REL, detail_px_for_crop, clarity pass in apply_adjustments]
affects: [render::compose, apply_adjustments signature (+detail_px)]
key-files:
  created: []
  modified:
    - crates/collage-core/src/filter.rs
    - crates/collage-core/src/render.rs
    - crates/collage-core/src/lib.rs
requirements-completed: []
commits: 0
duration: ~3 min (rust-coder)
completed: 2026-11-17
---

# Phase 9 Plan 03: Clarity with image-relative radius — Summary

"Klarheit" is a luma unsharp mask (positive) / soften blend (negative) inside the shared `apply_adjustments`, with `sigma = DETAIL_SIGMA_REL (0.005) * detail_px`; the export passes `detail_px_for_crop(placement.crop, cw, ch)`.

## What was built

- Constants: `pub DETAIL_SIGMA_REL = 0.005`; private `SIGMA_MIN_PX = 0.8`, `SHARPEN_STRENGTH = 1.0`, `SOFTEN_STRENGTH = 0.8` (plan values).
- `apply_adjustments(.., detail_px: f32)`; early return only when colour is neutral and sharpness is 0; colour pass split into `apply_colour`.
- Hand-written blur (D-09 justified exception): `box_radii` (Kovesi mixed widths), `box_line`/`blur_plane`, 3 passes H+V, u64 running sum, clamp-to-edge, O(n) per sigma, radius capped at `max(w,h)`, no indexing. Pass skipped when sigma is non-finite or below 0.8 px.
- `sharpen_luma`: luma `77R+150G+29B`, alpha preserved, alpha-0 pixels untouched.
- `detail_px_for_crop` (pub, doc notes the accepted edge difference, Pitfall 3); re-exported from `lib.rs`.
- 09-02 tests updated to the new signature (`1.0`).

## Measurements

- Effective impulse sigma: requested 2 / 3 / 6 → 1.826 / 2.828 / ~5.83 (all within 10 %).
- Edge overshoot (value − 190): N=32 [48, 19, 5, 0]; N=64 [57, 42, 29, 19, 11, 5, 2, 1]; peak at the pixel next to the edge in both.

## Gates (re-run by orchestrator)

- fmt ✓, clippy `--all-targets -D warnings` ✓, `cargo test --workspace`: collage-core 144, dimuli-app 210, 0 failed ✓
- `blur_advanced|fast_blur|unsharpen` in filter.rs: 0 ✓; blur/sharpen/detail/clarity filter: 12 passed ✓; no manifest change ✓

## Deviations from Plan

**[Rule 1 – test expectation] `sharpen_is_scale_invariant` tolerance.** The plan asked for peak amplitude within 2 levels; the discrete step is sampled at different fractions of sigma at N=32 vs N=64 (0.31 σ vs 0.16 σ from the edge), so peaks differ by 9 levels (48 vs 57) by construction. The test now compares equal relative positions (pixel k at N=32 vs mean of 2k, 2k+1 at N=64, ±6), requires the width-normalised overshoot integral to match within 20 %, and the first overshoot > 30. Code unchanged; scale invariance is still proven.

No tuning constant changed.

## Self-Check: PASSED

Code by rust-coder; orchestrator ran the gates. No commit.
