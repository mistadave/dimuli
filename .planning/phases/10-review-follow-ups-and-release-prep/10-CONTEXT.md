# Phase 10: Review Follow-ups and Release Prep - Context

**Gathered:** 2026-12-13
**Status:** Ready for planning

<domain>
## Phase Boundary

Close the open notes of the full code review from 2026-12-12 and prepare a store-ready build. Covers:
a signed and minified Gradle release build, the
filter falling back to "Original" when all sliders are neutral, a clean exit when the JNI bridge cannot be
registered, editing the picked image selection (add or remove images) without losing the collage, and more
padding for the share dialog's primary button. Not covered: the Play Store listing itself, store assets and
upload (see `docs/STORE_PLAN.md`, milestone 10 in `docs/PLAN.md`).

The planner should assign concrete requirement IDs in REQUIREMENTS.md (research proposes REL-01..03, FILT-07, ANDR-09, SEL-01..06, POLI-03; A11Y deferred).

</domain>

<decisions>
## Implementation Decisions

### Screen reader (TalkBack)
- **D-01 (deferred, owner 2026-12-13):** Out of scope for this phase. Research showed Slint 1.18/1.19 does not expose accessibility to TalkBack on Android (upstream PR slint-ui#14976 open, no release). Revisit when Slint ships Android accessibility; then label all icon-only controls (see 10-RESEARCH.md).

### Release build
- **D-02:** Add a `release` build type: signed with a keystore **outside the repository**. Signing data comes
  from a git-ignored `android/keystore.properties` (path, alias, passwords) or the matching environment
  variables; nothing secret is committed. The owner creates the keystore; the plan documents how
  (README or `docs/STORE_PLAN.md`). — **Reversibility:** one-way for the signing key once an app is
  published (the key cannot change later); the code itself is easy to change.
- **D-03:** R8 minify and resource shrinking on for release, with keep rules for everything Rust calls by
  name over JNI (MainActivity methods and natives, ShareProvider) so the bridge survives shrinking.
  `debuggable` false. A release build without signing data fails with a clear message instead of producing
  an unusable APK.
- **D-04:** `buildRust` gets proper Gradle inputs/outputs so it is skipped when Rust sources are unchanged,
  and builds the Rust library in release mode for both build types (as today). The release APK must pass
  `android/scripts/check-apk.sh` (16 KB alignment, no permissions, SDK levels).

### Filter
- **D-05:** When the user moves sliders by hand and all of them end up neutral, the filter choice switches
  back to preset **"Original"** automatically (intensity back to 100 %). Previously it stayed
  "Benutzerdefiniert".

### Bridge failure
- **D-06:** If `register_natives` fails at start, log the error and **close the app** (finish the activity,
  return from `android_main`) instead of running with buttons whose results never arrive.

### Editing the image selection
- **D-07:** The owner wants to **go back from the editor and add or remove images** of the current collage
  instead of starting over. The picked images stay available (the cache copies in `cacheDir/picked` are
  **not** deleted when returning to the start screen). Today "Zurück" discards the collage after a confirm,
  and every new pick deletes `cacheDir/picked` (`copyToCache`), so adding needs append semantics.
- **D-08:** The exact UX is open and must come out of research: e.g. "Bilder hinzufügen" opening the system
  Photo Picker and appending, removing an image from the editor (cell action), or re-opening the picker
  with the current selection pre-selected (check `MediaStore` pre-selection support and its API level
  against minSdk 33). Keep style, filter, aspect and as much layout as possible when the count changes
  (template is re-chosen for the new count). If research finds more than one sensible UX, the plan adds a
  `checkpoint:decision` for the owner before implementing it. — **Reversibility:** costly — touches the
  pick flow, Kotlin cache handling, `AppState` and the editor UI.
- **D-08a:** **Owner decision (2026-12-13): going back must NOT discard the selection.** The picked images (and ideally style, filter, aspect) stay when the user leaves the editor; the next pick starts from the current selection so the user can add or remove single images. Discarding everything is not the goal of "Zurück" any more; **Owner decision: an explicit "Neue Collage" action clears the selection** (with a confirm, like the old back dialog) and starts empty; the planner decides where it lives (e.g. start screen and/or editor). Research checks whether the system Photo Picker can show the current selection pre-selected on API 33-37, otherwise the add/remove UX lives in the app.
- **D-09:** Desktop has no picker (images come as arguments); the feature may be Android-only on the
  desktop side as long as nothing breaks there.

### Selection UX (owner decisions 2026-12-13, after research)
- **D-11:** **Option B: selection overview on the start screen.** When a selection exists the start screen shows the picked images as thumbnails, each with a remove control, plus "Bilder hinzufügen" (plain system picker, appends), "Collage bearbeiten" (back to the editor) and "Neue Collage" (confirm, clears everything, start empty). No Photo Picker pre-selection (needs SDK extension R15; absent on API 33).
- **D-12:** Editor "Zurück" returns to the start screen **without** a dialog and keeps selection, style, filter, aspect and the framing of the remaining images. The old discard confirm moves to "Neue Collage".
- **D-13:** After "Bilder hinzufügen" the app goes **straight to the editor** with the new images inserted.
- **D-14:** System back on the start screen closes the app as today (no extra question), also with a retained selection; the existing restart notice covers a selection lost by process death.

### Dialog button
- **D-10:** The share dialog's primary button "Speichern und teilen" gets visible horizontal padding (a
  theme token, no magic numbers); text must not touch the button edges at the minimum window width
  (320 px). The reusable confirm dialog must stay usable for the back dialog too (buttons may stack
  vertically when they do not fit).

