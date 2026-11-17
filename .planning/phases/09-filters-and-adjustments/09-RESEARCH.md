# Phase 9: Filters and Adjustments - Research

**Researched:** 2026-11-17
**Domain:** Per-pixel colour adjustment pipeline (LUTs) and a neighbourhood sharpen/clarity filter in `collage-core`; background re-filtering of Slint previews; Slint filter panel (preset strip, bipolar sliders, double-tap reset, press-and-hold compare)
**Confidence:** HIGH for code facts (read this session) and for the D-09 radius approach (prototyped and measured this session on the host); MEDIUM for Android timing and memory (extrapolated from host numbers and phase 6/8 figures); LOW (tagged `[ASSUMED]`) for exact slider formulas, ranges and preset values, which need visual tuning on the desktop

<user_constraints>
## User Constraints (from CONTEXT.md)

### Locked Decisions

#### Scope of application
- **D-01:** Filters and adjustments apply to the **whole collage**: one filter state for all images. No per-image filters, no cell selection. — **Reversibility:** costly — per-image filters later need a cell-selection gesture, per-cell state in `Collage` and a different panel; the core pixel function can be reused.
- **D-02:** Only image pixels are filtered. Background colour, spacing and padding keep exactly the colour chosen in the colour picker.
- **D-03:** The filter state belongs to the collage like `Style`. It survives template changes, aspect changes and changes of image count. It is reset only by the user ("Original") or when a new collage starts.

#### Presets
- **D-04:** About **8 classic presets**, e.g. Original, Lebendig, Warm, Kühl, Verblasst/Vintage, Schwarzweiß, Sepia, Dramatisch. Final names and values are the planner's choice. German UI names go through `texts`.
- **D-05:** **A preset is only a set of slider values.** There is no separate preset-only pixel code. This keeps preview and export consistent and lets the preset show up in the sliders.
- **D-06:** Presets appear as a horizontal strip of **mini preview thumbnails** with their name, built like the template bar. Thumbnails are rendered from the first image (small, cheap).
- **D-07:** An **intensity slider (0–100 %)** per preset scales the preset's slider values. The sliders visibly move along, e.g. preset value × 50 %.

#### Manual adjustments
- **D-08:** Sliders: **brightness, contrast, saturation** (basic), **warmth** (blue↔yellow), **tint** (green↔magenta), **fade** (lifted blacks), **sharpness/clarity**, **highlights/shadows**.
- **D-09:** Sharpness/clarity is a neighbourhood operation, not a per-pixel colour function. Preview (downscaled previews, max 2048 px or less) and export (3000 px) must look the same. The radius must therefore be defined relative to the image or collage size, not in pixels. Research must address this. — **Reversibility:** costly — the radius definition feeds preview, export and their consistency tests.
- **D-10:** Interaction: **a preset sets the sliders.** Choosing a preset moves all sliders to the preset values × intensity. As soon as the user moves a single slider, the state becomes **"Benutzerdefiniert"** and the intensity slider is greyed out (disabled).
- **D-11:** Reset: choosing preset **"Original"** resets everything to neutral. A **double tap on a slider** resets only that slider to neutral.

#### UI placement
- **D-12:** A new **filter panel** next to the existing style panel, with a **toggle "Stil | Filter"**. Panel contents: preset strip, intensity slider, then the single sliders. Must work in portrait (below the canvas) and landscape (scrollable side panel), like `SettingsPanel` today.
- **D-13:** **Before/after:** while a compare button is held, the preview shows the unfiltered images. The unfiltered previews stay in memory, so this is cheap.

#### Live behaviour
- **D-14:** The preview updates **live while dragging**. It is computed off the UI thread, and only the newest result is shown (stale results are dropped, throttled). A short lag with many images (up to 36) or with sharpness is accepted. No UI-thread pixel work (see the CODING_GUIDELINES performance rules).
- **D-15:** **No persistence:** filter state lives only in the session. Every new collage starts at "Original". Nothing new on the settings screen.

### Claude's Discretion
- Exact preset values, slider ranges and neutral points, and the math per adjustment (colour space, order of operations). It must be one shared function in `collage-core` used by both preview and export (analogous to the shared crop function and `effective_style`).
- How the throttling/cancelling of live preview jobs works (e.g. a generation counter in the controller and short-lived threads, no async runtime).
- Memory strategy for keeping the unfiltered and filtered preview buffers (respect `preview_max_edge(count)` and the "never hold full-resolution images several times" rule).
- Icon or label of the compare button and its exact position.

### Deferred Ideas (OUT OF SCOPE)
- **Vignette**: optional feature for a later milestone (owner request). It depends on position (relative to the collage or to each cell), so it needs its own decision.
- **Per-image filters**: possible later on top of D-01; needs cell selection.
- **Default filter preset in app settings**: rejected for now (D-15).

### Specific Ideas
- Preset intensity UX like common photo apps: sliders move visibly with the intensity, and touching a slider switches to "Benutzerdefiniert".
- Before/after by press-and-hold, like Instagram or Snapseed.
</user_constraints>

<phase_requirements>
## Phase Requirements

No requirement IDs are mapped yet. CONTEXT.md moves **FILT-01** ("User can apply filters to images", currently under v2 "Content" in `.planning/REQUIREMENTS.md`) into scope; the planner assigns concrete IDs. Proposed split (the planner may rename or merge):

| Proposed ID | Description | Research Support |
|----|-------------|------------------|
| FILT-01 | Filter model and pixel math in `collage-core`: `Adjustments` (9 integer sliders, neutral = 0) stored on `Collage` like `Style`; one shared function applies them to RGBA pixels; export applies it to every cell before blitting (background untouched, D-02); a neutral filter leaves the export bit-identical | "Pattern 1: Adjustments on Collage", "Pattern 2: Colour pipeline", "Pattern 4: Export integration", Validation map |
| FILT-02 | Sharpness/clarity with an image-relative radius (D-09): sigma = `DETAIL_SIGMA_REL` x image short edge at the resolution being filtered, same in preview and export; host tests prove scale invariance | "Pattern 3: Image-relative unsharp mask", prototype measurements, Pitfalls 1-3 |
| FILT-03 | About 8 presets as slider-value sets with an intensity slider (0-100 %); choosing a preset moves the sliders; touching a slider switches to "Benutzerdefiniert" and disables the intensity slider; "Original" resets; double tap resets one slider | "Pattern 6: Preset and selection state", "Slint specifics", preset table |
| FILT-04 | Live preview: filtered previews are computed off the UI thread, newest state wins, stale results are dropped; unfiltered previews stay as the source; filtered buffers exist only while the filter is not neutral | "Pattern 5: Live re-filter pipeline", memory budget, Pitfalls 4-6 |
| FILT-05 | Filter panel: "Stil \| Filter" toggle, preset thumbnail strip (from the first image), intensity slider, 9 sliders; works in portrait and landscape; press-and-hold compare shows unfiltered previews | "Slint specifics", Pitfalls 7-9 |
| FILT-06 | Verified on the emulator/device: live drag responsiveness with 9 and 36 images, memory peak with an active filter, double tap on a real finger, export matches preview | "Validation Architecture" manual rows, Environment |
</phase_requirements>

## Project Constraints (from CLAUDE.md)

