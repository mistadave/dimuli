# Roadmap: dimuli

## Overview

dimuli turns 1 to n photos into a single collage image on Android. The journey so far built everything that can be proven on the host: the WSL2 Android toolchain, the pure-Rust layout engine, the Slint editor with desktop preview, and the export renderer (Phases 1-4, complete). What remains is bringing it to a real phone: the Android shell with Photo Picker, MediaStore saving and sharing (Phase 5), polish for lifecycle, large images and error messages ending in the v1 acceptance test on a real Android 16 device (Phase 6), refreshing the developer docs for the new build flow (Phase 7), and lifting the 9-image limit (Phase 8, a committed follow-up beyond the v1 success metric).

Phase N corresponds to `docs/PLAN.md` milestone N (milestone 0, "record the plan", is the planning baseline and not a phase). Phases 1-4 were delivered before GSD adoption and are recorded here as complete work; they have no GSD plan files.

## Phases

**Phase Numbering:**
- Integer phases (1, 2, 3): Planned milestone work
- Decimal phases (2.1, 2.2): Urgent insertions (marked with INSERTED)

Decimal phases appear between their surrounding integers in numeric order.

- [x] **Phase 1: Tooling Setup** - WSL2 toolchain for Android: SDK, NDK r30, emulators with KVM, Rust targets, cargo-ndk
- [x] **Phase 2: Workspace and Layout Engine** - Cargo workspace and `collage-core`: templates, geometry, divider dragging, cover transform, swapping (completed 2026-11-13)
- [x] **Phase 3: Desktop Editor** - Slint UI with desktop preview: loading, editor, dividers, pan/zoom, swap, settings (completed 2026-11-13)
- [x] **Phase 4: Export Renderer** - JPEG export in `collage-core` with pixel test; desktop save to file (completed 2026-11-13)
- [x] **Phase 5: Android Shell** - Gradle project, Kotlin activity, JNI bridge, Photo Picker, MediaStore, sharing; running in the emulator and on a device
- [x] **Phase 6: Polish and v1 Acceptance** - Lifecycle, performance with large images, error messages, open review notes, real-device acceptance
- [x] **Phase 7: Developer Docs for the Android Build** - Replace `cargo-apk` commands in `CLAUDE.md` with the `cargo ndk` + Gradle flow
- [x] **Phase 8: More Than 9 Images** - Grid generator for counts above 9; raise `MAX_IMAGES` to 36 (D-06)
- [x] **Phase 9: Filters and Adjustments** - Filter presets plus manual adjustments (brightness, contrast, saturation, tint, fade, warmth, ...) in preview and export (completed 2026-12-12)
- [x] **Phase 10: Review Follow-ups and Release Prep** - signed Gradle release build, filter back to "Original", quit on bridge failure, edit the picked selection, dialog button padding (completed 2026-12-18)
- [x] **Phase 10.1: Auto-Collage** (completed 2026-12-18)
- [x] **Phase 10.1.1: GitHub Actions CI and APK Builds** (completed 2026-12-18)
- [x] **Phase 10.2: On-Device Image Recognition** - modern on-device model replaces the framework FaceDetector; reliable group photos, selfies and landscapes
- [x] **Phase 10.3: Trip and Scene Suggestions** - trips, mountains, beach and further scenes yield suggestions on real galleries instead of staying empty
- [x] **Phase 10.4: Place Names from OpenStreetMap** - for later: place names such as "Grindelwald" in the titles of location suggestions, based on OpenStreetMap data (completed 2026-12-29)
- [ ] **Phase 10.5: Place Pack Downloads in the App** - hosted OpenStreetMap packs, so that the settings menu offers countries, continents and the world (version 0.5.1)
- [ ] **Phase 11: Owner Upload Key**

## Phase Details

### Phase 1: Tooling Setup
**Goal**: A developer can build for and run Android from WSL2 (delivered as `docs/PLAN.md` milestone 1)
**Depends on**: Nothing (first phase)
**Requirements**: ENV-01
**Success Criteria** (what must be TRUE):
  1. `emulator -accel-check` reports KVM acceleration and `emulator -avd dimuli_api36` / `dimuli_api37` start in WSLg
  2. Android SDK (platform 37, build-tools 37.0.0, platform-tools) and NDK r30 `30.0.16248370` are installed under `~/Android/Sdk` with `ANDROID_HOME` / `ANDROID_NDK_HOME` set
  3. Rust targets `aarch64-linux-android` and `x86_64-linux-android` and `cargo-ndk` are installed
**Plans**: Pre-GSD (delivered as `docs/PLAN.md` milestone 1; no plan files)

### Phase 2: Workspace and Layout Engine
**Goal**: A host-testable `collage-core` crate computes collage layouts and image placement with no UI or Android dependency (delivered as `docs/PLAN.md` milestone 2)
**Depends on**: Phase 1
**Requirements**: LAYT-01, LAYT-02, LAYT-03, LAYT-04, LAYT-05
**Success Criteria** (what must be TRUE):
  1. For every image count 1-9 a template yields cell rectangles that do not overlap and respect spacing (unit-tested)
  2. Dragging a divider moves only its split and never makes a cell narrower than 5 % of the collage width (unit-tested)
  3. Pan and zoom keep the visible section inside the image (cover, zoom 1.0-5.0), and swapping exchanges the images of two cells (unit-tested)
**Plans**: Pre-GSD (delivered as `docs/PLAN.md` milestone 2; no plan files)

