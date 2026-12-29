# Requirements: dimuli

**Defined:** 2026-11-13
**Core Value:** A user can turn a handful of photos into one well-arranged collage image and get it into their gallery in a few taps.

Source: derived from `docs/PLAN.md` (v1 scope, milestones, verification plan), `docs/ARCHITECTURE.md` (behavior, limits) and `docs/CODING_GUIDELINES.md`. No PRD with acceptance criteria exists; requirement wording and the verification criteria in the roadmap are derived, not quoted. Requirements delivered by docs/PLAN.md milestones 1-4 are marked complete (verified by unit tests and desktop runs, not yet on Android).

## v1 Requirements

Requirements for the first release. v1 success metric: on a real Android 16 device, a user can create a collage from 1-9 images and save it to the gallery.

### Developer Environment

- [x] **ENV-01**: The WSL2 toolchain for Android work is in place: Android SDK + NDK r30, emulator AVDs `dimuli_api36` and `dimuli_api37` running with KVM, Rust targets `aarch64-linux-android` and `x86_64-linux-android`, `cargo-ndk`, and `ANDROID_HOME` / `ANDROID_NDK_HOME` set
- [x] **ENV-02**: A developer can preview the full app on the desktop with `cargo run -p dimuli-app -- a.jpg b.png` (images as CLI arguments, no file dialog)
- [x] **ENV-03**: `CLAUDE.md` documents the `cargo ndk` + Gradle build, install and log flow and the project structure (including `android/`), and no longer lists `cargo-apk` commands

### Layout Engine (collage-core)

- [x] **LAYT-01**: Templates exist for every image count from 1 to 9 (balanced grids, plus "large image left/top" variants for 3-5), and a different template can be applied to an existing collage while keeping all images
- [x] **LAYT-02**: Cell rectangles are computed in collage units from a binary split tree; they never overlap, spacing is exact, and equal ratios yield equally sized cells
- [x] **LAYT-03**: Dragging a divider changes only its split ratio and clamps so that no cell becomes narrower than 5 % of the collage width
- [x] **LAYT-04**: Every image fills its cell in cover mode: zoom is limited to 1.0-5.0, panning keeps the visible section inside the image, and one crop function serves both preview and export
- [x] **LAYT-05**: Two cells' images can be swapped, with hit-testing to find the target cell

### Editor (desktop UI)

- [x] **EDIT-01**: Given 1-9 images, the app loads them in the background with previews of at most 2048 px (loading state shown) and opens the editor with the first fitting template; extra images beyond 9 are dropped with a visible hint
- [x] **EDIT-02**: User can drag dividers with mouse or touch using handles with a touch target of at least 48 px
- [x] **EDIT-03**: User can pan an image inside its cell by dragging and zoom it by pinch or mouse wheel (around the gesture center / pointer)
- [x] **EDIT-04**: User can swap two images by long-pressing one (500 ms) and dragging it onto another cell
- [x] **EDIT-05**: User can switch the template of the current collage from a template bar below the canvas
- [x] **EDIT-06**: User can set spacing, padding, corner radius and background color in an expandable settings panel; values are clamped to valid limits so 9 cells stay visible
- [x] **EDIT-07**: User can choose the aspect ratio 1:1, 4:5, 9:16 or 16:9
- [x] **EDIT-08**: Back in the editor asks for confirmation before returning to the start screen (the collage is lost); back on the start screen is reported as not handled so the platform can close the app; during export back has no effect (superseded by SEL-01/SEL-05 in Phase 10: Zurück keeps the collage, "Neue Collage" asks)

### Licensing

- [x] **LICN-01**: The start screen shows the Slint attribution (`AboutSlint`) as required by the Slint Royalty-free License 2.0

### Export

- [x] **EXPT-01**: User can export the collage as a JPEG (3000 px long edge, quality 90) rendered off the UI thread behind a busy overlay that swallows input; the result matches the preview crop
- [x] **EXPT-02**: The renderer handles real-world sources safely: EXIF orientation, alpha (premultiplied scaling), 16-bit/grayscale input, corner radius with antialiasing, background alpha blended over white, images decoded one at a time with a 100 MP decode limit
- [x] **EXPT-03**: On the desktop, saving writes `dimuli-<unix-seconds>.jpg` into the working directory without ever overwriting an existing file
- [x] **EXPT-04**: When export fails, the user sees a German message that distinguishes a missing/unreadable source image from a general failure, and the error is logged