- Code is always written by the `rust-coder` subagent (also small changes); the main agent plans, coordinates, checks. Very complex tasks are split into small, clearly bounded subtasks. (CLAUDE.md, memory "rust-coder für Code")
- Before finishing a change: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace`; fix all findings.
- Android lint only on Android code changes (this phase has none planned in `platform/` or Kotlin): `ANDROID_JAR=$ANDROID_HOME/platforms/android-37.0/android.jar cargo ndk -t x86_64 --platform 33 clippy -p dimuli-app --lib -- -D warnings -A clippy::missing_const_for_thread_local`.
- Logic (layouts, geometry, image scaling/cropping, export, **and now the filter math**) stays free of Android/Slint dependencies and host-testable in `collage-core`.
- UI changes are checked on the desktop first (`cargo run -p dimuli-app -- a.jpg b.png`); Android build only for platform-specific changes (this phase still needs an emulator/device check for performance, memory and touch, see Validation).
- No `unwrap()`/`expect()`/`panic!`/`unreachable!`/out-of-bounds indexing in production code. The workspace denies `clippy::indexing_slicing` — this applies to LUT lookups too (see Pitfall 10).
- **No new crates without asking the owner.** This phase needs none: `image` 0.25.10 and `std` cover everything.
- `code-reviewer` subagent at the end of the milestone (before committing new functionality); fix critical findings.
- Never commit or push without an explicit request (overrides the GSD `commit_docs` step).
- Code and comments in English, communication in German; user-facing texts German, in `texts.rs` / `ui/texts.slint` (wrapped in `@tr()`).
- From `docs/CODING_GUIDELINES.md`: one Slint component per file, colours/sizes in `theme.slint`, touch targets ≥ 48 px, no business logic in `.slint`; every `pub` item in `collage-core` has doc comments with units and unit tests in the same module; test images ≤ 64 px generated in the test; export tests compare pixels at defined points (no whole reference images); background work only in short-lived threads with their own data (no shared state, no async runtime); no allocations per frame in gesture handlers where avoidable; `docs/PLAN.md` gets a milestone entry and is ticked when done; `docs/ARCHITECTURE.md` updated (it lists "Filter" under "Bewusst nicht in v1").
- `.planning/PROJECT.md` lists "Text, stickers, filters" as out of scope for v1 — update it (CONTEXT canonical refs).

## Summary

The phase splits cleanly along the existing architecture. All pixel math lives in a new `collage-core` module (`filter.rs`): an integer `Adjustments` value (9 sliders, `-100..=100`, fade `0..=100`, neutral = all zero) stored on `Collage` next to `Style`, a precomputed `FilterLuts` built once per job, and one function `apply_adjustments(rgba, width, height, &luts, detail_px)` that both the export (`render::compose`, per cell, before `blit_rounded`) and the app's preview worker call. Because both paths filter **after** resizing (export: crop → resize to cell → filter; preview: decode → downscale → filter), every per-pixel adjustment is exactly the same function of the same input colour in both paths.

Colour adjustments are cheap when expressed as two lookup tables around one cross-channel step: tone LUT (brightness, contrast, highlights, shadows; 8-bit in, 12-bit out) → saturation (integer luma mix per pixel) → per-channel LUT (warmth/tint as gains in linear light, then fade; 12-bit in, 8-bit out). Measured on the host this session: 9 previews of 2048x1536 in 65-92 ms single-threaded, 22-31 ms on 4 scoped threads; building the tables takes 0.3 ms. Sepia needs warmth to act **after** saturation, which fixes the order.

Sharpness/clarity (D-09) is a luma unsharp mask whose Gaussian sigma is defined as a fraction of the **image's short edge at the resolution being filtered** (`sigma_px = DETAIL_SIGMA_REL * detail_px`; preview: `min(preview_w, preview_h)`; export: `min(cell_w / crop.width, cell_h / crop.height)`). That makes the filtered preview independent of pan/zoom/cell size (no re-filter on gestures) and makes the export match the preview at any zoom. Prototype result: filtering at two resolutions and comparing after downscaling differs by 0.26-0.72 grey levels with the relative sigma versus 1.5-4.0 levels with a fixed-pixel sigma. The blur must be a hand-written 3-pass box blur (O(n), ~52 ms per 3 MP preview regardless of sigma on the host): `image::imageops::fast_blur` quantizes sigma badly (requested 2.5 → effective 3.46, verified), and `blur_advanced` is O(sigma) per pixel and panics on non-normal sigma.

**Primary recommendation:** Build `collage-core::filter` first (Adjustments, presets, LUT pipeline, box-blur unsharp mask, scale-invariance tests), wire it into `compose`, then add the app side: `ImageStore` keeps the unfiltered `SharedPixelBuffer` as source plus an optional filtered `Image`; the controller re-filters **one image per short-lived job, one job in flight, newest adjustments win** (natural throttling, no shared state); then the Slint panel.

## Architectural Responsibility Map

| Capability | Primary Tier | Secondary Tier | Rationale |
|------------|-------------|----------------|-----------|
| Adjustment values, ranges, neutral test, presets x intensity | `collage-core` (`filter.rs`, `collage.rs`) | — | Pure logic, host-testable; preset = slider values (D-05) |
| Pixel math (LUTs, saturation, unsharp mask, detail scale) | `collage-core` (`filter.rs`) | — | One shared function for preview and export (CONTEXT discretion; like `source_crop`/`effective_style`) |
| Applying the filter to export cells | `collage-core` (`render.rs::compose`) | — | Export already owns cell pixels; filter before `blit_rounded` keeps background untouched (D-02) |
| Filter selection state (preset index, intensity, "Benutzerdefiniert", compare held) | `dimuli-app` (`state.rs`) | — | UI state next to the collage; reset in `finish_loading` (D-15) |
| Re-filter scheduling (seq, in-flight, stale drop) | `dimuli-app` (`controller.rs` + `state.rs`) | — | Same pattern as loader/exporter threads posting back via `post()` |
| Filtered/unfiltered preview buffers | `dimuli-app` (`images.rs` `ImageStore`) | Slint renderer (Skia copy) | Previews already live there as `slint::Image`; the source buffer is the same allocation |
| Choosing which image a cell shows (filtered vs. unfiltered/compare) | `dimuli-app` (`view.rs::cell_views_into`) | — | Pure function of state; `sync_rows` updates only changed rows (pointer equality) |
| Preset thumbnails | `dimuli-app` worker thread using `collage-core` filter | — | Pixel work off the UI thread; first image's preview as source |
| Panel toggle, preset strip, sliders, double-tap, compare press | Slint `ui/*.slint` | `Backend` callbacks | Presentation and raw events only; Rust decides meaning |

## Standard Stack

### Core
| Library | Version | Purpose | Why Standard |
|---------|---------|---------|--------------|
| `image` (existing) | 0.25.10 `[VERIFIED: Cargo.lock]`, features `jpeg`, `png` `[VERIFIED: Cargo.toml:15]` | `RgbaImage`/`ImageBuffer` containers, `imageops::resize`/`thumbnail` for preset thumbnails, `crop_imm` | Already the export's pixel container; `ImageBuffer::from_raw` works on borrowed `&[u8]`/`&mut [u8]` so preview bytes need no copy |
| `std::thread` / `std::thread::scope` | Rust 1.99.1 `[VERIFIED: rustc --version]` | Short-lived filter jobs; optional row-parallel colour pass | Architecture decision 6 (short-lived threads, own data); no rayon at runtime (rayon is in `Cargo.lock` only as a build/proc-macro dependency of `i-slint-compiler` `[VERIFIED: cargo tree -i rayon]`) |
| `slint` (existing) | 1.18.1 `[VERIFIED: Cargo.lock]` | `SharedPixelBuffer<Rgba8Pixel>` (Send, ref-counted), `Image::from_rgba8`, `TouchArea.double-clicked`, `changed <prop> =>` | Already used for previews |

### Supporting
| Item | Purpose | When to Use |
|------|---------|-------------|
| `SharedPixelBuffer::make_mut_bytes()` | `&mut [u8]` RGBA view for `apply_adjustments` | Worker: `let mut out = source.clone(); apply(out.make_mut_bytes(), ..)` — copy-on-write makes the new buffer, the source stays untouched `[VERIFIED: i-slint-core graphics/image.rs:88-109; sharedvector.rs:230]` |
| `Image::to_rgba8()` | Returns the same shared buffer for an RGBA8 image (refcount clone, no copy) | Alternative to storing the buffer separately `[VERIFIED: i-slint-core graphics/image.rs:872-893]` |

### Alternatives Considered
| Instead of | Could Use | Tradeoff |
|------------|-----------|----------|
| Own 3-pass box blur | `image::imageops::fast_blur` | Same algorithm family (Kovesi), but its box radii are coarsely quantized: measured effective sigma 1.41 for 1.0, 2.31 for 2.0, **3.46 for 2.5 and 3.0** — preview and export at slightly different sigma would get visibly different strength. Reject. |
| Own 3-pass box blur | `image::imageops::blur_advanced` / `blur` | Exact Gaussian but kernel ≈ 6σ taps per pixel (σ = 60 px at zoom 5 in a 3000 px export → ~360 taps x 2 passes); allocates f32 buffers of 4 B x channels per pixel; `GaussianBlurParameters::new_from_sigma` **asserts** (`sigma.is_normal()`, `sigma > 0`) → panic path `[VERIFIED: image sample.rs:1198-1203]`. Usable only behind guards; the downscale+blur+upscale variant measured 144-183 ms per 3 MP preview vs. 52 ms for the box blur. Reject. |
| Own unsharp mask | `image::imageops::unsharpen` | RGB per channel (colour fringes), integer `threshold` semantics, allocates a full RGBA copy, same panic path. Reject. |
| `image::imageops::colorops::{contrast, brighten, huerotate}` | own LUT pipeline | Each allocates a new image, uses different math (linear clip), cannot be combined into one pass and has no saturation/warmth/fade. Reject. |
| Linear-light pipeline for everything | gamma-encoded tone + linear-light white balance | Full linear processing makes brightness/contrast sliders feel non-uniform and needs 16-bit intermediates; mobile filter apps typically operate on gamma-encoded values for tone `[ASSUMED]`. Use linear light only inside the white-balance LUT where it matters (gains on light). |

**Installation:** none. No new crates.

**Version verification:** `image 0.25.10`, `slint 1.18.1`, `i-slint-core 1.18.1`, `i-slint-renderer-skia 1.18.1` read from `Cargo.lock` and `~/.cargo/registry/src/` this session.

## Package Legitimacy Audit

No external packages are installed or added in this phase. All functionality uses the existing `image` 0.25.10, `slint` 1.18.1 and `std`.

| Package | Registry | Age | Downloads | Source Repo | Verdict | Disposition |
|---------|----------|-----|-----------|-------------|---------|-------------|
| *(none added)* | — | — | — | — | — | — |

**Packages removed due to [SLOP] verdict:** none
**Packages flagged as suspicious [SUS]:** none

## Architecture Patterns

### System Architecture Diagram

```
Slider drag / preset tap / double tap / compare press        (Slint FilterPanel)
        │ Backend.filter-*(…) callbacks
        ▼
Controller ──► AppState transition ──────────────────────────────────────────┐
        │        • collage.set_adjustments(adj)   (core, clamps)             │
        │        • filter_choice: Preset{i,%} | Custom                       │
        │        • filter_seq += 1  (neutral ⇒ drop filtered previews)       │
        │        • comparing = held                                          │
        │                                                                    ▼
        │  refresh(): view::cell_views picks per cell ── comparing or no filtered?
        │                                               ├─ yes → unfiltered Image
        │                                               └─ no  → filtered Image
        ▼
schedule_filter(): job already in flight? ── yes → nothing (newest state is read when it ends)
        │ no: pick next image whose filtered_seq != filter_seq
        ▼
thread "filter" (own data: seq, ImageId, source SharedPixelBuffer clone, Adjustments)
        │ FilterLuts::new(adj) → out = source.clone() (CoW copy)
        │ apply_adjustments(out.make_mut_bytes(), w, h, &luts, detail_px = min(w,h))
        ▼ post(finish_filter(result))
Controller: result.seq older than stored / image gone / filter now neutral? ── drop
        │ else store.set_filtered(id, seq, Image::from_rgba8(buf)) → refresh → schedule_filter()
        ▼
Slint/Skia renders the new Image (Skia makes its own raster copy on the UI thread)

Export (unchanged trigger): ExportJob{collage clone incl. adjustments} → render::compose
   per cell: decode → crop → resize to cell → apply_adjustments(cell, luts,
             detail_px = min(cell_w/crop.w, cell_h/crop.h)) → blit_rounded over background
```

### Recommended Project Structure
```
crates/collage-core/src/
├── filter.rs        # NEW: Adjustments, Preset (ALL, values, scaled), FilterLuts, apply_adjustments,
│                    #      detail_px_for_crop, private box blur + luma unsharp mask; tests
├── collage.rs       # + adjustments field, adjustments()/set_adjustments()
├── render.rs        # compose(): luts once, apply per cell before blit_rounded
└── lib.rs           # pub mod filter; re-exports
crates/dimuli-app/src/
├── images.rs        # StoredImage gets source buffer + filtered: Option<(seq, Image)>; filter_preview(); thumbnails
├── state.rs         # filter_choice, filter_seq, filter_in_flight, comparing; transitions; reset in finish_loading
├── controller.rs    # callbacks, schedule_filter/finish_filter, thumbnail job
├── view.rs          # cell image choice; filter properties/models into Backend
└── texts.rs         # (only if Rust-generated texts are needed)
crates/dimuli-app/ui/
├── filter-panel.slint   # NEW: preset strip, intensity row, slider rows, compare button
├── preset-bar.slint     # NEW: thumbnail strip modeled on template-bar.slint
├── panel-toggle.slint   # NEW (or in editor-screen.slint): "Stil | Filter" segmented toggle
├── value-slider.slint   # + minimum, enabled, reset (double-clicked), zero-anchored fill
├── slider-row.slint     # pass-through of the new properties
├── editor-screen.slint  # panel state none/style/filter; portrait scroll container
├── backend.slint, types.slint, texts.slint, theme.slint  # new properties, structs, labels, sizes
```

### Pattern 1: Adjustments on Collage (like Style)
**What:** An integer, `Copy`, `Eq` value object with clamping setter; neutral = `Default`.
**Why integers:** exact neutral detection (`== Adjustments::default()` → skip all work, bit-identical export), exact preset x intensity display, no NaN handling, `Eq` for change detection. The UI slider emits `float`; the controller rounds.
**Where:** `Collage { aspect, style, adjustments, layout, cells }` — `Collage` is `#[derive(Debug, Clone, PartialEq)]` `[VERIFIED: collage.rs:208-215]`, so the export job clone carries it automatically. `Collage::new` sets `Adjustments::default()`; `apply_template`/`set_aspect` don't touch it (D-03 for free). There is no in-editor "change image count" operation — a new pick builds a new `Collage` in `AppState::finish_loading` `[VERIFIED: state.rs:389-432]`, which gives D-15's reset automatically.

```rust
// Source: proposal for crates/collage-core/src/filter.rs (names are the planner's choice)
/// Filter slider values. Each is in `-SLIDER_MAX..=SLIDER_MAX` (fade: `0..=SLIDER_MAX`); 0 is neutral.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Adjustments {
    pub brightness: i8,
    pub contrast: i8,
    pub saturation: i8,
    pub warmth: i8,      // + = warmer (yellow), - = cooler (blue)
    pub tint: i8,        // + = magenta, - = green
    pub fade: i8,        // 0..=100, lifts blacks
    pub highlights: i8,
    pub shadows: i8,
    pub sharpness: i8,   // + = sharpen/clarity, - = soften
}
pub const SLIDER_MAX: i8 = 100;
impl Adjustments {
    pub fn is_neutral(&self) -> bool { *self == Self::default() }
    /// Clamps every value to its range.
    pub fn sanitized(self) -> Self { /* clamp each; fade to 0..=100 */ }
    /// `self` scaled by `percent` (0..=100), rounded to the nearest step (D-07).
    pub fn scaled(self, percent: u8) -> Self { /* (v as i32 * p + 50 * sign) / 100 */ }
}
```

### Pattern 2: Colour pipeline (per pixel, two LUTs around one cross-channel step)
**Colour space and order** (all values normalized to `0..1`, gamma-encoded sRGB unless noted):

| Stage | Adjustment | Formula (recommended, constants tunable) | Neutral | Implementation |
|---|---|---|---|---|
| A1 | brightness b ∈ [-1, 1] | `x = x^(2^(-k_b·b))`, k_b ≈ 1 → gamma 0.5…2; black and white stay fixed | b = 0 → x | tone LUT `[u16; 256]` (8-bit in, 12-bit out) |
| A2 | contrast c ∈ [-1, 1] | c > 0: power S-curve `x<0.5 ? 0.5·(2x)^p : 1-0.5·(2(1-x))^p`, `p = 1 + k_c·c`; c < 0: `0.5 + (x-0.5)·(1 + k_l·c)` (k_l ≈ 0.6). Monotonic, no hard clip | c = 0 → x | same tone LUT |
| A3 | highlights h, shadows s ∈ [-1, 1] | `x += h·k·4x²(1-x)`, `x += s·k·4x(1-x)²` with **k ≤ 0.25** (keeps the curve monotonic: derivative ≥ 1-4k ≥ 0); endpoints fixed | 0 → x | same tone LUT |
| B | saturation σ ∈ [-1, 1] | `Y = (77R + 150G + 29B) >> 8` (BT.601 luma on the 12-bit values); `c' = Y + (c-Y)·(1+σ)`, clamp `0..=4095` | σ = 0 → c | per pixel, integer (`sat_q8 = round((1+σ)·256)`) |
| C1 | warmth w, tint t ∈ [-1, 1] | in **linear light**: `c_lin = srgb_to_linear(c)·gain`; gains R `1 + k_w·w`, B `1 - k_w'·w`, G `1 - k_t·t`; back to sRGB | 0 → c | per-channel LUT `[[u8; 4096]; 3]` (12-bit in, 8-bit out) |
| C2 | fade f ∈ [0, 1] | `x = lift + x·(1 - lift)`, `lift = k_f·f` (k_f ≈ 0.2-0.25) | f = 0 → x | same per-channel LUT |
| D | sharpness/clarity | luma unsharp mask, see Pattern 3 | 0 → skip | neighbourhood pass |

