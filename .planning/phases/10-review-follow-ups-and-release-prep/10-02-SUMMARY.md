---
phase: 10-review-follow-ups-and-release-prep
plan: 02
subsystem: dimuli-app
tags: [filter, state, confirm-dialog, slint]
requires: []
provides: [AppState::after_manual_filter_change, stacked ConfirmDialog buttons]
affects: [state.rs, confirm-dialog.slint]
key-files:
  modified:
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/ui/confirm-dialog.slint
requirements-completed: [FILT-07, POLI-03]
commits: 0
duration: ~5 min (rust-coder)
completed: 2026-12-13
---

# Phase 10 Plan 02: Neutral filter returns to Original; padded, stacking dialog buttons — Summary

A manual slider change that ends all-neutral now shows preset Original at 100 %, and the confirm dialog's buttons use the default padding and stack full-width when they do not fit.

## What was built

- `state.rs`: private `after_manual_filter_change` sets `Preset(Original)` and `FULL_INTENSITY` when the collage adjustments are neutral (exact equality), else `Custom`. `set_filter_slider` and `reset_filter_slider` call it only after a real change; doc comments updated. Presets, intensity and Original untouched. 4 new tests `filter_neutral_*` (slider moves, double-tap reset, scaled preset back to 100 %, zero intensity keeps the preset).
- `confirm-dialog.slint`: `compact` removed from both buttons; the HorizontalLayout became a `buttons` Rectangle with a private `stacked` property (`cancel.preferred-width + spacing-s + confirm.preferred-width > width`). Side by side: confirm at the right edge, cancel left of it. Stacked: full-width, confirm on top. Widths depend only on `stacked` and preferred widths (no binding loop). No literal lengths; interface unchanged; header comment updated.

## Verification results

- `cargo fmt --all` done; `cargo clippy --all-targets -- -D warnings` clean
- `cargo test --workspace`: collage-core 152 (incl. 10-03 work), dimuli-app 283, 0 failed; `filter_neutral_` 4 passed
- grep checks: `compact: true` 0, `stacked` 7, `[0-9]+px` 0; app.slint, app-button.slint and theme.slint unchanged vs f1e5051
- `cargo build -p dimuli-app` compiles the Slint dialog without a binding-loop error
- Desktop human-check (resize to 320 px, discard dialog): not performed interactively in this session (build only); share dialog is checked on the emulator in 10-10. Visual check still open for the end-of-phase review.

## Deviations from Plan

None, apart from the missing interactive desktop resize check noted above.

Code by rust-coder. No commit.

## Self-Check: PASSED
