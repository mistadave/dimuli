# Phase 9: Filters and Adjustments - Context

**Gathered:** 2026-11-17
**Status:** Ready for planning

<domain>
## Phase Boundary

Users can apply a filter preset (with adjustable intensity) and fine-tune manual adjustments to the **whole collage**. The preview in the editor and the exported JPEG show the same result. Covers: the filter/adjustment model and pixel math in `collage-core`, live preview updates, a filter panel in the editor, a before/after comparison. Not covered: per-image filters, vignette, persisted filter defaults, text/stickers (see Deferred).

Requirement: FILT-01 (moves from v2/deferred into this phase; the planner should assign concrete FILT-xx IDs in REQUIREMENTS.md).

</domain>

<decisions>
## Implementation Decisions

### Scope of application
- **D-01:** Filters and adjustments apply to the **whole collage**: one filter state for all images. No per-image filters, no cell selection. — **Reversibility:** costly — per-image filters later need a cell-selection gesture, per-cell state in `Collage` and a different panel; the core pixel function can be reused.
- **D-02:** Only image pixels are filtered. Background colour, spacing and padding keep exactly the colour chosen in the colour picker.
- **D-03:** The filter state belongs to the collage like `Style`. It survives template changes, aspect changes and changes of image count. It is reset only by the user ("Original") or when a new collage starts.

### Presets
- **D-04:** About **8 classic presets**, e.g. Original, Lebendig, Warm, Kühl, Verblasst/Vintage, Schwarzweiß, Sepia, Dramatisch. Final names and values are the planner's choice. German UI names go through `texts`.
- **D-05:** **A preset is only a set of slider values.** There is no separate preset-only pixel code. This keeps preview and export consistent and lets the preset show up in the sliders.
- **D-06:** Presets appear as a horizontal strip of **mini preview thumbnails** with their name, built like the template bar. Thumbnails are rendered from the first image (small, cheap).
- **D-07:** An **intensity slider (0–100 %)** per preset scales the preset's slider values. The sliders visibly move along, e.g. preset value × 50 %.

### Manual adjustments
- **D-08:** Sliders: **brightness, contrast, saturation** (basic), **warmth** (blue↔yellow), **tint** (green↔magenta), **fade** (lifted blacks), **sharpness/clarity**, **highlights/shadows**.
- **D-09:** Sharpness/clarity is a neighbourhood operation, not a per-pixel colour function. Preview (downscaled previews, max 2048 px or less) and export (3000 px) must look the same. The radius must therefore be defined relative to the image or collage size, not in pixels. Research must address this. — **Reversibility:** costly — the radius definition feeds preview, export and their consistency tests.
- **D-10:** Interaction: **a preset sets the sliders.** Choosing a preset moves all sliders to the preset values × intensity. As soon as the user moves a single slider, the state becomes **"Benutzerdefiniert"** and the intensity slider is greyed out (disabled).
- **D-11:** Reset: choosing preset **"Original"** resets everything to neutral. A **double tap on a slider** resets only that slider to neutral.

### UI placement
- **D-12:** A new **filter panel** next to the existing style panel, with a **toggle "Stil | Filter"**. Panel contents: preset strip, intensity slider, then the single sliders. Must work in portrait (below the canvas) and landscape (scrollable side panel), like `SettingsPanel` today.
- **D-13:** **Before/after:** while a compare button is held, the preview shows the unfiltered images. The unfiltered previews stay in memory, so this is cheap.

### Live behaviour
- **D-14:** The preview updates **live while dragging**. It is computed off the UI thread, and only the newest result is shown (stale results are dropped, throttled). A short lag with many images (up to 36) or with sharpness is accepted. No UI-thread pixel work (see the CODING_GUIDELINES performance rules).
- **D-15:** **No persistence:** filter state lives only in the session. Every new collage starts at "Original". Nothing new on the settings screen.

