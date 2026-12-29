//! Conversion from core data (collage units, normalized crops) to what the UI draws (logical pixels).
//!
//! The core never sees pixels: one collage unit is the collage width, so the scale factor between the two
//! worlds is simply the canvas width in pixels (see [`pixels_per_unit`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use collage_core::collage::{MAX_CORNER_RADIUS, MAX_PADDING, MAX_SPACING, style_scale};
use collage_core::suggest::{Criterion, SuggestParams, Suggestion, SuggestionTitle};
use collage_core::{
    Adjustments, CellId, Collage, Divider, DividerId, FilterSlider, Preset, Rect, Rgba, Size,
    SplitDir, Template, Vec2,
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::gallery::{GalleryAccess, GalleryState, Permission};
use crate::images::ImageStore;
use crate::licenses;
use crate::place_packages::Area;
use crate::platform::AccessFacts;
use crate::settings::{LocationConsent, MAX_JPEG_QUALITY, MIN_JPEG_QUALITY, StorageConsent};
use crate::state::{
    AppState, Busy, ExplainPurpose, FULL_INTENSITY, FilterChoice, Gesture, MessageKind,
};
use crate::texts;
use crate::ui::{
    AppWindow, Backend, CellView, CriterionView, DividerView, FilterSliderView, LicenseEntry,
    MessageStyle, PlacePackRow, PlaceRowKind, Screen, SuggestionView, TemplateRect, TemplateView,
};

/// Gap used for template previews, relative to the preview size.
const TEMPLATE_PREVIEW_SPACING: f32 = 0.06;
/// Exponent per scroll pixel: one mouse-wheel notch (~60 px) zooms by about 10 %.
const WHEEL_ZOOM_PER_PIXEL: f32 = 0.0016;
/// Scroll deltas are clamped so a single huge event cannot jump to the zoom limits unexpectedly.
const WHEEL_MAX_DELTA: f32 = 600.0;

/// Background colors offered in the settings.
pub(crate) const BACKGROUND_PRESETS: [Rgba; 6] = [
    Rgba::new(255, 255, 255, 255),
    Rgba::new(18, 18, 18, 255),
    Rgba::new(224, 224, 224, 255),
    Rgba::new(245, 235, 220, 255),
    Rgba::new(190, 215, 245, 255),
    Rgba::new(245, 190, 200, 255),
];

/// Converts a core color to a Slint color.
pub(crate) fn to_slint_color(color: Rgba) -> slint::Color {
    slint::Color::from_argb_u8(color.a, color.r, color.g, color.b)
}

/// Pixels per collage unit for a canvas of the given size; `0.0` while the size is unknown or invalid.
pub(crate) fn pixels_per_unit(canvas: Size) -> f32 {
    if canvas.width.is_finite() && canvas.width > 0.0 && canvas.height.is_finite() {
        canvas.width
    } else {
        0.0
    }
}

/// The largest canvas with the collage's width/height ratio that fits into `area` (pixels). Empty (`0x0`)
/// for a non-finite or non-positive area or collage size, so layout glitches never reach the cells.
pub(crate) fn fit_canvas(area: Size, collage: Size) -> Size {
    let valid = |v: f32| v.is_finite() && v > 0.0;
    if !(valid(area.width) && valid(area.height) && valid(collage.width) && valid(collage.height)) {
        return Size::default();
    }
    let ratio = collage.width / collage.height;
    let width = area.width.min(area.height * ratio);
    let height = width / ratio;
    if valid(width) && valid(height) {
        Size::new(width, height)
    } else {
        Size::default()
    }
}

/// Converts a rectangle from collage units to pixels.
pub(crate) fn rect_to_pixels(rect: Rect, pixels_per_unit: f32) -> Rect {
    Rect::new(
        rect.x * pixels_per_unit,
        rect.y * pixels_per_unit,
        rect.width * pixels_per_unit,
        rect.height * pixels_per_unit,
    )
}

/// Converts a length in pixels to collage units. `None` if the scale is unknown or the value is not finite.
pub(crate) fn pixels_to_units(pixels: f32, pixels_per_unit: f32) -> Option<f32> {
    (pixels.is_finite() && pixels_per_unit.is_finite() && pixels_per_unit > 0.0)
        .then(|| pixels / pixels_per_unit)
}

/// Converts a point in canvas pixels to collage units.
pub(crate) fn point_to_units(x: f32, y: f32, pixels_per_unit: f32) -> Option<Vec2> {
    Some(Vec2::new(
        pixels_to_units(x, pixels_per_unit)?,
        pixels_to_units(y, pixels_per_unit)?,
    ))
}

/// Position of `point` inside `rect` relative to the rectangle (`0.0..=1.0`, clamped); the center for
/// degenerate rectangles. Both must be in the same unit.
pub(crate) fn focus_in_rect(point: Vec2, rect: Rect) -> Vec2 {
    let relative = |p: f32, start: f32, len: f32| {
        if len.is_finite() && len > 0.0 && p.is_finite() {
            ((p - start) / len).clamp(0.0, 1.0)
        } else {
            0.5
        }
    };
    Vec2::new(
        relative(point.x, rect.x, rect.width),
        relative(point.y, rect.y, rect.height),
    )
}

/// Zoom factor for a mouse-wheel scroll of `delta` pixels (positive = zoom in). Non-finite input gives `1.0`.
pub(crate) fn wheel_zoom_factor(delta: f32) -> f32 {
    if !delta.is_finite() {
        return 1.0;
    }
    (delta.clamp(-WHEEL_MAX_DELTA, WHEEL_MAX_DELTA) * WHEEL_ZOOM_PER_PIXEL).exp()
}

/// The visible part of an image in source pixels, as needed by Slint's `source-clip-*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PixelClip {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
}

/// Converts a normalized crop (`0.0..=1.0`) to whole pixels of an image of `size`.
/// The result is at least 1x1 and always inside the image; a non-finite crop selects the whole image.
pub(crate) fn clip_in_pixels(crop: Rect, size: (u32, u32)) -> PixelClip {
    let (image_width, image_height) = (size.0.max(1), size.1.max(1));
    let (x, width) = clip_axis(crop.x, crop.width, image_width);
    let (y, height) = clip_axis(crop.y, crop.height, image_height);
    PixelClip {
        x,
        y,
        width,
        height,
    }
}

/// One axis of [`clip_in_pixels`]: returns `(start, length)` in pixels.
fn clip_axis(start: f32, length: f32, pixels: u32) -> (i32, i32) {
    let total = i64::from(pixels.min(i32::MAX as u32));
    if !(start.is_finite() && length.is_finite()) {
        return (0, total as i32);
    }
    let scale = total as f64;
    let first = ((f64::from(start) * scale).round() as i64).clamp(0, total - 1);
    let end =
        (((f64::from(start) + f64::from(length)) * scale).round() as i64).clamp(first + 1, total);
    (first as i32, (end - first) as i32)
}

/// Square touch target (side `size`, pixels) for a divider, centered on its gap. Works for gaps of zero
/// thickness. Each divider has exactly one such handle, so long dividers never block gestures on the cells.
pub(crate) fn divider_handle_rect(gap: Rect, size: f32) -> Rect {
    let center = gap.center();
    Rect::new(center.x - size / 2.0, center.y - size / 2.0, size, size)
}

/// Touch targets of all dividers in canvas pixels.
pub(crate) fn divider_handles(
    collage: &Collage,
    canvas: Size,
    size: f32,
) -> Vec<(DividerId, Rect)> {
    let scale = pixels_per_unit(canvas);
    collage
        .dividers()
        .into_iter()
        .map(|d| {
            (
                d.id,
                divider_handle_rect(rect_to_pixels(d.rect, scale), size),
            )
        })
        .collect()
}

/// The handle hit by `point` (pixels). If handles overlap, the one whose center is closest wins.
pub(crate) fn pick_handle(handles: &[(DividerId, Rect)], point: Vec2) -> Option<DividerId> {
    let distance = |rect: &Rect| {
        let c = rect.center();
        (c.x - point.x).hypot(c.y - point.y)
    };
    handles
        .iter()
        .filter(|(_, rect)| {
            point.x >= rect.x
                && point.x <= rect.right()
                && point.y >= rect.y
                && point.y <= rect.bottom()
        })
        .min_by(|a, b| distance(&a.1).total_cmp(&distance(&b.1)))
        .map(|(id, _)| *id)
}

/// Cell rectangles of `template` on the unit square, for the preview thumbnails (`0.0..=1.0`).
pub(crate) fn template_preview_rects(template: &Template) -> Vec<Rect> {
    // Same rule as the collage itself: dense grids get a smaller gap so their thumbnail cells stay visible.
    // The factor is exactly 1.0 for up to four cells per line, so thumbnails of 1-9 images are unchanged.
    let spacing = TEMPLATE_PREVIEW_SPACING * style_scale(template.layout().max_cells_per_line());
    template
        .layout()
        .cell_rects(Rect::new(0.0, 0.0, 1.0, 1.0), spacing)
        .into_iter()
        .map(|(_, rect)| rect)
        .collect()
}

/// Slint model entry for a template thumbnail.
pub(crate) fn template_view(template: &Template) -> TemplateView {
    let rects: Vec<TemplateRect> = template_preview_rects(template)
        .into_iter()
        .map(|r| TemplateRect {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        })
        .collect();
    TemplateView {
        rects: slint::ModelRc::new(slint::VecModel::from(rects)),
    }
}

/// Which cells to mark during a swap gesture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SwapHighlight {
    pub(crate) source: Option<CellId>,
    pub(crate) target: Option<CellId>,
}

/// Corner radius in pixels, limited to half of the cell's shorter side (as the renderer does).
fn corner_radius_px(radius_units: f32, rect_px: Rect, pixels_per_unit: f32) -> f32 {
    (radius_units * pixels_per_unit)
        .min(rect_px.width.min(rect_px.height) / 2.0)
        .max(0.0)
}

/// View entries for all cells. Cells whose image is missing from the store are skipped (and logged).
pub(crate) fn cell_views(
    collage: &Collage,
    images: &ImageStore,
    canvas: Size,
    highlight: SwapHighlight,
    comparing: bool,
) -> Vec<CellView> {
    let mut out = Vec::new();
    let missing = cell_views_into(&mut out, collage, images, canvas, highlight, comparing);
    // Logged here (full refresh) and not per cell in `cell_views_into`, which runs on every pointer event.
    if missing > 0 {
        log::error!("no preview for {missing} cell image(s)");
    }
    out
}

/// Like [`cell_views`] (`comparing`: show the unfiltered previews), but clears and refills `out` so a gesture can reuse one buffer.
/// Returns how many cells were skipped because their image is missing; the caller decides whether to log.
pub(crate) fn cell_views_into(
    out: &mut Vec<CellView>,
    collage: &Collage,
    images: &ImageStore,
    canvas: Size,
    highlight: SwapHighlight,
    comparing: bool,
) -> usize {
    out.clear();
    let mut missing = 0;
    let scale = pixels_per_unit(canvas);
    // The export draws the effective radius (scaled for dense grids); the preview must match.
    let radius = collage.effective_style().corner_radius;
    for placement in collage.placements() {
        let Some(stored) = images.get(placement.image) else {
            missing += 1;
            continue;
        };
        let rect = rect_to_pixels(placement.rect, scale);
        let clip = clip_in_pixels(placement.crop, stored.preview_size);
        out.push(CellView {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            image: stored.shown(comparing).clone(),
            clip_x: clip.x,
            clip_y: clip.y,
            clip_width: clip.width,
            clip_height: clip.height,
            corner_radius: corner_radius_px(radius, rect, scale),
            swap_source: highlight.source == Some(placement.cell),
            swap_target: highlight.target == Some(placement.cell),
        });
    }
    missing
}

/// The nine filter sliders with value and range, in the order of [`FilterSlider::ALL`].
pub(crate) fn filter_slider_views(adjustments: Adjustments) -> Vec<FilterSliderView> {
    FilterSlider::ALL
        .iter()
        .map(|&slider| {
            let (minimum, maximum) = slider.range();
            FilterSliderView {
                value: f32::from(adjustments.get(slider)),
                minimum: f32::from(minimum),
                maximum: f32::from(maximum),
            }
        })
        .collect()
}

/// The unfiltered previews of the retained selection in cell order, for the start screen's overview.
/// Images missing from the store are skipped.
pub(crate) fn selection_images(collage: &Collage, images: &ImageStore) -> Vec<slint::Image> {
    let previews: Vec<slint::Image> = collage
        .cells()
        .iter()
        .filter_map(|cell| images.get(cell.image.id()))
        .map(|stored| stored.preview.clone())
        .collect();
    // `AppState::remove_image` addresses images by cell index, so the model must have one entry per cell.
    debug_assert_eq!(previews.len(), collage.cells().len());
    previews
}