`[ASSUMED]` for every constant and curve shape above; they come from training knowledge and the prototype and need visual tuning with real photos on the desktop.

**Why this order:**
- Saturation **before** warmth/tint: a preset "Sepia" = saturation −100 + warmth + tint + a little fade only works if the colour cast is applied after desaturation (D-05 forbids preset-only pixel code). Same for a toned "Schwarzweiß" variant.
- Fade last: lifted blacks pick up the colour balance like film fade.
- Sharpening last (on the finished colours): output sharpening, independent of the tone curve.
- Tone stages share one curve for all three channels, so they collapse into one 256-entry table; white balance differs per channel, so it gets three tables. The 12-bit intermediate avoids banding from two 8-bit quantizations `[ASSUMED]`.

**Cost (measured on the host, Intel Core Ultra 9 185H, release build):** building the LUTs 0.29 ms; colour pass over 9 x 2048x1536 RGBA: 65-92 ms single-threaded, 22-31 ms with 4 `std::thread::scope` threads (≈ 3 ns/px). Android single-thread is likely 1.5-3x slower `[ASSUMED]` → ≈ 30 ms per 3 MP preview, ≈ 0.3 s for a full 9-image pass single-threaded.

```rust
// Source: prototype in this session (scratchpad filterproto), adapted to the lint rules (no indexing).
pub fn apply_colour(px: &mut [u8], luts: &FilterLuts) {
    for [r, g, b, _a] in px.as_chunks_mut::<4>().0 {
        let tone = |v: u8| i32::from(luts.tone.get(usize::from(v)).copied().unwrap_or(0));
        let (tr, tg, tb) = (tone(*r), tone(*g), tone(*b));
        let y = (tr * 77 + tg * 150 + tb * 29) >> 8;
        let mix = |c: i32| (y + (((c - y) * luts.sat_q8) >> 8)).clamp(0, 4095) as usize;
        let out = |ch: &[u8; 4096], c: i32| ch.get(mix(c)).copied().unwrap_or(0);
        *r = out(&luts.channel[0], tr);
        *g = out(&luts.channel[1], tg);
        *b = out(&luts.channel[2], tb);
    }
}
```
(`luts.channel` would be `[[u8; 4096]; 3]`; `luts.channel[0]` itself is constant-index array access, which clippy does not flag, but prefer destructuring `let [cr, cg, cb] = &luts.channel;`.)

