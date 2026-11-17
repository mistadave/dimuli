# Phase 9: Filters and Adjustments - Pattern Map

**Mapped:** 2026-11-17
**Files analyzed:** 20 (4 new, 16 modified)
**Analogs found:** 19 / 20

## File Classification

| New/Modified File | Role | Data Flow | Closest Analog | Match Quality |
|---|---|---|---|---|
| `crates/collage-core/src/filter.rs` (NEW) | model + utility (pixel math) | transform | `crates/collage-core/src/collage.rs` (`Style`, sanitized) + `render.rs` (pixel loops) | role-match |
| `crates/collage-core/src/collage.rs` | model | CRUD (value setter) | itself: `style` / `set_style` | exact |
| `crates/collage-core/src/render.rs` | service (export) | batch / transform | itself: `compose()` | exact |
| `crates/collage-core/src/lib.rs` | config (re-exports) | — | itself lines 8-24 | exact |
| `crates/dimuli-app/src/images.rs` | store + worker fn | file-I/O / transform | itself: `StoredImage`, `insert`, `to_rgba_buffer` | exact |
| `crates/dimuli-app/src/state.rs` | store (AppState transitions) | event-driven | `set_spacing` / `update_style` / `finish_loading` / `begin_export` | exact |
| `crates/dimuli-app/src/controller.rs` | controller | event-driven + background job | `start_export` / `finish_export` / `render_job` | exact |
| `crates/dimuli-app/src/view.rs` | transform (state -> Backend) | request-response | `cell_views_into`, `sync_rows` | exact |
| `crates/dimuli-app/src/texts.rs` | config | — | itself | exact |
| `crates/dimuli-app/ui/filter-panel.slint` (NEW) | component | event-driven | `ui/settings-panel.slint` | role-match |
| `crates/dimuli-app/ui/preset-bar.slint` (NEW) | component | event-driven | `ui/template-bar.slint` | exact |
| `crates/dimuli-app/ui/panel-toggle.slint` (NEW) | component | event-driven | `SettingsToggle` in `editor-screen.slint` + `ui/choice-row.slint` | role-match |
| `crates/dimuli-app/ui/value-slider.slint` | component | event-driven | itself | exact |
| `crates/dimuli-app/ui/slider-row.slint` | component | event-driven | itself | exact |
| `crates/dimuli-app/ui/editor-screen.slint` | component (screen) | — | itself lines 39-101 | exact |
| `crates/dimuli-app/ui/backend.slint` | config (interface) | — | itself | exact |
| `crates/dimuli-app/ui/types.slint` | model (structs) | — | `CellView`/`TemplateView` | exact |
| `crates/dimuli-app/ui/texts.slint`, `theme.slint` | config | — | themselves | exact |
| docs (`PLAN.md`, `ARCHITECTURE.md`, `.planning/PROJECT.md`, `REQUIREMENTS.md`) | docs | — | — | n/a |
| Compare press-and-hold TouchArea | component | event-driven | `ValueSlider` `pointer-event` up/cancel | role-match |

## Pattern Assignments

### `crates/collage-core/src/filter.rs` (NEW, model + transform)

**Analog for value type:** `crates/collage-core/src/collage.rs` lines 148-175 (`Style` + `Default` + private `sanitized`)
```rust
/// Visual settings. Lengths are in collage units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    /// Gap between cells.
    pub spacing: f32,
    ...
}
impl Default for Style { fn default() -> Self { Self { spacing: 0.0, padding: 0.01, ... } } }
impl Style {
    /// Clamps all lengths to their valid range; NaN becomes `0.0`.
    fn sanitized(self) -> Self { ... }
}
```
Apply: `Adjustments` as `#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]` with i8 fields, doc comment per field with range/units, `sanitized()`, `is_neutral()`, `scaled(percent)`. `Preset::ALL` mirrors `AspectRatio::ALL` (in `collage.rs`) indexed against `Texts` labels.

