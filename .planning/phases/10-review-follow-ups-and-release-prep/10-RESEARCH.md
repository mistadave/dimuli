# Phase 10: Review Follow-ups and Release Prep - Research

**Researched:** 2026-12-13
**Domain:** Slint UI on Android (accessibility, dialogs), Gradle/AGP 9.5.1 release build with R8, Android Photo Picker selection handling, Rust app state
**Confidence:** HIGH for release build, JNI keep rules, accessibility status and pick-flow code; MEDIUM for the selection UX design; LOW for runtime behaviour of Photo Picker pre-selection (documented, not exercised in this session)

<user_constraints>
## User Constraints (from CONTEXT.md)

Copied from `10-CONTEXT.md`. Two owner decisions arrived after that file was written (via the coordinator, 2026-12-13) and are listed separately below; they are not yet in CONTEXT.md.

### Locked Decisions

**Screen reader (TalkBack)**
- **D-01:** Every interactive control without visible text gets `accessible-role` and `accessible-label` (German, from `Texts`): template thumbnails, filter preset thumbnails, background swatches incl. "Eigene Farbe", gear button, message banner close button, compare ("Vorher") button, colour-picker controls, sliders (label plus current value). Controls with visible text get a role where Slint does not infer one. Pure decoration stays out of the accessibility tree.

**Release build**
- **D-02:** Add a `release` build type: signed with a keystore **outside the repository**. Signing data comes from a git-ignored `android/keystore.properties` (path, alias, passwords) or the matching environment variables; nothing secret is committed. The owner creates the keystore; the plan documents how (README or `docs/STORE_PLAN.md`). Reversibility: one-way for the signing key once an app is published.
- **D-03:** R8 minify and resource shrinking on for release, with keep rules for everything Rust calls by name over JNI (MainActivity methods and natives, ShareProvider) so the bridge survives shrinking. `debuggable` false. A release build without signing data fails with a clear message instead of producing an unusable APK.
- **D-04:** `buildRust` gets proper Gradle inputs/outputs so it is skipped when Rust sources are unchanged, and builds the Rust library in release mode for both build types (as today). The release APK must pass `android/scripts/check-apk.sh` (16 KB alignment, no permissions, SDK levels).

**Filter**
- **D-05:** When the user moves sliders by hand and all of them end up neutral, the filter choice switches back to preset **"Original"** automatically (intensity back to 100 %). Previously it stayed "Benutzerdefiniert".

**Bridge failure**
- **D-06:** If `register_natives` fails at start, log the error and **close the app** (finish the activity, return from `android_main`) instead of running with buttons whose results never arrive.

**Editing the image selection**
- **D-07:** The owner wants to **go back from the editor and add or remove images** of the current collage instead of starting over. The picked images stay available (the cache copies in `cacheDir/picked` are **not** deleted when returning to the start screen). Today "Zurück" discards the collage after a confirm, and every new pick deletes `cacheDir/picked` (`copyToCache`), so adding needs append semantics.
- **D-08:** The exact UX is open and must come out of research: e.g. "Bilder hinzufügen" opening the system Photo Picker and appending, removing an image from the editor (cell action), or re-opening the picker with the current selection pre-selected (check `MediaStore` pre-selection support and its API level against minSdk 33). Keep style, filter, aspect and as much layout as possible when the count changes (template is re-chosen for the new count). If research finds more than one sensible UX, the plan adds a `checkpoint:decision` for the owner before implementing it. Reversibility: costly.
- **D-08a:** **Owner decision (2026-12-13): going back must NOT discard the selection.** The picked images (and ideally style, filter, aspect) stay when the user leaves the editor; the next pick starts from the current selection so the user can add or remove single images. Discarding everything is not the goal of "Zurück" any more; whether a separate explicit "Neue Collage" / clear action is needed is a planner proposal (checkpoint). Research checks whether the system Photo Picker can show the current selection pre-selected on API 33-37, otherwise the add/remove UX lives in the app.
- **D-09:** Desktop has no picker (images come as arguments); the feature may be Android-only on the desktop side as long as nothing breaks there.

**Dialog button**
- **D-10:** The share dialog's primary button "Speichern und teilen" gets visible horizontal padding (a theme token, no magic numbers); text must not touch the button edges at the minimum window width (320 px). The reusable confirm dialog must stay usable for the back dialog too (buttons may stack vertically when they do not fit).

**Owner decisions received after CONTEXT.md (from the coordinator, same day; to be added to CONTEXT.md):**
- **D-11 (new):** There will be an explicit **"Neue Collage"** action that clears the selection (with a confirm, like the old back dialog) and starts empty. Placement (start screen and/or editor) is a planner choice. "Zurück" keeps the selection.

### Claude's Discretion
- Exact accessible labels and roles per control; whether slider values are exposed as `accessible-value`.
- How keystore data is read in Gradle (properties file and/or env vars) and the exact R8 keep rules.
- Neutral check for D-05 (exact zero vs. tolerance, consistent with the slider model in `state.rs`).
- Button padding value and the stacking rule for D-10.

### Deferred Ideas (OUT OF SCOPE)
- Play Store listing, screenshots, upload, privacy policy (STORE_PLAN / milestone 10)
- Slower column box blur in "Klarheit" (export speed): optional optimisation
- Error once after activity recreation when sharing the saved file (accepted in review)
</user_constraints>

<phase_requirements>
## Phase Requirements

No IDs were assigned. Proposed IDs for the planner (the prefixes `EDIT-`, `ANDR-`, `FILT-`, `POLI-` already exist in REQUIREMENTS.md up to `EDIT-08`, `ANDR-08`, `FILT-06`, `POLI-02`, so new numbers continue those; the selection feature gets a new `SEL-` prefix because `EDIT-xx` is taken).

| ID | Description | Research Support |
|----|-------------|------------------|
| A11Y-01 | Every control named in D-01 declares `accessible-role` and a German `accessible-label` (sliders also `accessible-value`) in the Slint tree; decoration is hidden | Property names verified (typeregister.rs:273-298); see Finding 1 |
| A11Y-02 | TalkBack on a real Android device announces those labels | **Blocked upstream** (Slint 1.18.1 / 1.19.1 Android backend has no accessibility); owner decision needed, see Finding 1 |
| REL-01 | `release` build type signed from git-ignored `android/keystore.properties` or env vars; fails fast with a clear message when missing | Verified in a scratch build (Gradle snippet below) |
| REL-02 | R8 minify + resource shrinking on, JNI bridge keep rules, `debuggable` false; release APK passes `check-apk.sh` and the smoke test | Verified: without keep rules R8 removes the JNI methods (Finding 2) |
| REL-03 | `buildRust` has inputs/outputs and is UP-TO-DATE when Rust sources are unchanged | Verified in a scratch build, configuration cache on |
| FILT-07 | All sliders neutral after a manual change switches the choice back to preset "Original" (intensity 100 %) | `state.rs:1200-1232`, `filter.rs:74-76` |
| ANDR-09 | If `register_natives` fails (or Slint init fails), the app logs and closes cleanly | `android.rs:26-36`, `190-192` |
| SEL-01 | "Zurück" in the editor keeps images, collage, style, filter, aspect and the cache copies; no confirm | `state.rs:754-806`, Kotlin `copyToCache` |
| SEL-02 | User can add images to the retained selection (append, no duplicates, max 36 in total) | Finding 3 |
| SEL-03 | User can remove single images from the retained selection | Finding 3 |
| SEL-04 | Changing the count keeps aspect, style, filter and the framing of kept images; the template is re-chosen | `collage.rs:210-289` |
| SEL-05 | Explicit "Neue Collage" with confirm clears everything and starts empty (D-11) | `confirm-dialog.slint`, `state.rs:786-806` |
| SEL-06 | The "app was closed by the system" notice and `collageOpen` flag also cover a retained selection on the start screen | `MainActivity.kt:30-39`, `controller.rs:335-351` |
| POLI-03 | The share dialog's primary button has theme-token padding; the dialog stacks its buttons when they do not fit at 320 px | `app-button.slint:6-9`, `confirm-dialog.slint:49-63` |
</phase_requirements>

## Summary

Four findings change the plan compared with CONTEXT.md and need an owner decision before work starts.