### Pattern 3: Image-relative unsharp mask (answers D-09)
**Radius definition:** `sigma_px = DETAIL_SIGMA_REL · detail_px`, where `detail_px` is **the length of the image's short edge in pixels of the buffer being filtered**:
- Preview: the preview buffer is the whole (oriented) image → `detail_px = min(preview_w, preview_h)`.
- Export: the cell buffer shows `crop` (normalized to the oriented image) resized to `cell_w x cell_h` → the whole image would be `cell_w / crop.width` by `cell_h / crop.height` pixels → `detail_px = min(cell_w / crop.width, cell_h / crop.height)`. `crop` comes from `placements()` and is the same `Rect` used to cut the cell `[VERIFIED: render.rs:92-106, 141-184]`.

**Why relative to the image (not the cell or collage):**
- The preview shows the whole preview image in each cell, clipped by `source-clip-*` and scaled by Slint `[VERIFIED: cell-tile.slint, view.rs:256-289]`. An image-relative sigma means the filtered preview never depends on zoom, pan, cell size, template or aspect → **no re-filter on gestures** (gestures stay on the synchronous fast path).
- A cell- or collage-relative sigma would change with every zoom/pan/divider drag and would need re-filtering after each gesture.
- At zoom 5 the export cell shows 1/5 of the image; `detail_px` grows 5x, the halo grows with it — exactly what the user sees when the preview image is magnified 5x on screen.

**Recommended value `[ASSUMED]`, tune on desktop:** `DETAIL_SIGMA_REL ≈ 0.005` (0.5 % of the short edge) — a mid-radius "clarity/structure" effect that is actually visible on a phone screen. Resulting sigma: preview 9 images (1536 px short edge) ≈ 7.7 px; preview 36 images (768 px) ≈ 3.8 px; export 3000 px, one 4:3 image filling a square → ≈ 15 px; export of 36 images (cells ≈ 500 px) ≈ 2.5 px; zoom 5 in a 3000 px export ≈ 75 px (box blur cost is independent of sigma).
A true 1-2 px "fine sharpening" is **not** recommended: on the phone each cell shows the preview at a fraction of its resolution, so fine sharpening would be invisible in the preview yet visible in the JPEG — the opposite of D-09.

**Algorithm:**
1. `Y = (77R + 150G + 29B)` per pixel as `u16` (luma x 256, matches stage B weights).
2. Blur `Y` with a 3-pass box blur approximating a Gaussian of `sigma_px` (Kovesi 2010 box widths, mixed lower/upper widths so sigma steps are fine; the same paper `image` cites for `fast_blur` `[VERIFIED: image fast_blur.rs:6-19]`), running sums, clamp-to-edge; horizontal passes on rows, vertical passes via transpose or column sums.
3. `d = amount · (Y - blurY) / 256`, added equally to R, G, B, clamp to `0..=255`; alpha untouched. `amount = s` for s > 0 (up to +100 %), `amount = k_soft · s` for s < 0 (softening, blends toward the blur, e.g. k_soft ≈ 0.8) `[ASSUMED]`.
4. Skip entirely when `sharpness == 0` or `sigma_px < SIGMA_MIN_PX` (≈ 0.8; a 3-box blur cannot represent smaller sigma — radius 1 already gives 1.41). Preset thumbnails (≈ 150 px) therefore show no sharpening, which is fine at that size.

**Prototype evidence (host, this session):**

| Test | Result |
|---|---|
| Box sharpen 2048x1536, sigma 1.5 / 6 / 60 | 54 / 52 / 51 ms (O(n), independent of sigma) |
| `image` downscale+`blur_advanced`+upscale variant, same buffer | 144 ms (sigma 6.1), 70 ms (sigma 1.4 direct); 3000x3000 sigma 60: 327 ms |
| Box radii for sigma 2 / 2.5 / 3 / 4 / 6 / 12 (effective sigma) | 1.83 / 2.45 / 2.83 / 3.83 / 5.83 / 11.83 |
| `fast_blur` requested 1 / 2 / 2.5 / 3 / 4 / 6 → effective | 1.41 / 2.31 / 3.46 / 3.46 / 4.24 / 6.22 |
| Scale consistency (synthetic photo filtered at 256 and 1024 px, 1024 result downscaled to 256, mean abs diff in grey levels), rel 0.004 / 0.01 / 0.02 | 0.36 / 0.38 / 0.34, against an effect size of 1.30 / 2.72 / 5.50 (unfiltered baseline diff 0.00) |
| Same at 64 vs 256 px (sigma < 1.3 px at 64) | 0.52 / 1.57 / 1.15 — small sigma at tiny sizes is where consistency degrades |
| Relative vs. fixed-pixel sigma (`image` blur, 64 vs 256) | relative 0.26 / 0.72 vs fixed 1.52 / 3.95 → relative definition 5-6x more consistent |

**Remaining preview/export difference (documented, accepted):** the export blurs the cell crop with clamp-to-edge, the preview blurs the whole image, so within ~2σ of a cell border the export lacks the neighbouring pixels outside the crop. Alternative (more code, not recommended): resize the crop plus a 3σ margin and cut afterwards.

### Pattern 4: Export integration
```rust
// Source: proposal against crates/collage-core/src/render.rs:78-108
let adjustments = collage.adjustments();
let luts = (!adjustments.is_neutral()).then(|| FilterLuts::new(adjustments));
for placement in collage.placements() {
    // … pixel_rect, decode_unoriented, render_cell as today …
    let mut cell = render_cell(image, orientation, placement.crop, x1 - x0, y1 - y0);
    if let Some(luts) = &luts {
        let (w, h) = cell.dimensions();
        let detail = detail_px_for_crop(placement.crop, w, h);
        apply_adjustments(&mut cell, w, h, luts, detail)?;   // RgbaImage derefs to &mut [u8]
    }
    blit_rounded(&mut canvas, &cell, x0, y0, radius_px);      // background untouched (D-02)
}
```
- Neutral filter → `luts` is `None` → the export is bit-identical to today; every existing render test stays valid unchanged (strong regression guard).
- Extra export memory with sharpness: three `u16` planes of the cell (≈ 6 B/px; a 3000x3000 single cell ≈ 54 MB transient) on top of today's canvas + cell + decoded image. Free them before the next image is decoded.

### Pattern 5: Live re-filter pipeline (D-13, D-14)
**ImageStore** (`StoredImage` today: `path`, `preview: Image`, `preview_size` `[VERIFIED: images.rs:174-181]`) becomes:
```rust
pub(crate) struct StoredImage {
    pub(crate) path: PathBuf,
    pub(crate) preview: Image,                         // unfiltered (shown when neutral or comparing)
    source: SharedPixelBuffer<Rgba8Pixel>,             // same allocation as `preview` (ref-counted)
    pub(crate) preview_size: (u32, u32),
    filtered: Option<(u64, Image)>,                    // (filter_seq it was computed for, image)
}
```
`Image::from_rgba8(buffer.clone())` shares the `SharedVector`, so keeping `source` costs no memory `[VERIFIED: graphics/image.rs:842-847; SharedPixelBuffer is Clone over SharedVector, image.rs:63-69]`. `SharedPixelBuffer` is `Send` (`SharedVector<T: Send + Sync>` `[VERIFIED: sharedvector.rs:97-99]`) and already crosses threads in `LoadedImage`.

