---
phase: 10-review-follow-ups-and-release-prep
plan: 08
subsystem: dimuli-app
tags: [selection, append, preview-budget, memory]
requires: [10-07]
provides: [previews_over_budget, ImageStore::replace_preview, ImageStore::preview_sizes, LoadRequest.reload]
affects: [state::begin_loading, state::finish_loading, controller::start_loading]
key-files:
  created: []
  modified:
    - crates/dimuli-app/src/images.rs
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/src/controller.rs
requirements-completed: [SEL-02]
commits: 0
duration: ~15 min (rust-coder)
completed: 2026-12-13
---

# Phase 10 Plan 08: Preview budget on append — Summary

An add re-decodes the kept previews that exceed `preview_max_edge(new total)` in the same background load and installs them under the same id and path, so the total preview pixels stay at the 9-image level.

## What was built

- `images.rs`: `previews_over_budget(sizes, max_edge)` (long preview edge above the edge, order kept); `ImageStore::replace_preview(id, loaded) -> bool` (keeps id and path, replaces preview, source and `preview_size`, clears `filtered`/`filtered_seq`, false for unknown id); `ImageStore::preview_sizes(collage)` (id, preview size, path in cell order).
- `state.rs`: `LoadRequest.reload: Vec<(ImageId, PathBuf)>`, filled in `begin_loading` in append mode (empty on a first pick). `finish_loading` splits the results: the first `paths.len()` are the new images (as in 10-07), the rest are reload results. Only after a successful add (new image stored, editor open) `apply_reloads` installs each Ok result and logs `previews shrunk for the new count: N` once; an Err is logged and the old preview kept. Late results, `loading_failed` and a failed add drop the reload results; reload paths never enter the outbox (only `request.paths` do).
- `controller.rs`: `start_loading` hands `request.paths` followed by the reload paths to one `load_in_background` job with `request.max_edge`.

## Verification

- fmt ok, clippy `--all-targets -D warnings` ok, `cargo test --workspace`: collage-core 152, dimuli-app 324 (was 315), 0 failed.
- Android clippy (x86_64) ok. `git diff f1e5051 -- Cargo.toml Cargo.lock` empty.
- `preview_budget_` tests (8): lists_only_previews_above_the_edge, total_stays_at_the_nine_image_level_for_any_add_sequence (images.rs); add_reloads_oversized_kept_previews, reload_failure_keeps_the_old_preview_and_path, first_pick_and_small_adds_have_no_reloads, late_or_failed_add_never_forgets_kept_paths, replaced_previews_are_refiltered, export_sources_keep_the_original_paths (state.rs). Extra: `replace_preview_keeps_path_and_resets_the_filtered_copy`.
- Log line for the emulator check in 10-10: `previews shrunk for the new count: N`.

## Deviations from Plan

- Added `ImageStore::preview_sizes` (the plan allowed an accessor "if needed").
- Reload results are applied only when the add produced an editor (at least one new image stored); with an add that stored nothing the kept previews stay large, as the plan's "failed add" rule requires.
- One extra unit test for `replace_preview`.

Code by rust-coder. No commit.

## Self-Check: PASSED