### Claude's Discretion
- How keystore data is read in Gradle (properties file and/or env vars) and the exact R8 keep rules.
- Neutral check for D-05 (exact zero vs. tolerance, consistent with the slider model in `state.rs`).
- Button padding value and the stacking rule for D-10.

</decisions>

<canonical_refs>
## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### Project rules and architecture
- `CLAUDE.md`: commands, agent workflow (`rust-coder` writes code, `code-reviewer` before commit), no
  `unwrap`/`expect`, Android lint command, emulator commands
- `docs/ARCHITECTURE.md`: modules, data model, one-way data flow, Android integration (JNI bridge,
  Photo Picker, cache, MediaStore, ShareProvider), sharing flow
- `docs/CODING_GUIDELINES.md`: binding rules and checklist; §3 unsafe/JNI rules
- `docs/PLAN.md`: German milestone checklist; Phase 10 should get a milestone entry there
- `docs/STORE_PLAN.md`: store plan; release/signing documentation belongs here or in README

### Planning
- `.planning/ROADMAP.md` Phase 10, `.planning/REQUIREMENTS.md`, `.planning/STATE.md`

</canonical_refs>

<code_context>
## Existing Code Insights

### Integration Points
- `android/app/build.gradle.kts`: no `buildTypes` block today, `buildRust` without inputs/outputs
- `android/app/src/main/kotlin/ch/staeheli/dimuli/MainActivity.kt`: `copyToCache` (deletes `cacheDir/picked`
  per pick), picker intent (`ACTION_PICK_IMAGES`, only `EXTRA_PICK_IMAGES_MAX`), `onCreate` clears caches
- `crates/dimuli-app/src/platform/android.rs`: `android_main`, `register_natives` (error only logged)
- `crates/dimuli-app/src/state.rs`: `FilterChoice`, slider changes set `Custom`; `confirm_back`; pick/load flow
- `crates/dimuli-app/ui/*.slint`: no `accessible-*` properties anywhere; `confirm-dialog.slint` (two
  instances in `app.slint`), `theme.slint` tokens

</code_context>

<specifics>
## Specific Ideas

- Review notes source: full review of 2026-12-12 (collage-core, app/UI, Android layers); fixed items are in
  commits d35b552, 4654f27, 018347c, 9343ced, f1e5051.

</specifics>

<deferred>
## Deferred Ideas

- Play Store listing, screenshots, upload, privacy policy (STORE_PLAN / milestone 10)
- Slower column box blur in "Klarheit" (export speed) — optional optimisation
- Error once after activity recreation when sharing the saved file (accepted in review)

</deferred>