### Android Platform

- [x] **ANDR-01**: A Gradle project under `android/` (Kotlin `MainActivity : NativeActivity`, manifest, minSdk 33 / targetSdk 37) packages `libdimuli.so` built by `cargo ndk` for `arm64-v8a` and `x86_64`; the APK installs and launches to the start screen on emulators API 33, API 36 and API 37 (new AVD `dimuli_api33`) and on real devices with Android 14 and Android 16
- [x] **ANDR-02**: User can pick up to 9 images with the system Photo Picker; the selected URIs are copied into the app cache and delivered to Rust via the JNI bridge; cancelling the picker leaves the start screen unchanged
- [x] **ANDR-03**: User can save the collage to the gallery through `MediaStore.Images` (`Pictures/dimuli`) without any storage permission, and sees a success or error message
- [x] **ANDR-04**: User can share the collage via the system share sheet (cache file, own minimal `ContentProvider` instead of AndroidX `FileProvider`, `ACTION_SEND`), and sees an error message if sharing fails
- [x] **ANDR-05**: The UI is edge-to-edge on every supported version (enabled explicitly on Android 13/14, where it is not enforced): system-bar insets reach the UI through Slint's built-in Android `safe-area-insets` (Kotlin only enables edge-to-edge on Android 13/14), so no content is covered by status or navigation bars
- [x] **ANDR-06**: The back gesture works (Predictive Back callback forwarded to Rust): in the editor it asks for confirmation and returns to the start screen, on the start screen it closes the app (superseded by SEL-01/SEL-05 in Phase 10: Zurück keeps the collage, "Neue Collage" asks)
- [x] **ANDR-07**: The native library is 16 KB page aligned, verified with `zipalign -c -P 16` or the APK Analyzer
- [x] **ANDR-08**: All editor interactions work with fingers on Android (divider drag, pinch zoom, pan, long-press swap, template bar, settings panel), including the swallowed-input busy overlay during export

### Robustness and Polish

- [x] **LIFE-01**: Pausing and resuming the app (home button, app switcher, returning from Photo Picker or share sheet) keeps the current collage and all edits
- [x] **PERF-01**: Large photos (e.g. 12 MP and above from a real device camera) load, edit and export without crash, out-of-memory or visible gesture stutter; pointer events during a gesture update only the affected cells (no full snapshot allocation); loading avoids the unnecessary pixel-buffer copy; the `DECODE_MAX_PIXELS` value for devices (100 MP vs 64 MP) is decided and recorded
- [x] **ERRM-01**: Every failure path (unreadable image, pick failure, export, save, share) shows a short German message that says what happened and what the user can do, without technical details, and logs the error with `log::error!`
- [x] **POLI-01**: Changing the aspect ratio shows no intermediate one-frame flicker (M3 review note)
- [x] **POLI-02**: Render tests use output sizes of at most 64 px as required by the coding guidelines, and desktop "Teilen" reports "nicht verfügbar" immediately instead of rendering the collage first (M4 review notes)
- [x] **ACPT-01**: On a real Android 16 device, a user can create a collage from 1-9 images and save it to the gallery, and the saved image appears in the gallery app (v1 success metric)

## Post-v1 Requirements (committed, Phase 8)

Committed follow-up work from `docs/PLAN.md` milestone 8. Out of scope for the v1 success metric (1-9 images) but kept as a roadmap phase.

### Many Images

- [x] **MANY-01**: A grid generator in `templates` produces a valid layout (no overlaps, correct spacing) for any image count above 9, in addition to the existing templates for 1-9
- [x] **MANY-02**: The fixed `MAX_IMAGES` limit of 9 is raised to 36 (D-06, 6x6 grid; cells simply get smaller): picking and loading accept more than 9 images (up to 36) and the "too many images" hint no longer appears for selections up to 36
- [x] **MANY-03**: Memory use and usability with many images are verified in the emulator (loading, dividers, pan/zoom, swap and export remain operable and stable)

## Post-v1 Requirements (committed, Phase 9)

Moved from v2 by the Phase 9 discussion on 2026-11-17; committed follow-up work beyond the v1 success metric.

### Filters