### Phase 3: Desktop Editor
**Goal**: Users can load images and edit a collage in a Slint UI that runs on the desktop (delivered as `docs/PLAN.md` milestone 3)
**Depends on**: Phase 2
**Requirements**: ENV-02, EDIT-01, EDIT-02, EDIT-03, EDIT-04, EDIT-05, EDIT-06, EDIT-07, EDIT-08, LICN-01
**Success Criteria** (what must be TRUE):
  1. `cargo run -p dimuli-app -- a.jpg b.png ...` shows a loading state and then the editor with the images in the first fitting template
  2. Dividers can be dragged, images panned and zoomed (pinch / wheel), and two images swapped by long-press and drag
  3. Template bar, settings panel (spacing, padding, corner radius, background) and the four aspect ratios update the canvas live
  4. Back in the editor asks for confirmation before returning to the start screen, and the start screen shows the Slint attribution
**Plans**: Pre-GSD (delivered as `docs/PLAN.md` milestone 3; no plan files)
**UI hint**: yes

### Phase 4: Export Renderer
**Goal**: A collage can be rendered to a JPEG that looks like the preview, and saved as a file on the desktop (delivered as `docs/PLAN.md` milestone 4)
**Depends on**: Phase 3
**Requirements**: EXPT-01, EXPT-02, EXPT-03, EXPT-04
**Success Criteria** (what must be TRUE):
  1. Export on the desktop writes `dimuli-<unix-seconds>.jpg` (3000 px long edge, quality 90) that matches the on-screen collage, never overwriting an existing file
  2. During export a busy overlay is shown and all input is swallowed
  3. A pixel test compares the rendered output at defined locations on a generated test image
  4. If a source image is missing or unreadable, the user sees a German message that says so, distinct from the general failure message
**Plans**: Pre-GSD (delivered as `docs/PLAN.md` milestone 4; no plan files)

### Phase 5: Android Shell
**Goal**: dimuli runs as a real Android app: users can pick images with the system Photo Picker, edit by touch, and save to the gallery or share (`docs/PLAN.md` milestone 5)
**Depends on**: Phase 4 (and Phase 1 tooling)
**Requirements**: ANDR-01, ANDR-02, ANDR-03, ANDR-04, ANDR-05, ANDR-06, ANDR-07, ANDR-08
**Success Criteria** (what must be TRUE):
  1. The APK built with `cargo ndk` + Gradle (`arm64-v8a`, `x86_64`) installs with `adb install` and launches to the start screen on emulators API 33, API 36 and API 37, and on real devices with Android 14 and Android 16
  2. Tapping "Bilder wählen" opens the system Photo Picker; selecting 3-5 images (up to 9) opens the editor with them, and cancelling the picker leaves the start screen unchanged
  3. With fingers on the touchscreen, user can drag dividers, pinch-zoom and pan an image, swap images by long-press, switch templates and change settings
  4. "Speichern" puts the collage into `Pictures/dimuli` without any permission prompt and it shows up in the gallery app (Google Photos); "Teilen" opens the system share sheet with the JPEG
  5. System bars never cover content (edge-to-edge also on Android 13/14), the back gesture asks for confirmation in the editor and returns to the start screen (and closes the app from there), and the native library passes the 16 KB alignment check (`zipalign -c -P 16`)
**Plans**: 8/8 plans executed

Plans:
- [x] 05-01-PLAN.md — Rust preparation: approved crates, lib name `dimuli`, Slint Android feature, scoped JNI lint exception, android_main + back-native skeleton; own inset path removed (D-13), Slint safe-area insets; host gates + cargo ndk build/clippy
- [x] 05-02-PLAN.md — Tracer: Gradle project + wrapper, Kotlin MainActivity, manifest, back JNI round trip, smoke.sh; APK launches on dimuli_api36, back closes; insets + rotation checked
- [x] 05-03-PLAN.md — Photo Picker slice: ACTION_PICK_IMAGES, cache copy, nativeImagesPicked; cancel/single/failure; editor back confirm
- [x] 05-04-PLAN.md — Save (MediaStore Pictures/dimuli) and share (own ShareProvider + chooser, no success message)
- [x] 05-05-PLAN.md — UI pass: landscape editor layout, settings chevron, readable Slint attribution, adaptive launcher icon
- [x] 05-06-PLAN.md — Emulator gate: AVD dimuli_api33, 16 KB / permission check script, full flow matrix on API 33 and 37
- [x] 05-07-PLAN.md — Real devices Android 14 + 16: connect (owner), install + smoke, finger tests (owner)
- [x] 05-08-PLAN.md — Milestone close: code review + critical fixes, design docs updated, milestone 5 ticked
**UI hint**: yes

### Phase 6: Polish and v1 Acceptance
**Goal**: The app stays correct and responsive in real use, and the v1 success metric is met on a real Android 16 device (`docs/PLAN.md` milestone 6, including the open M3/M4 review notes)
**Depends on**: Phase 5
**Requirements**: LIFE-01, PERF-01, ERRM-01, POLI-01, POLI-02, ACPT-01
**Success Criteria** (what must be TRUE):
  1. After pausing and resuming the app (home, app switcher, returning from the Photo Picker or share sheet) the collage and all edits are still there
  2. With large photos from a real camera, loading, dragging/panning/zooming and export complete without crash or out-of-memory and without visible stutter; the `DECODE_MAX_PIXELS` value for devices is decided and recorded
  3. Every failure (unreadable image, pick, export, save, share) shows a short German message saying what happened and what to do, with no technical details
  4. Changing the aspect ratio shows no flicker frame, desktop "Teilen" immediately reports "nicht verfügbar" without rendering first, and render tests use outputs of 64 px or less with `cargo test --workspace`, clippy and fmt green
  5. On a real Android 16 device, a user creates a collage from 1-9 images, saves it to the gallery, and sees it there (v1 success metric)