**Analog for lint-clean pixel loops:** `crates/dimuli-app/src/images.rs` lines 91-103
```rust
for (&[r, g, b], dst) in raw.as_chunks::<3>().0.iter().zip(target.iter_mut()) {
    *dst = Rgba8Pixel { r, g, b, a: 255 };
}
```
Use `as_chunks_mut::<4>()` and `lut.get(i).copied().unwrap_or(0)` (workspace denies `clippy::indexing_slicing`; RESEARCH Pitfall 10). Core functions take `&mut [u8]` + `width,height` so both `RgbaImage` (export) and `SharedPixelBuffer::make_mut_bytes()` (preview) can call it. Pixel math sketch: RESEARCH Pattern 2/3 and "Code Examples" (`box_radii`, `detail_px_for_crop`).

**Tests:** in-module `#[cfg(test)] mod tests` like `collage.rs:535-620` (`effective_style_*` tests); test images <= 64 px generated in test; scale-invariance test per D-09.

---

### `crates/collage-core/src/collage.rs` (model, modify)

**Analog:** itself, lines 207-270.
```rust
pub struct Collage {
    aspect: AspectRatio,
    style: Style,
    layout: LayoutNode,
    cells: Vec<Cell>,
}
// in new():  style: Style::default(),
/// Visual settings.
pub fn style(&self) -> Style { self.style }
/// Sets the style; out-of-range values are clamped.
pub fn set_style(&mut self, style: Style) { self.style = style.sanitized(); }
```
Add `adjustments: Adjustments` field, `Adjustments::default()` in `new`, `adjustments()` getter and `set_adjustments()` with `.sanitized()`. Do not touch `apply_template`/`set_aspect` (D-03 free).

---

### `crates/collage-core/src/render.rs` (export, modify)

**Analog:** itself, `compose()` lines 78-108. Insertion point:
```rust
let (image, orientation) = decode_unoriented(&source.path)?;
let cell = render_cell(image, orientation, placement.crop, x1 - x0, y1 - y0);
blit_rounded(&mut canvas, &cell, x0, y0, radius_px);
```
Build `luts` once before the `for placement in collage.placements()` loop (only when not neutral), make `cell` `mut`, apply filter between `render_cell` and `blit_rounded` with `detail_px_for_crop(placement.crop, w, h)`. Background (`RgbImage::from_pixel(... background_rgb(style.background))`) stays untouched (D-02). Neutral -> bit-identical, existing render tests unchanged.

---

### `crates/collage-core/src/lib.rs`

Lines 8-24: add `pub mod filter;` alphabetically, and `pub use filter::{Adjustments, Preset, FilterLuts, apply_adjustments, detail_px_for_crop, ...};` in the same one-line style as `pub use render::{EXPORT_LONG_EDGE, ExportOptions, ImageSource, render};`.

---

### `crates/dimuli-app/src/images.rs` (store + worker, modify)

**Analog:** itself, lines 174-209.
```rust
pub(crate) struct StoredImage {
    /// The original file, used by the export.
    pub(crate) path: PathBuf,
    pub(crate) preview: Image,
    /// Size of `preview` in pixels (differs from `meta` when the original was downscaled).
    pub(crate) preview_size: (u32, u32),
}
...
StoredImage { path, preview: Image::from_rgba8(loaded.preview), preview_size }
```
Add `source: SharedPixelBuffer<Rgba8Pixel>` (clone `loaded.preview` before `from_rgba8`, shared allocation) and `filtered: Option<(u64, Image)>`; add `set_filtered(id, seq, Image)`, `clear_filtered()`, accessor returning the image to display. Worker fn `filter_preview(source, adjustments) -> SharedPixelBuffer` must work on `source.clone()` then `make_mut_bytes()` (CoW). `next_id` never resets on `clear()` (lines 193-196, 238-240) -> stale ids detectable. Thumbnail helper uses `ImageBuffer::from_raw` + `imageops::crop_imm` + `resize`.

**Background-thread analog:** `load_in_background` at line 137 (`pub(crate) fn load_in_background<F>(paths, done: F) -> io::Result<()>`, spawns a named thread, calls `done` closure).

---

### `crates/dimuli-app/src/state.rs` (AppState, modify)