- [x] **FILT-01**: Filters and adjustments apply to the whole collage with one filter state for all images (D-01) and only to image pixels; background, spacing and padding keep their colour (D-02). `collage-core` stores the adjustments (9 integer sliders, neutral 0) on `Collage` like `Style`; they survive template and format changes and are reset only by "Original" or a new collage (D-03). One shared function applies them for preview and export; a neutral filter leaves the export bit-identical.
- [x] **FILT-02**: The clarity slider ("Klarheit") is a luma unsharp mask whose radius is a fixed fraction (`DETAIL_SIGMA_REL`) of the image's short edge at the resolution being filtered, so the preview (previews up to 2048 px) and the export look the same at any zoom (D-09); host tests prove scale invariance.
- [x] **FILT-03**: User can pick one of 8 presets (Original, Lebendig, Warm, Kühl, Vintage, Schwarzweiß, Sepia, Dramatisch) that are only sets of slider values (D-04, D-05), scale it with an intensity slider 0-100 % that visibly moves the sliders (D-07), and fine-tune 9 sliders (Helligkeit, Kontrast, Lichter, Schatten, Sättigung, Wärme, Tönung, Verblassen, Klarheit; D-08). Moving a slider switches to "Benutzerdefiniert" and disables the intensity slider (D-10); "Original" resets everything and a double tap resets one slider (D-11).
- [x] **FILT-04**: The preview updates live while a slider is dragged: filtered previews are computed off the UI thread, one image per short-lived job, the newest values win and stale results are dropped (D-14); the unfiltered previews stay as the source; filtered buffers exist only while the filter is not neutral; the filter is not persisted and every new collage starts at "Original" (D-15).
- [x] **FILT-05**: The editor has a "Stil | Filter" toggle; the filter panel shows the preset strip with thumbnails rendered from the first image (D-06), the intensity slider and the 9 sliders, and works in portrait (scrollable, below the canvas) and landscape (side panel) (D-12); holding "Vorher" shows the unfiltered previews (D-13).
- [x] **FILT-06**: Verified on the emulator with 9 and 36 large photos and on a real device: live slider drags keep the UI responsive, peak memory with an active filter, compare and export is recorded and stays below 1 GiB, a finger double tap resets a slider, and the exported JPEG matches the preview.

## Post-v1 Requirements (committed, Phase 10)

From the full code review of 2026-12-12 and the store preparation (10-CONTEXT.md); committed follow-up work beyond the v1 success metric.

### Release Build

- [x] **REL-01**: A `release` build type is signed with a key kept outside the repository; path, alias and passwords come from the git-ignored `android/keystore.properties` or the environment variables `DIMULI_STORE_FILE`, `DIMULI_STORE_PASSWORD`, `DIMULI_KEY_ALIAS`, `DIMULI_KEY_PASSWORD`; without complete signing data `assembleRelease`/`bundleRelease` stop before the Rust build with a message that names both options and no secret value; nothing secret is committed or printed (D-02).
- [x] **REL-02**: The release build runs R8 code and resource shrinking with keep rules for every `MainActivity` member that Rust calls or registers by name, is not debuggable, and the release APK passes `android/scripts/check-apk.sh` (16 KB alignment, exactly the media permissions of CONS-05, SDK levels) and the smoke test (D-03, D-04).
- [x] **REL-03**: The Gradle task `buildRust` declares the Rust sources, Cargo files and ABI list as inputs and `src/main/jniLibs` as output, so an unchanged second build reports it UP-TO-DATE and a new or changed file under `crates/` reruns it; the Rust library is built in release mode for both build types (D-04).

### Review Follow-ups

- [x] **FILT-07**: When manual slider changes (drag or double-tap reset) leave all nine filter sliders neutral, the filter choice switches to preset "Original" with intensity 100 % instead of staying "Benutzerdefiniert" (D-05).
- [x] **ANDR-09**: If `slint::android::init` or the JNI `register_natives` fails at start, the app logs the error and closes (the activity is finished and `android_main` returns) instead of showing a UI whose platform results never arrive (D-06).
- [x] **POLI-03**: The confirm dialog's buttons use the theme's default text padding (no magic numbers), so "Speichern und teilen" never touches its button edges; when both buttons do not fit side by side (e.g. at the minimum window width of 320 px) they stack vertically with the primary action on top; the "Neue Collage" dialog uses the same component (D-10).

### Image Selection

