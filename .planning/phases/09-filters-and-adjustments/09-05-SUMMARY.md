---
phase: 09-filters-and-adjustments
plan: 05
subsystem: dimuli-app/ui
tags: [slint, filter-panel, compare, double-tap]
requires: [09-04]
provides: [FilterPanel, CompareButton, "Stil | Filter" toggle, bipolar ValueSlider (minimum, enabled, reset)]
affects: [editor-screen.slint, value-slider.slint, slider-row.slint]
key-files:
  created:
    - crates/dimuli-app/ui/filter-panel.slint
    - crates/dimuli-app/ui/compare-button.slint
  modified:
    - crates/dimuli-app/ui/value-slider.slint
    - crates/dimuli-app/ui/slider-row.slint
    - crates/dimuli-app/ui/editor-screen.slint
    - crates/dimuli-app/ui/texts.slint
    - crates/dimuli-app/ui/theme.slint
requirements-completed: []
commits: 0
duration: ~2 min (rust-coder)
completed: 2026-11-17
---

# Phase 9 Plan 05: Filter tab UI — Summary

The editor has a "Stil | Filter" two-segment toggle (tap on the open segment closes it); the filter panel shows nine bipolar sliders driving the live preview from 09-04, double tap resets one slider, and press-and-hold "Vorher" shows the unfiltered previews.

## What was built

- `value-slider.slint`: `minimum`, fill from the clamped zero position (unchanged look for `minimum: 0`), `enabled` (greyed, input off), `reset()` on `touch.double-clicked`.
- `slider-row.slint`: passes `minimum`, `label-width` (default `Theme.label-width`), `enabled`, `reset`; dimmed label when disabled.
- `filter-panel.slint` (new): nine `SliderRow`s from `Backend.filter-sliders` → `filter-slider-changed` / `filter-slider-reset`; labels `Texts.filter-slider-labels` (order = `FilterSlider::ALL`); right-aligned `CompareButton { enabled: Backend.filter-active }`.
- `compare-button.slint` (new): left press → `compare-changed(true)`, release/cancel → `false`; `AppButton` look, primary while pressed; label `Texts.compare` ("Vorher").
- `editor-screen.slint`: old toggle + chevron removed; `panel: -1` via `ChoiceRow` "Stil | Filter"; portrait: `Flickable` capped at `Theme.filter-panel-max-height` (300 px); landscape: inside the scrolling side column (D-12).
- `texts.slint`: `style-tab`, `filter-tab`, `filter-slider-labels`; `theme.slint`: `filter-label-width` 96 px, `filter-panel-max-height` 300 px.

## Gates

- fmt ✓, clippy `--all-targets -D warnings` ✓ (re-run by orchestrator); Android clippy ✓ (rust-coder)
- `cargo test --workspace`: 144 / 230, 0 failed ✓
- All grep acceptance criteria pass (FilterPanel ×3 in editor-screen, `SettingsToggle` 0, `double-clicked`, `filter-slider-reset`, `compare-changed` ×2, `CompareButton`)
- `settings-screen.slint`, `settings-panel.slint`, `android/app/src` unchanged vs e674295 ✓
- Desktop start with 4 test JPEGs (`android/build/smoke/p9-desktop/`): runs 15 s, exit 124 (timeout), no `panicked` ✓

## Deviations from Plan

None. (A Slint binding loop on `label-width` from an over-broad replacement was fixed during the task.)

## Left for visual / owner check (09-11)

Layout in portrait and landscape, centred bipolar sliders ("Verblassen" starts left), saturation drag to grey, portrait panel scrolls without squeezing the canvas below its minimum, style and settings sliders look as before, double click resets only one slider, "Vorher" hold/release and disabled when neutral; finger double tap (10 px tolerance) on the device.

## Self-Check: PASSED

Code by rust-coder; orchestrator ran the gates. No commit.
