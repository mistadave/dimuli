---
phase: 10-review-follow-ups-and-release-prep
plan: 06
subsystem: dimuli-app
tags: [selection, navigation, lifecycle]
requires: [10-05]
provides: [retained collage on Zurück, resume_editing, request_new_collage/confirm_new_collage/cancel_new_collage, collage_open, Backend has-collage and new-collage callbacks, start-screen buttons]
affects: [state::request_back, state::begin_picking, controller::refresh]
key-files:
  created: []
  modified:
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/src/controller.rs
    - crates/dimuli-app/src/view.rs
    - crates/dimuli-app/ui/backend.slint
    - crates/dimuli-app/ui/app.slint
    - crates/dimuli-app/ui/texts.slint
    - crates/dimuli-app/ui/start-screen.slint
    - docs/ARCHITECTURE.md
requirements-completed: [SEL-01, SEL-05, SEL-06]
commits: 0
duration: ~1 h
completed: 2026-12-13
---

# Phase 10 Plan 06: Zurück keeps the collage — Summary

Zurück in the editor returns to the start screen with everything kept; the start screen offers "Collage bearbeiten" and "Neue Collage" (confirm dialog), and the lifecycle flag follows the collage instead of the screen.

## What was built

- `state.rs`: `confirm_back` -> `confirm_new_collage`; `request_back` in the editor sets Start, resets gesture/compare/message, no dialog, no discard. New `request_new_collage`, `resume_editing` (shared guard: Start screen, collage, not busy, no dialog/picker), `cancel_new_collage`, `confirm_new_collage` (old discard body), `collage_open`. `begin_picking` refuses while a collage exists. `request_back` closes the new-collage dialog first (D-14).
- `controller.rs`: wires `on_new_collage_confirmed/cancelled/requested`, `on_edit_collage_requested`; `refresh` pushes `state.collage_open()` (SEL-06).
- `view.rs`: snapshot `confirm_new_collage`, `has_collage` -> Backend properties.
- `backend.slint`: `confirm-new-collage-visible`, `has-collage`, callbacks `new-collage-confirmed/cancelled/requested`, `edit-collage-requested`.
- `app.slint`, `texts.slint`: dialog uses `new-collage-title/question/confirm` ("Neue Collage beginnen?", ..., "Verwerfen"); new texts `edit-collage`, `new-collage`, `start-hint-retained`; `back-cancel` kept.
- `start-screen.slint`: with `has-collage` hint + "Collage bearbeiten" (primary) + "Neue Collage"; otherwise unchanged content.
- `docs/ARCHITECTURE.md`: back behaviour, renamed field, lifecycle flag.

## Verification

- fmt ok, clippy `--all-targets -D warnings` ok, `cargo test --workspace`: collage-core 152, dimuli-app 298, 0 failed.
- 8 `retained_` tests pass (back keeps everything, edit returns, new-collage asks/discards, refusals, back closes dialog then app, collage_open, picking refused, filter jobs pause/resume). Adapted tests (discard, share, saved fingerprint, filter, compare, colour picker, message) reach the discard through `request_new_collage`/`confirm_new_collage`; the 10-05 test is now `discard_new_collage_forgets_every_image_path`.
- Gates: `confirm_back` in src: 0; old Backend/app names: 0; old texts: 0; `state.screen == Screen::Editor` in controller: 0.
- Android clippy (x86_64) ok. `cargo build -p dimuli-app` ok (Slint compiles).

## Deviations

- `docs/ARCHITECTURE.md` updated (not in the plan's file list).
- Removed the now unused `Screen` import in controller.rs.
- Extra assertion in `discard_new_collage_...` that Zurück alone forgets nothing.

## Open

- Desktop visual flow (human-check of Task 2) not run: no way to observe the window headlessly. Needs `cargo run -p dimuli-app -- a.jpg b.jpg c.jpg`.
- Android emulator check not required by this plan (proof planned in 10-10).

Code by rust-coder. No commit.

## Self-Check: PASSED