- [x] **SEL-01**: "Zurück" in the editor (button or system back) returns to the start screen without a dialog and keeps the picked images and their cache copies, the collage (template, dividers, framing), style, filter and aspect; "Collage bearbeiten" on the start screen returns to the unchanged editor (D-07, D-08a, D-12).
- [x] **SEL-02**: With a retained selection, "Bilder hinzufügen" opens the system Photo Picker for the remaining slots (36 minus the current count), appends the new images (photos already in the selection are skipped) and opens the editor (D-11, D-13); previews stay within the preview memory budget of the new count.
- [x] **SEL-03**: The start screen shows the retained selection as thumbnails, each with a remove control; removing an image deletes its cache copy; removing the last image returns to the empty start screen (D-11).
- [x] **SEL-04**: When the image count changes, aspect, style, filter (choice, intensity, sliders) and the framing of every kept image stay; the template is re-chosen for the new count and dividers start fresh (D-08).
- [x] **SEL-05**: "Neue Collage" on the start screen asks for confirmation and then discards the selection, the collage, the filter and all cache copies and shows the empty start screen; system back on the start screen still closes the app, also with a retained selection (D-08a, D-11, D-14).
- [x] **SEL-06**: The "collage open" lifecycle flag is true whenever a collage is retained (also on the start screen), so the existing restart notice appears after the system killed the process (D-14).

## Post-v1 Requirements (committed, Phase 10.1)

Auto-collage from the device gallery follows `docs/AUTO_COLLAGE_PLAN.md` and `10.1-CONTEXT.md` and extends beyond the v1 success metric.

### Consent and Permissions

- [x] **CONS-01**: Gallery access is opt-in and never requested at app start; every photo or location request is preceded by dimuli's own `PermissionExplainer` screen (what for, what is read, what does not happen; German texts verbatim from `docs/AUTO_COLLAGE_PLAN.md`); the system dialog opens only after "Weiter"; "Nicht jetzt" and back never open a system dialog; the rationale variant and the "permanently denied" variant (button opens the Android app settings) exist (D-01, D-02).
- [x] **CONS-02**: The access state `Unknown | Granted | Partial | Denied | DeniedPermanently` is derived live from the `READ_MEDIA_IMAGES` / `READ_MEDIA_VISUAL_USER_SELECTED` grants (only a "requested once" marker is stored, never the grant) and re-checked on every `onResume`; `Partial` shows "Nur ausgewählte Fotos" with "Auswahl ändern"; losing access drops all gallery data (D-05).
- [x] **CONS-03**: GPS is a separate second consent, shown once right after photo access is granted and later only on request (catalogue, settings), persisted as `gallery_location = granted | declined | unasked` in `settings.txt` and kept by "Zurücksetzen"; only on `granted` does Kotlin call `MediaStore.setRequireOriginal` and read GPS tags; granting later reads GPS in a second pass; "Nein danke" leaves no GPS value in memory or log; only K3, K5 and K6 strictly need location, the mountain and sunset content matches and the other motifs stay available (D-03; Phase 10.3).
- [x] **CONS-04**: The settings screen has the persisted toggles "Vorschläge anzeigen" and "Ortsdaten nutzen" and the button "App-Berechtigungen öffnen"; location off drops all GPS values from memory and storage at once and suppresses location-derived material (suggestions influenced by location are dropped and recomputed; content-based motifs stay); suggestions off stops the scan, clears `cacheDir/suggest/` and hides the suggestion section (D-04).
- [x] **CONS-05**: The manifest declares exactly `READ_MEDIA_IMAGES`, `READ_MEDIA_VISUAL_USER_SELECTED` and `ACCESS_MEDIA_LOCATION` (one variant, no flavors, no `INTERNET`); `android/scripts/check-apk.sh` fails for a missing or any additional permission (D-06, D-20).

### Suggestion Engine (collage-core)