### Claude's Discretion
- Exact preset values, slider ranges and neutral points, and the math per adjustment (colour space, order of operations). It must be one shared function in `collage-core` used by both preview and export (analogous to the shared crop function and `effective_style`).
- How the throttling/cancelling of live preview jobs works (e.g. a generation counter in the controller and short-lived threads, no async runtime).
- Memory strategy for keeping the unfiltered and filtered preview buffers (respect `preview_max_edge(count)` and the "never hold full-resolution images several times" rule).
- Icon or label of the compare button and its exact position.

</decisions>

<canonical_refs>
## Canonical References

**Downstream agents MUST read these before planning or implementing.**

### Project rules and architecture
- `CLAUDE.md`: commands, agent workflow (`rust-coder` writes code, `code-reviewer` before commit), no `unwrap`/`expect`
- `docs/ARCHITECTURE.md`: modules, data model (`Collage`, `Style`), one-way data flow, background-thread rule, limits
- `docs/CODING_GUIDELINES.md`: binding rules and completion checklist (performance: no per-frame allocations in gesture handlers, no pixel work on the UI thread)
- `docs/PLAN.md`: German milestone checklist. Phase 9 should get a milestone entry there.

### Planning
- `.planning/ROADMAP.md` §Phase 9: goal statement
- `.planning/REQUIREMENTS.md`: FILT-01 (currently under v2 "Content"; move it into scope)
- `.planning/PROJECT.md`: "Text, stickers, filters" is listed as Out of Scope for v1. Update this, since filters are now in scope.
- `.planning/phases/08-more-than-9-images/08-CONTEXT.md`: D-01 "one shared function for preview and export" pattern (`effective_style`); preview memory scaling by image count

</canonical_refs>

<code_context>
## Existing Code Insights

### Reusable Assets
- `crates/collage-core/src/collage.rs`: `Style` / `set_style` / `effective_style`. Model the filter state the same way (a `Copy` value on `Collage` with a setter).
- `crates/collage-core/src/render.rs`: `render()` → `compose()` → `encode_jpeg`. The export applies the filter to the image pixels during compose (not to the background).
- `crates/dimuli-app/src/images.rs`: previews are built off the UI thread as `SharedPixelBuffer<Rgba8Pixel>` and turned into `slint::Image` in `ImageStore::insert`. Filtered previews can follow the same path; the unfiltered buffers are the source for re-filtering and for the before/after view.
- `crates/dimuli-app/ui/template-bar.slint`: model for the horizontal preset thumbnail strip.
- `crates/dimuli-app/ui/slider-row.slint`, `value-slider.slint`: model for adjustment sliders (double-tap reset still needs adding).
- `crates/dimuli-app/ui/settings-panel.slint` + `editor-screen.slint`: panel toggle and portrait/landscape placement (`settings-open`, side-panel `Flickable`).

### Established Patterns
- Core works in collage units and is host-testable. Pixel math belongs in `collage-core`, with tests that check preview and export consistency.
- Background work runs in short-lived threads with their own data, and results return as events to the controller (one `AppState` on the UI thread).
- German UI text lives in `texts.rs` / `texts.slint`.

### Integration Points
- `Collage` (new filter state) → `render.rs` compose (export) and `view.rs` (preview images per cell).
- Controller: new events for preset/intensity/slider changes, a compare press/release and the live re-filter job.
- `editor-screen.slint`: the "Stil | Filter" toggle and the new `FilterPanel`.

</code_context>

<specifics>
## Specific Ideas

- Preset intensity UX like common photo apps: sliders move visibly with the intensity, and touching a slider switches to "Benutzerdefiniert".
- Before/after by press-and-hold, like Instagram or Snapseed.

</specifics>

<deferred>
## Deferred Ideas

- **Vignette**: optional feature for a later milestone (owner request). It depends on position (relative to the collage or to each cell), so it needs its own decision.
- **Per-image filters**: possible later on top of D-01; needs cell selection.
- **Default filter preset in app settings**: rejected for now (D-15).

</deferred>

---

*Phase: 09-filters-and-adjustments*
*Context gathered: 2026-11-17*