1. **TalkBack cannot work with the pinned Slint version.** Slint 1.18.1 (and the newest release, 1.19.1 of 2026-11-24) has no accessibility code in the Android backend. The upstream change that adds it (slint-ui/slint PR #14976, part 6 of a 7-part series) is still open and unreleased. Declaring `accessible-*` in the `.slint` files is cheap and forward compatible (they work on desktop and will start working on Android once Slint ships the series), but D-01's real goal, that TalkBack reads the labels, cannot be met or tested on Android in this phase. A checkpoint is needed.
2. **The release build is straightforward but R8 breaks the app without keep rules.** In a scratch release build with R8 on and no keep rules, 9 of the 13 members that Rust calls or registers by name were removed from `classes.dex`. With the two-line keep rule below all 13 survive. This also shows how D-06 gets triggered in practice: `register_natives` fails when R8 strips a native.
3. **Photo Picker pre-selection exists but is not available everywhere.** `EXTRA_PICKER_PRE_SELECTION_URIS` needs SDK extension R15. The API 33 emulator image reports R extension 5 (no), the API 36 image reports 17 (yes). It also only accepts URIs that the picker itself returned. A selection UX that depends on it would behave differently per device. The recommended design (Finding 3, Option B) does not depend on it.
4. **"Zurück keeps the selection" is a state-model change, not just a UI change.** `begin_loading` clears the image store, `finish_loading` builds a brand new collage, `copyToCache` wipes `cacheDir/picked` on every pick, `Collage` has no add/remove API, and the "collage open" lifecycle flag is tied to `Screen::Editor`. All of these change.

**Primary recommendation:** Plan the phase as eight small plans in the order of the table in "Suggested plan split". Raise two `checkpoint:decision` tasks first (accessibility scope, selection UX). Recommend Option B for the selection UX: a selection overview on the start screen with per-image remove, an "add" picker that appends, "Collage bearbeiten", and "Neue Collage" with confirm.

## Architectural Responsibility Map

| Capability | Primary Tier | Secondary Tier | Rationale |
|------------|-------------|----------------|-----------|
| Accessible labels/roles/values | Slint UI (`ui/*.slint`) | Rust `Texts` (German strings) | Declared next to the control; Android exposure is the Slint backend's job (currently missing) |
| Signing, R8, keep rules, `buildRust` caching | Gradle (`android/app/build.gradle.kts`, `keepRules/`) | `.gitignore`, docs | Build-time only |
| JNI bridge survival | Gradle keep rules | Kotlin `MainActivity`, Rust `register_natives` | Rust calls Kotlin by name; R8 must keep those names |
| Clean exit on bridge failure | Rust `platform/android.rs` | Kotlin `finish()` | `android_main` owns startup and already has `close_app` |
| Filter returns to "Original" | Rust `AppState` | `collage-core::Adjustments::is_neutral` | Pure state logic, host-testable |
| Selection identity, copy, forget | Kotlin `MainActivity` (cache files, URI to path map) | Rust `Platform` trait | Only Kotlin sees picker URIs; Rust sees paths |
| Selection merge / remove, collage rebuild | `collage-core` (rebuild keeping style/aspect/filter/transforms) | Rust `AppState` | Core logic stays host-testable per CLAUDE.md |
| Selection overview, "Neue Collage" UI | Slint (`start-screen.slint`) | Rust view models (`view.rs`) | One-way data flow: UI shows `Backend` data, Rust owns state |
| Dialog stacking | Slint (`confirm-dialog.slint`) | `theme.slint` tokens | Layout only |

## Standard Stack

No new libraries are needed. Everything below is already in the repository.

### Core
| Component | Version | Purpose | Source |
|-----------|---------|---------|--------|
| Slint | 1.18.1 locked (1.19.1 is latest) | UI, `accessible-*` properties | `Cargo.lock:4247-4248`; crates.io API 2026-12-13: 1.19.1 released 2026-11-24 |
| Android Gradle Plugin | 9.5.1 | Release build, R8 | `android/build.gradle.kts:2` |
| Gradle | 9.9.1 | Build | `android/gradle/wrapper/gradle-wrapper.properties:distributionUrl` |
| jni crate | 0.22.4 | Rust to Kotlin calls | `Cargo.toml` workspace deps |
| NDK / cargo-ndk | r30 (`30.0.16248370`) / 4.1.2 | Native build | `build.gradle.kts:6`, `cargo ndk --version` |
| JDK / rustc | OpenJDK 25.0.5 / 1.99.1 | Toolchain | probed this session |

### Alternatives Considered
| Instead of | Could Use | Tradeoff |
|------------|-----------|----------|
| Declaring `accessible-*` only | A hand-written TalkBack bridge (Kotlin `AccessibilityNodeProvider` fed from Rust) | The flausch project does this by polling the Slint element tree every 300 ms through `i-slint-backend-testing` [CITED: github.com/ldrick/flausch/issues/48]. High effort and risk, new crate, throwaway once Slint ships support. Not recommended. |
| Declaring `accessible-*` only | Git dependency on Slint PR #14976 | Unreleased, review comments open, `accesskit_android` pulls jni 0.21 next to 0.22, not store-grade [CITED: github.com/slint-ui/slint/pull/14976]. Not recommended. |
| New R8 DSL `optimization { enable = true }` | Legacy `isMinifyEnabled` + `isShrinkResources` + `proguardFiles` | Both exist in AGP 9.5.1 (see verification below). The new DSL always enables resource shrinking and includes the default Android rules. Recommend the new DSL (AGP 9.3+). |
| Test accessibility labels with `i-slint-backend-testing` | Grep/acceptance checks only | The crate is already in `Cargo.lock` (transitive); using it as a dev-dependency still needs owner approval (CLAUDE.md: new crates only after asking). |

**Installation:** none.

**Version verification (this session):**
- `curl https://crates.io/api/v1/crates/slint/versions` gave 1.19.1 (2026-11-24), 1.19.0 (2026-11-16), 1.18.1 (2026-09-21). [VERIFIED: crates.io API]
- `javap` on `gradle-api-9.5.1.jar` shows `com.android.build.api.dsl.Optimization` with `getEnable()/setEnable()`, `keepRules(...)` and `ApplicationBuildType` with both `isMinifyEnabled`, `isShrinkResources` and `optimization(...)`. [VERIFIED: gradle-api-9.5.1.jar]

## Package Legitimacy Audit

This phase installs no external packages (no new crate, Gradle plugin or Maven dependency). The `package-legitimacy` check was therefore not run. Packages mentioned only as alternatives (`i-slint-backend-testing`, `accesskit_android`) are not recommended for installation; `i-slint-backend-testing` is already in `Cargo.lock` as a transitive dependency of `slint`.

**Packages removed due to [SLOP] verdict:** none
**Packages flagged as suspicious [SUS]:** none

## Architecture Patterns

### System Architecture Diagram (selection flow, recommended Option B)

```
 Start screen (retained work)             Kotlin MainActivity                 Rust (UI thread = Slint)
 ┌──────────────────────────┐   pick_images(remaining)  ┌──────────────────────┐
 │ thumbnails + [x] remove  │ ─────────────────────────▶│ ACTION_PICK_IMAGES   │
 │ [+ Bilder hinzufügen]    │                           │ (max = 36 - count)   │
 │ [Collage bearbeiten]     │◀── nativeImagesPicked ────│ skip known URIs,     │
 │ [Neue Collage] ─confirm─▶ clear                      │ copy new to          │
 └───────────┬──────────────┘   (new paths only)        │ cacheDir/picked/     │
             │                                           │ img-<monotonic n>    │
             ▼                                           └──────────▲───────────┘
   AppState (kept across Zurück)                                    │ forgetPicked(paths)
   ├─ images: ImageStore  (ids + previews stay, only new ones decoded)
   ├─ collage: rebuilt via Collage::with_images (keeps aspect/style/filter/transforms)
   ├─ filter state, templates, template_index
   └─ screen: Start | Editor
 Editor "Zurück" ─▶ screen = Start (no dialog; nothing is lost)
 Start "Neue Collage" ─confirm─▶ confirm_back() (existing) + Platform::forget(all)
 refresh(): set_collage_open( collage.is_some() )   ◀── lifecycle flag now covers Start
```

### Recommended Project Structure (additions only)
```
android/app/src/main/keepRules/jni-bridge.keep   # R8 keep rules (new DSL source set)
android/keystore.properties.example              # template, committed (no secrets)
crates/collage-core/src/collage.rs               # Collage::with_images(...) + tests
crates/dimuli-app/ui/selection-grid.slint        # thumbnails with remove buttons (Option B)
```

### Pattern 1: Signed release with fail-fast (verified)
Verified in a scratch copy of `android/` against AGP 9.5.1 / Gradle 9.9.1 with `--configuration-cache`: missing signing data fails in 6 s with the message below, before `buildRust`; with a properties file or env vars it builds and `apksigner verify` shows the signer; a second run reports `buildRust UP-TO-DATE`; touching a Rust source file reruns it.

```kotlin
// Source: scratch build in this session (not copied from docs). Imports must be the first lines of the script.
import java.util.Properties

val keystoreFile = rootProject.layout.projectDirectory.file("keystore.properties")
val releaseSigning: Provider<Map<String, String>> =
    providers.fileContents(keystoreFile).asText.map { text ->
        val props = Properties().apply { load(text.reader()) }
        mapOf(
            "storeFile" to props.getProperty("storeFile", ""),
            "storePassword" to props.getProperty("storePassword", ""),
            "keyAlias" to props.getProperty("keyAlias", ""),
            "keyPassword" to props.getProperty("keyPassword", ""),
        )
    }.orElse(providers.environmentVariable("DIMULI_STORE_FILE").map { file ->
        mapOf(
            "storeFile" to file,
            "storePassword" to providers.environmentVariable("DIMULI_STORE_PASSWORD").getOrElse(""),
            "keyAlias" to providers.environmentVariable("DIMULI_KEY_ALIAS").getOrElse(""),
            "keyPassword" to providers.environmentVariable("DIMULI_KEY_PASSWORD").getOrElse(""),
        )
    })

android {
    signingConfigs {
        if (releaseSigning.isPresent) {
            create("release") {
                val p = releaseSigning.get()
                storeFile = file(p.getValue("storeFile"))
                storePassword = p.getValue("storePassword")
                keyAlias = p.getValue("keyAlias")
                keyPassword = p.getValue("keyPassword")
            }
        }
    }
    buildTypes {
        release {
            if (releaseSigning.isPresent) signingConfig = signingConfigs.getByName("release")
            optimization { enable = true }   // AGP 9.3+: code + resource shrinking, default Android rules
            // debuggable is false by default for release
        }
    }
}

val requireReleaseSigning = tasks.register("requireReleaseSigning") {
    val present = releaseSigning.isPresent          // captured at configuration time (configuration cache safe)
    doLast {
        if (!present) throw GradleException(
            "Release signing is not configured: create android/keystore.properties (storeFile, storePassword, " +
            "keyAlias, keyPassword) or set DIMULI_STORE_FILE, DIMULI_STORE_PASSWORD, DIMULI_KEY_ALIAS, " +
            "DIMULI_KEY_PASSWORD. See docs/STORE_PLAN.md.")
    }
}
buildRust { mustRunAfter(requireReleaseSigning) }   // fail before the long cargo build
tasks.matching { it.name == "preReleaseBuild" }.configureEach { dependsOn(requireReleaseSigning) }
```

Why a custom check task: without a `signingConfig` AGP silently produces `app-release-unsigned.apk` [ASSUMED: standard AGP behaviour, not exercised]; the scratch build only exercised the configured and the missing-data paths of the check task. With a configured but non-existent keystore file AGP's own `validateSigningRelease` task fails [ASSUMED: not exercised].

### Pattern 2: `buildRust` as an incremental Exec task (verified)
Inputs/outputs added to the existing task (the `doFirst` that deletes `jniLibs` and sets `ANDROID_JAR` stays). Verified UP-TO-DATE/rerun behaviour with a stub command; the real `cargo ndk` command was not run in the scratch build.

```kotlin
// Source: scratch build in this session.
val repoRoot = rootDir.parentFile
val buildRust = tasks.register<Exec>("buildRust") {
    // ... existing group/description/workingDir/doFirst/commandLine ...
    inputs.files(fileTree(repoRoot) {
        include("Cargo.toml", "Cargo.lock", "clippy.toml", "crates/**")   // incl. ui/*.slint, licenses/*.txt, build.rs
        exclude("**/target/**")
    }).withPropertyName("rustSources").withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.property("rustAbis", rustAbis)
    inputs.property("ndkHome", providers.environmentVariable("ANDROID_NDK_HOME").orElse(""))
    outputs.dir(jniLibsDir).withPropertyName("jniLibs")
}
```
Notes: `crates/**` covers the `.slint` UI and `licenses/*.txt` that `include_str!`/`slint_build` read (the lock file and `crates/dimuli-app/build.rs` compile `ui/app.slint`, `build.rs` of `dimuli-app`). Add `rust-toolchain*`, `.cargo/**` to the include list if they ever appear (none today: `ls -a` shows no `.cargo`). `-PrustAbis` is an input, so switching ABIs reruns the task. The task skips only Gradle's own start-up of `cargo ndk` (cargo is incremental itself), which is the point: two `cargo ndk` invocations per no-op build go away.

### Pattern 3: R8 keep rules for the JNI bridge (verified)
`android/app/src/main/keepRules/jni-bridge.keep` (new-DSL source set `src/<variant>/keepRules`, suffix `.keep` [CITED: developer.android.com/build/shrink-code]):

```
# Rust calls these by name over JNI (platform/android.rs) and registers the natives with RegisterNatives.
-keep class ch.staeheli.dimuli.MainActivity {
    public <methods>;
    private native <methods>;
}
```
`ShareProvider` and `MainActivity` need no extra rule for their constructors: AAPT2 generates `-keep class ch.staeheli.dimuli.ShareProvider { <init>(); }` and the same for `MainActivity` from the manifest [VERIFIED: `app/build/intermediates/aapt_proguard_file/release/processReleaseResources/aapt_rules.txt` in the scratch build]; `mapping.txt` keeps `ShareProvider` under its own name (its `Companion` is inlined away by R8, which is fine because the provider's own members are called directly). The scratch APK was not run on a device. Adding any new Kotlin method that Rust calls (for example `forgetPicked`) is covered by `public <methods>`; make such methods `public` (Kotlin default).

**Evidence (scratch release build, x86_64 only, AGP 9.5.1):**

| Member (called/registered from Rust) | Without keep rules | With the rule above |
|---|---|---|
| `collageLostOnRestart`, `setCollageOpen`, `installBackCallback`, `pickImages`, `saveToGallery`, `shareSaved`, `share` | not in `classes.dex` (removed or renamed) | present |
| `nativeSaved`, `nativeShared`, `nativeBackPressed` | not in `classes.dex` (removed) | present |
| `nativeImagesPicked`, `nativePickCopying`, `nativePickFailed` | present (called from `onActivityResult`) | present |

Method: `dexdump -d classes.dex | grep "name  "` on `app-release.apk` (unzipped in the scratchpad). [VERIFIED: scratch build]

### Pattern 4: Confirm dialog that stacks its buttons (design, not built)
`AppButton` with `compact: true` uses `Theme.spacing-xs` (4 px) text padding (`app-button.slint:6-9`), which is the cause of D-10; both dialog buttons use it (`confirm-dialog.slint:49-63`). Fix: drop `compact` from the dialog's buttons so the default `Theme.spacing-m` (16 px) padding applies, and stack when the two preferred widths plus spacing exceed the row width. Slint layouts cannot change orientation, so position the two buttons in a plain `Rectangle` (no duplicated `if` branches):

```slint
// Sketch only; names are illustrative.
row := Rectangle {
    property <bool> stacked: cancel.preferred-width + confirm.preferred-width + Theme.spacing-s > self.width;
    height: self.stacked ? 2 * Theme.touch-target + Theme.spacing-s : Theme.touch-target;
    confirm := AppButton { /* primary, text: root.confirm-text */
        width: row.stacked ? row.width : self.preferred-width;
        x: row.width - self.width; y: 0px;
    }
    cancel := AppButton { /* text: root.cancel-text */
        width: row.stacked ? row.width : self.preferred-width;
        x: row.stacked ? 0px : confirm.x - Theme.spacing-s - self.width;
        y: row.stacked ? Theme.touch-target + Theme.spacing-s : 0px;
    }
}
```
Width budget at the minimum window width 320 px [ASSUMED arithmetic from `theme.slint`, glyph widths estimated]: dialog width `min(320 - 2*24, 360) = 272`, inner width `272 - 2*24 = 224`. "Speichern und teilen" at 16 px is roughly 150 px, so the button needs about 182 px with 16 px padding; the pair does not fit in 224 px, so the stacked branch is the normal case at 320 px and the side-by-side branch appears from roughly 420 px. Verify visually with `cargo run -p dimuli-app` at 320 px width. Stacking order: primary action on top when stacked (thumb reach), cancel below.

### Pattern 5: Accessibility declarations (design)
Property names, types and the enum live in the compiler: `accessible-role`, `accessible-label`, `accessible-value`, `accessible-value-minimum/-maximum/-step`, `accessible-enabled`, `accessible-checkable/-checked`, `accessible-description`, `accessible-action-default`, `accessible-action-increment/-decrement`, `accessible-live-region`, `accessible-item-selected` and more [VERIFIED: `i-slint-compiler-1.18.1/typeregister.rs:273-298, 355-367`]. Custom `Rectangle` + `TouchArea` components expose nothing by default; put the declarations on the component root:

```slint
// Source: property names verified in typeregister.rs; syntax not compiled in this session [ASSUMED].
export component AppButton inherits Rectangle {
    accessible-role: button;
    accessible-label: root.text;
    accessible-enabled: root.enabled;
    accessible-action-default => { root.clicked(); }
    // ...
}
// ValueSlider: accessible-role: slider; accessible-label: root.label (new `in` property from SliderRow);
// accessible-value: <formatted value>; accessible-value-minimum: root.minimum; accessible-value-maximum: root.maximum;
// accessible-value-step: <range / 20>; accessible-action-increment => { root.changed(min(root.maximum, root.value + step)); }
```
Per-control hints (labels come from `Texts`, German, via `@tr`; strings for cells must be new `Texts` entries): template thumbnails (`template-bar.slint`: `accessible-role: button`, label "Vorlage {n}", `accessible-item-selected`/checked from `active-template`), preset thumbs (`preset-bar.slint`: label = `Texts.preset-names[index]`), swatches (`swatch-row.slint`: label "Hintergrundfarbe {n}" / `Texts.color-picker-title` for the custom one), `GearButton` (`Texts.settings`), message banner close button (new text "Meldung schließen"), `CompareButton` (`Texts.compare`, hold gesture: also expose `accessible-action-default` is not equivalent, so describe it in `accessible-description`), `AppButton` (label = text, covers top-bar, back-bar, dialogs), `ValueSlider`, canvas cells (decide: hide with `accessible-role: none`, or role `image` with label "Bild {n}"; the canvas gestures (pan/pinch/long-press) cannot be operated with TalkBack anyway, so the template bar, settings and export buttons are the accessible path). `Text` elements get role `text` automatically; decoration (`Path` icons inside buttons, divider handles) stays out.

**Verification limits:** on desktop (default `slint` features include accessibility) the tree can be inspected with the platform tools; on Android there is no way to observe it until Slint ships support (Finding 1). Host-side test option: `i-slint-backend-testing` (`ElementQuery::match_accessible_label` exists since 1.x, listed in the 1.19 changelog) as a dev-dependency, owner approval required.

### Anti-Patterns to Avoid
- **Keeping the confirm-back flow and calling it "retained":** `confirm_back()` clears `images`, `collage`, templates and filter (`state.rs:786-806`); it becomes the "Neue Collage" action, not the back action.
- **Re-deriving selection identity in Rust from URIs:** Rust never sees URIs (`PlatformEvent::ImagesPicked` carries paths). Keep URI to path bookkeeping in Kotlin.
- **Deleting cache files from Rust on desktop:** desktop paths are the user's own files. Removal goes through a `Platform` method that is a no-op on desktop.
- **Using `lint`/R8 output paths of the debug build for verification:** the release APK is a different file (`app/build/outputs/apk/release/app-release.apk`).

## Don't Hand-Roll

| Problem | Don't Build | Use Instead | Why |
|---------|-------------|-------------|-----|
| APK signing | Own `apksigner` invocation | AGP `signingConfigs` | AGP zip-aligns (16 KB) and signs v2/v3 in the right order; verified `zipalign -c -P 16` passes on the scratch release APK |
| Shrinking | Own ProGuard config from scratch | `optimization { enable = true }` + one `.keep` file | Default Android rules included (AGP 9.3+) |
| TalkBack on Slint | Own accessibility node provider | Wait for Slint's AccessKit Android adapter | See Alternatives Considered |
| Stable photo identity | Hashing image bytes | Picker URI string (Kotlin map) | Picker URIs are stable per media item within a session [ASSUMED] |
| Collage resizing | Mutating `Collage` fields from the app crate | A `Collage::with_images` in `collage-core` | Host-testable, keeps the "logic without UI" rule |
| Gradle up-to-date logic | Timestamp files | `inputs`/`outputs` on the task | Verified |

**Key insight:** the risky parts are all state and lifecycle (selection kept across screens, process death, picker grants), not UI drawing.

## Runtime State Inventory

Not a rename/refactor phase, but the selection feature adds runtime state; the inventory below is what the plan must account for.

| Category | Items Found | Action Required |
|----------|-------------|------------------|
| Stored data | `cacheDir/picked/img-<n>` (Kotlin cache copies, deleted per pick and in `onCreate`: `MainActivity.kt:45-48, 306-307`); `cacheDir/share/*` (unchanged); settings file in internal storage (unchanged) | Code edit: append naming with a monotonic counter, delete only on forget/clear. No data migration (cache is transient). |
| Live service config | None (no backend, no external service) | None, verified by reading `AndroidManifest.xml` (no permissions, one exported activity, one non-exported provider) |
| OS-registered state | Photo Picker URI grants live until device restart or app stop [CITED: developer.android.com/training/data-storage/shared/photopicker]; Activity `savedInstanceState` flag `dimuli.collage_open` (`MainActivity.kt:39, 52-54, 401`) | Extend the flag to "selection or collage exists"; grants need no action for Option B (files are copied), but matter for pre-selection (Option A) |
| Secrets/env vars | New: `DIMULI_STORE_FILE`, `DIMULI_STORE_PASSWORD`, `DIMULI_KEY_ALIAS`, `DIMULI_KEY_PASSWORD`, `android/keystore.properties` | Add `/android/keystore.properties` to `.gitignore`: `git check-ignore -v android/keystore.properties` printed nothing while `release.jks` matched `*.jks` (`.gitignore:14`). Commit only `keystore.properties.example`. |
| Build artifacts | `android/app/src/main/jniLibs/` (git-ignored, now an Exec output); `app/build/outputs/mapping/release/mapping.txt` (needed to read release stack traces) | Document that `mapping.txt` must be kept per released version |

## Common Pitfalls

### Pitfall 1: R8 silently removes the JNI bridge
**What goes wrong:** the release app starts, but `register_natives` fails or Kotlin methods are not found; buttons never get answers.
**Why it happens:** Rust calls Kotlin by name; nothing in Java/Kotlin references those methods (evidence table above).
**How to avoid:** the keep rule above; verify with `dexdump` that the 13 names exist; run `smoke.sh` on the release APK and exercise pick, save, share and back on a device.
**Warning signs:** logcat tag `dimuli`: "cannot register native methods", `NoSuchMethodError`.

### Pitfall 2: Release APK cannot be installed over the debug APK
**What goes wrong:** `adb install -r app-release.apk` fails with a signature mismatch.
**Why it happens:** different signing key from the debug keystore. [ASSUMED: standard Android behaviour; `smoke.sh:42` uses `install -r` with no uninstall step.]
**How to avoid:** `adb uninstall ch.staeheli.dimuli` first, or give `smoke.sh` an uninstall option for the release path.

### Pitfall 3: First release build needs network
**What goes wrong:** `assembleRelease --offline` fails with "No cached version of com.android.tools.lint:lint-gradle:32.5.1" from task `lintVitalAnalyzeRelease`. [VERIFIED: scratch build]. An online run downloaded it and worked.
**How to avoid:** note it in the docs; do not add `--offline` to the release command. Lint vital also means a new `NewApi` problem in Kotlin can fail the release build (for example any use of an SDK-extension API without a guard) [ASSUMED].

### Pitfall 4: `check-apk.sh` needs both ABIs and the right path
**What goes wrong:** `check-apk.sh` defaults to the debug APK and requires `libdimuli.so` for `arm64-v8a` and `x86_64` (`check-apk.sh:6-8, 41-45`). A `-PrustAbis=x86_64` release build fails the gate by design.
**How to avoid:** the release gate builds both ABIs and calls `android/scripts/check-apk.sh android/app/build/outputs/apk/release/app-release.apk`. The release APK passes `zipalign -c -P 16` (scratch build, x86_64) and requests no permissions.

### Pitfall 5: Appending images breaks assumptions in the loader
**What goes wrong:** `begin_loading` clears the image store (`state.rs:532`) and `loading_failed` clears it too (`state.rs:537-541`); `finish_loading` builds a new `Collage` and resets the filter (`state.rs:572-591`). Reusing these for "add" would drop kept images and the filter.
**How to avoid:** separate "first load" from "merge into retained state" and test both on the host.

### Pitfall 6: Cached preset thumbnails keep the removed image
**What goes wrong:** `ImageStore.preset_thumbs` stays installed after its source image is removed; `begin_thumbnails` only runs while `preset_thumbnails()` is empty (`state.rs:1299-1311`).
**How to avoid:** `ImageStore::remove` clears `preset_thumbs` when the removed id is the source.

### Pitfall 7: Count limits with the picker
**What goes wrong:** `EXTRA_PICK_IMAGES_MAX` must be greater than 1, otherwise the picker returns `RESULT_CANCELED` [CITED: MediaStore reference]. The existing code already sets it only when `limit > 1` (`MainActivity.kt:99`). With append semantics the limit is `36 - current count`: 1 remaining slot means single-select (no extra), 0 means the add button must be disabled.

### Pitfall 8: Kotlin deleting files on a path handed over by Rust
**What goes wrong:** a `forgetPicked(paths)` JNI input that is not validated could delete files outside `cacheDir/picked`.
**How to avoid:** resolve each path, require parent equal to `cacheDir/picked` and name matching `img-\d+`, as `ShareProvider.isShareName` does for the share files.

### Pitfall 9: Process death with a retained selection
**What goes wrong:** the selection (Rust state and Kotlin URI map) is lost when the system kills the process; the user sees an empty start screen.
**How to avoid:** extend the existing mechanism (SEL-06): the saved-instance flag is true whenever a collage exists, so the existing `RESTARTED` notice appears. Check the wording of `texts::RESTARTED` ("Die Collage konnte nicht erhalten bleiben. Wähle die Bilder bitte erneut aus.", `texts.rs:5`) still fits.

## Code Examples

### D-05: return to "Original" when everything is neutral
Current code (`state.rs:1199-1232`): `set_filter_slider` and `reset_filter_slider` set `FilterChoice::Custom` whenever the adjustments changed. Verbatim from `state.rs:1211-1215`:

```rust
        if self.set_adjustments(current.with(slider, value))
            && self.collage.as_ref().map(Collage::adjustments) != Some(current)
        {
            self.filter_choice = FilterChoice::Custom;
        }
```
Change: after a real change, if the collage's adjustments are neutral, set `FilterChoice::Preset(Preset::Original)` and `filter_intensity = FULL_INTENSITY`, else `Custom`; factor it into one private helper used by both functions. Neutral check: `Adjustments::is_neutral` is exact equality with `Self::default()` (`filter.rs:74-76`: `*self == Self::default()`), and the sliders are integers, so no tolerance is needed. [VERIFIED: filter.rs:74-76] The existing test `resetting_a_neutral_slider_keeps_the_filter_choice` (`state.rs:3745-3753`) must keep passing; `filter_slider_change_switches_to_custom` and `filter_slider_reset_switches_to_custom` (`3606-3623`) stay valid because those results are not neutral. Add tests: custom to neutral by one slider; custom to neutral via double-tap reset; preset 0 % intensity is untouched (it stays a preset).

### D-06: close on bridge failure
`android_main` today (`android.rs:26-36`): `slint::android::init` failure returns without finishing the activity; `register_natives` failure is only logged and execution continues. `close_app` already calls `finish` (`android.rs:190-192`). Plan: create the `AndroidPlatform` first (it needs only `app`), then on `slint::android::init` error or `register_natives` error: log, `platform.close_app()`, `return`. Keep the `UI failed` path (`android.rs:55-57`) consistent (also finish). Not host-testable; verification is a one-time manual check: a release build without the keep rule (Pitfall 1) makes `register_natives` fail, and the app must close with the error in logcat instead of showing a dead UI. Constraint: `with_activity` must not need Slint initialised (it uses `JavaVM::singleton()` and `app.activity_as_ptr()`), true by reading `android.rs:68-82`.

### Collage rebuild keeping everything (SEL-04)
`Collage` fields are private; `Collage::new(images, template)` assigns image i to cell i, `set_aspect`, `set_style`, `set_adjustments`, `set_transform(CellId, CellTransform)` are public (`collage.rs:221-237, 270-282, 376`). There is no add/remove. Add to `collage-core`:

```rust
// Source: proposed; modelled on Collage::new / apply_template in collage.rs:221-289.
impl Collage {
    /// New collage for `images` (kept images first in their current cell order, new ones after):
    /// keeps aspect, style and adjustments, and the framing of every image that is still present.
    pub fn with_images(&self, images: &[ImageMeta], template: &Template) -> Result<Collage, CoreError> { /* ... */ }
}
```
Template choice in the app: `templates_for(new_count)`, same template name as before if present else index 0 (`select_template` is at `state.rs:1072-1089`; `finish_loading` takes `templates.first()`). Dividers (split ratios) are lost when the count changes; they can be kept only when the count is unchanged.

## State of the Art

| Old Approach | Current Approach | When Changed | Impact |
|--------------|------------------|--------------|--------|
| `isMinifyEnabled`/`proguardFiles` | `optimization { enable = true }` + `src/<variant>/keepRules/*.keep` | AGP 9.3 | New DSL optional; legacy still supported [CITED: developer.android.com/build/shrink-code] |
| `proguard-android.txt` | `proguard-android-optimize.txt` only | AGP 9.0 | Using the old name fails in legacy DSL [CITED: same page, AGP 9.0 row] |
| R8 full mode opt-in | Full mode default | AGP 8.0 | Keep rules must be explicit; do not set `android.enableR8.fullMode=false` |
| Optimized resource shrinking opt-in | Always on with `isShrinkResources` / new DSL | AGP 9.0 | Nothing to configure |

**Deprecated/outdated:** `ARCHITECTURE.md:174` says the share file is `cacheDir/share/dimuli-collage.jpg`, but the code uses unique `dimuli-<millis>.jpg` (`ShareProvider.kt:79`); fix when the docs are updated in this phase.

## Findings by research question

### Finding 1 (Q1): Slint accessibility on Android: not available in the pinned version

- **Properties exist:** see Pattern 5. [VERIFIED: typeregister.rs:273-298]
- **The Android backend does not expose them.** `i-slint-backend-android-activity-1.18.1` contains no accessibility code (`grep -i accessib|accesskit` over its `.rs`, `.java` and `Cargo.toml` found nothing except licence texts); its Java helper `SlintAndroidJavaHelper.java` implements input handling only. [VERIFIED: grep this session]
- **Upstream status as of 2026-12-13:** PR #14976 "[a11y 6/7] android: Accessibility support through AccessKit" is open and unmerged (GitHub API: `state: open, merged: false, updated_at 2026-11-25`), no milestone; part 7/7 (#15059) and parts 3/7 (#15057), 4/7 (#14977), 5/7 are open; only 1/7 (#15055) is merged. The latest Slint release 1.19.1 (2026-11-24) changelog has no Android accessibility entry; the open GitHub milestone is "1.20" with no date. [VERIFIED: api.github.com this session, crates.io API, CHANGELOG.md raw]
- **PR scope and known gaps** (author's description and a collaborator's test): TalkBack read/focus/activate, slider adjust, live regions; relies on `accesskit_android` 0.9.1 which needs jni 0.21 next to the project's 0.22; ComboBox/LineEdit gaps, one flaky `uiautomator dump`; author tested on Android 12/16 emulators and an Android 16 phone with TalkBack. [CITED: github.com/slint-ui/slint/pull/14976]
- **Third-party confirmation:** two projects report TalkBack seeing nothing in Slint 1.18/1.19 on Android and one built its own bridge. [CITED: github.com/kakakakacat/KiliKili/issues/192, github.com/ldrick/flausch/issues/48]

**Consequences for the plan:**
1. Do the declarative work (A11Y-01): it is small (about 12 `.slint` files), correct on desktop, and makes a later Slint bump a pure dependency change.
2. Make A11Y-02 ("TalkBack announces it") an explicit checkpoint with these owner options: (a) accept A11Y-01 only and record A11Y-02 as pending an upstream Slint release (recommended), (b) wait and re-check Slint before closing the phase, (c) fund a hand-written TalkBack bridge (not recommended).
3. Store impact: Play does not require TalkBack support; the Play pre-launch report may flag missing content descriptions as a hint (informational) [ASSUMED].

### Finding 2 (Q2): AGP 9.5.1 release build

- Signing, R8, UP-TO-DATE and configuration cache: see Patterns 1-3, all exercised in a scratch copy under the session scratchpad (the repository was not modified; `git status` unchanged).
- AGP 9.5.1 exposes both DSLs. [VERIFIED: javap on gradle-api-9.5.1.jar]
- **Release build artifact:** `app/build/outputs/apk/release/app-release.apk`, AAB via `bundleRelease` (same signing config; not built here; STORE_PLAN S2 wants an AAB, so the verification step should also run `bundleRelease` once) [ASSUMED for the bundle].
- **Slint's own Java glue is not affected by R8:** `SlintAndroidJavaHelper` is compiled to a dex embedded in `libdimuli.so` and loaded at run time through `InMemoryDexClassLoader`/`DexClassLoader` (`javahelper.rs:29, 270-344`), so R8 never sees it. [VERIFIED: javahelper.rs]
- **Mapping file:** `outputs/mapping/release/mapping.txt` must be archived per release for stack-trace retracing (`MainActivity.kt` line numbers are in it).
- **`versionCode`/`versionName`:** unchanged here (1 / 0.1.0); the store plan decides the scheme.
- **Rust release profile:** the workspace `Cargo.toml` has no `[profile.release]` (read this session). Size/LTO tuning is listed in STORE_PLAN S2 and is out of scope; mention it only as an open item.
- **Documentation:** where to document keystore creation: `docs/STORE_PLAN.md` S2 already says "Upload-Schlüssel erzeugen (`keytool`), außerhalb des Repos"; add the concrete `keytool -genkeypair ...` command and the `keystore.properties` format there, plus a pointer in `README.md`. `keytool` exists at `/usr/bin/keytool`.

### Finding 3 (Q3): Photo Picker and the selection UX

**Facts**
- `EXTRA_PICKER_PRE_SELECTION_URIS`: "Added in R Extensions 15"; only "MediaStore content URI(s) of the item(s) received as a result of ACTION_PICK_IMAGES" are accepted; more URIs than `EXTRA_PICK_IMAGES_MAX` throws; inaccessible URIs are silently filtered out; the user deselecting a pre-selected item "will not result in revocation of the grant". [CITED: developer.android.com/reference/android/provider/MediaStore]
- `EXTRA_PICK_IMAGES_IN_ORDER`: R Extensions 12 (ordered selection); `EXTRA_PICK_IMAGES_MAX`: R Extensions 2, value must be > 1 and <= `getPickImagesMaxLimit()`. [CITED: same page]
- Extension availability is a runtime check: `SdkExtensions.getExtensionVersion(Build.VERSION_CODES.R) >= 15`; `SDK_INT` alone is not enough. [CITED: developer.android.com/guide/sdk-extensions]
- **Measured on the project's emulators** (`adb shell getprop | grep build.version.extensions`): `dimuli_api33`: R extension **5** (below 15, so no pre-selection); `dimuli_api36`: R extension **17** (yes). `dimuli_api37` and the OnePlus 9 Pro (Android 14) were not measured. [VERIFIED: adb on the emulators this session]
- By default the picker grants access "until the device is restarted or until your app stops". [CITED: developer.android.com/training/data-storage/shared/photopicker]
- A "deselect all" API does not exist in the reference page; with pre-selection the user deselects items one by one in the picker UI. [ASSUMED: no API found; UI not exercised]
- Runtime behaviour of pre-selection (what the picker shows, the order of the returned list, the exception type: the reference mentions both `IllegalArgumentException` and `IllegalIntentExtraException`) was **not exercised**; it needs a device spike if Option A is chosen.

**Pre-existing code facts (Q4):**
- Pick request: `MainActivity.pickImages` builds `ACTION_PICK_IMAGES` with only `EXTRA_PICK_IMAGES_MAX` (`MainActivity.kt:93-106`).
- Copy: `copyToCache` deletes `cacheDir/picked` and rewrites `img-<index>` (`MainActivity.kt:305-346`, delete at `307`); `onCreate` also clears `picked` and `share` (`45-48`); cancel reports an empty array and leaves the cache alone (`278-283`).
- Rust side: `Platform::pick_images(max)` (`platform/mod.rs:21`) and `PlatformEvent::ImagesPicked { paths, failed }` (`mod.rs:47`); controller `pick_images` (`controller.rs:381-388`) and `start_loading` (`controller.rs:437-460`, truncates to `MAX_IMAGES`, calls `begin_loading`).
- State: `begin_picking` only on `Screen::Start` (`state.rs:459-466`), `begin_loading` clears images (`518-534`), `finish_loading` builds a new collage with `templates_for(n)` first template and resets filter (`545-609`).
- Back: `request_back` in the editor sets `confirm_back` (`state.rs:772-775`); `confirm_back()` discards everything (`786-806`); controller wires `on_back_confirmed` (`controller.rs:129`); dialog instance in `app.slint:49-61`, texts `back-title/-question/-confirm` (`texts.slint:44-46`).
- Lifecycle: Kotlin `collageOpen` flag saved in `onSaveInstanceState` (`MainActivity.kt:51-54`), set from Rust via `setCollageOpen` (`android.rs:153-166`) with `open = state.screen == Screen::Editor` (`controller.rs:335-351`); on a new process with the flag true Rust shows `RESTARTED` (`controller.rs:84-95`, `state.rs:344-347`).
- Image identity: `ImageStore` keys by `ImageId`, each `StoredImage` keeps its `path`; export re-reads those paths (`images.rs:276-326`).

**Options**

| | A: Picker with pre-selection ("Bilder ändern") | B: Selection overview on the start screen (recommended) | C: "Bilder" tab in the editor |
|---|---|---|---|
| Idea | Start screen shows a count and "Bilder ändern"; the picker opens with the current selection pre-selected; the returned list replaces the selection | Start screen shows thumbnails of the current selection each with a remove button, "Bilder hinzufügen" (plain picker, appends), "Collage bearbeiten", "Neue Collage" | A third panel tab next to "Stil | Filter" with a thumbnail strip, remove buttons and an add button; "Zurück" just keeps state |
| Works on API 33-37 | Only where R extension >= 15; **not on the API 33 emulator** (5); needs a fallback anyway | Yes, no extension dependency | Yes |
| Remove single image | Only by deselecting inside the system picker | Direct, visible | Direct, visible |
| Per-image feedback | None (picker UI only) | Thumbnails from the retained previews | Thumbnails strip |
| Unverified runtime risks | Pre-selection UI behaviour, exception type, grant loss after process kill (kept images could be dropped when their URI is silently filtered) | Dedupe of re-picked URIs [ASSUMED stable], otherwise none | Same as B; editor screen space is tight (top bar, canvas, hint, template bar, tabs, panel in portrait; `editor-screen.slint`) |
| Effort | Medium (spike + Kotlin URI bookkeeping + fallback UX still needed) | Medium: grid component, state merge/remove, Kotlin append + forget, "Neue Collage" | Medium to large: tab + strip + panel in portrait and landscape + the same state work |
| Keeps style/filter/aspect | Yes (state work is shared) | Yes | Yes |

**Recommendation: Option B.** It meets D-08a without relying on a feature that this project's own API 33 emulator lacks, gives per-image removal (which the picker cannot offer), and keeps the already crowded editor unchanged. Pre-selection (A) can be added later as an enhancement on API levels where the extension is present; it is not needed for B. Because A, B and C are all viable, the plan must include a `checkpoint:decision` for the owner before implementing (D-08). Cheap pre-check before that checkpoint: run `adb shell getprop | grep extensions` with the OnePlus attached (R extension there decides whether A would work on the owner's own phone).

**Option B in detail (what the plan implements)**
- **Back and "Neue Collage":** editor "Zurück" sets `screen = Start` without a dialog (clear `gesture`, `comparing`); the confirm dialog instance and `confirm_back` state are reused for "Neue Collage" on the start screen (rename `confirm_back` to something like `confirm_new_collage`, new German texts: title "Neue Collage beginnen?", question that selection and collage are discarded, confirm "Verwerfen"). Recommend the "Neue Collage" button on the start screen only: the editor top bar already holds Back, Save and Share and cannot take a fourth button at 320 px.
- **System back on the start screen** with a retained collage: today it closes the app (`BackOutcome::NotHandled`, `controller.rs:426-432`). Recommend keeping that (Android convention; the retained state is not persisted anyway) and list it as an open question for the owner.
- **Add:** `Platform::pick_images(remaining)` with `remaining = MAX_IMAGES - count` (disable the button at 0). Kotlin keeps `selection: LinkedHashMap<uriString, path>` (only touched on the `io` executor), skips URIs already present, copies new ones to `img-<monotonic counter>` (never reuse a name), and reports only the newly copied paths through the existing `nativeImagesPicked(paths, failed)`. An empty result still means "nothing added" (cancelled or only duplicates). The Rust protocol stays unchanged.
- **Remove:** Rust removes the image from the store and collage, then calls a new `Platform::forget(paths)`; Android implementation calls a new public Kotlin method `forgetPicked(paths: Array<String>)` that validates every path (Pitfall 8), deletes the files and drops the map entries. Desktop: no-op. "Neue Collage" calls `forget` for all paths. When the last image is removed, behave as "Neue Collage" without the confirm.
- **Merge in Rust:** `begin_loading` must not clear the store when a collage is retained; decode only the new paths; `finish_loading` merges: store inserts, `Collage::with_images` for kept + new, `templates_for(new_count)` (same template name else first), keep `filter_choice`/`filter_intensity`/`neutral_seq`/`filter_seq` (new images are picked up by `begin_filter` through `next_to_filter`, `images.rs:331-345`), recompute `canvas`, and clear `preset_thumbs` if the source image was removed (Pitfall 6). After a successful add, return to the editor (consistent with the first pick; the overview stays one "Zurück" away). If the retained collage is empty after a failed load, keep the old state and show the existing error.
- **Lifecycle (SEL-06):** `controller.rs:335-341` computes `open` as `screen == Screen::Editor`; change it to `collage.is_some()` so a retained selection on the start screen is also reported to Kotlin; the existing `RESTARTED` notice then covers process death. Kotlin's `onCreate` cache clean-up (`MainActivity.kt:45-48`) stays: it runs only for a new Activity instance, when no state can reference the files (the manifest's long `configChanges` list avoids recreation on rotation).
- **Desktop (D-09):** `pick_images` returns the command-line paths each time (`desktop.rs:38`); "add" would re-offer the same paths. The merge dedupes by path, so nothing breaks; the start-screen overview, "Collage bearbeiten" and "Neue Collage" are testable on the desktop with `cargo run -p dimuli-app -- a.jpg b.png`.
- **Accessibility of the new UI:** thumbnails get `accessible-label` "Bild {n}", remove buttons "Bild {n} entfernen" (A11Y-01 scope).