- [x] **AUTO-01**: `collage_core::suggest` is pure and host-tested: data model `PhotoInfo`, `Suggestion`, `Criterion`, `SuggestionTitle`, `SuggestParams` (all thresholds in `SuggestParams::default()`), `suggest(photos, today_local, params)`, local-date arithmetic without new crates, `easter_sunday`, haversine and 1 km grid clustering, `sun_elevation_deg` (NOAA approximation) and `color_stats` (D-12).
- [x] **AUTO-02**: Time-based criteria K1 (same day), K2 (event/period), K4 (on this day), K7 (weekend), K8 (month/season/year review), K9 (Swiss holidays), K12 (favourites), K13 (album/folder) and K16 (same orientation) follow the spec table, each with host tests for a positive case, a just-missed threshold and missing data (D-13, D-23).
- [x] **AUTO-03**: Place criteria K3 (same place), K5 (trip), K6 (revisits), K10 (mountains) and K11 (golden hour) including the "Zuhause" rule; without GPS data no K3, K5, K6 and no home. K10 matches by image content only; K11 by image content or, with location, by sun elevation (D-13; Phase 10.3 D-01 to D-04, D-08).
- [x] **AUTO-04**: Image-analysis criteria K14 (selfies), K15 (colour theme / black-and-white), K17 (group photos), K18 (general landscapes) from face counts, `color_stats` and the nature value, and the scene criteria K10 (mountains), K11 (sunset), K19 (beach), K20 (city), K21 (lakes and rivers), K22 (forest), K23 (animals) and K24 (food and drinks) from local scene values (Phase 10.3 D-05 to D-08); a criterion that tests badly on a real device is hidden from the catalogue through `SuggestParams` instead of being deleted (D-13).
- [x] **AUTO-05**: Shared rules: bursts (< 3 s) collapse to one photo (favourite before the middle one); each suggestion selects 3-9 photos (selfies are split into several suggestions), favourites first, then spread over time, uniform orientation preferred; suggestions overlapping > 60 % (Jaccard) keep the higher score, except K5, K14, K17, K18 and the motif criteria, which are compared only within their own criterion, so a photo may appear under several criteria; motif groups (K10, K11, K19-K24) need 3 photos, outings (trip, then event) come first and monthly groups hold only the remaining photos (Phase 10.3 D-09 to D-12); the score combines recency (half-life 30 days), a "today" bonus, the favourite share and the capped group size; the start screen gets the best 2-3, at most one per criterion, only above a threshold; results are deterministic (D-14).
- [x] **AUTO-06**: `collage_core::render_preview(collage, sources, long_edge)` renders a mini preview (long edge <= 360 px) with the first template of `templates_for(n)` and the user's aspect and style, so it looks like the collage that opens in the editor (D-15).

### Auto-Collage App and Android

- [x] **AUTO-07**: The `Platform` trait gains the gallery methods and events confirmed in 10.1-06 (D-17); the desktop implements them with `cargo run -p dimuli-app -- --gallery <dir>` (JPEG/PNG, file time, no GPS/faces/favourites, thumbnails made in Rust, access granted); the JNI batch decoding lives in `native_events.rs` and is host-tested (D-10, D-21).
- [x] **AUTO-08**: `AppState` keeps the gallery state, re-runs `suggest` in a short-lived background thread debounced to 300 ms after each batch (stale results dropped), renders mini previews one job at a time, visible ones first, at most 60 kept, and opens a suggestion through the same `ImagesPicked` path as a pick (after the "Neue Collage" confirmation when a collage is retained) (D-11, D-15, D-18).
- [x] **AUTO-09**: UI: without access the start screen shows the consent card; with access 2-3 suggestion cards (mini preview, title, "n Bilder", loading cards ("Platzhalter") while scanning) and "Mehr Vorschläge"; the catalogue lists all criteria with count (empty ones greyed at the bottom with a reason; location criteria show "Ortsdaten nicht erlaubt" with "Erlauben"); a criterion shows its suggestions as a grid, newest first; built and checked on the desktop first (D-16).
- [x] **AUTO-10**: Android: Kotlin requests the permissions with the framework APIs of the `NativeActivity`, re-checks on `onResume`, queries MediaStore (excluding `Pictures/dimuli`, screenshots and edges < 200 px), reads EXIF with the framework `ExifInterface`, writes 256 px thumbnails to `cacheDir/suggest/` (cleared on start), counts faces with `FaceDetector`, sends results to Rust in batches (MediaStore data first), cancels on `onStop`, and opens a suggestion through the existing picker copy path (D-07..D-11).
- [x] **AUTO-11**: Measured on the emulator with 3000 EXIF test photos with GPS: first suggestions < 2 s, full scan < 30 s, `VmHWM` < 400 MB, no ANR; the permission matrix passes on API 33/36/37; the face-based criteria are calibrated by the owner on a real device (D-19).