**Scheduling — "one image per job, one job in flight, newest wins":**
- `AppState.filter_seq: u64` increments on every adjustment change. Going neutral clears all `filtered` (cells show `preview`) — users who never touch filters pay no CPU and no memory.
- `schedule_filter()` (controller, after every filter transition and after every finished job): if no job is in flight and the filter is not neutral, pick the next image (cell order) whose `filtered` seq ≠ `filter_seq`, spawn a short-lived thread with `(seq, ImageId, source.clone(), adjustments)`.
- The job computes one filtered buffer and `post`s it back. `finish_filter` installs it only if the image still exists (ids are never reused within a session: `next_id` keeps counting after `clear()` `[VERIFIED: images.rs:193-196, 237-240]`), the filter is not neutral and the result's seq is newer than the stored one; otherwise it is dropped. Then `schedule_filter()` again.
- Effect: throttling without timers (rate = compute speed), cancellation granularity of one image without any shared atomic (keeps architecture decision 6), progress is visible during a long drag (images refresh one by one with the newest values), and transient memory is one image. Wrap the job body in `catch_unwind` like `render_job` `[VERIFIED: controller.rs:418-425]`; a failed spawn logs and leaves the unfiltered preview (no user message needed).
- Optional speed-up if the device check is too slow: split the colour pass of one image by rows over `std::thread::available_parallelism().min(4)` scoped threads inside `apply_adjustments` (host: 3x). Keep the box blur single-threaded unless measured necessary.

**Convergence estimate after the finger stops** (Android ≈ 2-3x host `[ASSUMED]`): colour only ≈ 9 x 30 ms ≈ 0.3 s; with sharpness ≈ 9 x (30 + 150) ms ≈ 1.6 s (single-threaded). 36 images at 1024 px have the same total pixels (preview budget is constant `[VERIFIED: images.rs:23-36]`), so the same totals. D-14 accepts this lag; measure on the device.

**Memory budget (9 images at 2048x1536, 12.6 MB each RGBA):**

| State | Rust buffers | Skia raster copies | Total |
|---|---|---|---|
| Today / filter neutral | 113 MB (previews) | 113 MB (Skia copies every displayed RGBA8 image with `Data::new_copy` `[VERIFIED: i-slint-renderer-skia cached_image.rs:135-141]`) | ≈ 226 MB |
| Filter active | 113 MB unfiltered + 113 MB filtered | 113 MB (copies of the displayed filtered images) | ≈ 340 MB |
| Transient per job | + 12.6 MB new buffer (+ ≈ 19 MB `u16` planes if sharpness) | + 12.6 MB until the old Skia copy is replaced | ≈ +45 MB |
| Whole-batch update (rejected) | + 113 MB | + 113 MB | ≈ +226 MB |

Phase 6 measured 489 MiB peak on the emulator with 9 images `[CITED: .planning/STATE.md, 06-08 decision]`. Expect ≈ +115-160 MB with an active filter; verify VmHWM on the emulator (same procedure as phase 8). Compare (D-13) costs no extra Rust memory, but each press and release makes Skia re-copy all displayed images on the UI thread (≈ 113 MB memcpy + opaque scan, roughly 30-60 ms on a phone `[ASSUMED]`) — acceptable for a press-and-hold.

### Pattern 6: Preset and selection state
```rust
// Source: proposal; Preset::ALL mirrors AspectRatio::ALL (core) + Texts.aspect-labels (UI) by index
pub enum FilterChoice { Preset { index: usize, intensity: u8 }, Custom }   // in AppState, reset in finish_loading
```
- Choose preset i → `filter_choice = Preset { i, 100 }`, `collage.set_adjustments(PRESETS[i].scaled(100))`.
- Intensity p (only while `Preset`) → `set_adjustments(PRESETS[i].scaled(p))`; sliders show the scaled values (D-07).
- Any slider change or a double-tap reset → `Custom`, intensity slider disabled (D-10).
- "Original" (index 0, all zero) → neutral; intensity slider is pointless there — disable it too.
- Keep the intensity value when the user re-selects the same preset? Planner's choice; simplest is 100 % on every preset tap.

**Preset proposal `[ASSUMED]` (slider units, unspecified = 0; tune visually):**

| Preset | Values |
|---|---|
| Original | all 0 |
| Lebendig | contrast +20, saturation +35, shadows +10, sharpness +20 |
| Warm | warmth +45, saturation +10, tint +5 |
| Kühl | warmth −40, tint −5, contrast +5 |
| Vintage (Verblasst) | fade +40, saturation −30, warmth +25, contrast −15, highlights −20, sharpness −15 |
| Schwarzweiß | saturation −100, contrast +25 |
| Sepia | saturation −100, warmth +60, tint +10, fade +15, contrast −5 |
| Dramatisch | contrast +45, saturation −15, highlights −25, shadows −20, sharpness +40, brightness −5 |

Sepia only looks like sepia if `k_w` is strong enough at +60 (with gains of ±15 % the cast is weak in the prototype); tune `k_w`/`k_w'` so Sepia is convincing, then check Warm/Kühl are not too strong.

**Thumbnails (D-06):** source = preview of the first image (lowest `ImageId`, stable under swaps), centre square cut via `ImageBuffer<Rgba<u8>, &[u8]>::from_raw` (no copy) + `imageops::crop_imm` + `resize` to ≈ 144-168 px (Theme `template-thumb` is 56 logical px `[VERIFIED: theme.slint:27]`; x ≈ 2.6-3 device scale), then one `apply_adjustments` per preset at 100 %. ≈ 8 x 25 k px — negligible, but still in a worker thread (guideline). Compute once per collage (e.g. at the end of the loader thread or in a job spawned from `finish_loading`), deliver as a model of `{ name, thumb: image }`.

### Slint specifics (verified against i-slint-core 1.18.1 source)
- **Double tap:** `TouchArea` has a `double-clicked` callback, fired on release when `click_count % 2 == 1` `[VERIFIED: i-slint-core items/input_items.rs:49, 155-163]`. The repeat window is `Platform::click_interval()` = 500 ms by default and the second press must be **within 10 logical px** (`square_length() < 100`) of the first `[VERIFIED: platform.rs:120-126; input.rs:1353-1366]`. The slider's `pointer-event` down already emits a value on each tap, so a double tap first jumps the value, then `reset()` sets neutral — acceptable. Risk: 10 px may be tight for a finger → verify on the device; fallback is Rust-side detection (two `released` on the same slider within 400 ms).
- **Bipolar sliders:** `ValueSlider` today maps `0..maximum`, fill from the left `[VERIFIED: value-slider.slint]`. Add `in property <float> minimum: 0` (existing callers unchanged), fill from the zero position to the thumb, optional centre tick, `in property <bool> enabled: true` (dim colours via theme, ignore input, also disable the `TouchArea` via its `enabled`), `callback reset()` on `double-clicked`.
- **Compare press-and-hold:** a `TouchArea` with `pointer-event` down → `Backend.compare-changed(true)`, up/cancel → `false` (same pattern as `ValueSlider.released`), or `changed pressed => {…}` (`changed` callbacks are already used in `collage-canvas.slint:9-12` `[VERIFIED]`). Leaving the area sends `Exit` → `pressed = false` and a `Cancel` pointer event when grabbed `[VERIFIED: input_items.rs:140-150]`.
- **Model update cost:** `slint::Image` equality is pointer equality on the shared buffer `[VERIFIED: graphics/image.rs:222-236, 674-693]`, so `sync_rows` (`view.rs:596-606`) rewrites only cells whose image actually changed.
- **Slider wiring:** prefer a model (`[FilterSliderView { label, value, minimum, maximum }]`) plus `filter-slider-changed(int, float)` / `filter-slider-reset(int)` over nine property/callback pairs.
- **Panel toggle:** replace `SettingsToggle` with a two-segment toggle ("Stil", "Filter"; tapping the active one collapses) — presentation state `panel: none | style | filter` in `editor-screen.slint`, like `settings-open` today `[VERIFIED: editor-screen.slint:44-46]`. `ChoiceRow` (labels + selected) can render the two segments.
- **Portrait height:** the filter panel has ≈ 11 rows (strip ≈ 90 px + intensity + 9 sliders x 48 px ≈ 600 px). Today's portrait `SettingsPanel` is not scrollable `[VERIFIED: editor-screen.slint:54-66]`; the filter panel needs a `Flickable`/`ScrollView` with a capped height, otherwise the canvas collapses to `canvas-min-height`.

### Anti-Patterns to Avoid
- **Pixel-defined sharpening radius:** different results at 1024/2048 px previews vs. 3000 px export (prototype: 5-6x larger mismatch). Always `DETAIL_SIGMA_REL · detail_px`.
- **Filtering the composed canvas:** would filter background, gaps and padding (violates D-02) and the preview has no composed canvas. Filter cell/image pixels only.
- **Re-filtering on gestures:** the image-relative definition makes the filtered preview independent of pan/zoom; never schedule a filter job from `update_gesture`.
- **A thread per slider event:** dozens of concurrent jobs per second compete for CPU and memory; use the single in-flight job.
- **Whole-batch result delivery:** triples preview memory transiently (see budget).
- **Mutating the source buffer:** `make_mut_bytes()` on a buffer whose refcount is 1 does **not** copy; the worker must always work on `source.clone()` while the store also holds it (or allocate a new buffer explicitly).
- **Preset-specific pixel code (e.g. a sepia matrix):** forbidden by D-05; presets are slider values only.