### Finding 4 (Q5): confirm dialog at 320 px

See Pattern 4. Facts: the dialog width is `min(parent.width - 2 * Theme.spacing-l, Theme.dialog-max-width)` (`confirm-dialog.slint:25`), content padding `Theme.spacing-l`, buttons in a `HorizontalLayout` with `alignment: end`, both `compact: true` (4 px padding, `app-button.slint:6-9`). The dialog is instantiated twice in `app.slint` (back at `49-61`, share at `63-77`); with Option B the back instance becomes the "Neue Collage" instance, the share instance supplies the long label. The ConfirmDialog is the only component to change for D-10; add no new theme token unless a new spacing is needed (`Theme.spacing-m` already exists and is the `AppButton` default padding, which satisfies "a theme token, no magic numbers").

## Assumptions Log

| # | Claim | Section | Risk if Wrong |
|---|-------|---------|---------------|
| A1 | AGP produces an unsigned release APK silently when no `signingConfig` is set, and `validateSigningRelease` fails for a missing keystore file | Pattern 1 | Low: the custom check task covers the first case regardless |
| A2 | The release APK starts and the share path works on a device with the keep rules (static checks only: dex names, generated aapt rules, signature, zipalign) | Pattern 3 | Medium: the on-device smoke test on the release APK catches it |
| A3 | `bundleRelease` works with the same config and both ABIs | Finding 2 | Low: only matters for the later store step |
| A4 | Lint vital can fail a release build on unguarded newer API calls | Pitfall 3 | Low |
| A5 | Picker URIs for the same photo are identical across separate picks (dedupe by URI string works) | Option B | Medium: duplicates could be added; acceptable degradation (a photo twice) |
| A6 | The picker has no "deselect all" API; pre-selected items are deselected one by one | Finding 3 | Low: Option B does not use pre-selection |
| A7 | Release APK cannot be installed over the debug APK without uninstalling | Pitfall 2 | Low |
| A8 | Slint `accessible-*` syntax in the Pattern 5 sketch compiles as written | Pattern 5 | Low: `cargo check` finds it immediately |
| A9 | The width estimates at 320 px in Pattern 4 (button text about 150 px at 16 px) | Pattern 4 | Low: the stacking rule measures `preferred-width` at run time, no hard-coded numbers |
| A10 | Play pre-launch report treats missing content descriptions as informational | Finding 1 | Low |

