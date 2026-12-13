---
phase: "10"
slug: "review-follow-ups-and-release-prep"
# status lifecycle: draft (seeded by plan-phase) → validated (set by validate-phase §6)
# audit-milestone §5.5 distinguishes NOT-VALIDATED (draft) from PARTIAL (validated + nyquist_compliant: false) (#2117)
status: draft
nyquist_compliant: false
wave_0_complete: false
created: "2026-12-13"
---

# Phase 10 — Validation Strategy

> Per-phase validation contract for feedback sampling during execution.

---

## Test Infrastructure

| Property | Value |
|----------|-------|
| **Framework** | Rust built-in `#[test]` (`cargo test`), no extra crates; Gradle task output (`--console=plain`); emulator checks via `adb` scripts (`android/scripts/smoke.sh`, `android/scripts/check-apk.sh`, logcat, `run-as ... ls cache/picked`, `/proc/<pid>/status`), `apksigner`, `aapt2`, `dexdump` |
| **Config file** | none (workspace `Cargo.toml`; `clippy.toml` allows unwrap/expect/panic/indexing in tests) |
| **Quick run command** | `cargo test -p dimuli-app --lib <filter>` or `cargo test -p collage-core --lib <filter>` (the filter named in each task, checked for a non-zero passed count) |
| **Full suite command** | `cargo fmt --all --check && cargo clippy --all-targets -- -D warnings && cargo test --workspace` |
| **Android lint** | `ANDROID_JAR=$ANDROID_HOME/platforms/android-37.0/android.jar cargo ndk -t x86_64 --platform 33 clippy -p dimuli-app --lib -- -D warnings -A clippy::missing_const_for_thread_local` |
| **Android build gates** | `android/gradlew -p android assembleDebug -PrustAbis=x86_64`; `android/scripts/check-apk.sh` (both ABIs; release: `android/scripts/check-apk.sh android/app/build/outputs/apk/release/app-release.apk`) |
| **Estimated runtime** | ~5 s per filtered crate run after an incremental build; full host gate ~1-2 min; release build several minutes (first one needs network) |

---

## Sampling Rate

- **After every task commit:** the task's filtered `cargo test … --lib <filter>` (non-zero passed count) plus `cargo clippy --all-targets -- -D warnings`
- **After every plan wave:** full suite command; Android lint when `dimuli-app` changed; `assembleDebug -PrustAbis=x86_64` when Android or Gradle files changed
- **Before `/gsd-verify-work`:** full suite green, release gates (10-04, 10-10), emulator selection flow and API matrix (10-10), owner check (10-13)
- **Max feedback latency:** ~60 s for a crate test run, ~2 min for the full host gate

---

## Per-Task Verification Map