**Plans**: 8 plans

Plans:
- [x] 06-01-PLAN.md — Core: decode limits 64 MP / 256 MiB / edge as "too large" (D-08, D-17, D-18), preview with one copy, render tests <= 64 px
- [x] 06-02-PLAN.md — Messages: success auto-hide after 3 s (D-11), own du-form text per failure incl. "zu groß" (D-13), late-result guards
- [x] 06-03-PLAN.md — Rust-owned canvas size (no aspect flicker), gesture fast path, desktop share early-out
- [x] 06-04-PLAN.md — Android import: Kotlin ImageDecoder transcode HEIC/WebP/AVIF (PNG for alpha), downscale > 64 MP, failed-copy count over JNI
- [x] 06-05-PLAN.md — Lifecycle: restart notice (D-06, D-15), complete configChanges, review notes N1-N5, emulator pause/resume flows
- [x] 06-06-PLAN.md — Emulator verification: 50/80 MP, rotated, HEIC/WebP/alpha matrix with peak memory (D-10), API 33/37 matrix, device smoke
- [x] 06-07-PLAN.md — Code review + critical fixes, docs record limits and Phase 6 as built
- [x] 06-08-PLAN.md — Owner's final device test on Android 14 + 16 (ACPT-01 + deferred 05-07 checklist), device memory, milestones 5 and 6 ticked
**UI hint**: yes

### Phase 7: Developer Docs for the Android Build
**Goal**: A developer (or Claude) can build, install and run dimuli on the emulator by following `CLAUDE.md` alone (`docs/PLAN.md` milestone 7)
**Depends on**: Phase 5 (the documented commands must exist and be verified; kept in PLAN.md order after Phase 6)
**Requirements**: ENV-03
**Success Criteria** (what must be TRUE):
  1. `CLAUDE.md` lists the `cargo ndk` + Gradle commands for building, installing and viewing logs, and no `cargo-apk` commands remain
  2. Every documented command runs successfully as written in the WSL2 setup (emulator `dimuli_api36`)
  3. The project structure in `CLAUDE.md` includes the `android/` Gradle project next to the two crates
**Plans**: 1 plan

Plans:
- [x] 07-01-PLAN.md — CLAUDE.md: `cargo ndk` + Gradle build/check/install/start/log commands, Android lint, structure with `android/`; every command run as written on dimuli_api36; agent commands listed for the owner; milestone 7 ticked

### Phase 8: More Than 9 Images
**Goal**: Users can build a collage from more than 9 images; the image limit is raised from 9 to 36 (D-06, a 6x6 grid) (`docs/PLAN.md` milestone 8; committed follow-up beyond the v1 success metric)
**Depends on**: Phase 6 (hard dependency is Phase 5 for the emulator checks; Phase 6 performance work comes first)
**Requirements**: MANY-01, MANY-02, MANY-03
**Success Criteria** (what must be TRUE):
  1. Picking more than 9 images (e.g. 12 and 25; test sizes to be confirmed in discuss-phase) opens the editor with a valid grid layout in which all images are visible and no cells overlap
  2. The "too many images" hint no longer appears for selections up to the new limit of 36 (D-06), and the 1-9 image templates behave exactly as before
  3. With many images, dividers, pan/zoom, swap and export stay operable and stable on the emulator without out-of-memory
**Plans**: 6 plans

Plans:
- [x] 08-01-PLAN.md — Core: freeze 1-9 (legacy copy, raw-style geometry, green first), effective style `4/n` from 5 cells per line via `Collage::effective_style()` for geometry, drags and export (D-01..D-04)
- [x] 08-02-PLAN.md — Core: grid generator for 10-36 (two most balanced line counts, max 6 templates), `MAX_IMAGES` = 36 (D-06), validity and drag matrix for every format and style
- [x] 08-03-PLAN.md — App: preview edge by count, effective radius in the preview, scaled thumbnails, D-05/D-06 handle tests, loading overlay from "Bilder wählen" until the picker answers (D-08)
- [x] 08-04-PLAN.md — Emulator: 12 and 25 photos via the Photo Picker (load, divider drags, pan, swap, template, 16:9, save), peak memory, times, D-08 cancel and repeated taps
- [x] 08-05-PLAN.md — Code review + critical fixes, full gates, docs record the cap, preview budget, effective style and pick flow as built
- [x] 08-06-PLAN.md — Owner check on desktop (36 images), emulator or phone; cap 36 confirmed; milestone 8 ticked
**UI hint**: yes

## Progress

**Execution Order:**
Phases execute in numeric order: 1 → 2 → 3 → 4 → 5 → 6 → 7 → 8 → 9 → 10 → 10.1 → 10.1.1 → 10.2 → 10.3 → 10.4 → 10.5 → 11 (Phase 11, the store upload key, stays last)