## Open Questions

1. **Accessibility scope (owner):** accept A11Y-01 (declarations, desktop-verifiable) now and record A11Y-02 (TalkBack) as pending a Slint release containing PR #14976? Recommendation: yes. Needs a `checkpoint:decision`.
2. **Selection UX (owner):** Option A, B or C? Recommendation: B. Needs a `checkpoint:decision`. Check `adb shell getprop | grep build.version.extensions` on the OnePlus first (informs whether A would even work there).
3. **System back on the start screen with a retained collage:** close the app silently (recommended, as today) or ask? Open for the owner.
4. **After adding images:** return straight to the editor (recommended, same as the first pick) or stay on the overview?
5. **Same photo picked twice:** assumed deduplicated by URI; if the owner prefers allowing duplicates, drop the Kotlin URI check (A5).
6. **Keystore creation and storage:** the owner creates it (D-02); the docs must give the exact `keytool` command, the properties format, and a backup reminder (STORE_PLAN S2 already warns).

## Environment Availability

| Dependency | Required By | Available | Version | Fallback |
|------------|------------|-----------|---------|----------|
| JDK | Gradle, `keytool` | yes | OpenJDK 25.0.5 | none needed |
| `keytool` | owner's keystore creation | yes | `/usr/bin/keytool` | none needed |
| Android SDK / NDK | builds | yes | build-tools 36.0.0 and 37.0.0, platform `android-37.0` (+33/36 system images), NDK r30 | none needed |
| `cargo-ndk` | `buildRust` | yes | 4.1.2 | none needed |
| `cargo-about` | licence check | yes | installed (`~/.cargo/bin`) | none needed |
| Gradle + AGP | build | yes | wrapper 9.9.1, AGP 9.5.1, offline cache present | first **release** build needs network for lint-gradle 32.5.1 (Pitfall 3) |
| Emulator + KVM | smoke, API matrix | yes | `dimuli_api33/36/37` start headless (started API 33 and 36 this session; stopped again) | none needed |
| Physical device | final check | no (none attached now; OnePlus via usbipd per README) | n/a | emulator for everything except real-device TalkBack, which is blocked anyway |
| TalkBack | A11Y-02 | n/a | irrelevant until Slint ships Android accessibility | see Finding 1 |

