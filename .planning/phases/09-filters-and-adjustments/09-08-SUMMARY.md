---
phase: 09-filters-and-adjustments
plan: 08
subsystem: collage-core (tuning) + dimuli-app/ui (owner UI request)
tags: [tuning, owner-checkpoint]
requires: [09-07]
provides: [owner decision on preset values and slider strengths]
affects: [crates/dimuli-app/ui/theme.slint, choice-row.slint, editor-screen.slint, compare-button.slint]
key-files:
  created: []
  modified:
    - crates/dimuli-app/ui/theme.slint
    - crates/dimuli-app/ui/choice-row.slint
    - crates/dimuli-app/ui/editor-screen.slint
    - crates/dimuli-app/ui/compare-button.slint
requirements-completed: []
commits: 0
duration: owner session
completed: 2026-11-17
---

# Phase 9 Plan 08: Owner tuning — Summary

The owner looked at the filters on the desktop and decided **keep** ("passt so"): all preset values and slider strengths stay as proposed. During the session the owner asked for smaller "Stil | Filter" and "Vorher" buttons; that was applied.

## Decision

**kept as proposed** — `crates/collage-core/src/filter.rs` unchanged by this plan.

| Constant | Value |
|----------|-------|
| BRIGHTNESS_STRENGTH | 1.0 |
| CONTRAST_STRENGTH | 1.5 |
| CONTRAST_FLATTEN | 0.6 |
| TONE_RANGE_STRENGTH | 0.25 |
| WARMTH_RED_GAIN | 0.35 |
| WARMTH_BLUE_GAIN | 0.35 |
| TINT_GREEN_GAIN | 0.2 |
| FADE_LIFT | 0.22 |
| SHARPEN_STRENGTH | 1.0 |
| SOFTEN_STRENGTH | 0.8 |
| DETAIL_SIGMA_REL | 0.005 |

Presets: Lebendig contrast 20, saturation 35, shadows 10, clarity 20; Warm warmth 45, saturation 10, tint 5; Kühl warmth -40, tint -5, contrast 5; Vintage fade 40, saturation -30, warmth 25, contrast -15, highlights -20, clarity -15; Schwarzweiß saturation -100, contrast 25; Sepia saturation -100, warmth 60, tint 10, fade 15, contrast -5; Dramatisch contrast 45, saturation -15, highlights -25, shadows -20, clarity 40, brightness -5.

## Owner UI request (outside the plan, applied on explicit request)

"mach die buttons kleiner" → owner chose "Stil | Filter" and "Vorher":
- `theme.slint`: `compact-button-height: 36px`.
- `choice-row.slint`: `button-height` (default `Theme.touch-target`, used as min and max cell height) — other ChoiceRows unchanged at 48 px.
- `editor-screen.slint`: both "Stil | Filter" rows use `Theme.compact-button-height`.
- `compare-button.slint`: 36 px high (min/max), min-width 64 px, `font-s`, `spacing-s` padding; behaviour unchanged.
- Note for 09-10/09-11: 36 px is below the 48 px touch-target guideline (owner's choice); check finger use on the device.

## Gates

- Kit `android/build/smoke/p9-08-tuning-kit.txt` (DETAIL_SIGMA_REL, FADE_LIFT, Sepia) ✓; desktop start `p9-08` and `p9-08b`: exit 124, no panic ✓
- fmt ✓, clippy ✓, `cargo test --workspace` 144 / 251, 0 failed ✓
- Manifests, Cargo.lock, `android/app/src` unchanged vs e674295 ✓

## Deviations from Plan

The button-size change is outside this plan's scope (plan rule: record non-tuning wishes for gap closure); it was applied because the owner asked for it directly. Code by rust-coder.

## Self-Check: PASSED

No commit.