| Phase | Plans Complete | Status | Completed |
|-------|----------------|--------|-----------|
| 1. Tooling Setup | n/a (pre-GSD) | Complete | - |
| 2. Workspace and Layout Engine | n/a (pre-GSD) | Complete | 2026-11-13 |
| 3. Desktop Editor | n/a (pre-GSD) | Complete | 2026-11-13 |
| 4. Export Renderer | n/a (pre-GSD) | Complete | 2026-11-13 |
| 5. Android Shell | 8/8 | Complete | 2026-11-15 |
| 6. Polish and v1 Acceptance | 8/8 | Complete | 2026-11-15 |
| 7. Developer Docs for the Android Build | 1/1 | Complete | 2026-11-15 |
| 8. More Than 9 Images | 6/6 | Complete | 2026-11-15 |
| 9. Filters and Adjustments | 11/11 | Complete | 2026-12-12 |
| 10. Review Follow-ups and Release Prep | 12/12 | Complete    | 2026-12-18 |
| 10.1. Auto-Collage | 24/24 | Complete    | 2026-12-18 |
| 10.1.1. GitHub Actions CI and APK Builds | 1/1 | Complete    | 2026-12-18 |
| 10.2. On-Device Image Recognition | 16/16 | Complete | 2026-12-22 |
| 10.3. Trip and Scene Suggestions | 7/7 | Complete | 2026-12-24 |
| 10.4. Place Names from OpenStreetMap | 4/4 | Complete | 2026-12-29 |
| 10.5. Place Pack Downloads in the App | 5/5 | Awaiting acceptance | - |

### Phase 9: Filters and Adjustments

**Goal:** Users can apply filter presets and fine-tune adjustments (brightness, contrast, saturation, colour/tint, fade, warmth, etc.) to the collage; the preview and the exported JPEG show the same result (docs/PLAN.md milestone 12; milestones 9-11 there were added outside GSD)
**Requirements**: FILT-01, FILT-02, FILT-03, FILT-04, FILT-05, FILT-06
**Success Criteria** (what must be TRUE):
  1. In the editor the user switches "Stil | Filter", taps one of 8 presets (thumbnails from the first image), scales it with "Stärke" 0-100 % and fine-tunes 9 sliders; moving a slider shows "Benutzerdefiniert" and greys out "Stärke"; "Original" resets everything and a double tap resets one slider; the panel works in portrait and landscape
  2. The preview follows a slider drag live without freezing the UI (filtering off the UI thread, newest values win), and holding "Vorher" shows the unfiltered collage
  3. The exported JPEG shows the same filter as the preview, including "Klarheit" at any zoom (image-relative radius), while background, spacing and padding keep their colour; a neutral filter exports exactly as before
  4. The filter survives template and format changes, is not saved, and every new collage starts at "Original"
  5. On the emulator with 9 and 36 large photos peak memory with an active filter, compare and export stays below 1 GiB, and on a real device a finger double tap resets a slider
**Depends on:** Phase 8
**Plans:** 11/11 plans complete

Plans:
**Wave 1**
- [x] 09-01-PLAN.md — Requirements FILT-01..06 with traceability, Phase 9 requirements line and success criteria, PROJECT.md scope, German milestone 12 in docs/PLAN.md
- [x] 09-02-PLAN.md — Core: Adjustments on Collage (D-01, D-03), shared apply_adjustments colour pipeline (LUTs), export filters image cells only (D-02), nine-slider order and 8 presets with intensity scaling (D-04, D-05, D-07, D-08)

**Wave 2** *(blocked on Wave 1 completion)*
- [x] 09-03-PLAN.md — Core: "Klarheit" as luma unsharp mask with image-relative radius DETAIL_SIGMA_REL (D-09), box blur, detail_px_for_crop in the export, scale-invariance tests

**Wave 3** *(blocked on Wave 2 completion)*
- [x] 09-04-PLAN.md — App: live filtered previews (one 'filter' job in flight, newest wins, stale dropped, D-14), unfiltered source kept, compare state (D-13), slider round trip and reset in the Backend

**Wave 4** *(blocked on Wave 3 completion)*
- [x] 09-05-PLAN.md — UI: "Stil | Filter" toggle, FilterPanel with nine bipolar sliders (portrait cap, landscape side panel, D-12), double-tap reset (D-11), press-and-hold "Vorher"

**Wave 5** *(blocked on Wave 4 completion)*
- [x] 09-06-PLAN.md — Presets strip with thumbnail slots (D-04, D-06), preset sets sliders, "Stärke", "Benutzerdefiniert" disables it, "Original" resets (D-07, D-10, D-11, D-15)

**Wave 6** *(blocked on Wave 5 completion)*
- [x] 09-07-PLAN.md — Preset thumbnails from the first image in a 'thumbnails' thread, once per collage, stale results dropped (D-06, D-14)

**Wave 7** *(blocked on Wave 6 completion)*
- [x] 09-08-PLAN.md — Owner tunes preset values and slider strengths on the desktop (checkpoint:decision), constants applied

**Wave 8** *(blocked on Wave 7 completion)*
- [x] 09-09-PLAN.md — Emulator: 9 and 36 photos, preset convergence, live drag without ANR, compare, double tap, export, peak memory below 1 GiB

**Wave 9** *(blocked on Wave 8 completion)*
- [x] 09-10-PLAN.md — Code review + critical fixes, full gates, docs record filters as built

**Wave 10** *(blocked on Wave 9 completion)*
- [x] 09-11-PLAN.md — Owner check on desktop, phone or emulator; milestone 12 ticked

### Phase 10: Review Follow-ups and Release Prep