## Don't Hand-Roll

| Problem | Don't Build | Use Instead | Why |
|---------|-------------|-------------|-----|
| Image containers, crop views, resizing for thumbnails | own buffer/resize code | `image::ImageBuffer`, `imageops::crop_imm`, `imageops::resize`/`thumbnail` | Already used by the export; borrowed `from_raw` avoids copies |
| Background threads, cross-thread delivery | channels, thread pools, async runtime | `std::thread::Builder::spawn` + existing `controller::post` | Matches loader/exporter; architecture decision 6 |
| Preview buffer sharing | manual copies, `Arc<Vec<u8>>` | `SharedPixelBuffer` clone (ref-counted, CoW) + `Image::from_rgba8` | No extra memory, already `Send` |
| sRGB transfer functions inside LUT build | approximations (`x^2.2`) | exact piecewise sRGB formula (12.92 / 2.4 / 0.055) | Exact and only evaluated 4096x per job |

**Deliberately hand-written (justified):** the 3-pass box blur and the luma unsharp mask. `image`'s `fast_blur` quantizes sigma too coarsely for preview/export consistency and `blur_advanced`/`unsharpen` are O(σ), allocation-heavy and have assert panics (see Alternatives). The box blur is ≈ 60-80 lines with running sums and needs its own unit tests (impulse response variance ≈ σ², edge clamping, radius larger than the image).

**Key insight:** the only hard part of this phase is consistency; every design choice (filter after resize, image-relative sigma, integer adjustments, neutral fast path) exists to keep "one function, same input, same output" true for preview and export.

## Common Pitfalls

### Pitfall 1: Sharpening radius tied to buffer pixels
**What goes wrong:** the preview (1024-2048 px) and the export (cells of 300-15000 px "virtual" image size) show very different sharpening strength and halo width.
**Why it happens:** a Gaussian of fixed pixel sigma covers different image content at different resolutions.
**How to avoid:** `sigma_px = DETAIL_SIGMA_REL · detail_px` with `detail_px` = image short edge in the filtered buffer (Pattern 3); one helper `detail_px_for_crop` for the export, `min(w, h)` for previews; a host test asserts both give the same image-relative length.
**Warning signs:** a test that filters a step edge at 32 and 64 px shows different overshoot amplitude.

### Pitfall 2: Sigma below what the blur can represent
**What goes wrong:** at small sizes (thumbnails, 2000 px exports of 36 images, ≤ 64 px tests) the 3-box blur has a minimum effective sigma of 1.41 px (radius 1), so tiny requested sigmas are over-blurred and inconsistent.
**How to avoid:** skip sharpening below `SIGMA_MIN_PX` (≈ 0.8) and use sizes in tests where σ ≥ ~1.5 px (e.g. test-only sigma = 0.05 · N at N = 32/64).

### Pitfall 3: Clamp-to-edge at cell borders
**What goes wrong:** the export lacks neighbours outside the crop; a thin band (≈ 2σ) at cell borders differs slightly from the preview.
**How to avoid:** accept and document (rounded corners hide part of it); sample consistency tests away from cell borders.

### Pitfall 4: Stale results overwrite newer ones
**What goes wrong:** a slow job for an older seq finishes after a newer one and shows outdated colours; or a job for a previous collage installs into the new one.
**How to avoid:** store the seq with each filtered image and install only newer seqs; drop results whose `ImageId` is gone (ids are unique per session) or when the filter is neutral now.

### Pitfall 5: Forgetting the reset points
**What goes wrong:** `filter_choice`, `comparing` or in-flight state leak into the next collage, or the compare state sticks when the finger is lifted outside, the panel closes, the screen changes or an export starts.
**How to avoid:** reset `filter_choice`, `comparing`, filtered buffers in `finish_loading` and when leaving the editor; clear `comparing` in `begin_export` and on panel/screen change; tests for each transition.

### Pitfall 6: Memory spikes
**What goes wrong:** all filtered results delivered at once, or several images filtered in parallel with their `u16` sharpening planes, push 9-image sessions far above the measured 489 MiB.
**How to avoid:** one image per job, one job in flight; drop filtered buffers at neutral; measure VmHWM on the emulator with 9 large images, an active filter with sharpness, compare pressed, then export.

### Pitfall 7: Double tap tolerance on touch
**What goes wrong:** Slint counts a double click only if the second press lands within 10 logical px and 500 ms; finger taps can miss that, so "reset" seems unreliable.
**How to avoid:** device check; fallback Rust-side detection with a wider tolerance.

### Pitfall 8: Portrait panel too tall
**What goes wrong:** the filter panel pushes the canvas to its minimum height in portrait.
**How to avoid:** scrollable filter panel with a capped height; check on a small phone portrait window on the desktop and on the device.

### Pitfall 9: Settings sliders change behaviour
**What goes wrong:** adding `minimum`/`enabled`/`reset` to the shared `ValueSlider` breaks the settings screen and style panel sliders (`SliderRow` is shared `[VERIFIED: slider-row.slint comment]`).
**How to avoid:** defaults that reproduce today's behaviour (`minimum: 0`, `enabled: true`, `reset` unhandled → no-op); re-check the settings screen on the desktop.

### Pitfall 10: `clippy::indexing_slicing` on LUT lookups
**What goes wrong:** `lut[usize::from(byte)]` on a `[u16; 256]` is denied by the workspace lint (verified with a lint probe this session: "indexing may panic" for both `[u16; 256][u8]` and `[u8; 4096][u16 & 0xFFF]`).
**How to avoid:** `lut.get(i).copied().unwrap_or(0)` (the optimizer can drop the check when `i` is provably in range `[ASSUMED]`), `as_chunks_mut::<4>()` destructuring for pixels (lint-clean, already used in `images.rs:99`).

### Pitfall 11: Platform-dependent float math in LUT build
**What goes wrong:** `powf` may differ by an ulp between glibc (host tests) and bionic (Android), which can flip a quantized LUT entry by one level.
**How to avoid:** preview and export run on the same device, so consistency is unaffected; host tests that check exact values allow ±1.

### Pitfall 12: Alpha and transparent pixels
**What goes wrong:** sharpening uses the colour of fully transparent pixels (black after `unpremultiply` `[VERIFIED: render.rs:286-300]`), causing dark halos at transparency edges in the export.
**How to avoid:** apply adjustments to colour only, keep alpha; acceptable edge case (PNG with transparency is rare); optionally skip `d` where alpha < 255.

## Code Examples

### Box radii for an n-pass box blur (Kovesi), integer widths
```rust
// Source: prototype this session; same method as image's boxes_for_gauss (fast_blur.rs:111-127),
// but without rounding radii to odd values (that rounding causes the coarse sigma steps).
fn box_radii(sigma: f32, passes: usize) -> [usize; 3] {
    let n = passes as f32;
    let w_ideal = (12.0 * sigma * sigma / n + 1.0).sqrt();
    let mut wl = w_ideal.floor() as i64;
    if wl % 2 == 0 { wl -= 1; }
    let wu = wl + 2;
    let m = ((12.0 * sigma * sigma - n * (wl * wl) as f32 - 4.0 * n * wl as f32 - 3.0 * n)
        / (-4.0 * wl as f32 - 4.0)).round() as i64;
    let radius = |i: i64| if i < m { ((wl - 1) / 2) as usize } else { ((wu - 1) / 2) as usize };
    [radius(0), radius(1), radius(2)]
}
```
(Production code must guard `sigma` (finite, ≥ `SIGMA_MIN_PX`) and avoid `as` truncation surprises; radii larger than the image must work with clamp-to-edge.)

### Detail scale for an export cell
```rust
// Source: proposal; crop is normalized to the oriented image (render.rs:141-184).
/// Short edge, in pixels of a `cell_w` x `cell_h` cell, of the whole image whose `crop` the cell shows.
pub fn detail_px_for_crop(crop: Rect, cell_w: u32, cell_h: u32) -> f32 {
    let full = |px: u32, frac: f32| if frac > 0.0 && frac.is_finite() { px as f32 / frac } else { px as f32 };
    full(cell_w, crop.width).min(full(cell_h, crop.height))
}
```