| Task ID | Plan | Wave | Requirement | Threat Ref | Secure Behavior | Test Type | Automated Command | File Exists | Status |
|---------|------|------|-------------|------------|-----------------|-----------|-------------------|-------------|--------|
| 10-01-01 | 01 | 1 | all twelve IDs | T-10-01 | — | docs gate | `node "$HOME/.claude/gsd-core/bin/gsd-tools.cjs" query init.plan-phase 10` (phase_req_ids) | ✅ | ⬜ pending |
| 10-01-02 | 01 | 1 | all twelve IDs | T-10-SC | no code touched | docs gate | `git diff --quiet f1e5051 -- CLAUDE.md docs/ARCHITECTURE.md crates android` | ✅ | ⬜ pending |
| 10-02-01 | 02 | 1 | FILT-07 | T-10-02 | slider index via get, clamped | unit | `cargo test -p dimuli-app --lib filter_neutral_` | ❌ W0 (red-first in task) | ⬜ pending |
| 10-02-02 | 02 | 1 | POLI-03 | T-10-03 | no binding loop | build + human-check | `cargo build -p dimuli-app` | ✅ | ⬜ pending |
| 10-03-01 | 03 | 1 | SEL-04 | T-10-04 | counts and template checked | unit | `cargo test -p collage-core --lib with_images_` | ❌ W0 (red-first in task) | ⬜ pending |
| 10-03-02 | 03 | 1 | SEL-04 | T-10-04 | valid for every count/template/format | unit | `cargo test -p collage-core --lib with_images_` | ❌ W0 (red-first in task) | ⬜ pending |
| 10-04-01 | 04 | 1 | REL-01, REL-02, ANDR-09 | T-10-05, T-10-07, T-10-08 | keystore.properties ignored; not debuggable; clean exit on bridge failure | gradle + emulator | `android/scripts/check-apk.sh android/app/build/outputs/apk/release/app-release.apk`; nokeep logcat gate | ✅ scripts | ⬜ pending |
| 10-04-02 | 04 | 1 | REL-01, REL-02, REL-03 | T-10-06 | fails before buildRust without signing data | gradle | `android/gradlew -p android assembleRelease -PrustAbis=x86_64 --console=plain` (no data); `assembleDebug` twice (UP-TO-DATE) | ✅ | ⬜ pending |
| 10-04-03 | 04 | 1 | REL-01 | T-10-05 | no test password tracked | docs gate | `grep -c 'keytool -genkeypair' docs/STORE_PLAN.md` | ✅ | ⬜ pending |
| 10-05-01 | 05 | 2 | SEL-02, SEL-03, SEL-05 | T-10-11, T-10-14 | every dropped path forgotten; desktop never deletes | unit | `cargo test -p dimuli-app --lib discard_` | ❌ W0 (red-first in task) | ⬜ pending |
| 10-05-02 | 05 | 2 | SEL-02, SEL-03 | T-10-10, T-10-12 | delete only canonical cacheDir/picked/img-<n> | emulator | `run-as ch.staeheli.dimuli ls cache/picked` listings (p10-05-ls-*.txt) | ✅ | ⬜ pending |
| 10-06-01 | 06 | 3 | SEL-01, SEL-05, SEL-06 | T-10-15, T-10-16 | discard only behind the dialog | unit | `cargo test -p dimuli-app --lib retained_` | ❌ W0 (red-first in task) | ⬜ pending |
| 10-06-02 | 06 | 3 | SEL-01, SEL-05 | — | — | build + human-check | `cargo build -p dimuli-app` | ✅ | ⬜ pending |
| 10-07-01 | 07 | 4 | SEL-03, SEL-04 | T-10-18 | remove index validated | unit | `cargo test -p dimuli-app --lib selection_remove_` | ❌ W0 (red-first in task) | ⬜ pending |
| 10-07-02 | 07 | 4 | SEL-02, SEL-04 | T-10-19, T-10-20 | cap 36; kept paths never forgotten | unit | `cargo test -p dimuli-app --lib selection_add_` | ❌ W0 (red-first in task) | ⬜ pending |
| 10-08-01 | 08 | 5 | SEL-02 | T-10-21, T-10-22 | preview budget; reload paths never forgotten | unit | `cargo test -p dimuli-app --lib preview_budget_` | ❌ W0 (red-first in task) | ⬜ pending |
| 10-08-02 | 08 | 5 | SEL-02 | T-10-21 | budget invariant over add sequences | unit | `cargo test -p dimuli-app --lib preview_budget_` | ❌ W0 (red-first in task) | ⬜ pending |
| 10-09-01 | 09 | 5 | SEL-03 | T-10-23, T-10-24 | — | unit + build | `cargo test -p dimuli-app --lib selection_view_` | ❌ W0 (red-first in task) | ⬜ pending |
| 10-09-02 | 09 | 5 | SEL-02 | — | — | build + human-check | `cargo build -p dimuli-app` | ✅ | ⬜ pending |
| 10-10-01 | 10 | 6 | SEL-01..06, FILT-07, POLI-03 | T-10-25, T-10-26 | cache empty after Neue Collage; VmHWM < 1 GiB | emulator | logcat and listing gates (p10-10-flow-logcat.txt, p10-10-ls.txt, p10-10-mem-36.txt) | ✅ | ⬜ pending |
| 10-10-02 | 10 | 6 | SEL-01..05, REL-02 | T-10-27 | 14 bridge members survive R8 | emulator + release | `android/scripts/check-apk.sh android/app/build/outputs/apk/release/app-release.apk`; dex and release logcat gates | ✅ | ⬜ pending |
| 10-11-01 | 11 | 7 | all twelve IDs | T-10-28, T-10-SC | review checklist; no new dependency | review + full gates | full suite + Android lint + `scripts/update-licenses.sh --check` + check-apk + smoke | ✅ | ⬜ pending |
| 10-11-02 | 11 | 7 | all twelve IDs | T-10-29 | — | docs gate | `grep -c 'forgetPicked' docs/ARCHITECTURE.md` | ✅ | ⬜ pending |
| 10-12-02 | 12 | 8 | REL-01, REL-02 | T-10-30, T-10-31 | owner key outside the repository, never read | release | apksigner/check-apk/smoke gates on p10-12-owner-key.txt (or postponement) | ✅ | ⬜ pending |
| 10-13-01 | 13 | 9 | all twelve IDs | T-10-33, T-10-34 | phone only gets smoke.sh | kit gates | `grep -q 'SMOKE OK emulator-5554' android/build/smoke/p10-13-smoke-5554.txt` | ✅ | ⬜ pending |
| 10-13-02 | 13 | 9 | all twelve IDs | — | — | manual (owner) | — | n/a | ⬜ pending |