**Goal:** Close the open review notes and prepare a store-ready build: a signed and minified release build (keystore outside the repo), the filter shows "Original" again when all sliders are neutral, the app quits cleanly when the JNI bridge cannot register, the user can go back and add or remove images from the current selection, and the share dialog's primary button gets enough padding (docs/PLAN.md milestone 13).
**Requirements**: REL-01, REL-02, REL-03, FILT-07, ANDR-09, SEL-01, SEL-02, SEL-03, SEL-04, SEL-05, SEL-06, POLI-03
**Success Criteria** (what must be TRUE):
  1. A release build signed with a key outside the repository (git-ignored `android/keystore.properties` or `DIMULI_*` environment variables) is shrunk by R8, keeps the JNI bridge, is not debuggable and passes `check-apk.sh` and the smoke test; without signing data it stops early with a clear message; an unchanged second build reports `buildRust` UP-TO-DATE
  2. When the JNI bridge cannot be registered or Slint cannot start, the app logs the error and closes instead of showing a dead UI
  3. Moving the filter sliders back to all-neutral by hand shows "Original" at 100 %
  4. Editor "Zurück" returns to the start screen without a dialog and keeps selection, collage, style, filter, aspect and framing; the start screen shows the selection with remove controls, "Bilder hinzufügen" (appends via the Photo Picker, then the editor), "Collage bearbeiten" and "Neue Collage" (asks, then clears everything); a changed count keeps aspect, style, filter and framing; the restart notice also covers a retained selection
  5. "Speichern und teilen" has theme-token padding and at 320 px the dialog's buttons stack instead of touching their edges
**Depends on:** Phase 9
**Plans:** 12/12 plans complete

Plans:
**Wave 1**
- [x] 10-01-PLAN.md — Requirements REL-01..03, FILT-07, ANDR-09, SEL-01..06, POLI-03 with traceability (A11Y-01 deferred, D-01), Phase 10 requirements line and success criteria, PROJECT.md scope, German milestone 13 in docs/PLAN.md
- [x] 10-02-PLAN.md — Filter back to "Original" at 100 % when manual changes end all-neutral (D-05); confirm dialog with default button padding that stacks at 320 px (D-10)
- [x] 10-03-PLAN.md — Core: Collage::with_images keeps aspect, style, filter and kept framing for a new image list (SEL-04, D-08)
- [x] 10-04-PLAN.md — Signed R8 release build (keystore outside the repo, JNI keep rule, not debuggable, fail-fast, incremental buildRust), clean exit on bridge failure (D-02..D-04, D-06), owner docs for the upload key

**Wave 2** *(blocked on Wave 1 completion)*
- [x] 10-05-PLAN.md — Selection plumbing: LoadRequest and discard outbox, Platform::forget_images, Kotlin append copy (img-<n>, URI dedupe) and validated forgetPicked (D-07, D-09)

**Wave 3** *(blocked on Wave 2 completion)*
- [x] 10-06-PLAN.md — Zurück keeps the collage (D-12); start offers "Collage bearbeiten" and "Neue Collage" with confirm (D-11); lifecycle flag follows the collage (SEL-06, D-14)

**Wave 4** *(blocked on Wave 3 completion)*
- [x] 10-07-PLAN.md — State: remove one image and append newly picked images, template re-chosen, style/filter/aspect/framing kept, picker limit = free slots (D-08, D-13)

**Wave 5** *(blocked on Wave 4 completion)*
- [x] 10-08-PLAN.md — Preview budget on add: oversized kept previews re-decoded at the new count's edge under the same id
- [x] 10-09-PLAN.md — Start-screen selection overview (SelectionGrid with remove badges, "Bilder hinzufügen", "Collage bearbeiten", "Neue Collage"), desktop check (D-11)

**Wave 6** *(blocked on Wave 5 completion)*
- [x] 10-10-PLAN.md — Emulator: selection flow, cache listings, restart notice, 9 + 27 memory on API 36; short flow on API 33/37; release APK end to end

**Wave 7** *(blocked on Wave 6 completion)*
- [x] 10-11-PLAN.md — Code review + critical fixes, full gates, docs record Phase 10 as built

**Wave 8** *(blocked on Wave 7 completion)*
- [x] 10-13-PLAN.md — Owner check on desktop, phone or emulator; milestone 13 ticked

### Phase 10.1: Auto-Collage (INSERTED)

**Goal:** dimuli suggests collages from the device gallery: 2-3 automatic suggestions on the start screen as mini previews, more through a criteria catalogue (17 criteria K1-K17: day, event, place, on this day, trip, revisits, weekend, month/season/year, holidays, mountains, golden hour, favourites, album, selfies, colour theme/black-and-white, same orientation, group photos/landscapes). Gallery access only after an explainer screen and the system dialog; GPS only after a separate second consent; everything stays on the device. Spec: docs/AUTO_COLLAGE_PLAN.md (subtasks A1-A10) (docs/PLAN.md milestone 14).
**Requirements**: CONS-01, CONS-02, CONS-03, CONS-04, CONS-05, AUTO-01, AUTO-02, AUTO-03, AUTO-04, AUTO-05, AUTO-06, AUTO-07, AUTO-08, AUTO-09, AUTO-10, AUTO-11
**Decisions:** O1 decided by the owner (D-20: one variant, exactly three media permissions); O2-O5 accepted defaults (D-21..D-24); owner accepted the recommendations for research questions 2-5 in 10.1-06 (D-25..D-28)

