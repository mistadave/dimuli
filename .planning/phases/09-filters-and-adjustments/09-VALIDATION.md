---
phase: "9"
slug: "filters-and-adjustments"
# status lifecycle: draft (seeded by plan-phase) → validated (set by validate-phase §6)
# audit-milestone §5.5 distinguishes NOT-VALIDATED (draft) from PARTIAL (validated + nyquist_compliant: false) (#2117)
status: validated
nyquist_compliant: true
wave_0_complete: true
created: "2026-11-17"
---

# Phase 9 — Validation Strategy

> Per-phase validation contract for feedback sampling during execution.

---

## Test Infrastructure

| Property | Value |
|----------|-------|
| **Framework** | Rust built-in `#[test]` (`cargo test`), no extra crates; emulator checks via `adb` scripts (`android/scripts/smoke.sh`, logcat, `/proc/<pid>/status`) |
| **Config file** | none (workspace `Cargo.toml`; `clippy.toml` allows unwrap/expect/panic/indexing in tests) |
| **Quick run command** | `cargo test -p collage-core --lib <filter>` or `cargo test -p dimuli-app --lib <filter>` (the filter named in each task) |
| **Full suite command** | `cargo fmt --all --check && cargo clippy --all-targets -- -D warnings && cargo test --workspace` |
| **Android lint** | `ANDROID_JAR=$ANDROID_HOME/platforms/android-37.0/android.jar cargo ndk -t x86_64 --platform 33 clippy -p dimuli-app --lib -- -D warnings -A clippy::missing_const_for_thread_local` |
| **Estimated runtime** | ~5 s per filtered crate run after an incremental build; full gate ~1-2 min |

---

## Sampling Rate

- **After every task commit:** the task's filtered `cargo test … --lib <filter>` (checked for a non-zero passed count) plus `cargo clippy --all-targets -- -D warnings`
- **After every plan wave:** full suite command; Android lint when `dimuli-app` changed
- **Before `/gsd-verify-work`:** full suite green, desktop UI check, emulator performance/memory check, device double-tap check
- **Max feedback latency:** ~60 s for a crate test run, ~2 min for the full gate

---

## Per-Task Verification Map

Requirement-level map from `09-RESEARCH.md` § Validation Architecture; task IDs are filled in by the planner/executor.

| Requirement | Behavior | Test Type | Automated Command | File Exists | Status |
|-------------|----------|-----------|-------------------|-------------|--------|
| FILT-01 | Neutral adjustments bit-identical; `compose` with neutral filter equals today's output | unit | `cargo test -p collage-core --lib neutral` | ✅ | ✅ green |
| FILT-01 | Direction tests per slider; tone LUT monotonic at all extremes | unit | `cargo test -p collage-core --lib filter::tests` | ✅ | ✅ green |
| FILT-01 | `Adjustments::sanitized` / `set_adjustments` clamp; template/aspect changes keep adjustments (D-03) | unit | `cargo test -p collage-core --lib adjustments` | ✅ | ✅ green |
| FILT-01 | Export applies filter to image cells only; background/padding unchanged (D-02) | unit | `cargo test -p collage-core --lib render` | ✅ | ✅ green |
| FILT-02 | Box blur variance ≈ σ², flat unchanged, oversize radius safe | unit | `cargo test -p collage-core --lib blur` | ✅ | ✅ green |
| FILT-02 | Sharpening is scale invariant (N=32 vs N=64, σ = c·N) (D-09) | unit | `cargo test -p collage-core --lib sharpen_is_scale_invariant` | ✅ | ✅ green |
| FILT-02 | `detail_px_for_crop` consistent between preview and export | unit | `cargo test -p collage-core --lib detail` | ✅ | ✅ green |
| FILT-03 | 8 presets, Original neutral, intensity scaling | unit | `cargo test -p collage-core --lib preset` | ✅ | ✅ green |
| FILT-03 | State: preset/intensity/Custom/double-tap reset/Original/new collage (D-10, D-11, D-15) | unit | `cargo test -p dimuli-app --lib filter` | ✅ | ✅ green |
| FILT-04 | Job scheduling: one in flight, stale seq dropped, neutral clears (D-14) | unit | `cargo test -p dimuli-app --lib filter_job` | ✅ | ✅ green |
| FILT-04 | `filter_preview` leaves source buffer untouched | unit | `cargo test -p dimuli-app --lib filter_preview` | ✅ | ✅ green |
| FILT-04/05 | `cell_views` picks filtered vs unfiltered (compare, D-13) | unit | `cargo test -p dimuli-app --lib cell_views` | ✅ | ✅ green |
| FILT-01/04 | Preview == export end to end (±2 levels) | integration | `cargo test -p dimuli-app --lib preview_matches_export` | ✅ | ✅ green |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [x] `crates/collage-core/src/filter.rs` with its test module (neutral, directions, monotonic LUT, presets, box blur, scale invariance, detail scale)
- [x] `crates/collage-core/src/render.rs` tests: filter in export, background untouched, neutral bit-identical, sharpness on 1 and 36 images
- [x] `crates/dimuli-app/src/state.rs` tests: filter choice transitions, scheduling/stale drop, compare resets
- [x] `crates/dimuli-app/src/images.rs` tests: `filter_preview` CoW, preview == export
- [x] `crates/dimuli-app/src/view.rs` tests: cell image selection

No framework install needed.

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| Panel toggle "Stil \| Filter", preset strip, sliders, compare in portrait and landscape; settings sliders unchanged | FILT-05 | UI layout | `cargo run -p dimuli-app -- a.jpg b.png …` |
| Live drag with 9 and 36 large images stays responsive; VmHWM with filter + compare + export recorded | FILT-06 | Performance/memory on Android | `android/gradlew -p android assembleDebug -PrustAbis=x86_64`, `android/scripts/smoke.sh -s emulator-5554`, `/proc/<pid>/status` |
| Double tap on a slider resets it with a finger; exported JPEG visually matches the preview | FILT-06 | Touch tolerance, visual comparison | Real device via usbipd |

---

## Validation Sign-Off

- [x] All tasks have `<automated>` verify or Wave 0 dependencies
- [x] Sampling continuity: no 3 consecutive tasks without automated verify
- [x] Wave 0 covers all MISSING references
- [x] No watch-mode flags
- [x] Feedback latency < 120s
- [x] `nyquist_compliant: true` set in frontmatter

**Approval:** 2026-12-12 - approved by owner (desktop and emulator; real-phone finger check not performed, device not attached)