/// View entries for all dividers.
pub(crate) fn divider_views(collage: &Collage, canvas: Size) -> Vec<DividerView> {
    let mut out = Vec::new();
    divider_views_into(&mut out, collage, canvas);
    out
}

/// Like [`divider_views`], but clears and refills `out`.
pub(crate) fn divider_views_into(out: &mut Vec<DividerView>, collage: &Collage, canvas: Size) {
    out.clear();
    let scale = pixels_per_unit(canvas);
    out.extend(
        collage
            .dividers()
            .into_iter()
            .map(|divider| divider_view(&divider, scale)),
    );
}

fn divider_view(divider: &Divider, scale: f32) -> DividerView {
    let center = rect_to_pixels(divider.rect, scale).center();
    DividerView {
        id: i32::try_from(divider.id.0).unwrap_or(i32::MAX),
        center_x: center.x,
        center_y: center.y,
        vertical: divider.dir == SplitDir::LeftRight,
    }
}

/// Everything the UI shows, derived from the [`AppState`]. Built while the state is borrowed and applied
/// afterwards, so no borrow is held while Slint properties change.
pub(crate) struct Snapshot {
    screen: Screen,
    busy: bool,
    busy_text: &'static str,
    message: Option<(String, MessageKind)>,
    confirm_new_collage: bool,
    /// A collage is retained (the start screen offers to resume or discard it).
    has_collage: bool,
    confirm_share: bool,
    place_rows: Vec<PlacePackRow>,
    place_packs_busy: bool,
    place_packs_notice: String,
    place_packs_can_refresh: bool,
    /// Empty without a running download.
    place_progress: String,
    place_progress_fraction: f32,
    place_cancelling: bool,
    place_report: String,
    place_can_retry: bool,
    /// Empty when there is nothing to update.
    place_update_all: String,
    /// The open confirmation: whether it deletes, and what it is about.
    place_question: Option<(bool, String)>,
    cells: Vec<CellView>,
    dividers: Vec<DividerView>,
    /// Thumbnails of the retained selection in cell order; filled only while the start screen is shown.
    selection: Vec<slint::Image>,
    /// A collage is retained and at least one more image fits.
    can_add_images: bool,
    /// Suggestions are on but photos are not readable: the start screen shows the consent card.
    gallery_card_visible: bool,
    /// Access was denied for good (the consent button leads to the system settings).
    gallery_card_permanent: bool,
    /// Suggestions are on and photos readable: the start screen shows the suggestion section.
    suggestions_visible: bool,
    /// The gallery is scanned or analysed right now.
    suggestions_scanning: bool,
    /// Progress line of the running scan where suggestions are listed and in the settings, else empty.
    scan_status: String,
    /// Share of the running scan that is done, 0 to 1.
    scan_progress: f32,
    /// The settings offer "analyse again".
    reanalyse_visible: bool,
    /// No scan runs, so "analyse again" can be tapped.
    reanalyse_enabled: bool,
    /// Only selected photos are readable.
    suggestions_partial: bool,
    /// The start picks as cards; filled only while the start screen shows the section.
    start_suggestions: Vec<SuggestionView>,
    /// Explainer variant: location, rationale sentence, permanently denied.
    explain: (bool, bool, bool),
    /// The photo explainer asks only for storing; its text says it is refused; the settings offer it.
    explain_storage: bool,
    explain_storage_declined: bool,
    storage_declined: bool,
    /// Photos are readable: the catalogue shows its rows.
    catalog_access: bool,
    /// The catalogue rows; filled only while the catalogue is shown.
    catalog: Vec<CriterionView>,
    criterion_title: String,
    /// The open criterion's suggestions, newest first; filled only on the criterion screen.
    criterion_suggestions: Vec<SuggestionView>,
    suggestions_enabled: bool,
    /// The location consent is granted (the settings switch).
    location_enabled: bool,
    /// Set only when the template list changed.
    templates: Option<(Vec<String>, Vec<TemplateView>)>,
    active_template: i32,
    canvas_width: f32,
    canvas_height: f32,
    background: slint::Color,
    aspect_index: i32,
    spacing: f32,
    padding: f32,
    corner_radius: f32,
    background_index: i32,
    filter_sliders: Vec<FilterSliderView>,
    filter_active: bool,
    /// One thumbnail per preset in the order of `Preset::ALL` (default images until the thumbnails are rendered).
    preset_thumbs: Vec<slint::Image>,
    /// Index of the chosen preset in `Preset::ALL`, -1 for custom values.
    active_preset: i32,
    filter_intensity: f32,
    filter_intensity_enabled: bool,
    default_background_color: slint::Color,
    color_picker_color: slint::Color,
    color_picker_visible: bool,
    default_aspect_index: i32,
    default_spacing: f32,
    default_padding: f32,
    default_corner_radius: f32,
    default_background_index: i32,
    export_size_index: i32,
    export_quality_index: i32,
    export_quality: i32,
    preview: preview::PreviewView,
}

mod preview;

/// The share of the running scan that is done; 0 until the total is known.
fn scan_fraction(progress: Option<(u32, u32)>) -> f32 {
    match progress {
        Some((done, total)) if total > 0 => (f64::from(done.min(total)) / f64::from(total)) as f32,
        _ => 0.0,
    }
}

/// The card of a suggestion: the given title, the count from [`crate::texts`], a stable photo-list key,
/// and the preview as a `slint::Image` (built here, on the UI thread).
fn suggestion_view(
    gallery: &GalleryState,
    item: &Suggestion,
    title: fn(&SuggestionTitle) -> String,
) -> Option<SuggestionView> {
    let preview = gallery.preview(&item.photos);
    Some(SuggestionView {
        key: gallery.card_keys.key(&item.photos)?,
        title: title(&item.title).into(),
        count: crate::texts::photo_count(item.photos.len()).into(),
        ready: preview.is_some(),
        preview: preview
            .map(|buffer| slint::Image::from_rgba8(buffer.clone()))
            .unwrap_or_default(),
    })
}

/// Which variant the explainer shows: (location, rationale, permanently denied). The photo explainer adds the
/// rationale sentence only when Android asks for one and the permanent note when the system no longer asks.
pub(crate) fn explainer_flags(
    screen: crate::state::Screen,
    access: GalleryAccess,
    facts: AccessFacts,
) -> (bool, bool, bool) {
    match screen {
        crate::state::Screen::Explain(Permission::Location) => (true, false, false),
        crate::state::Screen::Explain(Permission::Photos) => (
            false,
            access == GalleryAccess::Denied && facts.rationale,
            access == GalleryAccess::DeniedPermanently,
        ),
        _ => (false, false, false),
    }
}

/// One row of the criteria catalogue before it becomes a [`CriterionView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CatalogEntry {
    pub(crate) criterion: Criterion,
    /// Number of suggestions of the criterion.
    pub(crate) count: usize,
    /// Why the criterion has no suggestions; `None` for a row with suggestions.
    pub(crate) reason: Option<&'static str>,
    /// The row offers "Erlauben" for the location explainer.
    pub(crate) location_button: bool,
    /// Global index of the criterion's first suggestion; its preview is the row's symbol.
    pub(crate) first: Option<usize>,
}

/// Whether a criterion is built from recognition or colour results.
fn needs_analysis(criterion: Criterion) -> bool {
    criterion.is_motif()
        || matches!(
            criterion,
            Criterion::Selfies | Criterion::Colors | Criterion::GroupPhotos | Criterion::Landscapes
        )
}

/// Whether the gallery is still scanned or analysed, so a missing suggestion may yet appear.
fn gallery_working(gallery: &GalleryState) -> bool {
    gallery.scanning || gallery.suggest_in_flight || gallery.analyze_in_flight || gallery.dirty
}

/// The reason a criterion has no suggestions, and whether the row offers the location button.
fn empty_reason(
    gallery: &GalleryState,
    criterion: Criterion,
    location_consented: bool,
) -> (&'static str, bool) {
    use crate::texts;
    let any =
        |test: fn(&collage_core::suggest::PhotoInfo) -> bool| gallery.photos.values().any(test);
    if criterion.needs_location() && !location_consented {
        (texts::LOCATION_NOT_ALLOWED, true)
    } else if gallery_working(gallery)
        || (criterion.needs_location() && gallery.reading_older_places())
        || (needs_analysis(criterion) && gallery.analysing_older())
    {
        (texts::STILL_ANALYSING, false)
    } else if criterion.needs_location() && !any(|p| p.gps.is_some()) {
        (texts::NO_LOCATION_DATA, false)
    } else if criterion == Criterion::Favorites && !any(|p| p.favorite) {
        (texts::NO_FAVORITES, false)
    } else if matches!(criterion, Criterion::Selfies | Criterion::GroupPhotos)
        && !any(|p| p.faces.is_some())
    {
        (texts::NO_FACE_DATA, false)
    } else if (criterion == Criterion::Landscapes || criterion.is_motif())
        && !any(|p| p.scene.is_some())
    {
        (texts::NO_SCENE_DATA, false)
    } else {
        (texts::NO_MATCH, false)
    }
}

/// The rows of the catalogue: every criterion that is not hidden, those with suggestions first (K order),
/// then the empty ones (K order) with the reason.
pub(crate) fn catalog_entries(
    gallery: &GalleryState,
    location_consented: bool,
    params: &SuggestParams,
) -> Vec<CatalogEntry> {
    let (mut filled, mut empty) = (Vec::new(), Vec::new());
    for criterion in Criterion::ALL
        .into_iter()
        .filter(|criterion| !params.hidden.contains(criterion))
    {
        let mut matching = gallery
            .suggestions
            .iter()
            .enumerate()
            .filter(|(_, item)| item.criterion == criterion);
        let first = matching.next().map(|(index, _)| index);
        let count = first.map_or(0, |_| 1 + matching.count());
        if first.is_some() {
            filled.push(CatalogEntry {
                criterion,
                count,
                reason: None,
                location_button: false,
                first,
            });
        } else {
            let (reason, location_button) = empty_reason(gallery, criterion, location_consented);
            empty.push(CatalogEntry {
                criterion,
                count: 0,
                reason: Some(reason),
                location_button,
                first: None,
            });
        }
    }
    filled.extend(empty);
    filled
}

/// Global indices of the suggestions of one criterion, newest first (ties keep the gallery order).
pub(crate) fn criterion_rows(gallery: &GalleryState, criterion: Criterion) -> Vec<usize> {
    let mut rows: Vec<usize> = gallery
        .suggestions
        .iter()
        .enumerate()
        .filter(|(_, item)| item.criterion == criterion)
        .map(|(index, _)| index)
        .collect();
    rows.sort_by_key(|index| {
        std::cmp::Reverse(gallery.suggestions.get(*index).map(|s| s.newest_utc_ms))
    });
    rows
}

/// The catalogue row as the UI shows it. The symbol is the preview of the first suggestion; built here on the
/// UI thread.
fn criterion_view(gallery: &GalleryState, entry: &CatalogEntry) -> CriterionView {
    let preview = entry
        .first
        .and_then(|index| gallery.suggestions.get(index))
        .and_then(|item| gallery.preview(&item.photos));
    CriterionView {
        criterion: i32::from(entry.criterion.number()),
        name: crate::texts::criterion_name(entry.criterion).into(),
        count: if entry.count > 0 {
            crate::texts::suggestion_count(entry.count).into()
        } else {
            "".into()
        },
        reason: entry.reason.unwrap_or("").into(),
        location_button: entry.location_button,
        enabled: entry.count > 0,
        has_symbol: preview.is_some(),
        symbol: preview
            .map(|buffer| slint::Image::from_rgba8(buffer.clone()))
            .unwrap_or_default(),
    }
}

/// Slint index of an optional list position; `-1` (nothing selected) if absent.
fn index_or_none(index: Option<usize>) -> i32 {
    index.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1)
}

/// The Slint models that are updated in place, plus what they currently show.
pub(crate) struct Models {
    cells: Rc<VecModel<CellView>>,
    dividers: Rc<VecModel<DividerView>>,
    templates: Rc<VecModel<TemplateView>>,
    filter_sliders: Rc<VecModel<FilterSliderView>>,
    preset_thumbs: Rc<VecModel<slint::Image>>,
    selection: Rc<VecModel<slint::Image>>,
    start_suggestions: Rc<VecModel<SuggestionView>>,
    catalog: Rc<VecModel<CriterionView>>,
    criterion_suggestions: Rc<VecModel<SuggestionView>>,
    place_rows: Rc<VecModel<PlacePackRow>>,
    /// Names of the templates currently in `templates`.
    shown_templates: RefCell<Vec<String>>,
    /// Reused row buffers of the gesture fast path.
    cell_rows: RefCell<Vec<CellView>>,
    divider_rows: RefCell<Vec<DividerView>>,
    /// `divider_rows` holds fresh data that `dividers` does not show yet.
    dividers_dirty: Cell<bool>,
    /// Whether the license list of the info screen has been built.
    licenses_loaded: Cell<bool>,
}