**Success Criteria** (what must be TRUE):
1. Without gallery access the app works as before and the start screen offers a suggestion card; every photo or location request is preceded by the own explainer screen, "Nicht jetzt" and back never open a system dialog, and the rationale and "permanently denied" (app settings) variants work
2. After photo access is granted, time-based suggestions appear as mini previews: 2-3 on the start screen, the rest in a catalogue of all 17 criteria with a grid per criterion; tapping one opens it in the editor exactly like a pick (after "Neue Collage" if a collage is retained)
3. GPS is read only after the separate in-app consent; "Nein danke" yields no GPS values and no location criteria; turning location off drops location suggestions at once; turning suggestions off stops the scan and clears `cacheDir/suggest/`
4. The APK declares exactly `READ_MEDIA_IMAGES`, `READ_MEDIA_VISUAL_USER_SELECTED` and `ACCESS_MEDIA_LOCATION` (`check-apk.sh`), and the permission matrix (grant, deny, deny permanently, partial, revoke while running) passes on API 33/36/37
5. With 3000 EXIF test photos with GPS on the emulator the first suggestions appear in < 2 s, the full scan ends in < 30 s, `VmHWM` stays < 400 MB and no ANR occurs; `cargo run -p dimuli-app -- --gallery <dir>` shows suggestions on the desktop
6. Every criterion K1-K17 and the shared rules have host tests (positive, threshold just missed, missing data); `cargo test --workspace`, clippy and fmt are green; the owner accepted the feature on desktop and Android

**Depends on:** Phase 10
**Plans:** 24/24 plans complete

Plans:
**Wave 1**
- [x] 10.1-01-PLAN.md — Requirements CONS-01..05, AUTO-01..11 with traceability, Phase 10.1 requirements line and success criteria, permission wording per D-20 (REL-02, Out of Scope, CODING_GUIDELINES §5), PROJECT.md scope
- [x] 10.1-02-PLAN.md — Core: suggest data model (D-12), date helpers without crates, suggest() end to end with K1
- [x] 10.1-03-PLAN.md — Manifest with exactly three media permissions + exact-set check-apk gate (CONS-05); test-gallery generator and verified emulator push/index recipe

**Wave 2** *(blocked on Wave 1 completion)*
- [x] 10.1-04-PLAN.md — Core: render_preview (D-15), haversine, 1 km grid clustering, NOAA sun elevation, color_stats
- [x] 10.1-05-PLAN.md — Kotlin GalleryScanner (MediaStore, EXIF, loadThumbnail, FaceDetector, batches) and the 3000-photo throughput spike

**Wave 3** *(blocked on Wave 2 completion)*
- [x] 10.1-06-PLAN.md — Owner decisions Q2-Q5 with the spike numbers (checkpoint:decision): thumbnails/workers, Platform additions, holiday windows, date fallback -> D-25..D-28
- [x] 10.1-07-PLAN.md — Core: shared rules (burst collapse, 4-9/12 selection, orientation, score, Jaccard dedupe, start pick)

**Wave 4** *(blocked on Wave 3 completion)*
- [x] 10.1-08-PLAN.md — Core: K2 events, K4 on this day, K7 weekend, K8 month/season/year review
- [x] 10.1-09-PLAN.md — Platform trait gallery methods and events (D-26), desktop --gallery, Android JNI calls

**Wave 5** *(blocked on Wave 4 completion)*
- [x] 10.1-10-PLAN.md — JNI batch decoder in native_events (D-28 date fallback, validation) and three natives, registered in Rust and declared in Kotlin together (app still starts)
- [x] 10.1-11-PLAN.md — Gallery model: GalleryConsent in settings.txt (reset keeps it), classify_access, commands, GalleryState merge
- [x] 10.1-12-PLAN.md — Core: K9 Swiss holidays (D-27), K12 favourites, K13 albums, K16 orientation variants

**Wave 6** *(blocked on Wave 5 completion)*
- [x] 10.1-13-PLAN.md — State: consent flow (explainer only path to a dialog), access lifecycle, toggles, new screens and back chain; controller commands
- [x] 10.1-14-PLAN.md — Core: K3 same place with "Zuhause", K5 trip, K6 revisits, K10 mountains, K11 golden hour

**Wave 7** *(blocked on Wave 6 completion)*
- [x] 10.1-15-PLAN.md — Debounced background suggest with stale-result drop, colour analysis job, immediate removal of location suggestions
- [x] 10.1-16-PLAN.md — Core: K14 selfies, K15 colour theme/black-and-white, K17 group photos/landscapes

**Wave 8** *(blocked on Wave 7 completion)*
- [x] 10.1-17-PLAN.md — Open a suggestion through the pick path (with "Neue Collage" confirmation); mini-preview queue (visible first, cap 60)

**Wave 9** *(blocked on Wave 8 completion)*
- [x] 10.1-18-PLAN.md — UI: Backend gallery interface, start-screen suggestions with cards, consent card, partial hint, German titles (desktop first)

**Wave 10** *(blocked on Wave 9 completion)*
- [x] 10.1-19-PLAN.md — UI: PermissionExplainer (all variants, spec texts), catalogue, criterion grid, settings switches (desktop)

**Wave 11** *(blocked on Wave 10 completion)*
- [x] 10.1-20-PLAN.md — Android: Kotlin permission flow, onResume/onStop, scanner wired to natives, openPhotos, cancel; emulator end to end

**Wave 12** *(blocked on Wave 11 completion)*
- [x] 10.1-21-PLAN.md — Emulator: D-19 measurement with 3000 photos, permission matrix API 33/36/37, ACCESS_MEDIA_LOCATION dialog observed

**Wave 13** *(blocked on Wave 12 completion)*
- [x] 10.1-22-PLAN.md — Owner calibrates K14/K15/K17 on own photos (checkpoint:decision); defaults or hidden list applied

**Wave 14** *(blocked on Wave 13 completion)*
- [x] 10.1-23-PLAN.md — Code review + critical fixes, full gates, docs (ARCHITECTURE, STORE_PLAN, PLAN, AUTO_COLLAGE_PLAN, CLAUDE.md commands)