**Setter analog** (lines 862-883):
```rust
fn update_style(&mut self, change: impl FnOnce(&mut Style)) {
    if let Some(collage) = self.collage.as_mut() {
        let mut style = collage.style();
        change(&mut style);
        collage.set_style(style);
    }
}
pub(crate) fn set_spacing(&mut self, value: f32) {
    if self.busy.is_some() { return; }
    self.update_style(|s| s.spacing = value);
}
```
Copy for `update_adjustments`, `select_filter_preset(i)`, `set_filter_intensity(v)`, `set_filter_slider(index, v)` (-> `FilterChoice::Custom`), `reset_filter_slider(index)`, `set_comparing(bool)`; each bumps `filter_seq`; neutral clears `images` filtered.

**Field doc style:** AppState lines 158-195 (doc comment per field, e.g. `copy_seq: u64` "Counts ... so a late reveal timer of an earlier pick does nothing" — direct model for `filter_seq`; `custom_quality_mode: bool` is the model for `FilterChoice::Custom`).

**Reset points:** `finish_loading` lines 389-432 (`Ok(mut collage)` branch: next to `self.gesture = Gesture::Idle;` reset `filter_choice`, `comparing`, `filter_in_flight`); stale-result guard pattern lines 395-398:
```rust
if !matches!(self.busy, Some(Busy::Loading | Busy::Decoding)) {
    log::warn!("late loading result dropped");
    return;
}
```
`begin_export` line 457: clear `comparing`. Job data struct analog: `ExportJob` returned from `begin_export` (`Option<ExportJob>`) -> `begin_filter() -> Option<FilterJob>`.

---

### `crates/dimuli-app/src/controller.rs` (controller, modify)

**Callback wiring** (lines 150-155):
```rust
on!(on_spacing_changed, |c, v| c.update(|s| s.set_spacing(v)));
on!(on_background_selected, |c, i| c.update(|s| s.select_background(i)));
```
**Job spawn + post-back** (lines 385-417):
```rust
fn start_export(&self, action: ExportAction) {
    let Some(job) = self.state.borrow_mut().begin_export(action) else { return; };
    self.refresh();
    let spawned = std::thread::Builder::new()
        .name("exporter".into())
        .spawn(move || {
            let result = render_job(&job);
            post(move |controller| controller.finish_export(action, result));
        });
    if let Err(error) = spawned {
        log::error!("cannot start export thread: {error}");
        self.update(AppState::export_failed);
    }
}
```
**Panic guard** (lines 420-425):
```rust
fn render_job(job: &ExportJob) -> Result<Vec<u8>, CoreError> {
    std::panic::catch_unwind(AssertUnwindSafe(|| render(&job.collage, &job.sources, job.options)))
        .unwrap_or_else(|_| Err(CoreError::Encode("renderer panicked".to_owned())))
}
```
Copy as `schedule_filter()` / `finish_filter()` / `filter_job()` (thread name `"filter"`); failed spawn only logs (no user message). `post()` at lines 37-49. Never call `schedule_filter` from gesture handlers.

---

### `crates/dimuli-app/src/view.rs` (modify)

**Analog:** `cell_views_into` lines 256-289; change only `image: stored.preview.clone()` to pick filtered vs. unfiltered (`comparing` or no filtered -> preview). Needs `comparing` passed in (signature also used by `cell_views` line 244 and tests at 864-1012). `sync_rows` lines 596-606 already updates only changed rows (Image pointer equality). New models (`[FilterSliderView]`, `[PresetView]`) use `sync_model`/`sync_rows` like templates.

---

### `crates/dimuli-app/ui/preset-bar.slint` (NEW)

**Analog:** `ui/template-bar.slint` (whole file, 47 lines): `Flickable` + `HorizontalLayout` + `for template[index] in Backend.templates: Rectangle { ... border-color: index == Backend.active-template ? Theme.primary : transparent; TouchArea { clicked => { Backend.template-selected(index); } } }`. Replace inner cell drawing with `Image { source: preset.thumb; }` + `Text { text: preset.name; }`; `Backend.presets`, `Backend.active-preset` (-1 = Benutzerdefiniert), `Backend.preset-selected(index)`.

### `crates/dimuli-app/ui/value-slider.slint` (modify)

