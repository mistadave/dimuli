---
phase: 10-review-follow-ups-and-release-prep
plan: 09
subsystem: dimuli-app
tags: [start-screen, selection, slint]
requires: [10-07]
provides: [SelectionGrid, Backend.selection, Backend.can-add-images, start screen with remove / add / edit / new collage]
key-files:
  created:
    - crates/dimuli-app/ui/selection-grid.slint
  modified:
    - crates/dimuli-app/src/view.rs
    - crates/dimuli-app/ui/backend.slint
    - crates/dimuli-app/ui/theme.slint
    - crates/dimuli-app/ui/start-screen.slint
    - crates/dimuli-app/ui/texts.slint
requirements-completed: [SEL-02, SEL-03]
commits: 0
completed: 2026-12-13
---

# Phase 10 Plan 09: Selection overview on the start screen - Summary

With a retained collage the start screen lists every image as a thumbnail in cell order with a remove control, plus "Collage bearbeiten", "Bilder hinzufügen" and "Neue Collage".

## What was built

- `view.rs`: `selection_images` (unfiltered `preview` per cell, cell order); snapshot fields `selection` (filled only on `Screen::Start` with a collage) and `can_add_images` (collage and `remaining_slots() > 0`); `Models.selection` attached to `Backend.selection` and synced in `apply`. 3 tests `selection_view_*`.
- `backend.slint`: `selection`, `can-add-images`.
- `theme.slint`: `selection-thumb` (96px), `remove-badge` (28px).
- `selection-grid.slint` (new): Flickable with columns = max(1, floor((w+gap)/(thumb+gap))), tiles stretch to fill the row, clipped cover images, remove control = 48 px (`Theme.touch-target`) TouchArea at the tile's top-right with a round scrim badge and a Path x. No literal lengths.
- `start-screen.slint`: overview branch: title, hint, grid (vertical stretch), then Collage bearbeiten (primary), Bilder hinzufügen (`enabled: Backend.can-add-images`, `Backend.pick-images()`), Neue Collage. Layout spacing is `spacing-m` with the overview (`spacing-l` for the empty start) so the grid keeps room.
- `texts.slint`: `add-images`.

## Verification

- fmt ok; clippy `--all-targets -D warnings` ok; `cargo test --workspace`: collage-core 152, dimuli-app 327, 0 failed; `selection_view_`: 3 passed.
- Android lint (`cargo ndk -t x86_64 ... clippy`) ok.
- Greps: `export component SelectionGrid` 1; `remove-image` in start-screen 1; `can-add-images` in backend and start-screen; `[0-9]+px` in selection-grid.slint 0; no Cargo/Cargo.lock change.
- Desktop: the app builds and starts with three images (no panic, no Slint warnings after switching to `content-width/height`). No interactive check was possible: no `xdotool`, and `import` cannot grab the WSLg root window. Flow, wrapping at 320 px and scrolling in a low window are NOT observed ("no display" for interaction).

## Deviations from Plan

1. Used `content-width/content-height` (Flickable `viewport-*` is deprecated).
2. Layout spacing of the start screen differs between the empty start (`spacing-l`) and the overview (`spacing-m`).
3. Tile size has no `max(0, ...)` guard: with columns >= 1 it cannot be negative, and the grid file must stay free of literal lengths.

## Open visual checks

Human flow of step 3 (pick three, swap/zoom/Warm, Zurück, remove, edit, add, remove all) at default width, 320 px and a wide low window; badge look; the grid height in the minimum 480 px window (about 87 px left in portrait, scrolls).

Code by rust-coder. No commit.

## Self-Check: PASSED