## Validation Architecture

### Test Framework
| Property | Value |
|----------|-------|
| Framework | Rust built-in tests (`cargo test --workspace`), no external runner |
| Config file | workspace `Cargo.toml`, `clippy.toml` |
| Quick run command | `cargo test -p dimuli-app state::` or `cargo test -p collage-core` |
| Full suite command | `cargo test --workspace && cargo clippy --all-targets -- -D warnings && cargo fmt --check` |
| Android lint | `ANDROID_JAR=$ANDROID_HOME/platforms/android-37.0/android.jar cargo ndk -t x86_64 --platform 33 clippy -p dimuli-app --lib -- -D warnings -A clippy::missing_const_for_thread_local` (CLAUDE.md) |

### Phase Requirements to Test Map
| Req ID | Behavior | Test Type | Automated Command | File Exists? |
|--------|----------|-----------|-------------------|-------------|
| A11Y-01 | Labels declared on listed controls | acceptance grep + `cargo check` (Slint compile); optional `i-slint-backend-testing` with owner OK | `cargo check -p dimuli-app` | Wave 0 |
| A11Y-02 | TalkBack announces labels | manual, blocked upstream | none | n/a |
| REL-01 | Missing signing data fails fast with the message; env vars and properties file both work | Gradle script check | `android/gradlew -p android assembleRelease` with and without data (manual) | Wave 0 |
| REL-02 | Release APK passes gate and runs | script | `android/scripts/check-apk.sh android/app/build/outputs/apk/release/app-release.apk`, `dexdump` name check, `android/scripts/smoke.sh -s emulator-5554 <release apk>` after `adb uninstall` | existing scripts, new args |
| REL-03 | Second `assembleDebug` shows `buildRust UP-TO-DATE`; a touched `.rs` or `.slint` reruns it | Gradle output check | `android/gradlew -p android assembleDebug` twice | n/a |
| FILT-07 | Neutral after manual change selects "Original" | unit | `cargo test -p dimuli-app filter_` | extend `state.rs` tests |
| ANDR-09 | Bridge failure closes the app | manual on emulator (release build without keep rule) | `adb logcat -s dimuli` | n/a |
| SEL-01..05 | Back keeps state; merge keeps aspect/style/filter/transforms; add/remove/clear; forget list | unit (host) | `cargo test -p collage-core with_images`; `cargo test -p dimuli-app selection` | Wave 0 |
| SEL-02/03 | Kotlin append/forget/dedupe on a device | emulator manual (picker automation is limited; see user memory: picker automation and API matrix only on the emulator) | `android/scripts/smoke.sh` plus manual steps | n/a |
| SEL-06 | Notice after process kill with a retained selection | emulator manual (`adb shell am kill`) | n/a | n/a |
| POLI-03 | Dialog buttons padded; stacked at 320 px | visual on desktop | `cargo run -p dimuli-app -- a.jpg` at 320 px window width | n/a |

