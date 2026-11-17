---
phase: 09-filters-and-adjustments
plan: 06
subsystem: dimuli-app
tags: [presets, intensity, filter-panel]
requires: [09-05]
provides: [FilterChoice, select_filter_preset, set_filter_intensity, PresetBar, Backend preset-thumbs slots]
affects: [state::set_adjustments (returns bool), filter-panel.slint]
key-files:
  created:
    - crates/dimuli-app/ui/preset-bar.slint
  modified:
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/src/view.rs
    - crates/dimuli-app/src/controller.rs
    - crates/dimuli-app/ui/backend.slint
    - crates/dimuli-app/ui/filter-panel.slint
    - crates/dimuli-app/ui/texts.slint
    - crates/dimuli-app/ui/theme.slint
requirements-completed: []
commits: 0
duration: ~2 min (rust-coder)
completed: 2026-11-17
---

# Phase 9 Plan 06: Presets, intensity, custom state — Summary

The filter panel has a strip of 8 presets (thumbnail slots, name, active frame), a "Stärke" slider that scales the preset, the "Benutzerdefiniert" state that greys it out, and "Original" as full reset.

## What was built

- `state.rs`: `FilterChoice`, `FULL_INTENSITY`, fields `filter_choice` / `filter_intensity`; `select_filter_preset` (sets sliders to `preset.adjustments().scaled(100)`; invalid index, busy or not in editor ignored; re-tap resets to 100 %), `set_filter_intensity` (rounded 0..=100; ignored for Original, Custom, NaN, busy, outside editor). `set_adjustments` returns whether the change was accepted; accepted slider moves/resets switch to `Custom`. Both fields reset to Original/100 on successful load and `confirm_back` (D-15); template/aspect changes keep them (D-03). 11 tests.
- `view.rs`: `Models.preset_thumbs` (8 default images until 09-07), snapshot `active_preset`, `filter_intensity`, `filter_intensity_enabled`; `attach` sets `max-filter-intensity`. 2 tests.
- `controller.rs`: `on_preset_selected`, `on_filter_intensity_changed`.
- `backend.slint`: `preset-thumbs`, `active-preset`, `filter-intensity`, `filter-intensity-enabled`, `max-filter-intensity`; `preset-selected(int)`, `filter-intensity-changed(float)`.
- `preset-bar.slint` (new): horizontal `Flickable`, square 64 px thumb, name below, primary frame/name when active, entry height ≥ `Theme.touch-target`.
- `filter-panel.slint`: header (preset name or "Benutzerdefiniert") left of `CompareButton`, then `PresetBar`, "Stärke" row, nine sliders. `texts.slint`: `preset-names`, `custom-filter`, `intensity`; `theme.slint`: `preset-thumb: 64px`.

## Gates

- fmt ✓, clippy ✓ (re-run by orchestrator); Android clippy ✓ (rust-coder)
- `cargo test --workspace`: 144 / 243 (was 230), 0 failed ✓; `filter_preset` 5 (≥ 2), `filter_` 33 (≥ 29)
- Manifest/platform/Kotlin unchanged vs e674295 ✓; desktop start exit 124, no panic (`android/build/smoke/p9-06-desktop-*.txt`) ✓

## Deviations from Plan

None (`set_adjustments` returning `bool` is an internal helper so `Custom` is only set on an accepted change).

## Left for visual / owner check (09-11)

Preset strip in portrait/landscape (64 px thumbs, names, active frame, horizontal scroll); Sepia → Warm → Original flow; Dramatisch → Stärke ~50 % → move "Kontrast" shows "Benutzerdefiniert" and greys "Stärke"; taller portrait panel stays scrollable within the 300 px cap.

## Self-Check: PASSED

Code by rust-coder; orchestrator ran the gates. No commit.
