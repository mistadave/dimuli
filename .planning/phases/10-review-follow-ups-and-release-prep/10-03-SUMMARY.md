---
phase: 10-review-follow-ups-and-release-prep
plan: 03
subsystem: collage-core
tags: [selection, collage, rebuild]
requires: []
provides: [Collage::with_images]
affects: [collage]
key-files:
  created: []
  modified:
    - crates/collage-core/src/collage.rs
requirements-completed: [SEL-04]
commits: 0
duration: ~5 min (rust-coder)
completed: 2026-12-13
---

# Phase 10 Plan 03: Collage::with_images — Summary

`Collage::with_images` rebuilds a collage for a changed image list and template while keeping aspect, style, adjustments and the (clamped) framing of every kept image.

## What was built

- Signature: `pub fn with_images(&self, images: &[ImageMeta], template: &Template) -> Result<Collage, CoreError>`.
- Implementation: `Collage::new` (count and template checks), then `set_aspect`, `set_style`, `set_adjustments`; for each image whose `ImageId` is in `self.cells` the old transform is applied via the clamping `set_transform`. No indexing; lookup by iteration. Layout and divider ratios come from the template; new images get the default framing. No existing function changed.
- 8 tests (`with_images_*`): keeps aspect/style/adjustments; keeps framing of kept images; default framing for new images; image i into cell i; rejects empty / too many / template mismatch (old collage unchanged); clamps framing into a new cell shape (16:9 to 4:5); valid for every count 1..=36, every template and every format at max style (non-overlap, inside content, crops inside image); keeps framing after swap.

## Verification

- `cargo fmt --all --check` OK; `cargo clippy --all-targets -- -D warnings` OK
- `cargo test --workspace`: collage-core 152, dimuli-app 279, 0 failed
- `cargo test -p collage-core --lib with_images_`: 8 passed (>= 8)
- `git diff f1e5051 -- crates/dimuli-app Cargo.toml Cargo.lock crates/collage-core/Cargo.toml` empty

## Deviations from Plan

None.

## Self-Check: PASSED

Code by rust-coder. No commit.