### Sampling Rate
- **Per task commit:** `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test -p <touched crate>`
- **Per wave merge:** `cargo test --workspace`, Android clippy command when Android code changed
- **Phase gate:** full suite green, release APK gate and release smoke on the emulator, on-device check of pick/save/share/back in the release build, then `/gsd-verify-work`

### Wave 0 Gaps
- [ ] `collage-core` tests for `Collage::with_images` (kept framing, aspect, style, adjustments; new images appended; count change)
- [ ] `state.rs` tests for retained back, merge, remove, "Neue Collage", filter kept, thumbnails invalidated, lifecycle flag
- [ ] `android/keystore.properties.example` and the `.gitignore` entry
- [ ] No new test framework is needed

## Security Domain

`security_enforcement` is enabled in `.planning/config.json` (ASVS level 1, block on high).

### Applicable ASVS Categories

| ASVS Category | Applies | Standard Control |
|---------------|---------|-----------------|
| V2 Authentication | no (no accounts) | n/a |
| V3 Session Management | no | n/a |
| V4 Access Control | yes (Android components) | `ShareProvider` stays `exported="false"` with grant-per-intent; no new exported component |
| V5 Input Validation | yes | Validate paths received over JNI in `forgetPicked` (parent is `cacheDir/picked`, name `img-\d+`); keep the strict name check in `ShareProvider` |
| V6 Cryptography | yes (signing key) | Use `keytool`/AGP signing; never write the key or passwords into the repo, logs or Gradle output |
| V14 Config | yes | `android:allowBackup="false"` already set (`AndroidManifest.xml`); `debuggable` false in release; no `uses-permission` (gated by `check-apk.sh`) |