impl Models {
    pub(crate) fn new() -> Self {
        Self {
            cells: Rc::new(VecModel::default()),
            dividers: Rc::new(VecModel::default()),
            templates: Rc::new(VecModel::default()),
            filter_sliders: Rc::new(VecModel::default()),
            preset_thumbs: Rc::new(VecModel::default()),
            selection: Rc::new(VecModel::default()),
            start_suggestions: Rc::new(VecModel::default()),
            catalog: Rc::new(VecModel::default()),
            criterion_suggestions: Rc::new(VecModel::default()),
            place_rows: Rc::new(VecModel::default()),
            shown_templates: RefCell::new(Vec::new()),
            cell_rows: RefCell::new(Vec::new()),
            divider_rows: RefCell::new(Vec::new()),
            dividers_dirty: Cell::new(false),
            licenses_loaded: Cell::new(false),
        }
    }

    /// Hands the models to the window and sets the constant properties.
    pub(crate) fn attach(&self, window: &AppWindow) {
        let backend = window.global::<Backend>();
        backend.set_cells(ModelRc::from(self.cells.clone()));
        backend.set_dividers(ModelRc::from(self.dividers.clone()));
        backend.set_templates(ModelRc::from(self.templates.clone()));
        backend.set_filter_sliders(ModelRc::from(self.filter_sliders.clone()));
        backend.set_preset_thumbs(ModelRc::from(self.preset_thumbs.clone()));
        backend.set_selection(ModelRc::from(self.selection.clone()));
        backend.set_start_suggestions(ModelRc::from(self.start_suggestions.clone()));
        backend.set_catalog(ModelRc::from(self.catalog.clone()));
        backend.set_criterion_suggestions(ModelRc::from(self.criterion_suggestions.clone()));
        backend.set_place_rows(ModelRc::from(self.place_rows.clone()));
        backend.set_max_filter_intensity(f32::from(FULL_INTENSITY));
        backend.set_app_version(crate::build_info::version().into());
        backend.set_app_license(env!("CARGO_PKG_LICENSE").into());
        backend.set_max_spacing(MAX_SPACING);
        backend.set_max_padding(MAX_PADDING);
        backend.set_max_corner_radius(MAX_CORNER_RADIUS);
        backend
            .set_custom_quality_index(index_or_none(Some(crate::settings::CUSTOM_QUALITY_INDEX)));
        backend.set_custom_background_index(index_or_none(Some(
            crate::settings::CUSTOM_BACKGROUND_INDEX,
        )));
        backend.set_min_export_quality(i32::from(MIN_JPEG_QUALITY));
        backend.set_max_export_quality(i32::from(MAX_JPEG_QUALITY));
        let presets: Vec<slint::Color> = BACKGROUND_PRESETS
            .iter()
            .map(|&c| to_slint_color(c))
            .collect();
        backend.set_background_presets(ModelRc::new(VecModel::from(presets)));
    }

    /// Fills the license list of the info screen on first use: parsing about a hundred license texts is not
    /// needed at every app start.
    pub(crate) fn ensure_licenses(&self, window: &AppWindow) {
        if self.licenses_loaded.replace(true) {
            return;
        }
        let backend = window.global::<Backend>();
        let licenses: Vec<LicenseEntry> = licenses::all()
            .into_iter()
            .map(|entry| LicenseEntry {
                name: entry.name.into(),
                packages: entry.packages.into(),
                text: entry.text.into(),
            })
            .collect();
        backend.set_licenses(ModelRc::new(VecModel::from(licenses)));
    }

    /// Builds the snapshot of `state`.
    pub(crate) fn snapshot(&self, state: &AppState) -> Snapshot {
        let (cells, dividers) = match &state.collage {
            Some(collage) => (
                cell_views(
                    collage,
                    &state.images,
                    state.canvas,
                    state.swap_highlight(),
                    state.comparing,
                ),
                divider_views(collage, state.canvas),
            ),
            None => (Vec::new(), Vec::new()),
        };
        let selection = match &state.collage {
            Some(collage) if state.screen == crate::state::Screen::Start => {
                selection_images(collage, &state.images)
            }
            _ => Vec::new(),
        };
        let gallery = &state.gallery;
        let on_start = state.screen == crate::state::Screen::Start;
        let suggestions_visible =
            on_start && state.settings.gallery.suggestions && gallery.access.readable();
        let start_suggestions = if suggestions_visible {
            gallery
                .start_cards
                .iter()
                .filter_map(|item| suggestion_view(gallery, item, crate::texts::suggestion_title))
                .collect()
        } else {
            Vec::new()
        };
        let reanalyse_visible =
            state.screen == crate::state::Screen::Settings && state.can_reanalyse();
        let shows_scan_status = suggestions_visible
            || reanalyse_visible
            || (matches!(
                state.screen,
                crate::state::Screen::Catalog | crate::state::Screen::CatalogCriterion(_)
            ) && state.settings.gallery.suggestions
                && gallery.access.readable());
        let scan_status = if shows_scan_status && gallery.scanning {
            crate::texts::scan_progress(gallery.progress)
        } else if shows_scan_status
            && gallery.analysing_older()
            && let Some((done, total)) = gallery.progress
        {
            crate::texts::older_progress(done, total)
        } else {
            String::new()
        };
        let scan_progress = if scan_status.is_empty() {
            0.0
        } else {
            scan_fraction(gallery.progress)
        };
        let catalog = if state.screen == crate::state::Screen::Catalog && gallery.access.readable()
        {
            catalog_entries(gallery, state.location_allowed(), &SuggestParams::default())
                .iter()
                .map(|entry| criterion_view(gallery, entry))
                .collect()
        } else {
            Vec::new()
        };
        let (criterion_title, criterion_suggestions) = match state.screen {
            crate::state::Screen::CatalogCriterion(criterion) => (
                crate::texts::criterion_name(criterion).to_owned(),
                criterion_rows(gallery, criterion)
                    .into_iter()
                    .filter_map(|index| gallery.suggestions.get(index))
                    .filter_map(|item| {
                        suggestion_view(gallery, item, crate::texts::criterion_card_title)
                    })
                    .collect(),
            ),
            _ => (String::new(), Vec::new()),
        };
        let templates_changed = !self
            .shown_templates
            .borrow()
            .iter()
            .map(String::as_str)
            .eq(state.templates.iter().map(Template::name));
        let style = state.collage.as_ref().map(Collage::style);
        let background = style.map_or(Rgba::WHITE, |s| s.background);
        let aspect = state.collage.as_ref().map(Collage::aspect);
        let adjustments = state
            .collage
            .as_ref()
            .map(Collage::adjustments)
            .unwrap_or_default();
        Snapshot {
            screen: match state.screen {
                crate::state::Screen::Start => Screen::Start,
                crate::state::Screen::Editor => Screen::Editor,
                crate::state::Screen::Settings => Screen::Settings,
                crate::state::Screen::About => Screen::About,
                crate::state::Screen::PlacePacks => Screen::PlacePacks,
                crate::state::Screen::Catalog => Screen::Catalog,
                crate::state::Screen::CatalogCriterion(_) => Screen::Criterion,
                crate::state::Screen::Preview => Screen::Preview,
                crate::state::Screen::Explain(_) => Screen::Explain,
            },
            busy: state.busy.is_some_and(Busy::is_visible),
            busy_text: state.busy.filter(|b| b.is_visible()).map_or("", Busy::text),
            message: state.message.as_ref().map(|m| (m.text.clone(), m.kind)),
            confirm_new_collage: state.confirm_new_collage,
            has_collage: state.collage.is_some(),
            confirm_share: state.confirm_share,
            place_rows: place_rows(state),
            place_packs_busy: state.place_packs.running.is_some(),
            place_packs_notice: state.place_packs.notice.clone(),
            place_packs_can_refresh: state.place_packs.retry,
            place_progress: state
                .place_packs
                .job
                .as_ref()
                .map_or_else(String::new, |job| job.text()),
            place_progress_fraction: state.place_packs.job.as_ref().map_or(0.0, |j| j.fraction()),
            place_cancelling: state
                .place_packs
                .job
                .as_ref()
                .is_some_and(|job| job.cancelling()),
            place_report: state
                .place_packs
                .report
                .as_ref()
                .map_or_else(String::new, |report| report.text.clone()),
            place_can_retry: state.place_packs.online && !state.place_retry_codes().is_empty(),
            place_update_all: place_update_all(state),
            place_question: state
                .place_packs
                .question
                .as_ref()
                .map(|question| (question.removes, question.text.clone())),
            cells,
            dividers,
            selection,
            can_add_images: state.collage.is_some() && state.remaining_slots() > 0,
            gallery_card_visible: on_start
                && state.settings.gallery.suggestions
                && !gallery.access.readable(),
            gallery_card_permanent: gallery.access == GalleryAccess::DeniedPermanently,
            suggestions_visible,
            suggestions_scanning: gallery_working(gallery),
            scan_status,
            scan_progress,
            reanalyse_visible,
            reanalyse_enabled: !gallery.scanning,
            suggestions_partial: gallery.access == GalleryAccess::Partial,
            start_suggestions,
            explain: explainer_flags(state.screen, gallery.access, gallery.facts),
            explain_storage: state.screen == crate::state::Screen::Explain(Permission::Photos)
                && state.explain_purpose == ExplainPurpose::Storage,
            explain_storage_declined: state.settings.gallery.storage == StorageConsent::Declined
                && state.explain_purpose != ExplainPurpose::Storage,
            storage_declined: state.storage_declined(),
            catalog_access: gallery.access.readable(),
            catalog,
            criterion_title,
            criterion_suggestions,
            suggestions_enabled: state.settings.gallery.suggestions,
            location_enabled: state.settings.gallery.location == LocationConsent::Granted,
            templates: templates_changed.then(|| {
                (
                    state
                        .templates
                        .iter()
                        .map(|t| t.name().to_owned())
                        .collect(),
                    state.templates.iter().map(template_view).collect(),
                )
            }),
            active_template: state
                .template_index
                .and_then(|i| i32::try_from(i).ok())
                .unwrap_or(-1),
            canvas_width: state.canvas.width,
            canvas_height: state.canvas.height,
            background: to_slint_color(background),
            aspect_index: aspect
                .and_then(|a| collage_core::AspectRatio::ALL.iter().position(|&x| x == a))
                .and_then(|i| i32::try_from(i).ok())
                .unwrap_or(-1),
            spacing: style.map_or(0.0, |s| s.spacing),
            padding: style.map_or(0.0, |s| s.padding),
            corner_radius: style.map_or(0.0, |s| s.corner_radius),
            background_index: index_or_none(Some(crate::settings::preset_index(background))),
            filter_sliders: filter_slider_views(adjustments),
            filter_active: !adjustments.is_neutral(),
            preset_thumbs: match state.images.preset_thumbnails() {
                thumbs if thumbs.len() == Preset::ALL.len() => thumbs.to_vec(),
                _ => vec![slint::Image::default(); Preset::ALL.len()],
            },
            active_preset: match state.filter_choice {
                FilterChoice::Preset(p) => Preset::ALL
                    .iter()
                    .position(|&x| x == p)
                    .and_then(|i| i32::try_from(i).ok())
                    .unwrap_or(-1),
                FilterChoice::Custom => -1,
            },
            filter_intensity: f32::from(state.filter_intensity),
            filter_intensity_enabled: matches!(
                state.filter_choice,
                FilterChoice::Preset(p) if p != Preset::Original
            ),
            default_background_color: to_slint_color(state.settings.background_color()),
            color_picker_color: to_slint_color(state.color_picker_color().unwrap_or(Rgba::WHITE)),
            color_picker_visible: state.color_picker.is_some(),
            default_aspect_index: index_or_none(state.settings.aspect_index()),
            default_spacing: state.settings.spacing,
            default_padding: state.settings.padding,
            default_corner_radius: state.settings.corner_radius,
            default_background_index: index_or_none(Some(state.settings.background_index())),
            export_size_index: index_or_none(state.settings.export_size_index()),
            export_quality_index: index_or_none(Some(if state.custom_quality_mode {
                crate::settings::CUSTOM_QUALITY_INDEX
            } else {
                state.settings.jpeg_quality_index()
            })),
            export_quality: i32::from(state.settings.jpeg_quality()),
            preview: preview::preview_view(state),
        }
    }