*Status: ⬜ pending · ✅ green · ❌ red · ⚠️ flaky*

---

## Wave 0 Requirements

- [ ] `crates/dimuli-app/src/state.rs` tests `filter_neutral_*`, `discard_*`, `retained_*`, `selection_remove_*`, `selection_add_*`, `preview_budget_*` (written red-first inside the TDD tasks of 10-02, 10-05, 10-06, 10-07, 10-08)
- [ ] `crates/collage-core/src/collage.rs` tests `with_images_*` (10-03)
- [ ] `crates/dimuli-app/src/images.rs` and `crates/dimuli-app/src/view.rs` tests `preview_budget_*` and `selection_view_*` (10-08, 10-09)
- [ ] `android/keystore.properties.example` and the `.gitignore` entry (10-04)

*No new test framework or crate is needed; existing infrastructure covers all phase requirements.*

---

## Manual-Only Verifications

| Behavior | Requirement | Why Manual | Test Instructions |
|----------|-------------|------------|-------------------|
| Confirm dialog side by side when wide, stacked at 320 px, labels padded | POLI-03 | Rendered layout at a resized window; no headless Slint render test | 10-02 Task 2 human-check; 10-10 share-dialog screenshot; owner step 3 in 10-13 |
| Start-screen overview wraps and scrolls, buttons stay visible; finger use of the remove badge | SEL-02, SEL-03 | Layout and touch feel | 10-09 Task 2 human-check; 10-10 screenshots; owner step 4 in 10-13 |
| Owner creates the upload key and signing data | REL-01 | Secrets belong to the owner only | 10-12 Task 1 (checkpoint:human-action) |
| TalkBack reads labels | (A11Y-01, deferred) | Not possible with Slint 1.18/1.19 on Android (D-01) | Not tested in this phase |

---

## Validation Sign-Off

- [ ] All tasks have `<automated>` verify or Wave 0 dependencies
- [ ] Sampling continuity: no 3 consecutive tasks without automated verify
- [ ] Wave 0 covers all MISSING references
- [ ] No watch-mode flags
- [ ] Feedback latency < 60s per task test run
- [ ] `nyquist_compliant: true` set in frontmatter

**Approval:** pending