### Worker side of a preview filter job
```rust
// Source: proposal for dimuli-app images.rs; SharedPixelBuffer APIs verified in i-slint-core 1.18.1.
pub(crate) fn filter_preview(
    source: &SharedPixelBuffer<Rgba8Pixel>,
    adjustments: Adjustments,
) -> Result<SharedPixelBuffer<Rgba8Pixel>, CoreError> {
    let (w, h) = (source.width(), source.height());
    let mut out = source.clone();                 // shared; the next line copies (CoW)
    let luts = FilterLuts::new(adjustments);
    apply_adjustments(out.make_mut_bytes(), w, h, &luts, w.min(h) as f32)?;
    Ok(out)
}
```

## State of the Art

| Old Approach | Current Approach | When Changed | Impact |
|--------------|------------------|--------------|--------|
| `image` blur with a heuristic kernel | `blur_advanced(GaussianBlurParameters)` + `fast_blur` (Kovesi boxes) | image 0.25.x `[VERIFIED: present in 0.25.10 source]` | Neither fits D-09 as-is (see Alternatives) |
| Fixed-pixel sharpening radius | Resolution-independent radius (relative to image size) | design choice of this phase | Preview == export at any preview size and zoom |

**Deprecated/outdated:** none relevant.

## Assumptions Log

| # | Claim | Section | Risk if Wrong |
|---|-------|---------|---------------|
| A1 | Slider formulas and constants (k_b, k_c, k_l, k ≤ 0.25, k_w, k_t, k_f, k_soft) give pleasant results | Pattern 2/3 | Sliders feel too weak/strong; tuning only (constants), no structural change |
| A2 | `DETAIL_SIGMA_REL ≈ 0.005` is a good visible clarity radius | Pattern 3 | Effect too subtle or haloed; change one constant (tests use their own sigma) |
| A3 | Preset values in the table look right; Sepia needs stronger warmth gains | Pattern 6 | Visual tuning; values are data |
| A4 | Android is 1.5-3x slower single-threaded than the host measurements | Pattern 2/5 | Longer lag; mitigation: row-parallel colour pass |
| A5 | Skia re-copy on compare costs ≈ 30-60 ms on the UI thread | Pattern 5 | Visible hitch on compare press; mitigation: accept or keep both images in the model and toggle visibility (doubles Skia copies) |
| A6 | Gamma-encoded tone processing matches user expectations of photo apps | Standard Stack | Slight perceptual differences; not a correctness issue |
| A7 | `get().copied().unwrap_or()` on fixed-size LUTs compiles to unchecked loads | Pitfall 10 | Minor speed loss only |
| A8 | 12-bit intermediate avoids visible banding | Pattern 2 | Banding on smooth skies; increase precision |
| A9 | Two sliders "Lichter" and "Schatten" (D-08 names "highlights/shadows" as one item) | Phase Requirements | One slider vs two; ask the owner or decide in the UI-SPEC |

## Open Questions (RESOLVED)

All questions below were decided during planning; the plans named in each item carry the decision. Plan numbers refer to the final 11-plan set.

1. **"Highlights/shadows": one slider or two?** RESOLVED
   - What we know: D-08 lists it as one item; photo apps use two sliders.
   - Recommendation: two sliders ("Lichter", "Schatten"), total 9 sliders; confirm in `/gsd-ui-phase` or with the owner.
   - Decision: two sliders "Lichter" and "Schatten", nine sliders in total. 09-02 fixes the `FilterSlider` order (Brightness, Contrast, Highlights, Shadows, Saturation, Warmth, Tint, Fade, Sharpness), 09-05 the German labels; the owner sees the nine sliders in the 09-11 checkpoint.
2. **Slider label for sharpness/clarity?** RESOLVED
   - What we know: the recommended effect is a mid-radius clarity (visible on the phone), negative values soften.
   - Recommendation: label "Klarheit" (or "Schärfe" if the owner prefers); range −100..100.
   - Decision: label "Klarheit", range −100..100, mid-radius luma unsharp mask with `DETAIL_SIGMA_REL = 0.005` of the image's short edge (09-03, D-09). The visual strength of the radius and of `SHARPEN_STRENGTH`/`SOFTEN_STRENGTH` is part of the owner tuning in 09-08.
3. **Where does the compare button sit?** RESOLVED
   - Recommendation: in the filter panel header next to the intensity row, visible only while the filter is not neutral; discretion per CONTEXT.
   - Decision (CONTEXT discretion): a press-and-hold "Vorher" button in the top row of the filter panel, aligned to the end, above the preset strip and the sliders (09-05 Task 2); 09-06 puts the preset name (or "Benutzerdefiniert") to its left. It stays visible and is disabled (not hidden) while the filter is neutral.
4. **Intensity default when re-selecting a preset?** RESOLVED
   - Recommendation: always 100 %.
   - Decision: always 100 %. Tapping a preset, including the active one again, sets the intensity to 100 % (09-06 Task 2, test `filter_preset_retap_resets_intensity_to_full`).
5. **Is the measured lag acceptable on the real phone with sharpness and 9 large images?** RESOLVED
   - Recommendation: measure in the device check; enable row-parallel colour pass only if needed.
   - Decision: no row-parallel colour pass is planned (D-14 accepts a short lag). The emulator check 09-09 measures convergence and drag times with 9 and 36 large photos (preset "Dramatisch" with clarity) and checks for ANRs; the owner judges the lag on the phone (if attached) or the emulator in the 09-11 checkpoint. A lag the owner rejects is recorded there for gap closure (`/gsd-plan-phase 9 --gaps`), where the row-parallel pass is the prepared mitigation (A4).
6. **Formula constants and preset values (Assumptions A1-A3)?** RESOLVED
   - Recommendation: start with the values in Patterns 2, 3 and 6; tune visually.
   - Decision: 09-02 and 09-03 implement the proposed constants and the preset table in one tuning block in `filter.rs`; the owner tunes them with own photos on the desktop in the 09-08 checkpoint (keep or new values), before the emulator measurement (09-09), the review (09-10) and the acceptance (09-11).

## Environment Availability

| Dependency | Required By | Available | Version | Fallback |
|------------|------------|-----------|---------|----------|
| Rust toolchain | all code | ✓ | rustc/cargo 1.99.1 | — |
| `image` sources (offline registry) | core filter, prototype | ✓ | 0.25.10 | — |
| cargo-ndk | Android build for device/emulator check | ✓ | 4.1.2 | — |
| Android SDK / adb / emulator | performance, memory, touch checks | ✓ | adb 1.0.41, platform android-37.0, `ANDROID_HOME` set | — |
| Real Android device | double-tap and lag check | not probed (attached on demand via usbipd) | — | emulator for everything except finger feel |

**Missing dependencies with no fallback:** none.

## Validation Architecture

### Test Framework
| Property | Value |
|----------|-------|
| Framework | Rust built-in test harness (`#[cfg(test)] mod tests` per module) |
| Config file | none (workspace `Cargo.toml` lints apply to tests: `unwrap`/`expect`/indexing allowed only in tests by convention — tests already use them) |
| Quick run command | `cargo test -p collage-core filter` (core filter tests), `cargo test -p dimuli-app filter` |
| Full suite command | `cargo test --workspace` (+ `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`) |

Existing coverage: 109 core tests and 193 app test functions (counted by `#[test]` this session; e.g. `render.rs` 23, `state.rs` 108, `view.rs` 30, `images.rs` 24).