    /// Gesture fast path, step 1: refills the reused row buffers from `state`. Divider rows are only
    /// refreshed while a divider is dragged; nothing else (messages, templates, properties) is touched.
    pub(crate) fn fill_gesture_rows(&self, state: &AppState) {
        let mut cells = self.cell_rows.borrow_mut();
        let mut dividers = self.divider_rows.borrow_mut();
        let Some(collage) = &state.collage else {
            cells.clear();
            dividers.clear();
            self.dividers_dirty.set(true);
            return;
        };
        cell_views_into(
            &mut cells,
            collage,
            &state.images,
            state.canvas,
            state.swap_highlight(),
            state.comparing,
        );
        if matches!(state.gesture, Gesture::DraggingDivider { .. }) {
            divider_views_into(&mut dividers, collage, state.canvas);
            self.dividers_dirty.set(true);
        }
    }

    /// Gesture fast path, step 2: writes only the rows that changed into the Slint models.
    pub(crate) fn apply_gesture_rows(&self) {
        sync_rows(&self.cells, &self.cell_rows.borrow());
        if self.dividers_dirty.replace(false) {
            sync_rows(&self.dividers, &self.divider_rows.borrow());
        }
    }

    /// Writes the snapshot into the window's properties and models.
    pub(crate) fn apply(&self, window: &AppWindow, snapshot: Snapshot) {
        let backend = window.global::<Backend>();
        backend.set_screen(snapshot.screen);
        backend.set_busy(snapshot.busy);
        backend.set_busy_text(snapshot.busy_text.into());
        backend.set_message_text(
            snapshot
                .message
                .as_ref()
                .map_or("", |m| m.0.as_str())
                .into(),
        );
        backend.set_message_style(match snapshot.message.as_ref().map(|m| m.1) {
            Some(MessageKind::Error) => MessageStyle::Error,
            Some(MessageKind::Success) => MessageStyle::Success,
            Some(MessageKind::Notice) | None => MessageStyle::Notice,
        });
        backend.set_confirm_new_collage_visible(snapshot.confirm_new_collage);
        backend.set_has_collage(snapshot.has_collage);
        backend.set_can_add_images(snapshot.can_add_images);
        backend.set_gallery_card_visible(snapshot.gallery_card_visible);
        backend.set_gallery_card_permanent(snapshot.gallery_card_permanent);
        backend.set_suggestions_visible(snapshot.suggestions_visible);
        backend.set_suggestions_scanning(snapshot.suggestions_scanning);
        backend.set_scan_status(snapshot.scan_status.into());
        backend.set_scan_progress(snapshot.scan_progress);
        backend.set_reanalyse_visible(snapshot.reanalyse_visible);
        backend.set_reanalyse_enabled(snapshot.reanalyse_enabled);
        backend.set_suggestions_partial(snapshot.suggestions_partial);
        backend.set_explain_location(snapshot.explain.0);
        backend.set_explain_rationale(snapshot.explain.1);
        backend.set_explain_permanent(snapshot.explain.2);
        backend.set_explain_storage(snapshot.explain_storage);
        backend.set_explain_storage_declined(snapshot.explain_storage_declined);
        backend.set_storage_declined(snapshot.storage_declined);
        backend.set_catalog_access(snapshot.catalog_access);
        backend.set_criterion_title(snapshot.criterion_title.into());
        backend.set_suggestions_enabled(snapshot.suggestions_enabled);
        backend.set_location_enabled(snapshot.location_enabled);
        backend.set_confirm_share_visible(snapshot.confirm_share);
        backend.set_active_template(snapshot.active_template);
        backend.set_collage_background(snapshot.background);
        backend.set_aspect_index(snapshot.aspect_index);
        backend.set_spacing(snapshot.spacing);
        backend.set_padding(snapshot.padding);
        backend.set_corner_radius(snapshot.corner_radius);
        backend.set_background_index(snapshot.background_index);
        backend.set_filter_active(snapshot.filter_active);
        backend.set_active_preset(snapshot.active_preset);
        backend.set_filter_intensity(snapshot.filter_intensity);
        backend.set_filter_intensity_enabled(snapshot.filter_intensity_enabled);
        backend.set_default_background_color(snapshot.default_background_color);
        // The colour first, so the dialog never starts with the previous one.
        backend.set_color_picker_color(snapshot.color_picker_color);
        backend.set_color_picker_visible(snapshot.color_picker_visible);
        backend.set_default_aspect_index(snapshot.default_aspect_index);
        backend.set_default_spacing(snapshot.default_spacing);
        backend.set_default_padding(snapshot.default_padding);
        backend.set_default_corner_radius(snapshot.default_corner_radius);
        backend.set_default_background_index(snapshot.default_background_index);
        backend.set_export_size_index(snapshot.export_size_index);
        backend.set_export_quality_index(snapshot.export_quality_index);
        backend.set_export_quality(snapshot.export_quality);
        preview::apply(&backend, snapshot.preview);
        backend.set_place_packs_busy(snapshot.place_packs_busy);
        backend.set_place_packs_notice(snapshot.place_packs_notice.into());
        backend.set_place_packs_can_refresh(snapshot.place_packs_can_refresh);
        backend.set_place_progress(snapshot.place_progress.into());
        backend.set_place_progress_fraction(snapshot.place_progress_fraction);
        backend.set_place_cancelling(snapshot.place_cancelling);
        backend.set_place_report(snapshot.place_report.into());
        backend.set_place_can_retry(snapshot.place_can_retry);
        backend.set_place_update_all(snapshot.place_update_all.into());
        backend.set_place_question_visible(snapshot.place_question.is_some());
        // The texts stay while the hidden dialog has none.
        if let Some((removes, text)) = snapshot.place_question {
            backend.set_place_question_removes(removes);
            backend.set_place_question(text.into());
        }
        sync_by_key(&self.place_rows, snapshot.place_rows);

        // Canvas size and rows change in the same apply, so no frame mixes old cells with a new canvas.
        backend.set_canvas_width(snapshot.canvas_width);
        backend.set_canvas_height(snapshot.canvas_height);
        sync_model(&self.cells, snapshot.cells);
        sync_model(&self.dividers, snapshot.dividers);
        sync_model(&self.filter_sliders, snapshot.filter_sliders);
        sync_model(&self.preset_thumbs, snapshot.preset_thumbs);
        sync_model(&self.selection, snapshot.selection);
        sync_in_place(&self.start_suggestions, snapshot.start_suggestions);
        sync_model(&self.catalog, snapshot.catalog);
        sync_in_place(&self.criterion_suggestions, snapshot.criterion_suggestions);
        if let Some((names, views)) = snapshot.templates {
            self.templates.set_vec(views);
            *self.shown_templates.borrow_mut() = names;
        }
    }
}

/// Updates `model` in place: unchanged rows are left alone so Slint only redraws what changed.
fn sync_model<T: Clone + PartialEq + 'static>(model: &VecModel<T>, items: Vec<T>) {
    sync_rows(model, &items);
}

/// The rows of the place data screen; built only while it is shown.
fn place_rows(state: &AppState) -> Vec<PlacePackRow> {
    if state.screen != crate::state::Screen::PlacePacks {
        return Vec::new();
    }
    let packs = &state.place_packs;
    let mut rows = crate::place_packages::rows(&packs.inventory);
    packs.inventory.unfold(&mut rows, &packs.expanded);
    rows.into_iter()
        .map(|row| {
            let (kind, key) = match &row.area {
                None => (PlaceRowKind::Header, format!("header:{}", row.name)),
                Some(area @ Area::Country(_)) => (PlaceRowKind::Country, area.key()),
                Some(area) => (PlaceRowKind::Area, area.key()),
            };
            PlacePackRow {
                key: key.into(),
                kind,
                name: row.name.into(),
                detail: row.detail.into(),
                nested: row.nested,
                expandable: row.expandable,
                expanded: row.expanded,
                has_update: row.has_update,
                can_load: row.can_load && packs.online,
                can_update: row.can_update && packs.online,
                can_remove: row.can_remove,
            }
        })
        .collect()
}

/// The label of the button that updates everything, empty without anything to update.
fn place_update_all(state: &AppState) -> String {
    let packs = &state.place_packs;
    if state.screen != crate::state::Screen::PlacePacks || !packs.online {
        return String::new();
    }
    let amount = packs
        .inventory
        .update_amount(&packs.inventory.codes_in(&Area::World));
    if amount.countries == 0 {
        String::new()
    } else {
        texts::place_update_all(amount.countries, amount.bytes)
    }
}

/// The span that differs between two lists of row identities: the number of equal rows at the
/// start, then how many rows of `old` give way to how many of `new`.
fn changed_span<K: PartialEq>(old: &[K], new: &[K]) -> (usize, usize, usize) {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let old = old.get(start..).unwrap_or_default();
    let new = new.get(start..).unwrap_or_default();
    let end = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (start, old.len() - end, new.len() - end)
}

/// Like [`sync_model`], but rows are inserted and removed where the list changed, so it does not
/// jump when a continent opens or a country moves to the installed ones.
fn sync_by_key(model: &VecModel<PlacePackRow>, items: Vec<PlacePackRow>) {
    let identity = |row: &PlacePackRow| (row.key.clone(), row.nested);
    let old: Vec<_> = model.iter().map(|row| identity(&row)).collect();
    let new: Vec<_> = items.iter().map(identity).collect();
    let (start, removed, inserted) = changed_span(&old, &new);
    for _ in 0..removed {
        model.remove(start);
    }
    for (row, item) in items.into_iter().enumerate() {
        if (start..start + inserted).contains(&row) {
            model.insert(row, item);
        } else if model.row_data(row).as_ref() != Some(&item) {
            model.set_row_data(row, item);
        }
    }
}

/// Like [`sync_model`], but a changed row count only appends or removes trailing rows: the
/// components keep their pressed state and the list its scroll position.
fn sync_in_place<T: Clone + PartialEq + 'static>(model: &VecModel<T>, items: Vec<T>) {
    for (row, item) in items.iter().enumerate() {
        if row >= model.row_count() {
            model.push(item.clone());
        } else if model.row_data(row).as_ref() != Some(item) {
            model.set_row_data(row, item.clone());
        }
    }
    while model.row_count() > items.len() {
        model.remove(model.row_count() - 1);
    }
}