### Known Threat Patterns

| Pattern | STRIDE | Standard Mitigation |
|---------|--------|---------------------|
| Signing key or passwords committed or logged | Information disclosure | `.gitignore` entry for `keystore.properties`, template file only, never echo values in the check task (the message above prints names, not values), env vars preferred in CI |
| Release built unsigned or with the debug key and uploaded | Spoofing / tampering | Fail-fast task (Pattern 1) |
| Path traversal through JNI `forgetPicked` input | Tampering | Canonical-path prefix + name regex before any delete |
| Stale cache files readable after "Neue Collage" | Information disclosure | `forget` deletes the files; cache is app-private |
| R8 removes security-relevant `ShareProvider` checks | Tampering | Keep rules do not weaken checks; run the share path in the release smoke test |
| Obfuscated crash reports unreadable | n/a (operations) | Archive `mapping.txt` per release |

## Suggested plan split (for the planner)

Sequenced to avoid file conflicts (`state.rs`, `app.slint`/`confirm-dialog.slint`/`texts.slint`, `android.rs`, `MainActivity.kt` are shared).

| # | Plan | Requirement IDs | Notes |
|---|------|-----------------|-------|
| 0 | Checkpoints: accessibility scope, selection UX; optional OnePlus extension probe | A11Y-02, SEL-* | `checkpoint:decision` tasks first; also add D-11 to CONTEXT.md |
| 1 | Filter back to "Original" + tests | FILT-07 | Small; touches `state.rs` only |
| 2 | Dialog button padding and stacking | POLI-03 | `confirm-dialog.slint`, `app-button.slint` usage, visual check at 320 px |
| 3 | Bridge failure closes the app | ANDR-09 | `android.rs`; manual check best done together with plan 4 |
| 4 | Release build: signing, R8 + keep rules, `buildRust` inputs/outputs, `.gitignore`, docs (`STORE_PLAN.md`, `README.md`) | REL-01..03 | Verify with the commands in the validation table; includes release smoke and `check-apk.sh` on the release APK |
| 5 | Accessibility declarations | A11Y-01 | Touches most `.slint` files; do after plan 2 (shared `AppButton`/dialog) and keep before plan 7's new UI or include its labels there |
| 6 | Selection core and state: `Collage::with_images`, retained back, merge/remove, "Neue Collage", lifecycle flag | SEL-01, 04, 05, 06 | `collage-core`, `state.rs`, `controller.rs`, `images.rs` |
| 7 | Selection platform and UI: Kotlin append/forget/dedupe, `Platform::forget`, overview component, texts | SEL-02, 03 | `MainActivity.kt`, `android.rs`, `platform/*`, `start-screen.slint`, `view.rs`; covered by the keep rule |
| 8 | Docs and device verification: `ARCHITECTURE.md` (selection flow, release build, stale share file name), `PLAN.md` milestone entry, `REQUIREMENTS.md` IDs, emulator API matrix and device run | all | Follow the project rule: `rust-coder` writes code, `code-reviewer` before commit |

