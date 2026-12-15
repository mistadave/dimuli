---
phase: 10-review-follow-ups-and-release-prep
plan: 07
subsystem: dimuli-app
tags: [selection, append, remove, state]
requires: [10-03, 10-05, 10-06]
provides: [AppState::remove_image, AppState::remaining_slots, append mode in begin_picking/begin_loading/finish_loading/loading_failed, ImageStore::remove, load_in_background with explicit max edge, Backend remove-image]
affects: [controller::pick_images, controller::start_loading, LoadRequest]
key-files:
  created: []
  modified:
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/src/images.rs
    - crates/dimuli-app/src/controller.rs
    - crates/dimuli-app/ui/backend.slint
    - docs/ARCHITECTURE.md
requirements-completed: [SEL-02, SEL-03, SEL-04]
commits: 0
duration: ~20 min (rust-coder)
completed: 2026-12-13
---

# Phase 10 Plan 07: Remove and append on the retained selection — Summary

The state can remove one image from the retained selection and append newly picked images (opening the editor), rebuilding through `Collage::with_images` with aspect, style, filter and framing kept and every dropped path forgotten through the outbox.

## What was built

- `images.rs`: `ImageStore::remove(id) -> Option<PathBuf>` (drops preset thumbnails rendered from that image); `load_in_background(paths, max_edge, done)` takes the preview edge from the caller; test adapted.
- `state.rs`:
  - `LoadRequest` gains `max_edge: u32`; private `Ingested`.
  - `remaining_slots() -> usize`; `begin_picking` allowed without a collage or with free slots (replaces the 10-06 refusal).
  - `begin_loading`: append mode when a collage exists: skips paths already stored (kept, not forgotten), nothing left = like a cancel, cut at the free slots (tail forgotten, `truncated`), store kept, `max_edge = preview_max_edge(kept + new)`; first pick unchanged (`preview_max_edge(paths.len())`).
  - `finish_loading` split into `ingest`, `show_nothing_loaded`, `finish_appending`; append keeps the collage on Start with the usual error when no new image was readable, otherwise `rebuild_collage` (kept metas in cell order + new), Screen::Editor, gesture Idle, compare off, filter state untouched, `load_notice`. `loading_failed` keeps collage and store when one is retained.
  - `rebuild_collage` (template of `templates_for(n)` with the current name else index 0, `with_images`, refit), `kept_metas`, `discard_collage` (body of `confirm_new_collage`), `remove_image(index)` (guards via `can_leave_start_for_collage`, `usize::try_from` + `cells().get`, last image = discard, rebuild first then store removal + outbox, clears `thumbnails_failed` for the removed image).
- `controller.rs`: `on_remove_image`; `pick_images` passes `remaining_slots()` to the platform; `start_loading` passes `request.max_edge`; `MAX_IMAGES` import removed.
- `backend.slint`: `callback remove-image(int)`.
- `docs/ARCHITECTURE.md`: two lines (picking appends, `remove_image`, picker limit = free slots).

## Verification

- fmt ok, clippy `--all-targets -D warnings` ok, `cargo test --workspace`: collage-core 152, dimuli-app 315 (was 298), 0 failed.
- `selection_remove_`: 7 passed; `selection_add_`: 10 passed (list: remove keeps aspect/style/filter/framing, rechooses template, forgets only the removed path, drops thumbnails of the removed source, last image returns to empty start, ignores bad index/editor/busy/dialog, does not refilter; add appends after kept and opens editor, keeps aspect/style/filter/framing, skips duplicates without forgetting, only duplicates change nothing, cuts at free slots and forgets tail, only failures keep the collage, `loading_failed` keeps the collage, refused at the cap, preview edge of the new total, filters new images). `retained_picking_is_refused_...` became `retained_picking_appends_while_slots_are_free`.
- Android clippy (x86_64) ok. `pick_images(MAX_IMAGES)` in controller: 0; `remaining_slots` there: present. No change to Cargo files.

## Deviations from Plan

1. `docs/ARCHITECTURE.md` edited (not in the plan's file list) because the picking description changed.
2. A late pick result at the cap (no free slot) is handled in `begin_loading` like a cancel plus the truncation notice.

## Self-Check: PASSED

Code by rust-coder. No commit.