/// Slice version of [`sync_model`]: replaces the model only if the row count differs, otherwise sets just
/// the rows that changed.
fn sync_rows<T: Clone + PartialEq + 'static>(model: &VecModel<T>, items: &[T]) {
    if model.row_count() != items.len() {
        model.set_vec(items.to_vec());
        return;
    }
    for (row, item) in items.iter().enumerate() {
        if model.row_data(row).as_ref() != Some(item) {
            model.set_row_data(row, item.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::LoadedImage;
    use collage_core::{ImageMeta, templates_for};
    use slint::{Rgba8Pixel, SharedPixelBuffer};

    const EPS: f32 = 1e-3;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < EPS
    }

    #[test]
    fn place_rows_expand_a_continent_in_place() -> std::io::Result<()> {
        use crate::place_packages::tests::{Root, pack_line};

        let root = Root::new("expand", &[pack_line("FR", 'a'), pack_line("IT", 'a')])?;
        let mut state = AppState::new();
        state.open_settings();
        state.open_place_packs();
        state.place_packs.inventory = crate::place_packages::run(
            &root.0,
            crate::place_packages::ROOT,
            &crate::place_packages::Action::Read,
            None,
        )
        .inventory?;

        let model = VecModel::default();
        sync_by_key(&model, place_rows(&state));
        let closed: Vec<_> = model.iter().collect();
        assert_eq!(closed.len(), 3, "heading, world, Europe");

        state.toggle_place_group("continent:EU");
        let open = place_rows(&state);
        let keys = |rows: &[PlacePackRow]| -> Vec<_> {
            rows.iter().map(|row| row.key.to_string()).collect()
        };
        assert_eq!(changed_span(&keys(&closed), &keys(&open)), (3, 0, 2));
        sync_by_key(&model, open.clone());
        assert_eq!(model.iter().collect::<Vec<_>>(), open);
        assert_eq!(
            keys(&open).get(2..),
            Some(
                &[
                    "continent:EU".into(),
                    "country:FR".into(),
                    "country:IT".into()
                ][..]
            )
        );
        assert!(open.iter().skip(3).all(|row| row.nested));

        state.toggle_place_group("continent:EU");
        sync_by_key(&model, place_rows(&state));
        assert_eq!(model.iter().collect::<Vec<_>>(), closed);
        assert_eq!(changed_span(&[1, 2, 3], &[0, 1, 2, 3]), (0, 0, 1));
        assert_eq!(changed_span(&[1, 2, 3], &[1, 3]), (1, 1, 0));
        assert_eq!(changed_span::<u8>(&[], &[]), (0, 0, 0));
        Ok(())
    }

    fn store_with(count: usize, preview: (u32, u32)) -> (ImageStore, Vec<ImageMeta>) {
        let mut store = ImageStore::default();
        let metas = (0..count)
            .map(|i| {
                store
                    .insert(LoadedImage {
                        path: format!("{i}.png").into(),
                        width: preview.0 * 2,
                        height: preview.1 * 2,
                        preview: SharedPixelBuffer::<Rgba8Pixel>::new(preview.0, preview.1),
                    })
                    .unwrap()
            })
            .collect();
        (store, metas)
    }

    #[test]
    fn scale_is_canvas_width_and_zero_for_invalid_canvas() {
        assert!(close(pixels_per_unit(Size::new(300.0, 500.0)), 300.0));
        assert_eq!(pixels_per_unit(Size::new(0.0, 100.0)), 0.0);
        assert_eq!(pixels_per_unit(Size::new(-5.0, 100.0)), 0.0);
        assert_eq!(pixels_per_unit(Size::new(f32::NAN, 100.0)), 0.0);
        assert_eq!(pixels_per_unit(Size::new(100.0, f32::INFINITY)), 0.0);
    }

    #[test]
    fn rect_conversion_scales_all_components() {
        let r = rect_to_pixels(Rect::new(0.1, 0.2, 0.5, 0.25), 200.0);
        assert!(
            close(r.x, 20.0) && close(r.y, 40.0) && close(r.width, 100.0) && close(r.height, 50.0)
        );
    }

    #[test]
    fn pixel_to_unit_round_trip() {
        let scale = 360.0;
        let units = pixels_to_units(90.0, scale).unwrap();
        assert!(close(units, 0.25));
        assert!(close(units * scale, 90.0));
    }

    #[test]
    fn pixel_to_unit_rejects_invalid_input() {
        assert_eq!(pixels_to_units(10.0, 0.0), None);
        assert_eq!(pixels_to_units(f32::NAN, 100.0), None);
        assert_eq!(pixels_to_units(f32::INFINITY, 100.0), None);
        assert_eq!(point_to_units(1.0, f32::NAN, 100.0), None);
        assert_eq!(
            point_to_units(50.0, 100.0, 100.0),
            Some(Vec2::new(0.5, 1.0))
        );
    }

    #[test]
    fn focus_is_relative_and_clamped() {
        let rect = Rect::new(0.2, 0.2, 0.4, 0.2);
        let f = focus_in_rect(Vec2::new(0.4, 0.3), rect);
        assert!(close(f.x, 0.5) && close(f.y, 0.5));
        let outside = focus_in_rect(Vec2::new(5.0, -5.0), rect);
        assert_eq!(outside, Vec2::new(1.0, 0.0));
        assert_eq!(
            focus_in_rect(Vec2::new(f32::NAN, 0.0), Rect::new(0.0, 0.0, 0.0, 1.0)),
            Vec2::new(0.5, 0.0)
        );
    }

    #[test]
    fn wheel_zoom_is_symmetric_and_safe() {
        assert!(close(wheel_zoom_factor(0.0), 1.0));
        assert!(wheel_zoom_factor(60.0) > 1.05 && wheel_zoom_factor(60.0) < 1.2);
        assert!(close(
            wheel_zoom_factor(60.0) * wheel_zoom_factor(-60.0),
            1.0
        ));
        assert_eq!(wheel_zoom_factor(f32::NAN), 1.0);
        assert!(wheel_zoom_factor(f32::INFINITY) == 1.0);
        assert!(wheel_zoom_factor(1e9).is_finite());
    }

    #[test]
    fn clip_rounds_to_whole_pixels_inside_the_image() {
        let clip = clip_in_pixels(Rect::new(0.25, 0.5, 0.5, 0.25), (200, 100));
        assert_eq!(
            clip,
            PixelClip {
                x: 50,
                y: 50,
                width: 100,
                height: 25
            }
        );
    }

    #[test]
    fn clip_of_full_crop_is_whole_image() {
        let clip = clip_in_pixels(Rect::new(0.0, 0.0, 1.0, 1.0), (640, 480));
        assert_eq!(
            clip,
            PixelClip {
                x: 0,
                y: 0,
                width: 640,
                height: 480
            }
        );
    }

    #[test]
    fn clip_never_leaves_the_image_or_collapses() {
        let tiny = clip_in_pixels(Rect::new(0.999, 0.999, 0.0001, 0.0), (10, 10));
        assert!(tiny.width >= 1 && tiny.height >= 1);
        assert!(tiny.x + tiny.width <= 10 && tiny.y + tiny.height <= 10);
        let outside = clip_in_pixels(Rect::new(-1.0, 2.0, 5.0, 5.0), (10, 20));
        assert!(outside.x >= 0 && outside.y >= 0);
        assert!(outside.x + outside.width <= 10 && outside.y + outside.height <= 20);
    }

    #[test]
    fn clip_handles_non_finite_crop_and_extreme_images() {
        let nan = clip_in_pixels(Rect::new(f32::NAN, 0.0, 1.0, 1.0), (30, 20));
        assert_eq!(
            nan,
            PixelClip {
                x: 0,
                y: 0,
                width: 30,
                height: 20
            }
        );
        let strip = clip_in_pixels(Rect::new(0.0, 0.0, 0.5, 1.0), (2048, 1));
        assert_eq!(
            strip,
            PixelClip {
                x: 0,
                y: 0,
                width: 1024,
                height: 1
            }
        );
        let empty = clip_in_pixels(Rect::new(0.0, 0.0, 1.0, 1.0), (0, 0));
        assert_eq!((empty.width, empty.height), (1, 1));
    }

    #[test]
    fn handle_is_a_square_centered_on_the_gap_even_without_spacing() {
        let rect = divider_handle_rect(Rect::new(100.0, 10.0, 0.0, 200.0), 48.0);
        assert!(close(rect.width, 48.0) && close(rect.height, 48.0));
        assert!(close(rect.center().x, 100.0) && close(rect.center().y, 110.0));
    }

    #[test]
    fn pick_handle_hits_inside_and_misses_outside() {
        let handles = [(DividerId(0), Rect::new(0.0, 0.0, 48.0, 48.0))];
        assert_eq!(
            pick_handle(&handles, Vec2::new(24.0, 24.0)),
            Some(DividerId(0))
        );
        assert_eq!(
            pick_handle(&handles, Vec2::new(47.0, 1.0)),
            Some(DividerId(0))
        );
        assert_eq!(pick_handle(&handles, Vec2::new(49.0, 24.0)), None);
        assert_eq!(pick_handle(&[], Vec2::new(0.0, 0.0)), None);
    }

    #[test]
    fn overlapping_handles_pick_the_closest_center() {
        let handles = [
            (DividerId(0), Rect::new(0.0, 0.0, 48.0, 48.0)),
            (DividerId(1), Rect::new(30.0, 0.0, 48.0, 48.0)),
        ];
        assert_eq!(
            pick_handle(&handles, Vec2::new(40.0, 24.0)),
            Some(DividerId(1))
        );
        assert_eq!(
            pick_handle(&handles, Vec2::new(35.0, 24.0)),
            Some(DividerId(0))
        );
        assert_eq!(
            pick_handle(&handles, Vec2::new(10.0, 24.0)),
            Some(DividerId(0))
        );
    }

    #[test]
    fn template_previews_cover_the_unit_square_without_overlap() {
        for count in 1..=collage_core::MAX_IMAGES {
            for template in templates_for(count) {
                let rects = template_preview_rects(&template);
                assert_eq!(rects.len(), count);
                for (i, a) in rects.iter().enumerate() {
                    assert!(
                        a.x >= -EPS
                            && a.y >= -EPS
                            && a.right() <= 1.0 + EPS
                            && a.bottom() <= 1.0 + EPS
                    );
                    assert!(a.width > 0.0 && a.height > 0.0);
                    for b in rects.iter().skip(i + 1) {
                        let overlap_x = a.right().min(b.right()) - a.x.max(b.x);
                        let overlap_y = a.bottom().min(b.bottom()) - a.y.max(b.y);
                        assert!(overlap_x <= EPS || overlap_y <= EPS);
                    }
                }
            }
        }
    }

    #[test]
    fn template_previews_of_one_to_nine_are_unchanged() {
        let unit = Rect::new(0.0, 0.0, 1.0, 1.0);
        for count in 1..=9 {
            for template in templates_for(count) {
                let expected: Vec<Rect> = template
                    .layout()
                    .cell_rects(unit, TEMPLATE_PREVIEW_SPACING)
                    .into_iter()
                    .map(|(_, r)| r)
                    .collect();
                // Bit identity: the scale factor is exactly 1.0 up to four cells per line.
                assert_eq!(template_preview_rects(&template), expected);
            }
        }
    }

    #[test]
    fn template_previews_of_dense_grids_use_scaled_spacing() {
        let template = &templates_for(36)[2];
        let rects = template_preview_rects(template);
        let gap = rects[1].x - rects[0].right();
        assert!((gap - 0.03).abs() < 1e-6, "gap {gap}");
        for count in 10..=collage_core::MAX_IMAGES {
            for template in templates_for(count) {
                for r in template_preview_rects(&template) {
                    assert!(r.width >= 0.05 && r.height >= 0.05, "{count}: {r:?}");
                }
            }
        }
    }

    #[test]
    fn cell_views_use_the_effective_corner_radius() {
        let canvas = Size::new(400.0, 400.0);
        let max = collage_core::Style {
            corner_radius: MAX_CORNER_RADIUS,
            ..collage_core::Style::default()
        };
        let (store, metas) = store_with(36, (64, 48));
        let mut dense = Collage::new(&metas, &templates_for(36)[0]).unwrap();
        dense.set_style(max);
        let effective = dense.effective_style().corner_radius;
        assert!(effective < MAX_CORNER_RADIUS);
        let views = cell_views(&dense, &store, canvas, SwapHighlight::default(), false);
        assert_eq!(views.len(), 36);
        for (view, placement) in views.iter().zip(dense.placements()) {
            let rect = rect_to_pixels(placement.rect, 400.0);
            let want = corner_radius_px(effective, rect, 400.0);
            let stored = corner_radius_px(MAX_CORNER_RADIUS, rect, 400.0);
            assert!((view.corner_radius - want).abs() < 1e-4);
            assert!(view.corner_radius < stored);
        }

        let (store, metas) = store_with(9, (64, 48));
        let mut classic = Collage::new(&metas, &templates_for(9)[0]).unwrap();
        classic.set_style(max);
        let views = cell_views(&classic, &store, canvas, SwapHighlight::default(), false);
        for (view, placement) in views.iter().zip(classic.placements()) {
            let rect = rect_to_pixels(placement.rect, 400.0);
            let want = corner_radius_px(MAX_CORNER_RADIUS, rect, 400.0);
            assert!((view.corner_radius - want).abs() < 1e-4);
        }
    }

    fn dense_canvas(aspect: collage_core::AspectRatio) -> Size {
        fit_canvas(Size::new(411.0, 640.0), aspect.size())
    }

    fn dense_collage(
        count: usize,
        template: &Template,
        aspect: collage_core::AspectRatio,
    ) -> Collage {
        let (_, metas) = store_with(count, (64, 48));
        let mut collage = Collage::new(&metas, template).unwrap();
        collage.set_aspect(aspect);
        collage
    }

    #[test]
    fn divider_handles_stay_grabbable_with_many_images() {
        for count in [25, collage_core::MAX_IMAGES] {
            for template in templates_for(count) {
                for aspect in collage_core::AspectRatio::ALL {
                    let collage = dense_collage(count, &template, aspect);
                    let canvas = dense_canvas(aspect);
                    let handles = divider_handles(&collage, canvas, 48.0);
                    assert!(!handles.is_empty());
                    for (id, rect) in &handles {
                        assert_eq!(
                            pick_handle(&handles, rect.center()),
                            Some(*id),
                            "{count} images, {aspect:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cells_keep_free_area_beside_the_handles_at_the_cap() {
        // 25 images in 16:9 leave three cells fully under handles; the owner accepted that (D-07), so only
        // the cap is asserted here.
        let count = collage_core::MAX_IMAGES;
        let template = &templates_for(count)[0];
        for aspect in collage_core::AspectRatio::ALL {
            let collage = dense_collage(count, template, aspect);
            let canvas = dense_canvas(aspect);
            let scale = pixels_per_unit(canvas);
            let handles = divider_handles(&collage, canvas, 48.0);
            let mut worst = 1.0_f32;
            for placement in collage.placements() {
                let rect = rect_to_pixels(placement.rect, scale);
                let (mut total, mut free) = (0_u32, 0_u32);
                let (x0, x1) = (rect.x.round() as i32, rect.right().round() as i32);
                let (y0, y1) = (rect.y.round() as i32, rect.bottom().round() as i32);
                for y in y0..y1 {
                    for x in x0..x1 {
                        total += 1;
                        let centre = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                        if pick_handle(&handles, centre).is_none() {
                            free += 1;
                        }
                    }
                }
                assert!(total > 0);
                worst = worst.min(free as f32 / total as f32);
            }
            println!("free area at {count} images, {aspect:?}: worst cell {worst:.3}");
            assert!(worst >= 0.25, "{aspect:?}: {worst}");
        }
    }

    #[test]
    fn cell_views_match_placements_in_pixels() {
        let (store, metas) = store_with(2, (200, 100));
        let collage = Collage::new(&metas, &templates_for(2)[0]).unwrap();
        let canvas = Size::new(400.0, 400.0);
        let views = cell_views(&collage, &store, canvas, SwapHighlight::default(), false);
        assert_eq!(views.len(), 2);
        let placements = collage.placements();
        for (view, placement) in views.iter().zip(&placements) {
            assert!(close(view.x, placement.rect.x * 400.0));
            assert!(close(view.width, placement.rect.width * 400.0));
            assert!(view.clip_width >= 1 && view.clip_width <= 200);
            assert!(view.clip_height >= 1 && view.clip_height <= 100);
            assert!(!view.swap_source && !view.swap_target);
        }
    }

    #[test]
    fn cell_views_mark_swap_source_and_target() {
        let (store, metas) = store_with(3, (50, 50));
        let collage = Collage::new(&metas, &templates_for(3)[0]).unwrap();
        let highlight = SwapHighlight {
            source: Some(CellId(0)),
            target: Some(CellId(2)),
        };
        let views = cell_views(&collage, &store, Size::new(100.0, 100.0), highlight, false);
        let flags: Vec<(bool, bool)> = views
            .iter()
            .map(|v| (v.swap_source, v.swap_target))
            .collect();
        assert_eq!(flags.len(), 3);
        assert_eq!(flags.iter().filter(|f| f.0).count(), 1);
        assert_eq!(flags.iter().filter(|f| f.1).count(), 1);
    }

    #[test]
    fn cell_views_with_unknown_canvas_have_zero_size_but_valid_clips() {
        let (store, metas) = store_with(1, (10, 10));
        let collage = Collage::new(&metas, &templates_for(1)[0]).unwrap();
        let views = cell_views(
            &collage,
            &store,
            Size::default(),
            SwapHighlight::default(),
            false,
        );
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].width, 0.0);
        assert!(views[0].clip_width >= 1);
    }

    #[test]
    fn cell_views_skip_cells_without_image() {
        let (_, metas) = store_with(2, (10, 10));
        let collage = Collage::new(&metas, &templates_for(2)[0]).unwrap();
        let empty = ImageStore::default();
        assert!(
            cell_views(
                &collage,
                &empty,
                Size::new(100.0, 100.0),
                SwapHighlight::default(),
                false,
            )
            .is_empty()
        );
    }

    #[test]
    fn corner_radius_is_limited_to_half_the_shorter_side() {
        let rect = Rect::new(0.0, 0.0, 100.0, 20.0);
        assert!(close(corner_radius_px(0.1, rect, 100.0), 10.0));
        assert!(close(corner_radius_px(0.01, rect, 100.0), 1.0));
        assert_eq!(corner_radius_px(-1.0, rect, 100.0), 0.0);
    }

    #[test]
    fn divider_views_are_centered_on_the_gap_with_zero_spacing() {
        let (_, metas) = store_with(2, (10, 10));
        let mut collage = Collage::new(&metas, &templates_for(2)[0]).unwrap();
        let mut style = collage.style();
        style.spacing = 0.0;
        collage.set_style(style);
        let views = divider_views(&collage, Size::new(300.0, 300.0));
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].id, 0);
        let handles = divider_handles(&collage, Size::new(300.0, 300.0), 48.0);
        let c = handles[0].1.center();
        assert!(close(c.x, views[0].center_x) && close(c.y, views[0].center_y));
    }

    #[test]
    fn fit_canvas_keeps_the_collage_ratio_inside_the_area() {
        let area = Size::new(300.0, 300.0);
        let square = fit_canvas(area, Size::new(1.0, 1.0));
        assert!(close(square.width, 300.0) && close(square.height, 300.0));
        let wide = fit_canvas(area, Size::new(1.0, 9.0 / 16.0));
        assert!(close(wide.width, 300.0) && close(wide.height, 168.75));
        let tall = fit_canvas(area, Size::new(1.0, 16.0 / 9.0));
        assert!(close(tall.width, 168.75) && close(tall.height, 300.0));
    }

    #[test]
    fn fit_canvas_is_empty_for_invalid_input() {
        let ok = Size::new(1.0, 1.0);
        let area = Size::new(100.0, 100.0);
        assert_eq!(fit_canvas(Size::default(), ok), Size::default());
        assert_eq!(fit_canvas(Size::new(f32::NAN, 5.0), ok), Size::default());
        assert_eq!(fit_canvas(Size::new(-1.0, 5.0), ok), Size::default());
        assert_eq!(fit_canvas(area, Size::new(1.0, 0.0)), Size::default());
        assert_eq!(fit_canvas(area, Size::new(1.0, f32::NAN)), Size::default());
        assert_eq!(
            fit_canvas(area, Size::new(1.0, f32::INFINITY)),
            Size::default()
        );
    }

    fn three_image_editor() -> AppState {
        let mut state = AppState::new();
        let paths: Vec<std::path::PathBuf> = (0..3).map(|i| format!("{i}.png").into()).collect();
        let request = state
            .begin_loading(paths)
            .expect("start screen accepts loading");
        let results = (0..3)
            .map(|i| {
                Ok(LoadedImage {
                    path: format!("{i}.png").into(),
                    width: 128,
                    height: 64,
                    preview: SharedPixelBuffer::<Rgba8Pixel>::new(64, 32),
                })
            })
            .collect();
        state.finish_loading(request, results, 0);
        state.set_canvas_area(300.0, 300.0);
        state.touch_target = 48.0;
        state
    }

    #[test]
    fn gesture_rows_change_only_the_panned_cell() {
        let mut state = three_image_editor();
        let center = state.collage.as_ref().unwrap().placements()[0]
            .rect
            .center();
        let (x, y) = (center.x * 300.0, center.y * 300.0);
        // Zoom into cell 0 first: a fully visible image has no room to pan.
        state.scroll(300.0, x, y);
        let models = Models::new();
        models.fill_gesture_rows(&state);
        let before = models.cell_rows.borrow().clone();
        assert_eq!(before.len(), 3);
        state.press(x, y);
        state.move_to(x + 30.0, y + 30.0);
        assert!(matches!(state.gesture, Gesture::Panning { .. }));
        models.fill_gesture_rows(&state);
        let after = models.cell_rows.borrow().clone();
        assert_eq!(after.len(), 3);
        assert_ne!(before[0], after[0]);
        assert_eq!(before[1], after[1]);
        assert_eq!(before[2], after[2]);
    }

    #[test]
    fn gesture_rows_reuse_their_buffer() {
        let state = three_image_editor();
        let models = Models::new();
        models.fill_gesture_rows(&state);
        let capacity = models.cell_rows.borrow().capacity();
        let ptr = models.cell_rows.borrow().as_ptr();
        models.fill_gesture_rows(&state);
        assert_eq!(models.cell_rows.borrow().capacity(), capacity);
        assert_eq!(models.cell_rows.borrow().as_ptr(), ptr);
    }

    #[test]
    fn gesture_rows_include_dividers_only_while_dragging_a_divider() {
        let mut state = three_image_editor();
        let models = Models::new();
        models.fill_gesture_rows(&state);
        assert!(models.divider_rows.borrow().is_empty());
        assert!(!models.dividers_dirty.get());

        let divider = state.collage.as_ref().unwrap().dividers()[0];
        let c = rect_to_pixels(divider.rect, 300.0).center();
        state.press(c.x, c.y);
        state.move_to(c.x + 12.0, c.y + 12.0);
        assert!(matches!(state.gesture, Gesture::DraggingDivider { .. }));
        models.fill_gesture_rows(&state);
        assert!(!models.divider_rows.borrow().is_empty());
        assert!(models.dividers_dirty.get());
    }

    /// A collage of two images with distinct one-colour previews and the matching store.
    fn coloured_store() -> (ImageStore, Collage) {
        let mut store = ImageStore::default();
        let metas: Vec<ImageMeta> = [(200, 80, 40), (40, 80, 200)]
            .iter()
            .map(|&(r, g, b)| {
                let mut preview = SharedPixelBuffer::<Rgba8Pixel>::new(8, 8);
                for pixel in preview.make_mut_slice() {
                    *pixel = Rgba8Pixel { r, g, b, a: 255 };
                }
                store
                    .insert(LoadedImage {
                        path: "c.png".into(),
                        width: 8,
                        height: 8,
                        preview,
                    })
                    .unwrap()
            })
            .collect();
        let template = templates_for(2).remove(0);
        (store, Collage::new(&metas, &template).unwrap())
    }

    #[test]
    fn filter_cell_views_show_filtered_previews_unless_comparing() {
        let (mut store, collage) = coloured_store();
        let canvas = Size::new(100.0, 100.0);
        let first = collage.cells().first().unwrap().image.id();
        let (id, source) = store.next_to_filter(&[first], 1).unwrap();
        let adjustments = Adjustments {
            saturation: -100,
            ..Adjustments::default()
        };
        let pixels = crate::images::filter_preview(&source, adjustments).unwrap();
        assert!(store.set_filtered(id, 1, Some(slint::Image::from_rgba8(pixels))));

        let shown = cell_views(&collage, &store, canvas, SwapHighlight::default(), false);
        let compared = cell_views(&collage, &store, canvas, SwapHighlight::default(), true);
        let preview = |id| store.get(id).unwrap().preview.clone();
        let ids: Vec<_> = collage.cells().iter().map(|c| c.image.id()).collect();
        assert!(shown[0].image != preview(ids[0]));
        assert!(shown[1].image == preview(ids[1]));
        assert!(compared[0].image == preview(ids[0]));
        assert!(compared[1].image == preview(ids[1]));
    }

    #[test]
    fn filter_slider_views_follow_the_adjustments() {
        let adjustments = Adjustments {
            saturation: -40,
            ..Adjustments::default()
        };
        let views = filter_slider_views(adjustments);
        assert_eq!(views.len(), 9);
        let saturation = FilterSlider::ALL
            .iter()
            .position(|&s| s == FilterSlider::Saturation)
            .unwrap();
        assert_eq!(views[saturation].value, -40.0);
        assert_eq!(views[saturation].minimum, -100.0);
        assert_eq!(views[saturation].maximum, 100.0);
        let fade = FilterSlider::ALL
            .iter()
            .position(|&s| s == FilterSlider::Fade)
            .unwrap();
        assert_eq!(views[fade].minimum, 0.0);
        assert_eq!(views[fade].value, 0.0);
    }

    #[test]
    fn filter_snapshot_reports_sliders_and_active_flag() {
        let models = Models::new();
        let empty = AppState::new();
        let snapshot = models.snapshot(&empty);
        assert_eq!(snapshot.filter_sliders.len(), 9);
        assert!(snapshot.filter_sliders.iter().all(|s| s.value == 0.0));
        assert!(!snapshot.filter_active);

        let mut state = three_image_editor();
        state.set_filter_slider(4, -70.0);
        let snapshot = models.snapshot(&state);
        assert!(snapshot.filter_active);
        assert_eq!(snapshot.filter_sliders[4].value, -70.0);
    }

    #[test]
    fn filter_preset_snapshot_marks_the_active_preset() {
        let models = Models::new();
        let mut state = three_image_editor();
        let sepia = Preset::ALL
            .iter()
            .position(|&p| p == Preset::Sepia)
            .unwrap();
        state.select_filter_preset(i32::try_from(sepia).unwrap());
        let snapshot = models.snapshot(&state);
        assert_eq!(snapshot.preset_thumbs.len(), 8);
        assert_eq!(snapshot.active_preset, i32::try_from(sepia).unwrap());
        state.set_filter_slider(4, 10.0);
        assert_eq!(models.snapshot(&state).active_preset, -1);
    }

    #[test]
    fn filter_intensity_enabled_only_for_presets() {
        let models = Models::new();
        let mut state = three_image_editor();
        assert!(!models.snapshot(&state).filter_intensity_enabled);
        state.select_filter_preset(2);
        state.set_filter_intensity(50.0);
        let snapshot = models.snapshot(&state);
        assert!(snapshot.filter_intensity_enabled);
        assert_eq!(snapshot.filter_intensity, 50.0);
        state.set_filter_slider(4, 10.0);
        assert!(!models.snapshot(&state).filter_intensity_enabled);
    }

    #[test]
    fn filter_thumbnails_reach_the_snapshot() {
        let models = Models::new();
        let mut state = three_image_editor();
        assert!(
            models
                .snapshot(&state)
                .preset_thumbs
                .iter()
                .all(|t| t.size().width == 0)
        );
        let (id, source) = state.images.thumbnail_source().unwrap();
        let thumbs = crate::images::preset_thumbnails(&source).unwrap();
        assert!(state.images.set_preset_thumbnails(id, thumbs));
        let snapshot = models.snapshot(&state);
        assert_eq!(snapshot.preset_thumbs.len(), Preset::ALL.len());
        assert!(snapshot.preset_thumbs.iter().all(|t| t.size().width == 32));
    }

    /// Three-image state shown on the start screen with a retained collage.
    fn start_with_three_images() -> AppState {
        let mut state = three_image_editor();
        state.screen = crate::state::Screen::Start;
        state
    }

    #[test]
    fn selection_view_lists_the_cells_in_order_with_unfiltered_previews() {
        let models = Models::new();
        let mut state = start_with_three_images();
        let ids: Vec<_> = state
            .collage
            .as_ref()
            .unwrap()
            .cells()
            .iter()
            .map(|c| c.image.id())
            .collect();
        state
            .collage
            .as_mut()
            .unwrap()
            .swap(CellId(0), CellId(2))
            .unwrap();
        let swapped: Vec<_> = state
            .collage
            .as_ref()
            .unwrap()
            .cells()
            .iter()
            .map(|c| c.image.id())
            .collect();
        assert_ne!(ids, swapped);
        // An active filter with a finished filtered preview must not leak into the overview.
        state.set_filter_slider(4, -70.0);
        let (id, source) = state.images.next_to_filter(&swapped, 99).unwrap();
        let adjustments = Adjustments {
            saturation: -100,
            ..Adjustments::default()
        };
        let pixels = crate::images::filter_preview(&source, adjustments).unwrap();
        assert!(
            state
                .images
                .set_filtered(id, 99, Some(slint::Image::from_rgba8(pixels)))
        );
        let selection = models.snapshot(&state).selection;
        assert_eq!(selection.len(), 3);
        for (image, id) in selection.iter().zip(&swapped) {
            assert!(*image == state.images.get(*id).unwrap().preview);
        }
    }

    #[test]
    fn selection_view_is_empty_outside_the_start_screen_and_without_a_collage() {
        let models = Models::new();
        assert!(models.snapshot(&AppState::new()).selection.is_empty());
        let mut state = start_with_three_images();
        assert_eq!(models.snapshot(&state).selection.len(), 3);
        state.screen = crate::state::Screen::Editor;
        assert!(models.snapshot(&state).selection.is_empty());
        state.screen = crate::state::Screen::Settings;
        assert!(models.snapshot(&state).selection.is_empty());
    }

    #[test]
    fn selection_view_can_add_images_follows_the_free_slots() {
        let models = Models::new();
        assert!(!models.snapshot(&AppState::new()).can_add_images);
        assert!(models.snapshot(&start_with_three_images()).can_add_images);

        let (store, metas) = store_with(collage_core::MAX_IMAGES, (8, 8));
        let mut full = AppState::new();
        full.collage =
            Some(Collage::new(&metas, &templates_for(collage_core::MAX_IMAGES)[0]).unwrap());
        full.images = store;
        let snapshot = models.snapshot(&full);
        assert!(!snapshot.can_add_images);
        full.screen = crate::state::Screen::Start;
        assert_eq!(
            models.snapshot(&full).selection.len(),
            collage_core::MAX_IMAGES
        );
    }

    fn gallery_with_start_picks(access: GalleryAccess) -> AppState {
        use collage_core::suggest::{Criterion, Date, Suggestion, SuggestionTitle};
        let mut state = AppState::new();
        state.gallery.access = access;
        state.gallery.suggestions = (0..3u64)
            .map(|i| Suggestion {
                criterion: Criterion::SameDay,
                title: SuggestionTitle::Day(
                    Date::new(2026, 12, 12 + u8::try_from(i).unwrap()).unwrap(),
                ),
                photos: vec![i * 10 + 1, i * 10 + 2],
                group_size: 2,
                score: 1.0,
                newest_utc_ms: 0,
            })
            .collect();
        state.gallery.start_cards = [2, 0]
            .iter()
            .filter_map(|index| state.gallery.suggestions.get(*index).cloned())
            .collect();
        state.gallery.refresh_card_keys();
        state
    }

    #[test]
    fn view_scan_status_shows_on_start_and_catalogue_while_scanning() {
        let models = Models::new();
        let mut state = gallery_with_start_picks(GalleryAccess::Granted);
        assert_eq!(models.snapshot(&state).scan_status, "");
        state.gallery.scanning = true;
        for screen in [crate::state::Screen::Start, crate::state::Screen::Catalog] {
            state.screen = screen;
            state.gallery.progress = None;
            assert_eq!(
                models.snapshot(&state).scan_status,
                "Fotos werden analysiert …"
            );
            state.gallery.progress = Some((320, 963));
            assert_eq!(
                models.snapshot(&state).scan_status,
                "Fotos werden analysiert … 320 von 963"
            );
        }
        state.screen = crate::state::Screen::Settings;
        assert_eq!(models.snapshot(&state).scan_status, "");
        state.screen = crate::state::Screen::Start;
        state.settings.gallery.suggestions = false;
        assert_eq!(models.snapshot(&state).scan_status, "");
    }

    #[test]
    fn view_scan_status_counts_the_older_photos_without_locking_reanalyse() {
        let mut state = gallery_with_start_picks(GalleryAccess::Granted);
        state.gallery.pending = Some(crate::gallery::ScanKind::Backlog {
            with_location: false,
        });
        let models = Models::new();
        assert_eq!(models.snapshot(&state).scan_status, "");
        state.gallery.progress = Some((1200, 8397));
        let snapshot = models.snapshot(&state);
        assert_eq!(
            snapshot.scan_status,
            "Ältere Fotos werden geprüft: 1200 von 8397"
        );
        assert!((snapshot.scan_progress - 1200.0 / 8397.0).abs() < 1e-6);
        assert!(snapshot.reanalyse_enabled);
    }

    #[test]
    fn view_reanalyse_needs_consent_and_access_and_locks_while_scanning() {
        let models = Models::new();
        let mut state = gallery_with_start_picks(GalleryAccess::Granted);
        state.screen = crate::state::Screen::Settings;
        assert!(!models.snapshot(&state).reanalyse_visible);
        state.settings.gallery.photos_consent_version = crate::settings::CONSENT_TEXT_VERSION;
        let snapshot = models.snapshot(&state);
        assert!(snapshot.reanalyse_visible && snapshot.reanalyse_enabled);
        state.gallery.scanning = true;
        state.gallery.progress = Some((1, 4));
        let snapshot = models.snapshot(&state);
        assert!(snapshot.reanalyse_visible && !snapshot.reanalyse_enabled);
        assert_eq!(snapshot.scan_status, "Fotos werden analysiert … 1 von 4");
        state.gallery.access = GalleryAccess::Partial;
        assert!(models.snapshot(&state).reanalyse_visible);
        state.gallery.access = GalleryAccess::Denied;
        let snapshot = models.snapshot(&state);
        assert!(!snapshot.reanalyse_visible && snapshot.scan_status.is_empty());
        state.gallery.access = GalleryAccess::Granted;
        state.settings.gallery.suggestions = false;
        assert!(!models.snapshot(&state).reanalyse_visible);
    }

    #[test]
    fn view_scan_status_and_bar_show_on_a_criterion_list_even_while_it_is_empty() {
        use collage_core::suggest::Criterion;
        let models = Models::new();
        let mut state = gallery_with_start_picks(GalleryAccess::Granted);
        state.screen = crate::state::Screen::CatalogCriterion(Criterion::Selfies);
        state.gallery.scanning = true;
        state.gallery.progress = Some((1, 4));
        let snapshot = models.snapshot(&state);
        assert!(snapshot.criterion_suggestions.is_empty() && snapshot.suggestions_scanning);
        assert_eq!(snapshot.scan_status, "Fotos werden analysiert … 1 von 4");
        assert!((snapshot.scan_progress - 0.25).abs() < 1e-6);
        state.gallery.scanning = false;
        let snapshot = models.snapshot(&state);
        assert_eq!(snapshot.scan_status, "");
        assert!(snapshot.scan_progress.abs() < 1e-6);
    }

    #[test]
    fn scan_fraction_stays_between_zero_and_one() {
        for (progress, expected) in [
            (None, 0.0),
            (Some((0, 0)), 0.0),
            (Some((3, 0)), 0.0),
            (Some((0, 8)), 0.0),
            (Some((6, 8)), 0.75),
            (Some((9, 8)), 1.0),
            (Some((u32::MAX, u32::MAX)), 1.0),
        ] {
            assert!(
                (scan_fraction(progress) - expected).abs() < 1e-6,
                "{progress:?}"
            );
        }
    }

    #[test]
    fn view_criterion_cards_drop_the_repeated_criterion_name() {
        use collage_core::suggest::{Criterion, Date, SuggestionTitle};
        let models = Models::new();
        let mut state = gallery_with_start_picks(GalleryAccess::Granted);
        let day = Date::new(2026, 7, 1).unwrap();
        for item in &mut state.gallery.suggestions {
            item.criterion = Criterion::Selfies;
            item.title = SuggestionTitle::Selfies {
                first: day,
                last: day,
            };
        }
        state.gallery.start_cards = state.gallery.suggestions.iter().take(1).cloned().collect();
        state.gallery.refresh_card_keys();
        assert_eq!(
            models.snapshot(&state).start_suggestions[0].title.as_str(),
            "Selfies · Juli 2026"
        );
        state.screen = crate::state::Screen::CatalogCriterion(Criterion::Selfies);
        assert_eq!(
            models.snapshot(&state).criterion_suggestions[0]
                .title
                .as_str(),
            "Juli 2026"
        );
    }

    #[test]
    fn view_start_suggestions_follow_the_start_picks_with_stable_keys() {
        let models = Models::new();
        let mut state = gallery_with_start_picks(GalleryAccess::Granted);
        state
            .gallery
            .previews
            .insert(vec![21, 22], SharedPixelBuffer::<Rgba8Pixel>::new(2, 2));
        let snapshot = models.snapshot(&state);
        assert!(snapshot.suggestions_visible);
        assert!(!snapshot.gallery_card_visible);
        let cards = snapshot.start_suggestions;
        assert_eq!(cards.len(), 2);
        assert_eq!(
            state.gallery.card_keys.photos(cards[0].key),
            Some([21, 22].as_slice())
        );
        assert_eq!(cards[0].title.as_str(), "Montag, 14. Dezember 2026");
        assert_eq!(cards[0].count.as_str(), "2 Bilder");
        assert!(cards[0].ready);
        assert_eq!(
            state.gallery.card_keys.photos(cards[1].key),
            Some([1, 2].as_slice())
        );
        assert!(!cards[1].ready);
    }

    #[test]
    fn view_start_section_shows_the_consent_card_without_access() {
        let models = Models::new();
        let mut state = gallery_with_start_picks(GalleryAccess::DeniedPermanently);
        let snapshot = models.snapshot(&state);
        assert!(snapshot.gallery_card_visible && snapshot.gallery_card_permanent);
        assert!(!snapshot.suggestions_visible);
        assert!(snapshot.start_suggestions.is_empty());
        state.settings.gallery.suggestions = false;
        let snapshot = models.snapshot(&state);
        assert!(!snapshot.gallery_card_visible && !snapshot.suggestions_visible);
    }

    #[test]
    fn view_start_section_flags_partial_access_and_scanning() {
        let models = Models::new();
        let mut state = gallery_with_start_picks(GalleryAccess::Partial);
        state.gallery.scanning = true;
        let snapshot = models.snapshot(&state);
        assert!(snapshot.suggestions_partial && snapshot.suggestions_scanning);
        state.gallery.access = GalleryAccess::Granted;
        state.gallery.scanning = false;
        let snapshot = models.snapshot(&state);
        assert!(!snapshot.suggestions_partial && !snapshot.suggestions_scanning);
    }

    #[test]
    fn view_start_suggestions_are_empty_outside_the_start_screen() {
        let models = Models::new();
        let mut state = gallery_with_start_picks(GalleryAccess::Granted);
        state.screen = crate::state::Screen::Settings;
        let snapshot = models.snapshot(&state);
        assert!(snapshot.start_suggestions.is_empty() && !snapshot.suggestions_visible);
    }

    #[test]
    fn view_start_cards_with_an_unknown_key_are_skipped() {
        let models = Models::new();
        let mut state = gallery_with_start_picks(GalleryAccess::Granted);
        state.gallery.start_cards = vec![
            suggestion_of(Criterion::SameDay, 99, 0),
            state.gallery.suggestions[1].clone(),
        ];
        let cards = models.snapshot(&state).start_suggestions;
        assert_eq!(cards.len(), 1);
        assert_eq!(
            state.gallery.card_keys.photos(cards[0].key),
            Some([11, 12].as_slice())
        );
    }

    fn suggestion_of(
        criterion: Criterion,
        id: u64,
        newest_utc_ms: i64,
    ) -> collage_core::suggest::Suggestion {
        collage_core::suggest::Suggestion {
            criterion,
            title: collage_core::suggest::SuggestionTitle::Favorites,
            photos: vec![id, id + 1],
            group_size: 2,
            score: 1.0,
            newest_utc_ms,
        }
    }

    fn plain_photo(id: u64) -> collage_core::suggest::PhotoInfo {
        collage_core::suggest::PhotoInfo {
            id,
            taken_utc_ms: 0,
            utc_offset_min: 0,
            date_exact: true,
            size: (100, 100),
            gps: None,
            altitude_m: None,
            favorite: false,
            bucket: None,
            front_camera: None,
            faces: None,
            scene: None,
            colors: None,
        }
    }

    fn row(entries: &[CatalogEntry], criterion: Criterion) -> Option<&CatalogEntry> {
        entries.iter().find(|entry| entry.criterion == criterion)
    }

    #[test]
    fn explainer_flags_follow_access_and_permission() {
        use crate::state::Screen as S;
        let facts = |rationale| AccessFacts {
            rationale,
            ..AccessFacts::default()
        };
        let photos = S::Explain(Permission::Photos);
        assert_eq!(
            explainer_flags(photos, GalleryAccess::Unknown, facts(false)),
            (false, false, false)
        );
        assert_eq!(
            explainer_flags(photos, GalleryAccess::Denied, facts(true)),
            (false, true, false)
        );
        assert_eq!(
            explainer_flags(photos, GalleryAccess::DeniedPermanently, facts(false)),
            (false, false, true)
        );
        assert_eq!(
            explainer_flags(
                S::Explain(Permission::Location),
                GalleryAccess::Granted,
                facts(true)
            ),
            (true, false, false)
        );
        assert_eq!(
            explainer_flags(S::Start, GalleryAccess::Denied, facts(true)),
            (false, false, false)
        );
    }

    #[test]
    fn catalog_entries_put_empty_criteria_last_with_reasons() {
        let mut gallery = GalleryState::default();
        gallery.suggestions = vec![
            suggestion_of(Criterion::Favorites, 1, 5),
            suggestion_of(Criterion::SameDay, 10, 6),
            suggestion_of(Criterion::Favorites, 20, 7),
        ];
        let entries = catalog_entries(&gallery, false, &SuggestParams::default());
        assert_eq!(entries.len(), Criterion::ALL.len());
        assert_eq!(entries[0].criterion, Criterion::SameDay);
        assert_eq!((entries[0].count, entries[0].first), (1, Some(1)));
        assert_eq!(entries[1].criterion, Criterion::Favorites);
        assert_eq!((entries[1].count, entries[1].first), (2, Some(0)));
        assert!(entries[..2].iter().all(|e| e.reason.is_none()));
        let empty: Vec<Criterion> = entries[2..].iter().map(|e| e.criterion).collect();
        let mut sorted = empty.clone();
        sorted.sort();
        assert_eq!(empty, sorted, "empty rows keep the K order");
        let place = row(&entries, Criterion::SamePlace);
        assert_eq!(
            place.and_then(|e| e.reason),
            Some("Ortsdaten nicht erlaubt")
        );
        assert!(place.is_some_and(|e| e.location_button));
        let weekend = row(&entries, Criterion::Weekend);
        assert!(weekend.is_some_and(|e| !e.location_button && e.reason.is_some()));
    }

    #[test]
    fn catalog_entries_name_missing_data() {
        let mut gallery = GalleryState::default();
        gallery.photos.insert(1, plain_photo(1));
        let reason = |gallery: &GalleryState, criterion| {
            let entries = catalog_entries(gallery, true, &SuggestParams::default());
            row(&entries, criterion).and_then(|e| e.reason)
        };
        assert_eq!(reason(&gallery, Criterion::Trip), Some("Keine Ortsdaten"));
        assert_eq!(
            reason(&gallery, Criterion::Mountains),
            Some("Keine Motivdaten")
        );
        // Mountains need no location, so the row never asks for it.
        let entries = catalog_entries(&gallery, false, &SuggestParams::default());
        assert!(row(&entries, Criterion::Mountains).is_some_and(|e| !e.location_button));
        assert_eq!(
            reason(&gallery, Criterion::Favorites),
            Some("Keine Favoriten")
        );
        assert_eq!(
            reason(&gallery, Criterion::Selfies),
            Some("Keine Gesichtsdaten")
        );
        assert_eq!(
            reason(&gallery, Criterion::GroupPhotos),
            Some("Keine Gesichtsdaten")
        );
        assert_eq!(
            reason(&gallery, Criterion::Weekend),
            Some("Keine passenden Fotos")
        );
        gallery.scanning = true;
        assert_eq!(reason(&gallery, Criterion::Trip), Some("Wird analysiert …"));
        assert_eq!(
            reason(&gallery, Criterion::Weekend),
            Some("Wird analysiert …")
        );
    }

    #[test]
    fn catalog_entries_count_groups_and_landscapes_separately() {
        let mut gallery = GalleryState::default();
        let mut photo = plain_photo(1);
        photo.faces = Some(collage_core::suggest::FaceInfo {
            count: 1,
            largest_area: 0.3,
        });
        gallery.photos.insert(1, photo);
        let params = SuggestParams::default();
        let entries = catalog_entries(&gallery, true, &params);
        assert_eq!(
            row(&entries, Criterion::GroupPhotos).and_then(|e| e.reason),
            Some("Keine passenden Fotos")
        );
        assert_eq!(
            row(&entries, Criterion::Landscapes).and_then(|e| e.reason),
            Some("Keine Motivdaten")
        );

        gallery.suggestions = vec![
            suggestion_of(Criterion::GroupPhotos, 1, 5),
            suggestion_of(Criterion::GroupPhotos, 3, 6),
            suggestion_of(Criterion::Landscapes, 10, 7),
        ];
        let entries = catalog_entries(&gallery, true, &params);
        assert_eq!(entries.len(), 24);
        assert_eq!(
            row(&entries, Criterion::GroupPhotos).map(|e| e.count),
            Some(2)
        );
        assert_eq!(
            row(&entries, Criterion::Landscapes).map(|e| e.count),
            Some(1)
        );
        assert!(row(&entries, Criterion::Landscapes).is_some_and(|e| e.reason.is_none()));
    }

    #[test]
    fn catalog_entries_skip_hidden_criteria() {
        let gallery = GalleryState::default();
        let params = SuggestParams {
            hidden: vec![Criterion::Selfies],
            ..SuggestParams::default()
        };
        let entries = catalog_entries(&gallery, true, &params);
        assert_eq!(entries.len(), Criterion::ALL.len() - 1);
        assert!(row(&entries, Criterion::Selfies).is_none());
    }

    #[test]
    fn criterion_grid_lists_newest_first() {
        let mut gallery = GalleryState::default();
        gallery.suggestions = vec![
            suggestion_of(Criterion::Event, 1, 10),
            suggestion_of(Criterion::SameDay, 3, 99),
            suggestion_of(Criterion::Event, 5, 30),
            suggestion_of(Criterion::Event, 7, 20),
        ];
        assert_eq!(criterion_rows(&gallery, Criterion::Event), vec![2, 3, 0]);
        assert!(criterion_rows(&gallery, Criterion::Trip).is_empty());
    }

    #[test]
    fn view_catalog_and_criterion_models_follow_the_screen() {
        let models = Models::new();
        let mut state = gallery_with_start_picks(GalleryAccess::Granted);
        state.screen = crate::state::Screen::Catalog;
        let snapshot = models.snapshot(&state);
        assert!(snapshot.catalog_access);
        assert_eq!(snapshot.catalog.len(), Criterion::ALL.len());
        assert_eq!(snapshot.catalog[0].name.as_str(), "Gleicher Tag");
        assert_eq!(snapshot.catalog[0].count.as_str(), "3 Vorschläge");
        assert!(snapshot.catalog[0].enabled);
        assert!(snapshot.criterion_suggestions.is_empty());
        state.screen = crate::state::Screen::CatalogCriterion(Criterion::SameDay);
        let snapshot = models.snapshot(&state);
        assert!(snapshot.catalog.is_empty());
        assert_eq!(snapshot.criterion_title, "Gleicher Tag");
        assert_eq!(snapshot.criterion_suggestions.len(), 3);
        state.gallery.access = GalleryAccess::Denied;
        state.screen = crate::state::Screen::Catalog;
        let snapshot = models.snapshot(&state);
        assert!(!snapshot.catalog_access && snapshot.catalog.is_empty());
    }

    #[test]
    fn view_settings_switches_show_the_persisted_consent() {
        let models = Models::new();
        let mut state = AppState::new();
        state.settings.gallery.location = LocationConsent::Granted;
        state.settings.gallery.suggestions = false;
        let snapshot = models.snapshot(&state);
        assert!(snapshot.location_enabled && !snapshot.suggestions_enabled);
        state.settings.gallery.location = LocationConsent::Declined;
        assert!(!models.snapshot(&state).location_enabled);
    }

    #[test]
    fn view_storage_hint_shows_only_after_a_refusal() {
        let models = Models::new();
        for (suggestions, access, storage, shown) in [
            (true, GalleryAccess::Granted, StorageConsent::Declined, true),
            (true, GalleryAccess::Partial, StorageConsent::Declined, true),
            (
                false,
                GalleryAccess::Granted,
                StorageConsent::Declined,
                false,
            ),
            (true, GalleryAccess::Denied, StorageConsent::Declined, false),
            (true, GalleryAccess::Granted, StorageConsent::Allowed, false),
            (true, GalleryAccess::Granted, StorageConsent::Unasked, false),
        ] {
            let mut state = AppState::new();
            state.settings.gallery.suggestions = suggestions;
            state.settings.gallery.storage = storage;
            state.gallery.access = access;
            assert_eq!(models.snapshot(&state).storage_declined, shown);
        }
    }

    #[test]
    fn catalog_contains_all_motifs() {
        const MOTIFS: [(Criterion, u8, &str); 6] = [
            (Criterion::Beach, 19, "Am Strand"),
            (Criterion::City, 20, "In der Stadt"),
            (Criterion::Water, 21, "Seen & Flüsse"),
            (Criterion::Forest, 22, "Wald & Natur"),
            (Criterion::Animals, 23, "Tiere"),
            (Criterion::Food, 24, "Essen & Getränke"),
        ];
        let params = SuggestParams::default();
        let mut gallery = GalleryState::default();
        gallery.photos.insert(1, plain_photo(1));
        for consented in [false, true] {
            let entries = catalog_entries(&gallery, consented, &params);
            assert_eq!(entries.len(), 24);
            for (criterion, number, name) in MOTIFS {
                assert_eq!(criterion.number(), number);
                assert_eq!(crate::texts::criterion_name(criterion), name);
                let entry = row(&entries, criterion);
                assert!(entry.is_some_and(|e| !e.location_button));
                assert_eq!(entry.and_then(|e| e.reason), Some("Keine Motivdaten"));
            }
        }
        use collage_core::suggest::SceneInfo;
        let mut photo = plain_photo(1);
        photo.scene = SceneInfo::from_scores([0.0; SceneInfo::COUNT]);
        gallery.photos.insert(1, photo);
        let entries = catalog_entries(&gallery, false, &params);
        for (criterion, ..) in MOTIFS {
            assert_eq!(
                row(&entries, criterion).and_then(|e| e.reason),
                Some("Keine passenden Fotos")
            );
        }
        gallery.suggestions = vec![suggestion_of(Criterion::Food, 1, 5)];
        let hidden = SuggestParams {
            hidden: vec![Criterion::Beach],
            ..SuggestParams::default()
        };
        let entries = catalog_entries(&gallery, false, &hidden);
        assert_eq!(entries.len(), 23);
        assert!(row(&entries, Criterion::Beach).is_none());
        assert_eq!(
            entries.first().map(|e| (e.criterion, e.count)),
            Some((Criterion::Food, 1))
        );
        assert_eq!(criterion_rows(&gallery, Criterion::Food), [0]);
    }
}