## Sources

### Primary (HIGH confidence)
- Repository files read this session: `android/app/build.gradle.kts`, `android/build.gradle.kts`, `android/gradle/wrapper/gradle-wrapper.properties`, `AndroidManifest.xml`, `MainActivity.kt`, `ShareProvider.kt`, `android/scripts/check-apk.sh`, `smoke.sh`, `crates/dimuli-app/src/{state,controller,images,view}.rs` (cited ranges), `platform/{android,mod,desktop}.rs`, `ui/*.slint` (confirm-dialog, app-button, app, theme, texts, start-screen, template-bar, preset-bar, swatch-row, value-slider, slider-row, gear-button, message-banner, compare-button, top-bar, back-bar, editor-screen, collage-canvas), `collage-core/src/collage.rs`, `filter.rs`, `.gitignore`, `Cargo.toml`/`Cargo.lock`, `docs/PLAN.md`, `docs/STORE_PLAN.md`, `docs/ARCHITECTURE.md`
- Slint 1.18.1 sources in `~/.cargo/registry`: `i-slint-compiler-1.18.1/typeregister.rs`, `i-slint-backend-android-activity-1.18.1/{Cargo.toml,javahelper.rs,java/*}`
- `gradle-api-9.5.1.jar` (`javap`): `Optimization`, `KeepRules`, `BuildType`
- crates.io API (slint versions), GitHub API (PR states, latest release, milestones), raw `CHANGELOG.md` of slint-ui/slint (all 2026-12-13)
- Scratch builds under the session scratchpad: release build with R8 (with and without keep rules), signing, fail-fast, UP-TO-DATE, configuration cache, `zipalign`, `apksigner verify`
- `adb shell getprop` on `dimuli_api33` and `dimuli_api36` emulators

### Secondary (MEDIUM confidence, official docs fetched)
- https://developer.android.com/reference/android/provider/MediaStore (pre-selection, ordering, max, extension levels)
- https://developer.android.com/guide/sdk-extensions (extension checks, table)
- https://developer.android.com/training/data-storage/shared/photopicker (grant lifetime, availability)
- https://developer.android.com/build/shrink-code (AGP 9.x R8 DSL, keep rule source sets, `proguard-android.txt` dropped in 9.0)
- https://developer.android.com/build/releases/agp-9-0-0-release-notes (page fetched, content only partly read)
- https://github.com/slint-ui/slint/pull/14976 (Android accessibility PR status and gaps)

### Tertiary (LOW confidence)
- https://github.com/ldrick/flausch/issues/48 and https://github.com/kakakakacat/KiliKili/issues/192 (third-party reports on Slint Android accessibility)
- Statements tagged `[ASSUMED]` in the Assumptions Log

## Metadata

**Confidence breakdown:**
- Standard stack: HIGH (nothing new; versions read from lock files and verified registries)
- Release build and keep rules: HIGH (exercised in scratch builds); on-device behaviour of the release APK not yet run
- Accessibility: HIGH on the finding that Android support is missing (source, API, changelog); MEDIUM on the declaration syntax (not compiled)
- Selection UX: MEDIUM (design from code reading; Option A runtime behaviour LOW)
- Pitfalls: HIGH for 1, 3, 4, 5, 6; MEDIUM for 2, 7, 9

**Research date:** 2026-12-13
**Valid until:** 2026-12-27 for the Slint accessibility status (fast moving: 1.20 may ship); 30 days for the rest