Itself (66 lines). Add with backward-compatible defaults: `in property <float> minimum: 0;`, `in property <bool> enabled: true;`, `callback reset();` from `touch.double-clicked`; fraction becomes `(value - minimum)/(maximum - minimum)`; emit `minimum + f*(maximum-minimum)`; fill rectangle from zero position; `touch.enabled: root.enabled`. Existing pattern to keep:
```slint
pointer-event(event) => {
    if (event.kind == PointerEventKind.down && event.button == PointerEventButton.left) { self.emit-value(); }
    if (event.kind == PointerEventKind.up || event.kind == PointerEventKind.cancel) { root.released(); }
}
```
(Same up/cancel pattern for the compare button -> `Backend.compare-changed(true/false)`.)

### `crates/dimuli-app/ui/slider-row.slint` (modify)

Itself (32 lines): pass through `minimum`, `enabled`, `reset` exactly like `value`/`maximum`/`changed`/`released`. Shared with settings screen (Pitfall 9).

### `crates/dimuli-app/ui/filter-panel.slint` (NEW) / `panel-toggle.slint` (NEW)

**Analog:** `settings-panel.slint` (SliderRow usage bound to Backend properties) and `editor-screen.slint` lines 39-101. Portrait currently: `SettingsToggle { open <=> root.settings-open; } if root.settings-open: SettingsPanel { }` (not scrollable) -> replace `settings-open: bool` with a panel state (none/style/filter) and wrap FilterPanel in a height-capped `Flickable`. Landscape: reuse the side-panel `Flickable` pattern (lines 85-96: `content-width: self.width; content-height: column.preferred-height;`). Toggle: `ChoiceRow` (labels + selected) for "Stil | Filter". Sliders via `for s[i] in Backend.filter-sliders: SliderRow { ... changed(v) => { Backend.filter-slider-changed(i, v); } reset => { Backend.filter-slider-reset(i); } }`.

### `crates/dimuli-app/ui/backend.slint`, `types.slint`, `texts.slint`, `theme.slint`

`backend.slint` lines 3-52: `in property` group for editor state (cf. lines 26-34 spacing/padding/max-*), callbacks listed below. New: `in property <[PresetView]> presets; in property <int> active-preset; in property <float> filter-intensity; in property <bool> filter-intensity-enabled; in property <[FilterSliderView]> filter-sliders; callback preset-selected(int); callback filter-intensity-changed(float); callback filter-slider-changed(int, float); callback filter-slider-reset(int); callback compare-changed(bool);`. Structs next to `TemplateView` in `types.slint`. Labels in `texts.slint` (`@tr()`), sizes in `theme.slint` (e.g. reuse `template-thumb`).

## Shared Patterns

### One shared core function (preview == export)
**Source:** `collage.rs:278-296` `effective_style()` used by `render.rs:85` and `view.rs:268`. Apply: `apply_adjustments` called by `render::compose` and `images::filter_preview`.

### Background work
**Source:** `controller.rs:385-425` (named `std::thread::Builder`, own data, `post()` back, `catch_unwind`). Apply to filter job and preset-thumbnail job. No shared state, no async.

### Stale-result dropping
**Source:** `state.rs` `copy_seq` field + `finish_loading` guard (395-398). Apply: `filter_seq` stored with each filtered image; drop older seq, unknown id, or neutral.

### Busy guard on transitions
**Source:** `state.rs:871-876` `if self.busy.is_some() { return; }`. Apply to all filter setters.

### No panics / lint
`as_chunks_mut`, `.get().copied().unwrap_or(..)`, no `unwrap/expect`; doc comments with units on every `pub` core item.

## No Analog Found

| File | Role | Data Flow | Reason |
|---|---|---|---|
| box blur / unsharp mask in `filter.rs` | utility | transform | No neighbourhood ops exist; use RESEARCH "Pattern 3" + `box_radii` example |

## Metadata

**Analog search scope:** `crates/collage-core/src`, `crates/dimuli-app/src`, `crates/dimuli-app/ui` (all git-tracked)
**Files scanned:** ~15
**Pattern extraction date:** 2026-11-17