### Phase Requirements → Test Map
| Req ID | Behavior | Test Type | Automated Command | File Exists? |
|--------|----------|-----------|-------------------|-------------|
| FILT-01 | Neutral adjustments leave pixels bit-identical; `compose` with neutral filter equals today's output | unit | `cargo test -p collage-core neutral` | ❌ Wave 0 (`filter.rs`) |
| FILT-01 | Direction tests per slider on test colours: brightness+ raises mid-grey and keeps 0/255; contrast+ spreads around 128; saturation −100 gives R=G=B; warmth+ raises R and lowers B on grey; tint+ lowers G; fade+ lifts black; highlights− lowers 200 more than 50; shadows+ raises 50 more than 200 | unit | `cargo test -p collage-core filter::tests` | ❌ Wave 0 |
| FILT-01 | Tone LUT non-decreasing for all slider extremes (no inversions/posterization) | unit (loop over −100/−50/0/50/100 combos) | same | ❌ Wave 0 |
| FILT-01 | `Adjustments::sanitized` clamps; `Collage::set_adjustments` clamps; template/aspect change keep adjustments (D-03) | unit | `cargo test -p collage-core adjustments` | ❌ Wave 0 |
| FILT-01 | Export with filter: solid-colour image cell centre equals `apply_adjustments` of that colour (±1); background/padding pixels unchanged with saturation −100 on a green background (D-02) | unit (≤ 64 px) | `cargo test -p collage-core render` | ❌ Wave 0 (extend `render.rs` tests) |
| FILT-02 | Box blur: impulse response variance ≈ σ² (±10 %), flat image unchanged, radius > image size safe, σ below minimum is a no-op | unit | `cargo test -p collage-core blur` | ❌ Wave 0 |
| FILT-02 | Scale invariance: step-edge (or smooth pattern) image at N = 32 and N = 64 with σ = c·N: overshoot amplitude equal within tolerance, overshoot position / N equal within one pixel of the smaller image | unit | `cargo test -p collage-core sharpen_is_scale_invariant` | ❌ Wave 0 |
| FILT-02 | `detail_px_for_crop` for a cell showing the full image equals the cell's short side; at zoom z it is z times larger; preview `min(w,h)` and export give the same image-relative sigma for one image | unit | `cargo test -p collage-core detail` | ❌ Wave 0 |
| FILT-02 | Export with sharpness on 1 image and on `MAX_IMAGES` runs without panic; sharpness+ increases local contrast at an edge in the export | unit (≤ 64 px) | `cargo test -p collage-core render` | ❌ Wave 0 |
| FILT-03 | 8 presets, Original neutral, all values in range; `scaled(0)` neutral, `scaled(100)` identity, `scaled(50)` halves with rounding | unit | `cargo test -p collage-core preset` | ❌ Wave 0 |
| FILT-03 | State: choose preset sets adjustments; intensity rescales; slider change → Custom (intensity disabled flag in snapshot); double-tap reset → that slider 0 + Custom; Original → neutral; new collage → Original (D-15) | unit (`state.rs`) | `cargo test -p dimuli-app filter` | ❌ Wave 0 |
| FILT-04 | Scheduling: seq increments; one job in flight; finish installs and schedules the next image; stale seq dropped; unknown image dropped; neutral clears filtered images and drops in-flight results | unit (`state.rs`, pure transitions; controller glue thin) | `cargo test -p dimuli-app filter_job` | ❌ Wave 0 |
| FILT-04 | `filter_preview` leaves the source buffer untouched (CoW) and returns a filtered buffer of equal size | unit (`images.rs`) | `cargo test -p dimuli-app filter_preview` | ❌ Wave 0 |
| FILT-04/05 | `cell_views` uses the filtered image when present, the unfiltered one when comparing or neutral | unit (`view.rs`) | `cargo test -p dimuli-app cell_views` | ❌ Wave 0 |
| FILT-01/04 | Preview == export end to end: a gradient PNG loaded via `load_image`, filtered via `filter_preview` (sharpness 0), compared with `compose` of a one-image collage at matching points (±2 levels) | integration (`images.rs` test using `collage_core::render` internals via public `render` + decode, or a core helper) | `cargo test -p dimuli-app preview_matches_export` | ❌ Wave 0 |
| FILT-05 | Panel toggle, preset strip, sliders, compare in portrait and landscape; settings screen sliders unchanged | manual (desktop) | `cargo run -p dimuli-app -- a.jpg b.png …` | manual-only (UI) |
| FILT-06 | Live drag with 9 and 36 large images stays responsive (UI never freezes; preview converges within ~2 s with sharpness); VmHWM with active filter + compare + export recorded; double tap works with a finger; exported JPEG visually matches the preview | manual (emulator `dimuli_api36` + device) | `android/gradlew -p android assembleDebug -PrustAbis=x86_64`, `android/scripts/smoke.sh -s emulator-5554`, `adb shell run-as ch.staeheli.dimuli cat /proc/<pid>/status` | manual-only (performance/touch) |

Optional (ignored) host benchmark: `#[ignore]` test timing `apply_adjustments` on 2048x1536 to catch large regressions (`cargo test -p collage-core -- --ignored bench`). Not part of the gate.

### Sampling Rate
- **Per task commit:** `cargo test -p collage-core` (core tasks) or `cargo test -p dimuli-app` (app tasks), plus `cargo clippy --all-targets -- -D warnings`
- **Per wave merge:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test --workspace`
- **Phase gate:** full suite green, desktop UI check, emulator performance/memory check, device double-tap check before `/gsd-verify-work`

### Wave 0 Gaps
- [ ] `crates/collage-core/src/filter.rs` with its test module (neutral, directions, monotonic LUT, presets, box blur, scale invariance, detail scale)
- [ ] `crates/collage-core/src/render.rs` tests: filter in export, background untouched, neutral bit-identical, sharpness on 1 and 36 images
- [ ] `crates/dimuli-app/src/state.rs` tests: filter choice transitions, scheduling/stale drop, compare resets
- [ ] `crates/dimuli-app/src/images.rs` tests: `filter_preview` CoW, preview == export
- [ ] `crates/dimuli-app/src/view.rs` tests: cell image selection
- No framework install needed.

## Security Domain

`security_enforcement` is enabled (ASVS level 1). The phase adds no network, storage, permissions or new input sources; inputs are slider values from the own UI and decoded images that already pass the `DECODE_MAX_*` limits.

### Applicable ASVS Categories

| ASVS Category | Applies | Standard Control |
|---------------|---------|-----------------|
| V2 Authentication | no | — |
| V3 Session Management | no | — |
| V4 Access Control | no | — |
| V5 Input Validation | yes | `Adjustments::sanitized` clamps every value; `Collage::set_adjustments` sanitizes; float slider values rounded and clamped in the controller (NaN → 0) |
| V6 Cryptography | no | — |
| V12/V14 Resource limits (DoS-style robustness) | yes | Buffer length checked (`len == w·h·4`, checked multiplication) before processing; box blur O(n) for any sigma; sigma clamped and guarded (finite, ≥ minimum); radii larger than the image handled; one job in flight bounds CPU/memory |

### Known Threat Patterns for this stack

| Pattern | STRIDE | Standard Mitigation |
|---------|--------|---------------------|
| Panic in a worker thread (assert in a library, overflow) kills nothing but leaves state stuck | Denial of service | `catch_unwind` around the job like `render_job`; no `image` APIs with assert panics on the hot path (`new_from_sigma`, `clone_from_slice`) |
| Integer overflow in `w * h * 4` or running sums | Tampering / DoS | `u64`/`checked_mul` for sizes; running sums in `u32` are safe for `u16` luma x (2r+1) up to r ≈ 32 000 — clamp radii to the image size |
| Memory exhaustion with many large previews | DoS | Preview budget unchanged (`preview_max_edge`), filtered buffers only while non-neutral, one image per job |

## Sources

### Primary (HIGH confidence)
- Codebase read this session: `crates/collage-core/src/render.rs` (compose, render_cell, unpremultiply), `collage.rs` (Style, Collage derive, effective_style), `lib.rs`; `crates/dimuli-app/src/images.rs` (preview_max_edge, StoredImage, ImageStore ids), `view.rs` (cell_views_into, sync_rows, snapshot), `controller.rs` (post, export thread, catch_unwind), `state.rs` (AppState, finish_loading, begin_export, update_style); `ui/value-slider.slint`, `slider-row.slint`, `template-bar.slint`, `settings-panel.slint`, `editor-screen.slint`, `cell-tile.slint`, `types.slint`, `texts.slint`, `choice-row.slint`, `backend.slint`, `theme.slint`; `Cargo.toml`, `Cargo.lock`; `docs/ARCHITECTURE.md`, `docs/CODING_GUIDELINES.md`, `CLAUDE.md`
- `image` 0.25.10 source: `imageops/fast_blur.rs` (Kovesi, boxes_for_gauss, panics), `imageops/sample.rs` (blur, blur_advanced, GaussianBlurParameters asserts, unsharpen)
- `i-slint-core` 1.18.1 source: `graphics/image.rs` (SharedPixelBuffer API, from_rgba8, to_rgba8, equality), `sharedvector.rs` (Send/Sync, make_mut_slice), `items/input_items.rs` (TouchArea double_clicked), `input.rs` (ClickState), `platform.rs` (click_interval)
- `i-slint-renderer-skia` 1.18.1 source: `cached_image.rs` (Data::new_copy per RGBA8 image), `itemrenderer.rs` (per-item image cache)
- Prototype and lint probe built and run this session (scratchpad `filterproto`, `lintproto`): timings, sigma quantization, scale-consistency numbers, clippy `indexing_slicing` behaviour

### Secondary (MEDIUM confidence)
- `.planning/STATE.md` phase 6/8 memory figures (489 MiB emulator, 579 MiB device, 9 images)

### Tertiary (LOW confidence)
- Training knowledge: slider formula shapes, preset values, gamma-space tone processing in mobile apps, Android vs. host speed ratio (all tagged `[ASSUMED]`)

## Metadata

**Confidence breakdown:**
- Standard stack: HIGH — no new crates; APIs read in the locked sources
- Architecture: HIGH — follows existing loader/exporter and `effective_style` patterns; integration points read
- D-09 radius approach: HIGH for the principle (prototyped, measured), MEDIUM for the constant
- Pixel formulas and presets: LOW — need visual tuning
- Android performance and memory: MEDIUM — extrapolated, must be measured
- Pitfalls: HIGH for code-derived ones (Slint double-click tolerance, Skia copies, lint), MEDIUM otherwise

**Research date:** 2026-11-17
**Valid until:** 2026-12-17 (stable stack; re-check if Slint or `image` versions change)