## Post-v1 Requirements (committed, Phase 10.1.1)

- [x] **CI-01**: GitHub Actions runs formatting, Clippy and the Rust workspace tests on pushes to `main`.
- [x] **CI-02**: Version tags matching `vX.Y.Z` or `X.Y.Z` trigger a two-ABI Android debug APK build after tests, validate the version, signature, permissions and alignment, upload the APK as a workflow artifact and attach it to the GitHub Release for that tag.

## Post-v1 Requirements (committed, Phase 10.4)

- [x] **PLACE-01**: Bundle a Swiss OpenStreetMap directory with named cities, towns, villages and hamlets. Use the same types in all optional country packs. Document the provenance and ODbL distribution.
- [x] **PLACE-02**: Display plausible names in same-place, trip and repeat-visit cards on the start screen and in the catalogue. Require an unambiguous hamlet and a clear main place for a trip. Keep the existing title when the evidence is insufficient.
- [x] **PLACE-03**: Download individual countries, continents and world coverage from the menu. Reuse installed countries across selections. Show sizes, installed packs and available updates. Install or update only on user request and keep the previous version when an update fails.
- [x] **PLACE-04**: Keep photos and photo coordinates on-device, including during pack management. Preserve location consent and revocation. Allow `INTERNET` for catalogue and pack downloads in addition to the three permissions in CONS-05. Measure the initial release APK increase for the bundled Swiss data and package management against a flexible 500,000-byte target. Report any excess and measure optional download and installed sizes separately.

## Post-v1 Requirements (committed, Phase 10.5)

- [ ] **PLACE-05**: Host the place packs and the catalogue, and set the pack address in local, CI and release builds, so that the settings menu offers countries, continents and the world in the shipped app. Publish only after the owner's approval.
- [ ] **PLACE-06**: Mark installed countries in the menu and show the size of available updates separately from the size of missing countries.
- [ ] **PLACE-07**: Ask before large downloads and group deletions, show download progress and allow cancelling. A cancelled or failed download, including one with a wrong checksum, leaves installed packs usable.

## v2 Requirements

Deferred to a future release. Tracked but not in the current roadmap. The architecture does not block any of these.

### Project Management

- **PERS-01**: User can save a collage as a project and reopen it later
- **UNDO-01**: User can undo and redo edits (stack of `Collage` clones in the controller)

### Content

- **TEXT-01**: User can add text and stickers to a collage
- **FREE-01**: User can arrange images free-form instead of in template cells

### Accessibility