**Wave 15** *(blocked on Wave 14 completion)*
- [x] 10.1-24-PLAN.md — Owner check on desktop, phone or emulator; milestone 14 ticked

### Phase 10.1.1: GitHub Actions CI and APK Builds (INSERTED)

**Goal:** GitHub Actions runs workspace checks on pushes to `main` and builds a verified Android APK for both ABIs on version tags (`vX.Y.Z` or `X.Y.Z`). The tag must match the declared app version. The debug APK is available as a workflow artifact and a downloadable GitHub Release asset.
**Requirements:** CI-01, CI-02
**Depends on:** Phase 10.1
**Success Criteria** (what must be TRUE):
1. A push to `main` runs formatting, Clippy and all workspace tests.
2. A version tag runs the tests and builds a two-ABI debug APK, checks its version, signature, alignment and permissions, then uploads it as an artifact and attaches it to the GitHub Release.
**Plans:** 1/1 plans complete

Plans:
- [x] 10.1.1-01-PLAN.md — Implement workflow, validate locally, push and verify both GitHub Actions runs.

### Phase 10.2: On-Device Image Recognition (INSERTED)

**Goal:** A modern on-device model replaces the framework `FaceDetector`, so that group photos and selfies are recognised reliably and real landscapes are told apart from other subjects (owner decision of 2026-12-18 after testing Phase 10.1 on their own photos: group photos were titled as landscapes, and a tyre counted as a landscape). Where recognition holds, the neutral title "Farbige Momente" can become "Landschaften" again. Constraints: runs fully on the device, no INTERNET permission, no telemetry, no person recognition. Research first: library and model (licence, APK size, 16 KB alignment, scan time against D-19); new dependencies need the owner's approval. Corresponds to milestone 15 in `docs/PLAN.md`.
**Requirements**: TBD
**Depends on:** Phase 10.1.1
**Plans:** 16/16 plans executed

The numbers follow the eight steps of the outline reviewed by the owner (10.2-16 was split off from 10.2-12 and runs right before it); work that does not depend on the model choice runs in parallel with the measurement track (waves 1-4), so the owner checkpoints do not block it.

Plans:
**Wave 1**
- [x] 10.2-01-PLAN.md — Comparison program outside the app (own Cargo project): YuNet end to end, hit rates, selfie origin, timing on Android
- [x] 10.2-09-PLAN.md — Calm interim results: shown start cards keep their place during a scan, a tap opens the photos shown, colours newest first

**Wave 2** *(blocked on Wave 1 completion)*
- [x] 10.2-02-PLAN.md — Comparison program: scene variants A/B/C, model export with pinned hashes, reference values (owner confirms the export packages)
- [x] 10.2-07-PLAN.md — Catalogue: K17 group photos and K18 landscapes as two criteria, nature and face-size rules, texts

**Wave 3** *(blocked on Wave 2 completion)*
- [x] 10.2-03-PLAN.md — Measurement with the owner's photos and the OnePlus, decision basis for D-04 (owner provides folder and phone)
- [x] 10.2-10-PLAN.md — Scan analyses only new or changed photos (in memory), thumbnails without analysis, desktop and Android

**Wave 4** *(blocked on Wave 3 completion)*
- [x] 10.2-04-PLAN.md — Owner approves library, models, image size and time limit (blocking, D-04); approved models with manifest and hash check
- [x] 10.2-11-PLAN.md — Store module: two files, tolerant reading, writer thread where deletion always wins; consent versions in settings.txt (not wired yet)

**Wave 5** *(blocked on Wave 4 completion)*
- [x] 10.2-05-PLAN.md — Approved runtime in the app, face recognition on the desktop from scan to suggestion, licences, APK baseline

**Wave 6** *(blocked on Wave 5 completion)*
- [x] 10.2-06-PLAN.md — Face recognition in the Android scan, FaceDetector removed, models once as APK assets, size gate <= 30 MB growth

**Wave 7** *(blocked on Wave 6 completion)*
- [x] 10.2-08-PLAN.md — Scene recognition in the scan on desktop and Android, landscapes from image content, time and memory

**Wave 8** *(blocked on Wave 7 completion)*
- [x] 10.2-16-PLAN.md — Deletion first: every switch, revoked access and the start delete stored data, no backup or device transfer (nothing is stored yet)

**Wave 9** *(blocked on Wave 8 completion)*
- [x] 10.2-12-PLAN.md — Storage, renewed consent and texts (D-21) together, later opt-in in the settings, documents

**Wave 10** *(blocked on Wave 9 completion)*
- [x] 10.2-13-PLAN.md — Calibration with the owner's photos, quality bar D-20, selfie origin D-09, real scan time (owner decides)

**Wave 11** *(blocked on Wave 10 completion)*
- [x] 10.2-14-PLAN.md — Code review and critical fixes, all gates incl. release APK, docs as built

**Wave 12** *(blocked on Wave 11 completion)*
- [x] 10.2-15-PLAN.md — Owner acceptance on the phone, then version 0.3.0 and milestone 15

### Phase 10.3: Trip and Scene Suggestions (INSERTED)

**Goal:** Location and scene criteria yield suggestions on real galleries instead of staying empty (owner request, 2026-12-18): improve "Reisen" and "In den Bergen", add "Am Strand" and evaluate further scenes, recognising scenes from image content and not only from GPS and altitude. First find out why they are empty (missing GPS, home detection, thresholds such as 1500 m or 50 km, the 24-month analysis window). Without matching photos a criterion stays empty; false hits are no solution. The constraints of Phase 10.2 apply. Corresponds to milestone 16 in `docs/PLAN.md`.
**Requirements**: TBD
**Depends on:** Phase 10.2
**Plans:** 7/7 plans complete

