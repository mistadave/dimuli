---
phase: 10-review-follow-ups-and-release-prep
plan: 05
subsystem: dimuli-app, android
tags: [selection, cache, jni, platform]
requires: [10-02, 10-04]
provides: [LoadRequest, AppState discard outbox (take_discarded), Platform::forget_images, Kotlin forgetPicked, append copy with img-<n> counter and URI dedupe]
affects: [state::begin_loading/finish_loading/loading_failed/confirm_back, controller::start_loading/refresh]
key-files:
  created: []
  modified:
    - crates/dimuli-app/src/state.rs
    - crates/dimuli-app/src/controller.rs
    - crates/dimuli-app/src/view.rs
    - crates/dimuli-app/src/platform/mod.rs
    - crates/dimuli-app/src/platform/desktop.rs
    - crates/dimuli-app/src/platform/android.rs
    - android/app/src/main/kotlin/ch/staeheli/dimuli/MainActivity.kt
    - docs/ARCHITECTURE.md
requirements-completed: []
commits: 0
duration: ~1 h
completed: 2026-12-13
---

# Phase 10 Plan 05: Cache follows the Rust state (forget_images) — Summary

Every picked path the app drops goes through an outbox in `AppState` to `Platform::forget_images`; Kotlin keeps its cache copies across picks (append, monotonic `img-<n>`, URI dedupe) and deletes only validated files when told to.

## What was built

- `state.rs`: `LoadRequest { paths, truncated }`; private `discarded` outbox + `take_discarded()`. `begin_loading(paths) -> Option<LoadRequest>` cuts at `MAX_IMAGES` (tail forgotten), refused loads forget all paths. `finish_loading(request, results, failed_copies)` forgets failed/rejected images, leftover paths, all paths on a late result or when no collage can be built. `loading_failed(request)` forgets all. `confirm_back` forgets the path of every stored image.
- `controller.rs`: `start_loading` no longer truncates; uses `LoadRequest` (clone for the loader thread, clone for the failure path). `refresh()` drains `take_discarded()` in its own short borrow and calls `platform.forget_images` when non-empty.
- `platform/mod.rs`, `desktop.rs`: trait method `forget_images(Vec<PathBuf>)`; desktop is a documented no-op (never deletes).
- `platform/android.rs`: `forget_images` builds a `String[]` (non-UTF-8 paths logged and skipped), logs `forgetting {n} cached images`, calls `forgetPicked` with `([Ljava/lang/String;)V`; errors logged only. `android_main` logs `collage lost on restart: {value}`.
- `MainActivity.kt`: `selection` (URI string -> File) and `nextImage` on the io executor; `copyToCache` no longer wipes `picked`, skips known URIs, names copies `img-<n>`. Public `forgetPicked(paths)` in the JNI bridge region: returns at once, work on `io`, accepts only files whose canonical parent is `cacheDir/picked` and whose name matches `img-\d+`, drops the matching `selection` entries, logs `forgot <n> cached images`. The public method is covered by the 10-04 keep rule.
- `view.rs` (test helper only) and `docs/ARCHITECTURE.md` (trait line) adapted.

## Verification

- fmt ✓, clippy `--all-targets -D warnings` ✓, `cargo test --workspace`: collage-core 152, dimuli-app 291, 0 failed ✓
- Android clippy (`cargo ndk -t x86_64 --platform 33 clippy ...`) ✓
- `discard_` tests: 8 passed (7 required + `discard_unbuildable_collage_forgets_every_path`): truncated tail, failed results, refused load, late result, failed loader start, confirm_back, successful load forgets nothing, unbuildable collage.
- Gates: `paths.truncate(MAX_IMAGES)` in controller: 0; `take_discarded` in controller: 1; `deleteRecursively` in copyToCache: 0 ✓
- Emulator (emulator-5554, API 36, debug x86_64): `assembleDebug` ✓, smoke `SMOKE OK emulator-5554` ✓. Cache listings (`android/build/smoke/p10-05-ls-*.txt`):
  - after pick of 3: `img-0 img-1 img-2`
  - after back + Verwerfen: empty
  - after picking the same 3 photos again: `img-3 img-4 img-5` (loaded, not skipped)
  - after a final discard: empty
- `p10-05-logcat.txt`: `forgot 3 cached images` twice, `collage ready: 3 images` twice, `collage lost on restart: false`.

## Deviations from Plan

1. `view.rs` (not in the plan's file list) changed: its test helper `three_image_editor` called the old `begin_loading`/`finish_loading` signatures.
2. `docs/ARCHITECTURE.md`: added the `forget_images` line to the Platform trait listing.
3. Extra test `discard_unbuildable_collage_forgets_every_path`.
4. Test helpers: `begin(&mut state)` starts with `MAX_IMAGES` paths so existing tests can finish with any result count (leftover paths land in the outbox, which those tests do not assert); `loaded_at`, `paths`.
5. On the same-named edge: Kotlin dedupes only by URI string; no change to Rust identity (per plan).

## Self-Check: PASSED

Code by rust-coder. No commit.