- **A11Y-01**: TalkBack reads German labels for every icon-only control (template and preset thumbnails, swatches, gear, banner close, compare, sliders with values); deferred until Slint ships Android accessibility (slint-ui PR #14976), 10-CONTEXT.md D-01

### Localization

- **I18N-01**: UI is available in languages besides German (texts already prepared via `@tr("...")`)

## Out of Scope

Explicitly excluded. Documented to prevent scope creep.

| Feature | Reason |
|---------|--------|
| Android versions below 13 | minSdk 33; the system Photo Picker (`ACTION_PICK_IMAGES`), MediaStore without permission, `FileProvider` and `OnBackInvokedCallback` are available everywhere, no fallbacks needed |
| Storage permissions and manifest permissions beyond the three media permissions of CONS-05 and the `INTERNET` permission for PLACE-04 | Saving and picking need no storage permission at minSdk 33. The media permissions support opt-in auto-collage, and Internet access supports optional place packs. |
| Person recognition, weather | Person recognition is excluded by design. Weather data is outside the current scope. |
| Native desktop file dialog (`rfd`) | Needs GTK3 or an xdg portal under WSL; CLI arguments are used instead |
| Persistence in v1 | Collage lives only during the session; saves a storage format and migration (see PERS-01 in v2) |

## Traceability

Which phases cover which requirements. Phase N corresponds to `docs/PLAN.md` milestone N.

| Requirement | Phase | Status |
|-------------|-------|--------|
| ENV-01 | Phase 1 | Complete |
| LAYT-01 | Phase 2 | Complete |
| LAYT-02 | Phase 2 | Complete |
| LAYT-03 | Phase 2 | Complete |
| LAYT-04 | Phase 2 | Complete |
| LAYT-05 | Phase 2 | Complete |
| ENV-02 | Phase 3 | Complete |
| EDIT-01 | Phase 3 | Complete |
| EDIT-02 | Phase 3 | Complete |
| EDIT-03 | Phase 3 | Complete |
| EDIT-04 | Phase 3 | Complete |
| EDIT-05 | Phase 3 | Complete |
| EDIT-06 | Phase 3 | Complete |
| EDIT-07 | Phase 3 | Complete |
| EDIT-08 | Phase 3 | Complete |
| LICN-01 | Phase 3 | Complete |
| EXPT-01 | Phase 4 | Complete |
| EXPT-02 | Phase 4 | Complete |
| EXPT-03 | Phase 4 | Complete |
| EXPT-04 | Phase 4 | Complete |
| ANDR-01 | Phase 5 | Complete |
| ANDR-02 | Phase 5 | Complete |
| ANDR-03 | Phase 5 | Complete |
| ANDR-04 | Phase 5 | Complete |
| ANDR-05 | Phase 5 | Complete |
| ANDR-06 | Phase 5 | Complete |
| ANDR-07 | Phase 5 | Complete |
| ANDR-08 | Phase 5 | Complete |
| LIFE-01 | Phase 6 | Complete |
| PERF-01 | Phase 6 | Complete |
| ERRM-01 | Phase 6 | Complete |
| POLI-01 | Phase 6 | Complete |
| POLI-02 | Phase 6 | Complete |
| ACPT-01 | Phase 6 | Complete |
| ENV-03 | Phase 7 | Complete |
| MANY-01 | Phase 8 | Complete |
| MANY-02 | Phase 8 | Complete |
| MANY-03 | Phase 8 | Complete |
| FILT-01 | Phase 9 | Complete |
| FILT-02 | Phase 9 | Complete |
| FILT-03 | Phase 9 | Complete |
| FILT-04 | Phase 9 | Complete |
| FILT-05 | Phase 9 | Complete |
| FILT-06 | Phase 9 | Complete |
| REL-01 | Phase 10 | Complete |
| REL-02 | Phase 10 | Complete |
| REL-03 | Phase 10 | Complete |
| FILT-07 | Phase 10 | Complete |
| ANDR-09 | Phase 10 | Complete |
| SEL-01 | Phase 10 | Complete |
| SEL-02 | Phase 10 | Complete |
| SEL-03 | Phase 10 | Complete |
| SEL-04 | Phase 10 | Complete |
| SEL-05 | Phase 10 | Complete |
| SEL-06 | Phase 10 | Complete |
| POLI-03 | Phase 10 | Complete |
| CONS-01 | Phase 10.1 | Complete |
| CONS-02 | Phase 10.1 | Complete |
| CONS-03 | Phase 10.1 | Complete |
| CONS-04 | Phase 10.1 | Complete |
| CONS-05 | Phase 10.1 | Complete |
| AUTO-01 | Phase 10.1 | Complete |
| AUTO-02 | Phase 10.1 | Complete |
| AUTO-03 | Phase 10.1 | Complete |
| AUTO-04 | Phase 10.1 | Complete |
| AUTO-05 | Phase 10.1 | Complete |
| AUTO-06 | Phase 10.1 | Complete |
| AUTO-07 | Phase 10.1 | Complete |
| AUTO-08 | Phase 10.1 | Complete |
| AUTO-09 | Phase 10.1 | Complete |
| AUTO-10 | Phase 10.1 | Complete |
| AUTO-11 | Phase 10.1 | Complete |
| CI-01 | Phase 10.1.1 | Complete |
| CI-02 | Phase 10.1.1 | Complete |
| PLACE-01 | Phase 10.4 | Complete |
| PLACE-02 | Phase 10.4 | Complete |
| PLACE-03 | Phase 10.4 | Complete |
| PLACE-04 | Phase 10.4 | Complete |
| PLACE-05 | Phase 10.5 | Pending |
| PLACE-06 | Phase 10.5 | Pending |
| PLACE-07 | Phase 10.5 | Pending |

**Coverage:**
- v1 requirements: 35 total (35 complete)
- Post-v1 committed requirements: 39 total (39 complete, 0 pending)
- Mapped to phases: 74 of 74
- Unmapped: 0 ✓

---
*Requirements defined: 2026-11-13*
*Last updated: 2026-12-24 after owner acceptance of phase 10.3*