Plans:
**Wave 1**
- [x] 10.3-01-PLAN.md — Multi-motif recognition and real image-to-CLI tracer

**Wave 2** *(blocked on Wave 1 completion)*
- [x] 10.3-02-PLAN.md — Scan transport and compatible local analysis cache

**Wave 3** *(blocked on Wave 2 completion)*
- [x] 10.3-03-PLAN.md — Mountain suggestions and consent-aware grouping

**Wave 4** *(blocked on Wave 3 completion)*
- [x] 10.3-04-PLAN.md — Further scene criteria and golden-hour integration
- [x] 10.3-05-PLAN.md — Local calibration and benchmark tools

**Wave 5** *(blocked on Wave 4 completion)*
- [x] 10.3-06-PLAN.md — Measured thresholds and owner decision

**Wave 6** *(blocked on Wave 5 completion)*
- [x] 10.3-07-PLAN.md — Device acceptance, release checks and documentation

### Phase 10.4: Place Names from OpenStreetMap (INSERTED)

**Goal:** Suggestions based on location show a place name from OpenStreetMap data (e.g. "Grindelwald · Juli 2026" instead of "Gleicher Ort · Juli 2026"). Owner request of 2026-12-21, for later; not urgent and it does not block Phase 11. Corresponds to milestone 17 in `docs/PLAN.md`.
**Scope:** Resolve names on-device. Bundle Switzerland and let users download countries, continents or the world from the menu. All packages include named hamlets. Show available updates and download sizes, and start downloads and updates on user request. Aim for about 500,000 additional bytes in the initial release APK for the Swiss data and package management. Report the measured increase and reasons for exceeding the target. Optional downloads use device storage separately. Network access is for the catalogue and packages. Photo coordinates stay on-device.
**Research:** ODbL attribution and distribution, package sizes and hosting, and selection of reliable names for photo groups. See `.planning/phases/10.4-place-names-from-openstreetmap/10.4-CONTEXT.md`. Supersedes D-22 of Phase 10.1 and updates the location text in D-21 of Phase 10.2.
**Requirements**: PLACE-01, PLACE-02, PLACE-03, PLACE-04
**Depends on:** Phase 10.3
**Plans:** 4/4 plans complete

Plans:
**Wave 1**
- [x] 10.4-01-PLAN.md — Swiss directory and shared package format

**Wave 2** *(blocked on Wave 1 completion)*
- [x] 10.4-02-PLAN.md — Place names in existing suggestions

**Wave 3** *(blocked on Wave 2 completion)*
- [x] 10.4-03-PLAN.md — Optional country, continent and world packages

**Wave 4** *(blocked on Wave 3 completion)*
- [x] 10.4-04-PLAN.md — Package operations, release APK size and acceptance

### Phase 10.5: Place Pack Downloads in the App (INSERTED)

**Goal:** In the shipped app the settings menu offers further OpenStreetMap place data (countries, continents, world) for download, and the user sees what is installed. Owner request of 2026-12-29 for version 0.5.1. Corresponds to milestone 18 in `docs/PLAN.md`.
**Scope:** Publish the 216 packs and the catalogue on GitHub Pages under `dimuli.dstaeheli.ch` after explicit approval (host settled by the owner on 2026-12-29), and make that address the default in local, CI and release builds. Mark installed countries and show the update size separately from missing countries. Ask before large downloads and group deletions, show progress, allow cancelling, and no longer preselect the whole world. Test a wrong checksum and the overall download timeout. Update the privacy information for the host. Prove download, update and delete on the owner's phone.
**Out of scope:** Search in the country list, unless planning shows that it is needed.
**Research:** Cost and limits of the hosts are in `.planning/phases/10.4-place-names-from-openstreetmap/10.4-MEASUREMENTS.md`; open findings in `10.4-REVIEW.md` (WR-06, IN-01, IN-02, IN-04) and `10.4-SECURITY.md` (N-02 to N-05).
**Requirements**: PLACE-05, PLACE-06, PLACE-07
**Depends on:** Phase 10.4
**Plans:** 5 plans

Plans:
**Wave 1**
- [x] 10.5-01-PLAN.md — Screen "Ortsdaten verwalten", from the settings to an installed country
- [x] 10.5-02-PLAN.md — Pack data in the repository, publishing workflow and checks

**Wave 2** *(blocked on Wave 1 completion)*
- [x] 10.5-03-PLAN.md — Areas, separate sizes, row actions, questions and privacy text
- [x] 10.5-04-PLAN.md — Transfer with failure causes, cancelling and time limit

**Wave 3** *(blocked on Wave 2 completion)*
- [x] 10.5-05-PLAN.md — Progress and report, bundled checks, publishing and phone test

### Phase 11: Owner Upload Key

**Goal:** The owner creates the real Play upload key outside the repository (one-way once published, D-02) and a release APK signed with it passes check-apk, apksigner, not-debuggable and the emulator smoke test. Moved out of Phase 10 so the owner can do it whenever they choose; the release mechanism itself is done and proven with a test key in Phase 10.
**Requirements**: REL-01, REL-02 (owner-key part)
**Depends on:** Phase 10.3 (the store signing is the very last step, after the suggestion phases)
**Plans:** 1 plan

Plans:
- [ ] 11-01-PLAN.md — Owner creates the upload key (checkpoint:human-action, one-way, D-02); release APK signed with it passes the gates
