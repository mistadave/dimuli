//! The single app state and its transitions.
//!
//! Only the controller owns and mutates an [`AppState`], always in the UI thread. All methods here are plain
//! Rust without any window, so the behavior can be unit-tested.

use collage_core::suggest::{
    Criterion, Date, SuggestParams, SuggestionTitle, fill_start, pick_for_start,
};
use collage_core::{
    Adjustments, AspectRatio, CellId, CellTransform, Collage, CoreError, DividerId, ExportOptions,
    FilterSlider, ImageId, ImageMeta, ImageSource, MAX_IMAGES, Preset, Rgba, Size, Style, Template,
    Vec2, templates_for,
};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use crate::analysis_cache::{AnalysisEntry, LocationEntry};
use crate::analysis_store::StoreEvent;
use crate::gallery::{
    ANALYZE_BATCH, AnalyzeJob, AnalyzeResult, GalleryAccess, GalleryCommand, GalleryState,
    MAX_PREVIEWS, PREVIEW_LONG_EDGE, Permission, PreviewJob, PreviewResult, ScanKind, StoredRights,
    SuggestJob, SuggestResult, classify_access,
};
use crate::images::{ImageStore, LoadedImage, preview_max_edge, previews_over_budget};
use crate::large_preview::LargeCache;
use crate::platform::{AccessFacts, BatchKind, GalleryBatch, MAX_THUMBNAIL_REQUEST};
use crate::settings::{
    AppSettings, CONSENT_TEXT_VERSION, JPEG_QUALITY_PRESETS, LocationConsent, StorageConsent,
};
use crate::texts;
use crate::view::{self, BACKGROUND_PRESETS, SwapHighlight};

mod place_packs;
mod preview;

pub(crate) use place_packs::{PackRequest, PlacePacks};
pub(crate) use preview::Viewer;
#[cfg(test)]
pub(crate) use preview::{PreviewItem, PreviewOrigin};

/// Movement in pixels after which a press becomes a drag instead of a (long) press.
const DRAG_SLOP_PX: f32 = 10.0;
/// Canvas area change (px per axis) above which a running gesture is cancelled (rotation, not rounding).
const CANVAS_RESET_TOLERANCE: f32 = 1.0;

/// Which screen is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Start,
    Editor,
    /// Settings overview; reached from the start screen (gear icon).
    Settings,
    /// Collage and export defaults; reached from the settings screen.
    CollageDefaults,
    /// Info screen with version and open-source licenses; reached from the settings screen.
    About,
    /// Loading and deleting place data; reached from the settings screen.
    PlacePacks,
    /// Catalogue of gallery suggestions.
    Catalog,
    /// Gallery suggestions belonging to one criterion.
    CatalogCriterion(Criterion),
    /// One suggestion large, paged within the list it was opened from.
    Preview,
    /// In-app explanation before a system permission prompt.
    Explain(Permission),
}

/// Severity of a [`Message`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MessageKind {
    Error,
    Notice,
    /// Confirms a finished action; hides itself after a short time.
    Success,
}

/// A message for the user, shown in a dismissible banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    pub(crate) kind: MessageKind,
    pub(crate) text: String,
    /// Unique per shown message, so a timer can hide only the message it was started for.
    pub(crate) seq: u64,
}

/// What the finger or mouse on the canvas is currently doing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Gesture {
    Idle,
    /// Pointer is down; may turn into a pan or (after the long-press time) a swap.
    Pressed {
        cell: Option<CellId>,
        start: (f32, f32),
    },
    /// Dragging the image inside a cell. `origin` is the framing before the pan, so a pinch that starts
    /// with this finger can undo it.
    Panning {
        cell: CellId,
        last: (f32, f32),
        origin: CellTransform,
    },
    /// Long-press picked up `source`; releasing over another cell swaps them.
    Swapping {
        source: CellId,
        target: Option<CellId>,
    },
    /// Dragging a divider by its handle. `grab` is the pointer position minus the divider center (pixels),
    /// so the divider follows the finger exactly and does not drift when the core stops it at a limit.
    DraggingDivider {
        id: DividerId,
        grab: (f32, f32),
    },
    /// Two-finger gesture in progress; single-pointer moves are ignored. `cell` is the zoomed cell, chosen
    /// at the first pinch update and kept for the whole gesture.
    Pinching {
        cell: Option<CellId>,
    },
}

/// Whether the system back gesture was used by the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackOutcome {
    /// The app reacted (dialog opened or closed).
    Handled,
    /// Nothing to go back to: the platform should close the app.
    NotHandled,
}

/// What an export does with the rendered JPEG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportAction {
    /// Store it in the gallery.
    Save,
    /// Open the system share dialog.
    Share,
    /// Store it in the gallery, then share (see [`AppState::save_finished`]).
    SaveAndShare,
}

/// Fingerprint of the last collage stored in the gallery: the exact editor state it was rendered from.
/// Holds a cloned [`Collage`] (ids and numbers, no pixels, no JPEG); the platform remembers the file itself.
#[derive(Debug)]
struct SavedExport {
    collage: Collage,
    options: ExportOptions,
}

/// What follows a finished gallery save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AfterSave {
    /// A plain save (or a late answer): nothing more to do.
    Nothing,
    /// "Save and share" and the save worked: share the gallery file itself (`Platform::share_saved`).
    ShareSavedFile,
    /// "Save and share" and the save failed: share the held bytes through the cache copy (`Platform::share`).
    ShareBytes(Vec<u8>),
}

/// Why the UI is blocked. Input is ignored for every variant; only some show the busy overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Busy {
    /// The system Photo Picker is open. Invisible: the picker covers the screen, and an overlay would only
    /// flash during its slide-in and slide-out animation.
    Picking,
    /// The user picked images and Kotlin copies them (then they are decoded). Invisible at first so a fast
    /// copy does not flash the overlay; [`AppState::reveal_busy`] turns it into [`Busy::CopyingShown`] after a delay.
    Copying,
    /// Like [`Busy::Copying`], but the wait was long enough to show the overlay.
    CopyingShown,
    /// Images are being decoded (the loader runs) while the overlay is still hidden; like [`Busy::Copying`]
    /// it becomes visible ([`Busy::Loading`]) via [`AppState::reveal_busy`].
    Decoding,
    /// Images are being decoded and the overlay is shown.
    Loading,
    /// The collage is being rendered.
    Exporting,
    /// The gallery save runs until the platform answers (`Saved`); a "save and share" then opens the share dialog.
    Saving,
}

impl Busy {
    /// Text shown below the progress indicator.
    pub(crate) fn text(self) -> &'static str {
        match self {
            // Copying and decoding are one continuous wait from the user's view.
            Busy::Picking | Busy::Copying | Busy::CopyingShown | Busy::Decoding | Busy::Loading => {
                texts::LOADING
            }
            Busy::Exporting => texts::EXPORTING,
            Busy::Saving => texts::SAVING,
        }
    }

    /// Whether the busy overlay is shown (input is blocked by the state either way).
    pub(crate) fn is_visible(self) -> bool {
        matches!(
            self,
            Busy::CopyingShown | Busy::Loading | Busy::Exporting | Busy::Saving
        )
    }
}

/// Everything the background thread needs to render the collage; owns its data (no shared state).
#[derive(Debug)]
pub(crate) struct ExportJob {
    pub(crate) action: ExportAction,
    pub(crate) collage: Collage,
    pub(crate) sources: Vec<ImageSource>,
    /// Size and quality from the settings at the moment the export started.
    pub(crate) options: ExportOptions,
}

/// What the filter panel shows as chosen: a preset, or custom slider values after a manual change (D-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilterChoice {
    /// A preset, possibly scaled by the intensity.
    Preset(Preset),
    /// The sliders were moved by hand; the intensity does not apply any more.
    Custom,
}

/// The preset intensity in percent at which a preset is applied when it is chosen.
pub(crate) const FULL_INTENSITY: u8 = 100;

/// Everything a filter thread needs to filter one preview; owns its data (no shared state).
pub(crate) struct FilterJob {
    /// The filter sequence number the job was started for.
    pub(crate) seq: u64,
    pub(crate) image: ImageId,
    /// The unfiltered pixels (shared with the store, which never writes to them).
    pub(crate) source: SharedPixelBuffer<Rgba8Pixel>,
    pub(crate) adjustments: Adjustments,
}

/// What a filter thread reports back.
pub(crate) struct FilterResult {
    pub(crate) seq: u64,
    pub(crate) image: ImageId,
    pub(crate) pixels: Result<SharedPixelBuffer<Rgba8Pixel>, CoreError>,
}

/// Everything the thumbnail thread needs to render the preset thumbnails; owns its data (no shared state).
pub(crate) struct ThumbnailJob {
    pub(crate) image: ImageId,
    /// The unfiltered pixels of the first picked image (shared with the store, which never writes to them).
    pub(crate) source: SharedPixelBuffer<Rgba8Pixel>,
}

/// What the thumbnail thread reports back.
pub(crate) struct ThumbnailResult {
    pub(crate) image: ImageId,
    /// One buffer per preset in the order of `Preset::ALL`.
    pub(crate) thumbs: Result<Vec<SharedPixelBuffer<Rgba8Pixel>>, CoreError>,
}

/// What the colour picker dialog changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorTarget {
    /// The background of the open collage (editor).
    Collage,
    /// The default background for new collages (settings screen).
    Default,
}

/// The paths of one pick that the loader decodes, after the state cut them at the free slots.
/// Handed back to [`AppState::finish_loading`] or [`AppState::loading_failed`], which decide what happens
/// to each path (kept or forgotten).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LoadRequest {
    /// The paths to decode, at most the free slots (all [`MAX_IMAGES`] for a first pick).
    pub(crate) paths: Vec<PathBuf>,
    /// More images were picked than fit; the tail is already forgotten.
    pub(crate) truncated: bool,
    /// Longest preview edge for the decoder, from the total image count after the load (kept plus new).
    pub(crate) max_edge: u32,
    /// Kept images whose previews exceed `max_edge`: decoded again at `max_edge` in the same load, after
    /// `paths` (append only). Never forgotten, whatever happens to the load.
    pub(crate) reload: Vec<(ImageId, PathBuf)>,
}

/// What [`AppState::ingest`] made of the results of one load.
struct Ingested {
    /// The metadata of the images that were stored, in pick order.
    metas: Vec<ImageMeta>,
    unreadable: usize,
    too_large: usize,
}

/// Why the permission explainer is open.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExplainPurpose {
    /// Before asking for a permission or a consent.
    #[default]
    Request,
    /// Access or consent exists already; only storing the results is asked for.
    Storage,
}

/// The title without a place name.
fn base_title(title: &SuggestionTitle) -> &SuggestionTitle {
    match title {
        SuggestionTitle::NamedPlace { original, .. } => original,
        title => title,
    }
}

/// Everything the UI shows.
pub(crate) struct AppState {
    pub(crate) screen: Screen,
    pub(crate) gallery: GalleryState,
    pub(crate) place_packs: PlacePacks,
    explain_return: Screen,
    /// Meaningful only while an explainer is open.
    pub(crate) explain_purpose: ExplainPurpose,
    pub(crate) collage: Option<Collage>,
    pub(crate) images: ImageStore,
    /// `Some` while a background task runs; the overlay then blocks all input.
    pub(crate) busy: Option<Busy>,
    /// Counts [`AppState::pick_copying`] calls, so a late reveal timer of an earlier pick does nothing.
    copy_seq: u64,
    pub(crate) message: Option<Message>,
    /// Sequence number of the last shown message.
    pub(crate) message_seq: u64,
    pub(crate) templates: Vec<Template>,
    pub(crate) template_index: Option<usize>,
    /// Space available for the canvas in logical pixels as reported by the UI; zero until the first layout.
    pub(crate) canvas_area: Size,
    /// Canvas size in logical pixels: the largest size with the collage's aspect that fits `canvas_area`.
    /// Computed here (never by the UI) so the canvas and the cells always change in the same transition.
    pub(crate) canvas: Size,
    /// `false` if the platform has no share sheet; checked before rendering.
    pub(crate) share_supported: bool,
    /// Side of the square divider handles in pixels (the UI theme's touch-target size); set by the controller.
    pub(crate) touch_target: f32,
    /// The "start a new collage?" dialog of the start screen is open.
    pub(crate) confirm_new_collage: bool,
    /// The gallery photos of a suggestion that wait for the "new collage?" confirmation to open.
    pub(crate) pending_open: Option<Vec<u64>>,
    /// The open suggestion preview; also kept while the editor shows the collage made from it.
    pub(crate) viewer: Option<Viewer>,
    pub(crate) large: LargeCache,
    /// The photos of the suggestion that is being opened.
    opening: Option<Vec<u64>>,
    /// The suggestion the retained collage was made from, while it holds exactly those photos.
    collage_source: Option<Vec<u64>>,
    /// The suggestion shown last, so its list can keep it in view.
    pub(crate) last_viewed: Option<Vec<u64>>,
    /// When the finger touched the preview picture.
    swipe_started: Option<Instant>,
    /// The "also save to the gallery?" dialog of the share button is open.
    pub(crate) confirm_share: bool,
    /// The JPEG waiting for the gallery save of a "save and share" to answer; shared afterwards, then dropped.
    pending_share: Option<Vec<u8>>,
    /// Collage and options of the running export; the fingerprint of the JPEG it produces.
    export_stamp: Option<(Collage, ExportOptions)>,
    /// The last collage saved to the gallery; "share" shares that file while the editor state is unchanged.
    saved_export: Option<SavedExport>,
    pub(crate) gesture: Gesture,
    /// User defaults for new collages and exports; an open collage keeps the values it was created with.
    pub(crate) settings: AppSettings,
    /// Settings changed since the last save (slider drags are saved on release or when leaving the screen).
    settings_unsaved: bool,
    /// The colour picker dialog, if open. Its colour is UI-only until the user applies it.
    pub(crate) color_picker: Option<ColorTarget>,
    /// The "Eigene" quality mode is chosen (its slider is shown) although the value may equal a preset.
    /// Set by [`AppState::select_custom_quality`], cleared by a preset and by the reset.
    pub(crate) custom_quality_mode: bool,
    /// Counts adjustment changes; a filtered preview remembers the value it was computed for, like `copy_seq`.
    filter_seq: u64,
    /// A filter thread is running; at most one at a time.
    filter_in_flight: bool,
    /// `filter_seq` when the filter last became neutral; results computed at or before it are stale.
    neutral_seq: u64,
    /// The compare button is held: the cells show the unfiltered previews (D-13).
    pub(crate) comparing: bool,
    /// The chosen preset or `Custom`; every new collage starts at `Original` (D-15, nothing is persisted).
    pub(crate) filter_choice: FilterChoice,
    /// Intensity of the chosen preset in percent (D-07); only meaningful for a preset other than `Original`.
    pub(crate) filter_intensity: u8,
    /// A thumbnail thread is running; at most one at a time.
    thumbnails_in_flight: bool,
    /// The source image whose thumbnail job failed; it is not retried.
    thumbnails_failed: Option<ImageId>,
    /// Paths of picked copies the app no longer uses; the controller hands them to the platform to forget.
    discarded: Vec<PathBuf>,
    /// Commands caused by a back step, for which [`AppState::request_back`] has no return value.
    back_commands: Vec<GalleryCommand>,
}

impl AppState {
    pub(crate) fn new() -> Self {
        Self {
            screen: Screen::Start,
            gallery: GalleryState::default(),
            place_packs: PlacePacks::default(),
            explain_return: Screen::Start,
            explain_purpose: ExplainPurpose::Request,
            collage: None,
            images: ImageStore::default(),
            busy: None,
            copy_seq: 0,
            message: None,
            message_seq: 0,
            templates: Vec::new(),
            template_index: None,
            canvas_area: Size::default(),
            canvas: Size::default(),
            share_supported: true,
            touch_target: 0.0,
            confirm_new_collage: false,
            pending_open: None,
            viewer: None,
            large: LargeCache::default(),
            opening: None,
            collage_source: None,
            last_viewed: None,
            swipe_started: None,
            confirm_share: false,
            pending_share: None,
            export_stamp: None,
            saved_export: None,
            gesture: Gesture::Idle,
            settings: AppSettings::default(),
            settings_unsaved: false,
            color_picker: None,
            custom_quality_mode: false,
            filter_seq: 0,
            filter_in_flight: false,
            neutral_seq: 0,
            comparing: false,
            filter_choice: FilterChoice::Preset(Preset::Original),
            filter_intensity: FULL_INTENSITY,
            thumbnails_in_flight: false,
            thumbnails_failed: None,
            discarded: Vec::new(),
            back_commands: Vec::new(),
        }
    }

    /// Takes the paths the app dropped since the last call (never kept ones), leaving the outbox empty.
    pub(crate) fn take_discarded(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.discarded)
    }

    // --- messages ---

    /// The one place that builds a message; every message gets a new sequence number.
    fn show(&mut self, kind: MessageKind, text: String) {
        self.message_seq = self.message_seq.wrapping_add(1);
        self.message = Some(Message {
            kind,
            text,
            seq: self.message_seq,
        });
    }

    pub(crate) fn show_error(&mut self, text: impl Into<String>) {
        self.show(MessageKind::Error, text.into());
    }

    pub(crate) fn show_restart_notice(&mut self) {
        log::error!("collage lost: the system closed the app while a collage was open");
        self.show_error(texts::RESTARTED);
    }

    pub(crate) fn show_notice(&mut self, text: impl Into<String>) {
        self.show(MessageKind::Notice, text.into());
    }

    pub(crate) fn show_success(&mut self, text: impl Into<String>) {
        self.show(MessageKind::Success, text.into());
    }

    /// Hides the success message with sequence number `seq`. A newer message, an error or a notice stays.
    pub(crate) fn expire_message(&mut self, seq: u64) {
        let expired = self
            .message
            .as_ref()
            .is_some_and(|m| m.kind == MessageKind::Success && m.seq == seq);
        if expired {
            self.message = None;
        }
    }

    /// Sequence number of the current message if it is a success message (the one that auto-hides).
    pub(crate) fn success_seq(&self) -> Option<u64> {
        self.message
            .as_ref()
            .filter(|m| m.kind == MessageKind::Success)
            .map(|m| m.seq)
    }

    /// Result of saving to the gallery: a success message, the platform's message on failure.
    /// Ends a save ([`Busy::Saving`]) and says how to continue a "save and share": the saved gallery file on
    /// success (the held bytes are dropped), the held bytes on failure. A late result in any other state only
    /// shows its message.
    pub(crate) fn save_finished(&mut self, result: Result<(), String>) -> AfterSave {
        let saved = result.is_ok();
        match result {
            Ok(()) => self.show_success(texts::SAVED),
            Err(message) => {
                log::error!("saving failed: {message}");
                self.show_error(message);
            }
        }
        if self.busy != Some(Busy::Saving) {
            return AfterSave::Nothing;
        }
        self.busy = None;
        let share = self.pending_share.take();
        let stamp = self.export_stamp.take();
        // The platform forgets its remembered file on a failed save, so the fingerprint goes too.
        self.saved_export = match stamp {
            Some((collage, options)) if saved => Some(SavedExport { collage, options }),
            _ => None,
        };
        match share {
            Some(_) if saved => AfterSave::ShareSavedFile,
            Some(jpeg) => AfterSave::ShareBytes(jpeg),
            None => AfterSave::Nothing,
        }
    }

    /// The render of a plain "save" is done: blocks input until the gallery save answers, so no second
    /// save or share can start while this answer is outstanding. `false` (nothing changed) unless nothing is busy.
    pub(crate) fn begin_saving(&mut self) -> bool {
        if self.busy.is_some() {
            return false;
        }
        self.busy = Some(Busy::Saving);
        self.pending_share = None;
        true
    }

    /// The render of a "save and share" is done: keeps `jpeg` for the share dialog and blocks input until the
    /// gallery save answers. Returns the bytes for [`Platform::save_to_gallery`](crate::platform::Platform).
    /// `None` (nothing changed) unless nothing is busy, i.e. directly after a successful [`AppState::finish_export`].
    pub(crate) fn begin_saving_for_share(&mut self, jpeg: Vec<u8>) -> Option<Vec<u8>> {
        if self.busy.is_some() {
            return None;
        }
        self.busy = Some(Busy::Saving);
        self.pending_share = Some(jpeg.clone());
        Some(jpeg)
    }

    /// Result of opening the share sheet. Success shows nothing: the sheet itself is the feedback
    /// and Android cannot report whether the user really shared (D-11).
    pub(crate) fn share_finished(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => log::info!("share sheet opened"),
            Err(message) => {
                log::error!("sharing failed: {message}");
                // The saved gallery file may be gone (deleted by the user); the next share asks again
                // and exports a fresh copy instead of failing the same way.
                self.saved_export = None;
                self.show_error(message);
            }
        }
    }

    pub(crate) fn dismiss_message(&mut self) {
        self.message = None;
    }

    /// Logs a core error and tells the user something went wrong.
    fn core_failed(&mut self, action: &str, error: CoreError) {
        log::error!("{action} failed: {error}");
        self.show_error(texts::GENERIC_ERROR);
    }

    // --- loading ---

    /// Marks the picker as opened (invisibly, see [`Busy::Picking`]), so a second tap cannot open another
    /// picker. `false` (nothing changed) unless the start screen is shown, nothing is busy and a slot is
    /// free: without a collage a pick starts a new one, with a retained collage it appends to it.
    pub(crate) fn begin_picking(&mut self) -> bool {
        if self.busy.is_some() || self.screen != Screen::Start || self.remaining_slots() == 0 {
            return false;
        }
        self.busy = Some(Busy::Picking);
        self.opening = None;
        self.message = None;
        true
    }

    /// How many more images fit: [`MAX_IMAGES`] minus the cells of the retained collage.
    pub(crate) fn remaining_slots(&self) -> usize {
        self.collage.as_ref().map_or(MAX_IMAGES, |collage| {
            MAX_IMAGES.saturating_sub(collage.cells().len())
        })
    }

    /// The user picked images and Kotlin starts copying them: switches the invisible picker lock to the
    /// deferred loading state. Returns the sequence number for [`AppState::reveal_busy`], or `None`
    /// (no-op) if the picker was not the current busy state.
    pub(crate) fn pick_copying(&mut self) -> Option<u64> {
        if self.busy != Some(Busy::Picking) {
            return None;
        }
        self.busy = Some(Busy::Copying);
        self.copy_seq = self.copy_seq.wrapping_add(1);
        Some(self.copy_seq)
    }

    /// Shows the loading overlay if copying/loading of pick `seq` is still going on; otherwise does nothing.
    pub(crate) fn reveal_busy(&mut self, seq: u64) {
        if self.copy_seq != seq {
            return;
        }
        match self.busy {
            Some(Busy::Copying) => self.busy = Some(Busy::CopyingShown),
            Some(Busy::Decoding) => self.busy = Some(Busy::Loading),
            _ => {}
        }
    }

    /// The picker was cancelled: releases the lock. Other busy states are left alone.
    pub(crate) fn pick_cancelled(&mut self) {
        if matches!(
            self.busy,
            Some(Busy::Picking | Busy::Copying | Busy::CopyingShown)
        ) {
            self.busy = None;
        }
    }

    /// The picker or the copying failed: releases the lock (if it was the picker's) and shows the error.
    pub(crate) fn pick_failed(&mut self, text: impl Into<String>) {
        if matches!(
            self.busy,
            Some(Busy::Picking | Busy::Copying | Busy::CopyingShown)
        ) {
            self.busy = None;
        }
        self.show_error(text);
    }

    /// Marks loading as started and returns the paths to decode. `None` if loading is already running or the
    /// editor is open; the given paths are then forgotten.
    /// Only possible on the start screen: a late pick result must not wipe an open collage.
    /// Accepted from exactly: no busy state, [`Busy::Picking`], [`Busy::Copying`] and [`Busy::CopyingShown`].
    /// Afterwards the state is [`Busy::Decoding`] (from `Copying`, overlay delay keeps running) or
    /// [`Busy::Loading`] (otherwise), so a second call while the loader runs is refused.
    ///
    /// Two modes. Without a collage (first pick) the list is cut at [`MAX_IMAGES`] (tail forgotten, reported
    /// through `truncated`) and the store is emptied. With a retained collage (append) paths that are
    /// already in the selection are skipped (kept, not forgotten), the list is cut at the free slots and the
    /// store stays; if no path is left the picker lock ends like a cancel and `None` is returned.
    pub(crate) fn begin_loading(&mut self, mut paths: Vec<PathBuf>) -> Option<LoadRequest> {
        let waiting = matches!(
            self.busy,
            None | Some(Busy::Picking | Busy::Copying | Busy::CopyingShown)
        );
        let on_screen = self.screen == Screen::Start || self.opening_from_preview();
        if !waiting || !on_screen {
            self.discarded.append(&mut paths);
            return None;
        }
        let kept = self.collage.as_ref().map(|collage| {
            self.images
                .sources(collage)
                .into_iter()
                .map(|source| source.path)
                .collect::<Vec<_>>()
        });
        if let Some(known) = &kept {
            paths.retain(|path| !known.contains(path));
            if paths.is_empty() {
                // Nothing new: behaves like a cancel; the kept copies stay.
                self.pick_cancelled();
                return None;
            }
        }
        let slots = self.remaining_slots();
        let truncated = paths.len() > slots;
        if truncated {
            self.discarded.extend(paths.split_off(slots));
        }
        if paths.is_empty() {
            // No free slot at all (a late result at the cap).
            self.pick_cancelled();
            self.show_notice(texts::too_many_images(MAX_IMAGES));
            return None;
        }
        self.busy = Some(if self.busy == Some(Busy::Copying) {
            Busy::Decoding
        } else {
            Busy::Loading
        });
        self.message = None;
        let max_edge = preview_max_edge(kept.as_ref().map_or(0, Vec::len) + paths.len());
        let reload = self.collage.as_ref().map_or_else(Vec::new, |collage| {
            let sizes = self.images.preview_sizes(collage);
            let flat: Vec<_> = sizes.iter().map(|(id, size, _)| (*id, *size)).collect();
            let over = previews_over_budget(&flat, max_edge);
            sizes
                .into_iter()
                .filter(|(id, _, _)| over.contains(id))
                .map(|(id, _, path)| (id, path))
                .collect()
        });
        if kept.is_none() {
            self.images.clear();
        }
        Some(LoadRequest {
            paths,
            truncated,
            max_edge,
            reload,
        })
    }

    /// Ends loading without a result (e.g. the loader thread could not start); forgets all paths of `request`.
    /// A retained collage and its images stay.
    pub(crate) fn loading_failed(&mut self, request: LoadRequest) {
        self.discarded.extend(request.paths);
        self.busy = None;
        if self.collage.is_none() {
            self.images.clear();
        }
        self.show_error(texts::GENERIC_ERROR);
    }

    /// Stores the readable results of `request` (in the order of `request.paths`) and forgets the paths of
    /// the others.
    fn ingest(
        &mut self,
        request: &LoadRequest,
        results: Vec<Result<LoadedImage, CoreError>>,
        failed_copies: usize,
    ) -> Ingested {
        let mut ingested = Ingested {
            metas: Vec::new(),
            unreadable: failed_copies,
            too_large: 0,
        };
        let mut paths = request.paths.iter();
        for result in results {
            let path = paths.next();
            let kept = match result {
                Ok(loaded) => match self.images.insert(loaded) {
                    Some(meta) => {
                        ingested.metas.push(meta);
                        true
                    }
                    None => {
                        ingested.unreadable += 1;
                        false
                    }
                },
                Err(CoreError::ImageTooLarge { .. }) => {
                    ingested.too_large += 1;
                    false
                }
                Err(_) => {
                    ingested.unreadable += 1;
                    false
                }
            };
            if !kept {
                self.discarded.extend(path.cloned());
            }
        }
        // Paths without a result (the loader answers once per path, so normally none) are unused too.
        self.discarded.extend(paths.cloned());
        ingested
    }

    /// The error for a load in which no image could be used.
    fn show_nothing_loaded(&mut self, unreadable: usize, too_large: usize) {
        if unreadable == 0 && too_large > 0 {
            self.show_error(texts::images_too_large(too_large));
        } else {
            self.show_error(texts::NO_IMAGES_LOADED);
        }
    }

    /// Builds the collage from the loaded images; unreadable ones are skipped with a notice and their paths
    /// forgotten. `results` come in the order of `request.paths`.
    ///
    /// With a retained collage (append, see [`AppState::begin_loading`]) the new images follow the kept ones
    /// in the rebuilt collage, which keeps aspect, style, filter and framing, and the editor opens. If no
    /// new image could be read, the retained collage stays on the start screen with the error.
    pub(crate) fn finish_loading(
        &mut self,
        request: LoadRequest,
        results: Vec<Result<LoadedImage, CoreError>>,
        failed_copies: usize,
    ) {
        // A result that arrives after the app left the loading state (e.g. a recreated activity) is stale.
        if !matches!(self.busy, Some(Busy::Loading | Busy::Decoding)) {
            log::warn!("late loading result dropped");
            self.discarded.extend(request.paths);
            return;
        }
        self.busy = None;
        let truncated = request.truncated;
        // The results of the reload paths follow those of the new paths.
        let mut results = results;
        let reloaded = results.split_off(request.paths.len().min(results.len()));
        let Ingested {
            metas,
            unreadable,
            too_large,
        } = self.ingest(&request, results, failed_copies);

        if self.collage.is_some() {
            self.finish_appending(&metas, unreadable, too_large, truncated);
            if !metas.is_empty() && self.screen == Screen::Editor {
                self.apply_reloads(&request.reload, reloaded);
            }
            return;
        }

        let templates = templates_for(metas.len());
        let collage = templates
            .first()
            .ok_or(CoreError::NoImages)
            .and_then(|template| Collage::new(&metas, template));
        match collage {
            Ok(mut collage) => {
                collage.set_aspect(self.settings.aspect);
                collage.set_style(self.settings.style());
                log::info!("collage ready: {} images", collage.cells().len());
                self.collage = Some(collage);
                // Only a collage with every photo of the suggestion counts as made from it.
                self.collage_source = self.opening.take().filter(|ids| ids.len() == metas.len());
                self.templates = templates;
                self.template_index = Some(0);
                self.screen = Screen::Editor;
                self.gesture = Gesture::Idle;
                // The new collage starts neutral (D-15); results of an older collage are stale.
                self.neutral_seq = self.filter_seq;
                self.comparing = false;
                self.filter_choice = FilterChoice::Preset(Preset::Original);
                self.filter_intensity = FULL_INTENSITY;
                self.refit_canvas();
                match load_notice(unreadable, too_large, truncated) {
                    Some(text) => self.show_notice(text),
                    None => self.message = None,
                }
            }
            Err(error) => {
                self.images.clear();
                // No collage: every image of the request is unused, including the ones just decoded.
                let unused: Vec<PathBuf> = request
                    .paths
                    .iter()
                    .filter(|path| !self.discarded.contains(path))
                    .cloned()
                    .collect();
                self.discarded.extend(unused);
                if !metas.is_empty() {
                    log::error!("cannot create collage: {error}");
                    self.show_error(texts::GENERIC_ERROR);
                } else {
                    self.show_nothing_loaded(unreadable, too_large);
                }
            }
        }
    }

    /// The append half of [`AppState::finish_loading`]: `new` are the stored new images.
    fn finish_appending(
        &mut self,
        new: &[ImageMeta],
        unreadable: usize,
        too_large: usize,
        truncated: bool,
    ) {
        if new.is_empty() {
            self.show_nothing_loaded(unreadable, too_large);
            return;
        }
        let mut metas = self.kept_metas();
        metas.extend_from_slice(new);
        let total = metas.len();
        match self.rebuild_collage(metas) {
            Ok(()) => {
                self.collage_source = None;
                log::info!("images added: {} new", new.len());
                // Same line as after a first pick, so logs show the resulting count either way.
                log::info!("collage ready: {total} images");
                self.screen = Screen::Editor;
                self.gesture = Gesture::Idle;
                self.comparing = false;
                match load_notice(unreadable, too_large, truncated) {
                    Some(text) => self.show_notice(text),
                    None => self.message = None,
                }
            }
            Err(error) => {
                // The retained collage stays; the new images are not part of it.
                for meta in new {
                    let path = self.images.remove(meta.id());
                    self.discarded.extend(path);
                }
                self.core_failed("add images", error);
            }
        }
    }

    /// Installs the re-decoded previews of a successful add (`reload` and `results` in the same order). A
    /// failed re-decode keeps the old preview. The paths are the kept images' own and never reach the outbox.
    fn apply_reloads(
        &mut self,
        reload: &[(ImageId, PathBuf)],
        results: Vec<Result<LoadedImage, CoreError>>,
    ) {
        let mut replaced = 0_usize;
        for ((id, path), result) in reload.iter().zip(results) {
            match result {
                Ok(loaded) => {
                    if self.images.replace_preview(*id, loaded) {
                        replaced += 1;
                    }
                }
                Err(error) => {
                    log::error!("keeping the old preview of {}: {error}", path.display());
                }
            }
        }
        if replaced > 0 {
            // A filter job started for an old preview would install a copy at the old resolution; every
            // result computed up to here is stale (the new seq stays valid), so the filtered previews are recomputed.
            self.neutral_seq = self.filter_seq;
            self.filter_seq = self.filter_seq.wrapping_add(1);
            log::info!("previews shrunk for the new count: {replaced}");
        }
    }

    /// The images of the collage in cell order (empty without a collage).
    fn kept_metas(&self) -> Vec<ImageMeta> {
        self.collage.as_ref().map_or_else(Vec::new, |collage| {
            collage.cells().iter().map(|cell| cell.image).collect()
        })
    }

    /// Rebuilds the retained collage for `metas` (kept images first, in cell order): the template of
    /// `templates_for(metas.len())` with the current template's name if there is one, else the first; aspect,
    /// style, adjustments and the framing of kept images stay ([`Collage::with_images`]). Nothing changes on
    /// error.
    fn rebuild_collage(&mut self, metas: Vec<ImageMeta>) -> Result<(), CoreError> {
        let collage = self.collage.as_ref().ok_or(CoreError::NoImages)?;
        let templates = templates_for(metas.len());
        let current = self
            .template_index
            .and_then(|index| self.templates.get(index))
            .map(Template::name);
        let index = current
            .and_then(|name| templates.iter().position(|t| t.name() == name))
            .unwrap_or(0);
        let template = templates.get(index).ok_or(CoreError::NoImages)?;
        let rebuilt = collage.with_images(&metas, template)?;
        self.collage = Some(rebuilt);
        self.templates = templates;
        self.template_index = Some(index);
        self.refit_canvas();
        Ok(())
    }

    /// Removes the image at `index` of the cell order (the start screen's overview) from the retained
    /// selection. The collage is rebuilt for the new count with aspect, style, filter and the framing of
    /// the other images kept; the image's cache copy is forgotten. Removing the last image returns to the
    /// empty start screen. Ignored for a bad index, outside the start screen, without a collage, while busy
    /// or with a dialog open.
    pub(crate) fn remove_image(&mut self, index: i32) {
        if !self.can_leave_start_for_collage() {
            return;
        }
        let Some(id) = usize::try_from(index).ok().and_then(|i| {
            self.collage
                .as_ref()
                .and_then(|collage| collage.cells().get(i))
                .map(|cell| cell.image.id())
        }) else {
            return;
        };
        let remaining: Vec<ImageMeta> = self
            .kept_metas()
            .into_iter()
            .filter(|meta| meta.id() != id)
            .collect();
        if remaining.is_empty() {
            self.discard_collage();
            return;
        }
        match self.rebuild_collage(remaining) {
            Ok(()) => {
                self.collage_source = None;
                let path = self.images.remove(id);
                self.discarded.extend(path);
                if self.thumbnails_failed == Some(id) {
                    self.thumbnails_failed = None;
                }
            }
            Err(error) => self.core_failed("remove image", error),
        }
    }

    // --- export ---

    /// The share button: asks whether to save to the gallery as well. Only in the editor while nothing is
    /// busy and no other dialog is open. Without a share dialog on the platform nothing is asked or rendered.
    /// If the current state was already saved to the gallery unchanged, no dialog opens and `true` is returned:
    /// the caller shares the saved gallery file (no new export).
    pub(crate) fn request_share(&mut self) -> bool {
        if self.busy.is_some()
            || self.screen != Screen::Editor
            || self.collage.is_none()
            || self.confirm_new_collage
            || self.confirm_share
            || self.color_picker.is_some()
        {
            return false;
        }
        if !self.share_supported {
            log::error!("sharing is not available on this platform");
            self.show_error(texts::SHARE_UNAVAILABLE);
            return false;
        }
        self.comparing = false;
        self.gesture = Gesture::Idle;
        if self.saved_export_is_current() {
            return true;
        }
        self.confirm_share = true;
        false
    }

    /// The collage and export options are exactly those of the last gallery save.
    fn saved_export_is_current(&self) -> bool {
        self.saved_export.as_ref().is_some_and(|saved| {
            self.collage.as_ref() == Some(&saved.collage)
                && self.settings.export_options() == saved.options
        })
    }

    /// The share dialog was dismissed (outside tap or back): nothing happens.
    pub(crate) fn cancel_share(&mut self) {
        self.confirm_share = false;
    }

    /// The user answered the share dialog: starts the export, which also saves first if `save_too`.
    /// `None` if the dialog was not open or the export must not start.
    pub(crate) fn answer_share(&mut self, save_too: bool) -> Option<ExportJob> {
        if !self.confirm_share {
            return None;
        }
        self.confirm_share = false;
        self.begin_export(if save_too {
            ExportAction::SaveAndShare
        } else {
            ExportAction::Share
        })
    }

    /// Starts an export: only in the editor and when nothing else is running. Returns the data for the
    /// render thread, or `None` if the export must not start. The collage is cloned, so the render does not
    /// depend on what happens in the UI afterwards.
    pub(crate) fn begin_export(&mut self, action: ExportAction) -> Option<ExportJob> {
        if self.busy.is_some() || self.screen != Screen::Editor {
            return None;
        }
        if action != ExportAction::Save && !self.share_supported {
            log::error!("sharing is not available on this platform");
            self.show_error(texts::SHARE_UNAVAILABLE);
            return None;
        }
        let collage = self.collage.clone()?;
        let sources = self.images.sources(&collage);
        let options = self.settings.export_options();
        self.export_stamp = Some((collage.clone(), options));
        self.busy = Some(Busy::Exporting);
        self.message = None;
        self.confirm_new_collage = false;
        self.confirm_share = false;
        self.pending_share = None;
        self.comparing = false;
        // A finger that is still down must not keep editing once the overlay appears.
        self.gesture = Gesture::Idle;
        Some(ExportJob {
            action,
            collage,
            sources,
            options,
        })
    }

    /// Ends the export. On success returns the JPEG for the platform; on failure shows an error for the user.
    /// The busy state ends here, not when the platform answers: saving and sharing report back through
    /// [`PlatformEvent`](crate::platform::PlatformEvent)s and must not block the editor.
    pub(crate) fn finish_export(&mut self, result: Result<Vec<u8>, CoreError>) -> Option<Vec<u8>> {
        // A stale result must neither unblock a different task nor hand an old JPEG to the platform.
        if self.busy != Some(Busy::Exporting) {
            log::warn!("late export result dropped");
            return None;
        }
        self.busy = None;
        match result {
            Ok(jpeg) => Some(jpeg),
            Err(error) => {
                log::error!("export failed: {error}");
                self.show_error(texts::export_error(&error));
                None
            }
        }
    }

    /// The export could not start (e.g. the render thread could not be spawned).
    pub(crate) fn export_failed(&mut self) {
        self.busy = None;
        self.pending_share = None;
        self.export_stamp = None;
        self.show_error(texts::GENERIC_ERROR);
    }

    /// Whether location metadata may be requested and retained right now.
    pub(crate) fn location_allowed(&self) -> bool {
        self.settings.gallery.location == LocationConsent::Granted && self.gallery.facts.location
    }

    /// The single rule for what may be stored.
    pub(crate) fn stored_rights(&self) -> StoredRights {
        let consent = self.settings.gallery;
        let analysis =
            consent.suggestions && self.gallery.access.readable() && consent.storage_allowed();
        StoredRights {
            analysis,
            locations: analysis && self.location_allowed() && consent.location_storage_allowed(),
        }
    }

    /// The command removing everything that must not be stored, if there is anything of that kind.
    fn stored_deletion(&self) -> Option<GalleryCommand> {
        let rights = self.stored_rights();
        (!rights.analysis || !rights.locations).then_some(GalleryCommand::DeleteStored {
            analysis: !rights.analysis,
            locations: !rights.locations,
        })
    }

    /// The command storing the results, if they may be stored and something changed since the last one.
    pub(crate) fn save_command(&mut self) -> Option<GalleryCommand> {
        if !self.stored_rights().analysis || !self.gallery.cache.changed() {
            return None;
        }
        let cache = &mut self.gallery.cache;
        Some(GalleryCommand::SaveStored {
            analysis: std::mem::take(&mut cache.analysis_changed),
            locations: std::mem::take(&mut cache.locations_changed),
        })
    }

    /// Takes over the loaded results, unless the rights or the gallery changed meanwhile.
    pub(crate) fn install_stored(
        &mut self,
        gallery_version: &str,
        analysis: BTreeMap<u64, AnalysisEntry>,
        mut locations: BTreeMap<u64, LocationEntry>,
    ) {
        let rights = self.stored_rights();
        if !rights.analysis
            || self.gallery.cache.gallery_version.as_deref() != Some(gallery_version)
        {
            return;
        }
        if !rights.locations {
            locations.clear();
        }
        self.gallery.cache.install(analysis, locations);
    }

    /// Reports a failed deletion of stored results; other store events need no reaction here.
    pub(crate) fn store_event(&mut self, event: &StoreEvent) {
        // The file is still outdated: the next regular save writes it. Nothing is retried from here.
        if let StoreEvent::SaveFailed { locations } = *event {
            if locations {
                self.gallery.cache.locations_changed = true;
            } else {
                self.gallery.cache.analysis_changed = true;
            }
        }
        if matches!(event, StoreEvent::DeleteFailed { .. }) {
            self.show_error(texts::STORE_DELETE_FAILED);
        }
    }

    /// The first access report of this process. Whatever is not allowed now is deleted, which covers
    /// access revoked while the app was closed and repeats a deletion that failed earlier.
    pub(crate) fn start_gallery(&mut self, facts: AccessFacts) -> Vec<GalleryCommand> {
        let mut commands = self.apply_gallery_access(facts, true);
        commands.extend(self.stored_deletion());
        self.offer_renewal();
        commands
    }

    /// Existing installations answered older texts: shows the current explainer once, without a system
    /// request. It counts as shown only with its answer, so it returns after a restart without one.
    fn offer_renewal(&mut self) {
        let consent = self.settings.gallery;
        if !consent.suggestions || !self.gallery.access.readable() {
            return;
        }
        if consent.photos_consent_version != CONSENT_TEXT_VERSION {
            self.open_storage_explainer(Permission::Photos);
        } else if consent.storage == StorageConsent::Allowed
            && self.location_allowed()
            && consent.location_consent_version != CONSENT_TEXT_VERSION
        {
            self.open_storage_explainer(Permission::Location);
        }
    }

    fn open_storage_explainer(&mut self, permission: Permission) {
        if self.open_explainer(permission) {
            self.explain_purpose = ExplainPurpose::Storage;
        }
    }

    /// Whether the user declined storing and can see what that means (D-25).
    pub(crate) fn storage_declined(&self) -> bool {
        self.settings.gallery.suggestions
            && self.gallery.access.readable()
            && self.settings.gallery.storage == StorageConsent::Declined
    }

    /// "Speicherung erlauben" in the settings (D-28).
    pub(crate) fn allow_storage(&mut self) {
        if self.screen == Screen::Settings && self.storage_declined() {
            self.open_storage_explainer(Permission::Photos);
        }
    }

    fn answer_storage(&mut self, storage: StorageConsent) {
        self.settings.gallery.photos_consent_version = CONSENT_TEXT_VERSION;
        self.settings.gallery.storage = storage;
        self.settings_unsaved = true;
    }

    fn cancel_pending_suggestion(&mut self) {
        if self.pending_open.take().is_some() {
            self.confirm_new_collage = false;
        }
    }

    fn clear_gallery(&mut self) {
        self.gallery.clear();
        self.cancel_pending_suggestion();
    }

    fn drop_gallery_locations(&mut self) {
        self.gallery.drop_locations();
        self.cancel_pending_suggestion();
        self.drop_viewer();
    }

    /// Only place names depend on the packs, so cards and an open preview stay until the new
    /// result replaces the names.
    pub(crate) fn place_packs_changed(&mut self) {
        self.gallery.outdate_suggestions();
    }

    /// Closes the preview: its copied list keeps titles and groups that may come from locations.
    fn drop_viewer(&mut self) {
        let opening = self.opening_from_preview();
        self.close_viewer();
        // The photos still being opened are only accepted on the preview or the start screen.
        if opening {
            self.screen = Screen::Start;
        }
    }

    /// A later access report: like [`AppState::apply_gallery_access`], plus the deletion that a lost
    /// right requires.
    pub(crate) fn gallery_access_changed(&mut self, facts: AccessFacts) -> Vec<GalleryCommand> {
        let was_readable = self.gallery.access.readable();
        let had_location = self.gallery.facts.location;
        let mut commands = self.apply_gallery_access(facts, false);
        let access_lost = was_readable && !self.gallery.access.readable();
        if access_lost || (had_location && !facts.location) {
            commands.extend(self.stored_deletion());
        }
        self.offer_renewal();
        commands
    }

    fn apply_gallery_access(&mut self, facts: AccessFacts, initial: bool) -> Vec<GalleryCommand> {
        self.restart_large();
        // Leaving the app cancels thumbnail requests without an answer; ask again.
        self.gallery.requested_thumbs.clear();
        let previous = self.gallery.access;
        let allowed_before = self.location_allowed();
        let access = classify_access(facts, self.settings.gallery.photos_asked);
        self.gallery.facts = facts;
        self.gallery.access = access;
        let answered = !initial && std::mem::take(&mut self.gallery.awaiting_photo_answer);
        let allowed = self.location_allowed();
        if !allowed && allowed_before {
            self.drop_gallery_locations();
        }
        if !access.readable() {
            if previous.readable()
                || self.gallery.scanning
                || !self.gallery.photos.is_empty()
                || !self.gallery.cache.entries.is_empty()
                || !self.gallery.cache.locations.is_empty()
            {
                self.clear_gallery();
                return vec![GalleryCommand::CancelScan];
            }
            return Vec::new();
        }
        if answered
            && !previous.readable()
            && self.settings.gallery.suggestions
            && self.settings.gallery.location == LocationConsent::Unasked
        {
            self.open_explainer(Permission::Location);
        }
        if !self.settings.gallery.suggestions {
            return Vec::new();
        }

        let readable_scope_changed = previous.readable() && previous != access;
        if readable_scope_changed {
            self.gallery.clear_photos();
            self.cancel_pending_suggestion();
        } else if self.gallery.scanning {
            // The platform stops a scan when the app leaves the foreground without telling us; remember
            // that the app is back, so an incomplete end of this scan restarts it once.
            self.gallery.resume_seen = true;
            // Existing photo-only work can finish while a location request is outstanding.
            if allowed_before
                && !allowed
                && matches!(
                    self.gallery.pending,
                    Some(
                        ScanKind::Scan {
                            with_location: true
                        } | ScanKind::Locations
                    )
                )
            {
                return self.start_gallery_scan();
            }
            return Vec::new();
        } else if !allowed
            && (self.gallery.reading_older_places()
                || self.gallery.pending
                    == Some(ScanKind::Backlog {
                        with_location: true,
                    }))
        {
            // Replacing the pass stops it at the platform.
            return self.start_gallery_scan();
        }
        if !self.gallery.scan_complete || access == GalleryAccess::Partial {
            if access == GalleryAccess::Partial {
                self.gallery.clear_photos();
                self.cancel_pending_suggestion();
            }
            return self.start_gallery_scan();
        }
        if allowed && !self.gallery.locations_read {
            return self.start_location_read();
        }
        if allowed && !self.gallery.older_read {
            if self.gallery.reading_older_places() {
                // Its cancellation may still be on the way; see `finish_older_read`.
                self.gallery.resume_seen = true;
            } else {
                return self.start_older_read();
            }
        }
        if !self.gallery.backlog_read {
            if self.gallery.analysing_older() {
                // Like above.
                self.gallery.resume_seen = true;
            } else if !self.gallery.reading_older_places() {
                return self.start_backlog();
            }
        }
        Vec::new()
    }

    /// Makes the results of the running background analysis visible to the suggestions.
    pub(crate) fn publish_backlog(&mut self) {
        self.gallery.dirty |=
            std::mem::take(&mut self.gallery.backlog_found) && !self.gallery.photos.is_empty();
    }

    pub(crate) fn gallery_batch(&mut self, batch: GalleryBatch) {
        if self.settings.gallery.suggestions && self.gallery.access.readable() {
            let allowed = self.location_allowed();
            // The background pass marks the suggestions once, when it ends.
            let older = batch.kind == BatchKind::Locations && self.gallery.reading_older_places();
            let found = older && allowed && batch.photos.iter().any(|photo| photo.gps.is_some());
            // While the background analysis runs, its results are published at intervals.
            let backlog = batch.kind == BatchKind::Backlog || self.gallery.analysing_older();
            let analysed = batch
                .photos
                .iter()
                .any(|photo| photo.faces.is_some() || photo.scene.is_some());
            self.gallery.merge(batch, allowed);
            if older {
                self.gallery.older_found |= found;
            } else if backlog {
                self.gallery.backlog_found |= analysed;
            } else {
                self.gallery.dirty = true;
            }
        }
    }

    pub(crate) fn begin_suggest(&mut self, today: Date) -> Option<SuggestJob> {
        let gallery = &mut self.gallery;
        if !self.settings.gallery.suggestions
            || !gallery.access.readable()
            || !gallery.dirty
            || gallery.suggest_in_flight
        {
            return None;
        }
        gallery.suggest_in_flight = true;
        gallery.dirty = false;
        Some(SuggestJob {
            seq: gallery.suggest_seq,
            photos: gallery.snapshot(),
            today,
            params: SuggestParams::default(),
            place_packs: None,
        })
    }

    pub(crate) fn finish_suggest(&mut self, result: SuggestResult) -> bool {
        let gallery = &mut self.gallery;
        gallery.suggest_in_flight = false;
        let accepted = result.seq == gallery.suggest_seq
            && gallery.access.readable()
            && self.settings.gallery.suggestions;
        if accepted {
            gallery.suggestions = result.suggestions;
            let count_before = gallery.suggestions.len();
            gallery
                .suggestions
                .retain(|card| card.photos.iter().all(|id| gallery.photos.contains_key(id)));
            if gallery.hold_start() {
                gallery
                    .start_cards
                    .retain(|card| card.photos.iter().all(|id| gallery.photos.contains_key(id)));
                for card in &mut gallery.start_cards {
                    if let Some(new) = gallery.suggestions.iter().find(|new| {
                        new.criterion == card.criterion
                            && new.photos == card.photos
                            && base_title(&new.title) == base_title(&card.title)
                    }) {
                        card.title.clone_from(&new.title);
                    }
                }
                gallery.start_cards = fill_start(
                    &gallery.start_cards,
                    &gallery.suggestions,
                    &SuggestParams::default(),
                );
            } else {
                gallery.holding_start = false;
                // If a photo disappeared while a job ran, the worker indices refer to the old list.
                let start = if gallery.suggestions.len() == count_before {
                    result.start
                } else {
                    pick_for_start(&gallery.suggestions, &SuggestParams::default())
                };
                gallery.start_cards = start
                    .into_iter()
                    .filter_map(|index| gallery.suggestions.get(index).cloned())
                    .collect();
            }
            gallery.card_keys.purge_missing(&gallery.photos);
            gallery.refresh_card_keys();
        }
        let again = gallery.dirty && gallery.access.readable() && self.settings.gallery.suggestions;
        if accepted {
            self.rename_viewer_items();
        }
        again
    }

    /// The open preview keeps its copied list; only place names are taken from the new result.
    fn rename_viewer_items(&mut self) {
        let Some(viewer) = &mut self.viewer else {
            return;
        };
        for item in &mut viewer.items {
            let Some(title) = &mut item.title else {
                continue;
            };
            if let Some(new) = self.gallery.suggestions.iter().find(|new| {
                new.photos == item.photos && base_title(&new.title) == base_title(title)
            }) {
                title.clone_from(&new.title);
            }
        }
    }

    pub(crate) fn suggest_spawn_failed(&mut self) {
        self.gallery.suggest_in_flight = false;
        self.gallery.dirty = true;
    }

    /// Picks up to [`ANALYZE_BATCH`] newest thumbnails that have no colours yet; failed ones are never retried.
    pub(crate) fn begin_analyze(&mut self) -> Option<AnalyzeJob> {
        let gallery = &mut self.gallery;
        if !self.settings.gallery.suggestions
            || !gallery.access.readable()
            || gallery.analyze_in_flight
        {
            return None;
        }
        let mut candidates: Vec<_> = gallery
            .photos
            .values()
            .filter(|photo| photo.colors.is_none() && !gallery.colors_failed.contains(&photo.id))
            .filter(|photo| gallery.thumbnails.contains_key(&photo.id))
            .collect();
        candidates.sort_unstable_by_key(|photo| std::cmp::Reverse((photo.taken_utc_ms, photo.id)));
        let items: Vec<_> = candidates
            .into_iter()
            .take(ANALYZE_BATCH)
            .filter_map(|photo| {
                gallery
                    .thumbnails
                    .get(&photo.id)
                    .map(|path| (photo.id, path.clone()))
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        gallery.analyze_in_flight = true;
        Some(AnalyzeJob {
            seq: gallery.analyze_seq,
            items,
        })
    }

    /// Installs the colours and marks the data dirty; results of an outdated job are dropped.
    pub(crate) fn finish_analyze(&mut self, result: AnalyzeResult) {
        let gallery = &mut self.gallery;
        gallery.analyze_in_flight = false;
        if result.seq != gallery.analyze_seq {
            return;
        }
        for id in result.failed {
            gallery.colors_failed.insert(id);
            gallery.cache.store_colors(id, None);
        }
        for (id, stats) in result.colors {
            if let Some(photo) = gallery.photos.get_mut(&id) {
                photo.colors = Some(stats);
                gallery.cache.store_colors(id, Some(stats));
            }
        }
        // Colours of older photos wait for the next publication, those of the window do not.
        if gallery.analysing_older() && !gallery.holding_start {
            gallery.backlog_found = true;
        } else {
            gallery.dirty = true;
        }
    }

    pub(crate) fn analyze_spawn_failed(&mut self) {
        self.gallery.analyze_in_flight = false;
    }

    /// Photo lists whose previews are wanted: the held start cards, then the current catalogue screen.
    /// Cut at [`MAX_PREVIEWS`].
    fn wanted_suggestions(&self) -> Vec<Vec<u64>> {
        let gallery = &self.gallery;
        let mut wanted: Vec<Vec<u64>> = gallery
            .start_cards
            .iter()
            .map(|item| item.photos.clone())
            .collect();
        let visible: Vec<usize> = match self.screen {
            Screen::CatalogCriterion(criterion) => view::criterion_rows(gallery, criterion),
            Screen::Catalog => Criterion::ALL
                .iter()
                .filter_map(|criterion| {
                    gallery
                        .suggestions
                        .iter()
                        .position(|item| item.criterion == *criterion)
                })
                .collect(),
            _ => Vec::new(),
        };
        for index in visible {
            if let Some(item) = gallery.suggestions.get(index)
                && !wanted.contains(&item.photos)
            {
                wanted.push(item.photos.clone());
            }
        }
        if self.screen == Screen::Preview
            && let Some(viewer) = &self.viewer
        {
            // The shown one and its neighbours first; their small preview stands in for the sharp one.
            let around: Vec<Vec<u64>> = viewer.around().into_iter().map(<[u64]>::to_vec).collect();
            wanted.retain(|ids| !around.contains(ids));
            wanted.splice(0..0, around);
        }
        wanted.truncate(MAX_PREVIEWS);
        wanted
    }

    /// Picks the next mini preview to render: one job at a time, the most visible suggestion first.
    /// Suggestions whose thumbnails are missing are asked for once ([`GalleryCommand::PrepareThumbnails`])
    /// and skipped until they arrive. A changed aspect or style discards all previews, also the running one.
    pub(crate) fn begin_preview(&mut self) -> (Option<PreviewJob>, Vec<GalleryCommand>) {
        let stamp = (self.settings.aspect, self.settings.style());
        if !self.settings.gallery.suggestions || !self.gallery.access.readable() {
            return (None, Vec::new());
        }
        let gallery = &mut self.gallery;
        if gallery.preview_stamp != Some(stamp) {
            gallery.previews.clear();
            gallery.preview_failed.clear();
            gallery.preview_seq = gallery.preview_seq.wrapping_add(1);
            gallery.preview_stamp = Some(stamp);
        }
        if gallery.preview_in_flight {
            return (None, Vec::new());
        }
        let mut missing = Vec::new();
        let mut job = None;
        for ids in self.wanted_suggestions() {
            if self.gallery.previews.contains_key(&ids)
                || self.gallery.preview_failed.contains(&ids)
            {
                continue;
            }
            let sources: Vec<(u64, PathBuf)> = ids
                .iter()
                .filter_map(|id| {
                    self.gallery
                        .thumbnail(*id)
                        .map(|path| (*id, path.to_path_buf()))
                })
                .collect();
            if sources.len() == ids.len() {
                job = Some(PreviewJob {
                    seq: self.gallery.preview_seq,
                    ids,
                    sources,
                    aspect: stamp.0,
                    style: stamp.1,
                    long_edge: PREVIEW_LONG_EDGE,
                });
                break;
            }
            for id in ids {
                // The platform drops the rest of a longer request; they follow with the next call.
                if missing.len() < MAX_THUMBNAIL_REQUEST
                    && self.gallery.thumbnail(id).is_none()
                    && self.gallery.requested_thumbs.insert(id)
                {
                    missing.push(id);
                }
            }
        }
        if job.is_some() {
            self.gallery.preview_in_flight = true;
        }
        let commands = if missing.is_empty() {
            Vec::new()
        } else {
            vec![GalleryCommand::PrepareThumbnails { ids: missing }]
        };
        (job, commands)
    }

    /// Installs a finished preview, or records its failure (no retry). Results of an outdated job (cleared
    /// gallery, changed look) are dropped. Keeps at most [`MAX_PREVIEWS`], never dropping a wanted one.
    pub(crate) fn finish_preview(&mut self, result: PreviewResult) {
        self.gallery.preview_in_flight = false;
        if result.seq != self.gallery.preview_seq {
            return;
        }
        match result.pixels {
            Ok(pixels) => {
                self.gallery.previews.insert(result.ids, pixels);
            }
            Err(_) => {
                // The error names the thumbnail path (with the MediaStore id), so it is not logged.
                log::error!("gallery preview failed");
                self.gallery.preview_failed.insert(result.ids);
            }
        }
        self.trim_previews();
    }

    fn trim_previews(&mut self) {
        let wanted = self.wanted_suggestions();
        let previews = &mut self.gallery.previews;
        while previews.len() > MAX_PREVIEWS {
            let Some(victim) = previews.keys().find(|ids| !wanted.contains(ids)).cloned() else {
                break;
            };
            previews.remove(&victim);
        }
    }

    pub(crate) fn preview_spawn_failed(&mut self) {
        self.gallery.preview_in_flight = false;
    }

    /// Takes over the progress of the running pass. The shown number never falls and never passes the
    /// total; reports of other passes or without a total are ignored.
    pub(crate) fn gallery_progress(&mut self, token: u64, done: u32, total: u32) {
        let gallery = &mut self.gallery;
        if token != gallery.scan_token || gallery.pending.is_none() || total == 0 {
            return;
        }
        let before = gallery.progress.map_or(0, |(done, _)| done);
        gallery.progress = Some((done.max(before).min(total), total));
    }

    /// Ends the scan pass identified by `token`. A done event of an older, cancelled or replaced pass is
    /// ignored. An incomplete pass that saw the app resume meanwhile is started once more (the platform may
    /// have cancelled it on stop); the marker is cleared first, so a failing pass cannot loop.
    pub(crate) fn gallery_scan_done(&mut self, token: u64, complete: bool) -> Vec<GalleryCommand> {
        if token != self.gallery.scan_token {
            return Vec::new();
        }
        let Some(kind) = self.gallery.pending.take() else {
            return Vec::new();
        };
        let mut commands = self.finish_scan(kind, complete);
        commands.extend(self.save_command());
        commands
    }

    fn finish_scan(&mut self, kind: ScanKind, complete: bool) -> Vec<GalleryCommand> {
        match kind {
            ScanKind::OlderLocations => return self.finish_older_read(complete),
            ScanKind::Backlog { .. } => return self.finish_backlog(complete),
            ScanKind::Scan { .. } | ScanKind::Locations => {}
        }
        self.gallery.scanning = false;
        self.gallery.progress = None;
        if !complete {
            self.gallery.holding_start = false;
        }
        // Even if the last batch was already offered while scanning, pick freely once all work ends.
        self.gallery.dirty |= !self.gallery.photos.is_empty();
        let resumed = std::mem::take(&mut self.gallery.resume_seen);
        let allowed = self.location_allowed();
        let can_scan = self.settings.gallery.suggestions && self.gallery.access.readable();
        match kind {
            ScanKind::Scan { with_location } => {
                self.gallery.scan_complete = complete;
                if !complete {
                    return if resumed && can_scan {
                        self.start_gallery_scan()
                    } else {
                        Vec::new()
                    };
                }
                self.gallery.complete_scan();
                // Dropped results must leave the files now; no later batch may follow.
                let mut commands: Vec<_> = self.save_command().into_iter().collect();
                if !allowed {
                    commands.extend(self.start_backlog());
                } else if with_location {
                    self.gallery.locations_read = true;
                    commands.extend(self.start_older_read());
                } else if !self.gallery.locations_read {
                    commands.extend(self.start_location_read());
                }
                return commands;
            }
            ScanKind::Locations => {
                self.gallery.locations_read = complete && allowed;
                if !complete && resumed && can_scan && allowed {
                    return self.start_location_read();
                }
                if complete && allowed {
                    return self.start_older_read();
                }
                // The older photos must not depend on the places.
                if can_scan {
                    return self.start_backlog();
                }
            }
            // Handled above: they must not touch the state of the scan.
            ScanKind::OlderLocations | ScanKind::Backlog { .. } => {}
        }
        Vec::new()
    }

    fn finish_older_read(&mut self, complete: bool) -> Vec<GalleryCommand> {
        let allowed = self.location_allowed();
        let can_scan = self.settings.gallery.suggestions && self.gallery.access.readable();
        let resumed = std::mem::take(&mut self.gallery.resume_seen);
        self.gallery.older_read = complete && allowed;
        if !complete && resumed && can_scan && allowed {
            return self.start_older_read();
        }
        self.gallery.dirty |=
            std::mem::take(&mut self.gallery.older_found) && !self.gallery.photos.is_empty();
        // Also after a failed read: the older photos must not depend on the places. A stopped platform
        // refuses the pass, and the next access report asks again.
        if can_scan {
            self.start_backlog()
        } else {
            Vec::new()
        }
    }

    fn finish_backlog(&mut self, complete: bool) -> Vec<GalleryCommand> {
        let can_scan = self.settings.gallery.suggestions && self.gallery.access.readable();
        let resumed = std::mem::take(&mut self.gallery.resume_seen);
        self.gallery.progress = None;
        self.gallery.backlog_read = complete;
        if !complete && resumed && can_scan {
            return self.start_backlog();
        }
        // A stopped pass publishes nothing: nobody looks, and the next one does. A complete one always
        // picks freely over the whole gallery, also if the last publication already had every result.
        if complete {
            self.gallery.backlog_found = false;
            self.gallery.dirty |= !self.gallery.photos.is_empty();
        }
        Vec::new()
    }

    /// Starts the background analysis of the photos outside the window, behind everything else. Like
    /// [`AppState::start_older_read`] it keeps open thumbnail requests.
    fn start_backlog(&mut self) -> Vec<GalleryCommand> {
        if self.gallery.backlog_read {
            return Vec::new();
        }
        let with_location = self.location_allowed();
        self.gallery.scan_token = self.gallery.scan_token.wrapping_add(1);
        self.gallery.resume_seen = false;
        self.gallery.progress = None;
        self.gallery.pending = Some(ScanKind::Backlog { with_location });
        vec![GalleryCommand::AnalyseOlder {
            token: self.gallery.scan_token,
            with_location,
        }]
    }

    /// Starts the pass over all places. It runs behind the finished scan: unlike `next_scan_token` it keeps
    /// open thumbnail requests, which the platform does not cancel for it.
    fn start_older_read(&mut self) -> Vec<GalleryCommand> {
        self.gallery.scan_token = self.gallery.scan_token.wrapping_add(1);
        self.gallery.resume_seen = false;
        self.gallery.progress = None;
        self.gallery.pending = Some(ScanKind::OlderLocations);
        vec![GalleryCommand::ReadOlderLocations {
            token: self.gallery.scan_token,
        }]
    }

    fn next_scan_token(&mut self) -> u64 {
        self.gallery.scan_token = self.gallery.scan_token.wrapping_add(1);
        self.gallery.resume_seen = false;
        self.gallery.progress = None;
        // A new pass cancels running thumbnail requests without an answer.
        self.gallery.requested_thumbs.clear();
        self.gallery.scan_token
    }

    pub(crate) fn known_photos(&self, with_location: bool) -> Vec<crate::platform::KnownPhoto> {
        self.gallery
            .cache
            .known(with_location, crate::gallery::MAX_GALLERY_PHOTOS)
    }

    pub(crate) fn known_locations(&self) -> Vec<crate::platform::KnownPhoto> {
        self.gallery
            .cache
            .known_locations(crate::gallery::MAX_GALLERY_PHOTOS)
    }

    pub(crate) fn sync_gallery_version(&mut self, version: Option<String>) {
        if self.gallery.cache.sync_version(version) {
            let pending = self.gallery.pending;
            let scanning = self.gallery.scanning;
            let holding = self.gallery.holding_start;
            self.gallery.clear_photos();
            self.gallery.pending = pending;
            self.gallery.scanning = scanning;
            self.gallery.holding_start = holding;
        }
    }

    fn start_gallery_scan(&mut self) -> Vec<GalleryCommand> {
        let with_location = self.location_allowed();
        let token = self.next_scan_token();
        self.gallery.scanning = true;
        self.gallery.holding_start = true;
        self.gallery.scan_complete = false;
        self.gallery.older_read = false;
        self.gallery.backlog_read = false;
        self.gallery.seen.clear();
        self.gallery.pending = Some(ScanKind::Scan { with_location });
        vec![GalleryCommand::Scan {
            token,
            with_location,
        }]
    }

    fn start_location_read(&mut self) -> Vec<GalleryCommand> {
        let token = self.next_scan_token();
        self.gallery.scanning = true;
        self.gallery.holding_start = true;
        self.gallery.pending = Some(ScanKind::Locations);
        vec![GalleryCommand::ReadLocations { token }]
    }

    fn gallery_can_navigate(&self) -> bool {
        self.busy.is_none()
            && !self.confirm_new_collage
            && !self.confirm_share
            && self.color_picker.is_none()
    }

    pub(crate) fn open_catalog(&mut self) -> bool {
        if self.screen != Screen::Start || !self.gallery_can_navigate() {
            return false;
        }
        self.screen = Screen::Catalog;
        true
    }

    pub(crate) fn open_criterion(&mut self, criterion: Criterion) -> bool {
        if self.screen != Screen::Catalog || !self.gallery_can_navigate() {
            return false;
        }
        self.screen = Screen::CatalogCriterion(criterion);
        self.last_viewed = None;
        true
    }

    pub(crate) fn open_explainer(&mut self, permission: Permission) -> bool {
        if !matches!(
            self.screen,
            Screen::Start | Screen::Catalog | Screen::Settings
        ) || !self.gallery_can_navigate()
        {
            return false;
        }
        self.explain_return = self.screen;
        self.explain_purpose = ExplainPurpose::Request;
        self.screen = Screen::Explain(permission);
        true
    }

    pub(crate) fn explainer_continue(&mut self) -> Vec<GalleryCommand> {
        let Screen::Explain(permission) = self.screen else {
            return Vec::new();
        };
        let purpose = self.explain_purpose;
        self.screen = self.explain_return;
        // An explainer opened for another reason never changes a declined storage.
        let stores = purpose == ExplainPurpose::Storage
            || self.settings.gallery.storage != StorageConsent::Declined;
        let mut commands = Vec::new();
        match permission {
            Permission::Photos => {
                if stores {
                    self.answer_storage(StorageConsent::Allowed);
                    self.gallery.cache.mark_changed();
                }
                if purpose == ExplainPurpose::Storage {
                    self.offer_renewal();
                } else {
                    if !self.settings.gallery.photos_asked {
                        self.settings.gallery.photos_asked = true;
                        self.settings_unsaved = true;
                    }
                    self.gallery.awaiting_photo_answer = true;
                    commands.push(if self.gallery.access == GalleryAccess::DeniedPermanently {
                        GalleryCommand::OpenAppSettings
                    } else {
                        GalleryCommand::RequestPhotos
                    });
                }
            }
            Permission::Location => {
                self.set_location_consent(LocationConsent::Granted);
                // Set only when the text shown said that locations are stored.
                if stores {
                    self.settings.gallery.location_consent_version = CONSENT_TEXT_VERSION;
                    self.settings_unsaved = true;
                    self.gallery.cache.mark_changed();
                }
                if purpose == ExplainPurpose::Request {
                    commands.push(GalleryCommand::RequestLocation);
                }
            }
        }
        commands.extend(self.save_command());
        commands
    }

    pub(crate) fn explainer_dismiss(&mut self) -> Vec<GalleryCommand> {
        let Screen::Explain(permission) = self.screen else {
            return Vec::new();
        };
        self.screen = self.explain_return;
        match permission {
            Permission::Photos if self.explain_purpose == ExplainPurpose::Storage => {
                self.answer_storage(StorageConsent::Declined);
                self.stored_deletion().into_iter().collect()
            }
            Permission::Photos => Vec::new(),
            // "Nein danke" means the same as the switch, also for a consent given to the old text.
            Permission::Location => self.set_location_enabled(false),
        }
    }

    /// Takes the commands of the last back step.
    pub(crate) fn take_back_commands(&mut self) -> Vec<GalleryCommand> {
        std::mem::take(&mut self.back_commands)
    }

    pub(crate) fn dismiss_gallery_card(&mut self) -> Vec<GalleryCommand> {
        self.set_suggestions_enabled(false)
    }

    pub(crate) fn set_suggestions_enabled(&mut self, on: bool) -> Vec<GalleryCommand> {
        if self.settings.gallery.suggestions == on {
            return Vec::new();
        }
        self.settings.gallery.suggestions = on;
        self.settings_unsaved = true;
        if !on {
            self.clear_gallery();
            let mut commands = vec![GalleryCommand::CancelScan];
            commands.extend(self.stored_deletion());
            return commands;
        }
        if self.gallery.access.readable() {
            let commands = self.start_gallery_scan();
            self.offer_renewal();
            return commands;
        }
        Vec::new()
    }

    pub(crate) fn set_location_enabled(&mut self, on: bool) -> Vec<GalleryCommand> {
        if on {
            if !self.location_allowed() {
                self.open_explainer(Permission::Location);
            }
            return Vec::new();
        }
        let was_allowed = self.location_allowed();
        // Refusing what was never active must not take suggestions away; in doubt they are dropped.
        let may_hold_locations = self.settings.gallery.location == LocationConsent::Granted
            || self.gallery.holds_location_data();
        self.set_location_consent(LocationConsent::Declined);
        if may_hold_locations {
            self.drop_gallery_locations();
        }
        let mut commands =
            if was_allowed && self.settings.gallery.suggestions && self.gallery.access.readable() {
                // Replacing the scan halts any in-flight location or preview reads at the platform.
                self.start_gallery_scan()
            } else {
                Vec::new()
            };
        commands.extend(self.stored_deletion());
        commands
    }

    /// Whether the settings offer to analyse all photos again: suggestions are on, the photo explainer
    /// was answered and the photos are readable.
    pub(crate) fn can_reanalyse(&self) -> bool {
        self.settings.gallery.suggestions
            && self.settings.gallery.photos_consent_version == CONSENT_TEXT_VERSION
            && self.gallery.access.readable()
    }

    /// "Fotos neu analysieren": drops every result, in memory and stored, and scans from scratch. Ignored
    /// while a scan runs, so repeated taps do nothing. Settings and consents stay as they are.
    pub(crate) fn reanalyse_photos(&mut self) -> Vec<GalleryCommand> {
        if self.screen != Screen::Settings
            || !self.gallery_can_navigate()
            || !self.can_reanalyse()
            || self.gallery.scanning
        {
            return Vec::new();
        }
        self.clear_gallery();
        // The deletion also covers results that may not be stored (any more).
        let mut commands = vec![
            GalleryCommand::CancelScan,
            GalleryCommand::DeleteStored {
                analysis: true,
                locations: true,
            },
        ];
        commands.extend(self.start_gallery_scan());
        commands
    }

    fn set_location_consent(&mut self, consent: LocationConsent) {
        if self.settings.gallery.location != consent {
            self.settings.gallery.location = consent;
            self.settings_unsaved = true;
        }
    }

    pub(crate) fn open_permission_settings(&mut self) -> Vec<GalleryCommand> {
        if self.screen == Screen::Settings && self.gallery_can_navigate() {
            vec![GalleryCommand::OpenAppSettings]
        } else {
            Vec::new()
        }
    }

    // --- navigation ---

    /// Opens the settings screen. Only from the start screen while nothing is busy; `false` (nothing changed)
    /// otherwise.
    pub(crate) fn open_settings(&mut self) -> bool {
        if self.busy.is_some() || self.screen != Screen::Start {
            return false;
        }
        self.screen = Screen::Settings;
        true
    }

    /// Opens the info screen. Only from the settings screen while nothing is busy; `false` (nothing changed)
    /// otherwise.
    pub(crate) fn open_about(&mut self) -> bool {
        if self.busy.is_some() || self.screen != Screen::Settings {
            return false;
        }
        self.screen = Screen::About;
        true
    }

    /// Opens the collage and export defaults. Only from the settings screen while nothing is busy; `false`
    /// (nothing changed) otherwise.
    pub(crate) fn open_collage_defaults(&mut self) -> bool {
        if self.busy.is_some() || self.screen != Screen::Settings {
            return false;
        }
        self.screen = Screen::CollageDefaults;
        true
    }

    /// The back button or system back gesture: closes the open dialog, returns from a sub screen of the
    /// settings to the settings and from there to the start screen. In the editor it returns to the start screen and keeps
    /// everything (collage, images, filter, cache copies); nothing is discarded and no dialog opens.
    /// On the start screen (also while loading) there is nothing to go back to.
    /// While exporting, back is swallowed: neither the app closes nor the editor is left mid-render.
    pub(crate) fn request_back(&mut self) -> BackOutcome {
        if matches!(self.busy, Some(Busy::Exporting | Busy::Saving)) {
            BackOutcome::Handled
        } else if self.confirm_share {
            self.confirm_share = false;
            BackOutcome::Handled
        } else if self.confirm_new_collage {
            self.cancel_new_collage();
            BackOutcome::Handled
        } else if self.color_picker.take().is_some() {
            // Back cancels the dialog instead of leaving the screen behind it.
            BackOutcome::Handled
        } else if self.screen == Screen::Preview {
            // While the photos open, back waits: their answer needs the preview.
            if self.busy.is_none() {
                self.close_viewer();
            }
            BackOutcome::Handled
        } else if self.screen == Screen::PlacePacks && self.place_packs.question.is_some() {
            self.cancel_place_question();
            BackOutcome::Handled
        } else if matches!(
            self.screen,
            Screen::About | Screen::PlacePacks | Screen::CollageDefaults
        ) {
            // A running place data action goes on.
            self.screen = Screen::Settings;
            BackOutcome::Handled
        } else if self.screen == Screen::Settings {
            self.screen = Screen::Start;
            BackOutcome::Handled
        } else if matches!(self.screen, Screen::Explain(_)) {
            self.back_commands = self.explainer_dismiss();
            BackOutcome::Handled
        } else if matches!(self.screen, Screen::CatalogCriterion(_)) {
            self.screen = Screen::Catalog;
            BackOutcome::Handled
        } else if self.screen == Screen::Catalog {
            self.screen = Screen::Start;
            BackOutcome::Handled
        } else if self.screen == Screen::Editor {
            self.screen = if self.viewer.is_some() {
                Screen::Preview
            } else {
                Screen::Start
            };
            self.gesture = Gesture::Idle;
            self.comparing = false;
            self.message = None;
            BackOutcome::Handled
        } else {
            BackOutcome::NotHandled
        }
    }

    /// Whether a collage exists (also while the start screen is shown); drives the lifecycle flag for Kotlin.
    pub(crate) fn collage_open(&self) -> bool {
        self.collage.is_some()
    }

    /// Guards shared by the start-screen actions on a retained collage.
    fn can_leave_start_for_collage(&self) -> bool {
        self.screen == Screen::Start
            && self.collage.is_some()
            && self.busy.is_none()
            && !self.confirm_new_collage
            && !self.confirm_share
            && self.color_picker.is_none()
    }

    /// "Neue Collage" on the start screen: opens the confirmation. `false` (nothing changed) without a
    /// retained collage, outside the start screen, while busy or with another dialog open.
    pub(crate) fn request_new_collage(&mut self) -> bool {
        if !self.can_leave_start_for_collage() {
            return false;
        }
        self.confirm_new_collage = true;
        true
    }

    /// "Collage bearbeiten": returns to the unchanged editor. Same guards as [`AppState::request_new_collage`].
    pub(crate) fn resume_editing(&mut self) -> bool {
        if !self.can_leave_start_for_collage() {
            return false;
        }
        self.screen = Screen::Editor;
        true
    }

    /// The user declined to start a new collage; everything stays.
    pub(crate) fn cancel_new_collage(&mut self) {
        self.confirm_new_collage = false;
        self.pending_open = None;
    }

    /// Discards the collage and every selected image and shows the empty start screen.
    /// Does nothing unless the confirm dialog is open, so a late tap cannot discard without asking.
    /// If the dialog was opened by the suggestion preview, that suggestion opens now (see
    /// [`AppState::edit_preview`]) and the platform command is returned.
    pub(crate) fn confirm_new_collage(&mut self) -> Vec<GalleryCommand> {
        if !self.confirm_new_collage {
            return Vec::new();
        }
        let pending = self.pending_open.take();
        if pending.as_ref().is_some_and(|ids| {
            !self.settings.gallery.suggestions
                || !self.gallery.access.readable()
                || ids.iter().any(|id| !self.gallery.photos.contains_key(id))
        }) {
            self.confirm_new_collage = false;
            return Vec::new();
        }
        self.discard_collage();
        pending.map_or_else(Vec::new, |ids| self.start_open(ids))
    }

    /// The start of a suggestion open: like a started pick, but the platform gets the gallery ids.
    fn start_open(&mut self, ids: Vec<u64>) -> Vec<GalleryCommand> {
        self.screen = if self.viewer.is_some() {
            Screen::Preview
        } else {
            Screen::Start
        };
        self.busy = Some(Busy::Picking);
        self.message = None;
        self.opening = Some(ids.clone());
        vec![GalleryCommand::OpenPhotos { ids }]
    }

    /// The body of [`AppState::confirm_new_collage`]; also the end of removing the last image.
    fn discard_collage(&mut self) {
        self.confirm_new_collage = false;
        self.pending_open = None;
        self.confirm_share = false;
        self.pending_share = None;
        self.export_stamp = None;
        self.saved_export = None;
        self.screen = Screen::Start;
        // Collect the paths while the store still knows them; the copies are not used any more.
        if let Some(collage) = &self.collage {
            let paths = self.images.sources(collage).into_iter().map(|s| s.path);
            self.discarded.extend(paths);
        }
        self.collage = None;
        self.collage_source = None;
        self.opening = None;
        self.templates.clear();
        self.template_index = None;
        self.images.clear();
        self.gesture = Gesture::Idle;
        // A running filter job reports back later; its result is dropped (no collage, unknown image).
        self.neutral_seq = self.filter_seq;
        self.comparing = false;
        self.filter_choice = FilterChoice::Preset(Preset::Original);
        self.filter_intensity = FULL_INTENSITY;
        // Messages refer to the discarded collage.
        self.message = None;
        self.refit_canvas();
    }

    /// Stores the space the UI offers for the canvas (invalid values are ignored) and refits the canvas.
    pub(crate) fn set_canvas_area(&mut self, width: f32, height: f32) {
        if width.is_finite() && height.is_finite() && width >= 0.0 && height >= 0.0 {
            // A rotation recreates the canvas and its touch area, which may never deliver up/cancel to a
            // running gesture; drop it (and its highlight). Sub-pixel relayouts must not cancel a gesture.
            let changed = (width - self.canvas_area.width).abs() > CANVAS_RESET_TOLERANCE
                || (height - self.canvas_area.height).abs() > CANVAS_RESET_TOLERANCE;
            if changed {
                self.gesture = Gesture::Idle;
            }
            self.canvas_area = Size::new(width, height);
            self.refit_canvas();
        }
    }

    /// Recomputes the canvas size from the available area and the collage's aspect.
    fn refit_canvas(&mut self) {
        let collage_size = self
            .collage
            .as_ref()
            .map_or(Size::new(1.0, 1.0), Collage::size);
        self.canvas = view::fit_canvas(self.canvas_area, collage_size);
    }

    // --- gestures ---

    // Every edit entry point below starts with `if self.busy.is_some() { return; }`: while a background task
    // runs, the overlay blocks the touches, but the state must not depend on that alone (wheel, late timers).

    fn scale(&self) -> f32 {
        view::pixels_per_unit(self.canvas)
    }

    /// The cell under a canvas pixel position.
    fn cell_at_pixels(&self, x: f32, y: f32) -> Option<CellId> {
        let point = view::point_to_units(x, y, self.scale())?;
        self.collage.as_ref()?.cell_at(point)
    }

    /// Cells to highlight for the current gesture.
    pub(crate) fn swap_highlight(&self) -> SwapHighlight {
        match self.gesture {
            Gesture::Swapping { source, target } => SwapHighlight {
                source: Some(source),
                target,
            },
            _ => SwapHighlight::default(),
        }
    }

    /// The divider whose handle is under a canvas pixel position.
    fn divider_at_pixels(&self, x: f32, y: f32) -> Option<DividerId> {
        let collage = self.collage.as_ref()?;
        let handles = view::divider_handles(collage, self.canvas, self.touch_target);
        view::pick_handle(&handles, Vec2::new(x, y))
    }

    /// Center of a divider in canvas pixels.
    fn divider_center_pixels(&self, id: DividerId) -> Option<(f32, f32)> {
        let divider = self
            .collage
            .as_ref()?
            .dividers()
            .into_iter()
            .find(|d| d.id == id)?;
        let center = view::rect_to_pixels(divider.rect, self.scale()).center();
        Some((center.x, center.y))
    }

    /// Current framing of a cell.
    fn cell_transform(&self, cell: CellId) -> Option<CellTransform> {
        let index = usize::try_from(cell.0).ok()?;
        Some(self.collage.as_ref()?.cells().get(index)?.transform)
    }

    pub(crate) fn press(&mut self, x: f32, y: f32) {
        if self.busy.is_some() {
            return;
        }
        // Handles take precedence over the cells below them.
        if let Some(id) = self.divider_at_pixels(x, y) {
            let (cx, cy) = self.divider_center_pixels(id).unwrap_or((x, y));
            self.gesture = Gesture::DraggingDivider {
                id,
                grab: (x - cx, y - cy),
            };
            return;
        }
        self.gesture = Gesture::Pressed {
            cell: self.cell_at_pixels(x, y),
            start: (x, y),
        };
    }

    pub(crate) fn move_to(&mut self, x: f32, y: f32) {
        if self.busy.is_some() {
            return;
        }
        match self.gesture {
            Gesture::Pressed {
                cell: Some(cell),
                start,
            } if distance(start, (x, y)) > DRAG_SLOP_PX => {
                if let Some(origin) = self.cell_transform(cell) {
                    self.pan(cell, origin, start, (x, y));
                }
            }
            Gesture::Panning { cell, last, origin } => self.pan(cell, origin, last, (x, y)),
            Gesture::DraggingDivider { id, grab } => {
                // Move the divider center to where the finger wants it, measured from its current position.
                if let Some((cx, cy)) = self.divider_center_pixels(id) {
                    self.drag_divider(id, (x - grab.0 - cx, y - grab.1 - cy));
                }
            }
            Gesture::Swapping { source, .. } => {
                let target = self.cell_at_pixels(x, y).filter(|&c| c != source);
                self.gesture = Gesture::Swapping { source, target };
            }
            _ => {}
        }
    }

    /// Moves the image in `cell` by the pointer movement `from -> to` and remembers `to` as the last position.
    fn pan(&mut self, cell: CellId, origin: CellTransform, from: (f32, f32), to: (f32, f32)) {
        self.gesture = Gesture::Panning {
            cell,
            last: to,
            origin,
        };
        let scale = self.scale();
        let (Some(dx), Some(dy)) = (
            view::pixels_to_units(to.0 - from.0, scale),
            view::pixels_to_units(to.1 - from.1, scale),
        ) else {
            return;
        };
        let Some(collage) = self.collage.as_mut() else {
            return;
        };
        if let Err(error) = collage.pan(cell, Vec2::new(dx, dy)) {
            self.core_failed("pan", error);
        }
    }

    /// The long-press timer fired: picks up the pressed cell unless the pointer already moved.
    pub(crate) fn long_press(&mut self) {
        if self.busy.is_some() {
            return;
        }
        if let Gesture::Pressed {
            cell: Some(source), ..
        } = self.gesture
        {
            self.gesture = Gesture::Swapping {
                source,
                target: None,
            };
        }
    }

    pub(crate) fn release(&mut self, x: f32, y: f32) {
        if self.busy.is_some() {
            return;
        }
        let gesture = std::mem::replace(&mut self.gesture, Gesture::Idle);
        if let Gesture::Swapping { source, .. } = gesture {
            // Releasing outside every cell cancels the swap (no fallback to the last hover target).
            if let Some(target) = self.cell_at_pixels(x, y).filter(|&t| t != source) {
                self.swap(source, target);
            }
        }
    }

    pub(crate) fn cancel_gesture(&mut self) {
        self.gesture = Gesture::Idle;
    }

    fn swap(&mut self, a: CellId, b: CellId) {
        let Some(collage) = self.collage.as_mut() else {
            return;
        };
        if let Err(error) = collage.swap(a, b) {
            self.core_failed("swap", error);
        }
    }

    /// Mouse wheel: zooms the cell under the pointer. `delta` is the vertical scroll in pixels.
    pub(crate) fn scroll(&mut self, delta: f32, x: f32, y: f32) {
        if self.busy.is_some() {
            return;
        }
        if let Some(cell) = self.cell_at_pixels(x, y) {
            self.zoom_cell(cell, view::wheel_zoom_factor(delta), x, y);
        }
    }

    /// A second finger came down. If the first finger already started a pan, that pan is undone: the user
    /// meant to zoom, not to move the image.
    pub(crate) fn pinch_started(&mut self) {
        if self.busy.is_some() {
            return;
        }
        if let Gesture::Panning { cell, origin, .. } = self.gesture
            && let Some(collage) = self.collage.as_mut()
            && let Err(error) = collage.set_transform(cell, origin)
        {
            self.core_failed("undo pan", error);
        }
        self.gesture = Gesture::Pinching { cell: None };
    }

    /// Pinch: zooms by the relative `scale` the cell that was under the gesture center at the first update.
    /// The center may later drift into another cell or a gap; the zoomed cell stays the same.
    pub(crate) fn pinch(&mut self, scale: f32, x: f32, y: f32) {
        if self.busy.is_some() {
            return;
        }
        let Gesture::Pinching { cell } = self.gesture else {
            return;
        };
        let Some(cell) = cell.or_else(|| self.cell_at_pixels(x, y)) else {
            return;
        };
        self.gesture = Gesture::Pinching { cell: Some(cell) };
        self.zoom_cell(cell, scale, x, y);
    }

    /// Zooms `cell` by `factor`, keeping the image point under the canvas pixel position fixed (clamped to
    /// the cell if the position lies outside it).
    fn zoom_cell(&mut self, cell: CellId, factor: f32, x: f32, y: f32) {
        let Some(point) = view::point_to_units(x, y, self.scale()) else {
            return;
        };
        let Some(collage) = self.collage.as_mut() else {
            return;
        };
        let Some(placement) = collage.placements().into_iter().find(|p| p.cell == cell) else {
            return;
        };
        let focus = view::focus_in_rect(point, placement.rect);
        if let Err(error) = collage.zoom(placement.cell, factor, focus) {
            self.core_failed("zoom", error);
        }
    }

    /// Moves a divider by a pointer movement in pixels.
    fn drag_divider(&mut self, id: DividerId, delta: (f32, f32)) {
        let scale = self.scale();
        let (Some(dx), Some(dy)) = (
            view::pixels_to_units(delta.0, scale),
            view::pixels_to_units(delta.1, scale),
        ) else {
            return;
        };
        let Some(collage) = self.collage.as_mut() else {
            return;
        };
        if let Err(error) = collage.drag_divider(id, Vec2::new(dx, dy)) {
            self.core_failed("drag divider", error);
        }
    }

    // --- templates and style ---

    pub(crate) fn select_template(&mut self, index: i32) {
        if self.busy.is_some() {
            return;
        }
        let Some(template) = usize::try_from(index)
            .ok()
            .and_then(|i| self.templates.get(i).map(|t| (i, t.clone())))
        else {
            return;
        };
        let Some(collage) = self.collage.as_mut() else {
            return;
        };
        match collage.apply_template(&template.1) {
            Ok(()) => self.template_index = Some(template.0),
            Err(error) => self.core_failed("apply template", error),
        }
    }

    pub(crate) fn select_aspect(&mut self, index: i32) {
        if self.busy.is_some() {
            return;
        }
        let aspect = usize::try_from(index)
            .ok()
            .and_then(|i| AspectRatio::ALL.get(i).copied());
        if let (Some(aspect), Some(collage)) = (aspect, self.collage.as_mut()) {
            collage.set_aspect(aspect);
            self.refit_canvas();
        }
    }

    fn update_style(&mut self, change: impl FnOnce(&mut Style)) {
        if let Some(collage) = self.collage.as_mut() {
            let mut style = collage.style();
            change(&mut style);
            collage.set_style(style);
        }
    }

    pub(crate) fn set_spacing(&mut self, value: f32) {
        if self.busy.is_some() {
            return;
        }
        self.update_style(|s| s.spacing = value);
    }

    pub(crate) fn set_padding(&mut self, value: f32) {
        if self.busy.is_some() {
            return;
        }
        self.update_style(|s| s.padding = value);
    }

    pub(crate) fn set_corner_radius(&mut self, value: f32) {
        if self.busy.is_some() {
            return;
        }
        self.update_style(|s| s.corner_radius = value);
    }

    // --- filter ---

    /// Sets the collage's adjustments. Nothing happens while busy, outside the editor or without a collage.
    /// A changed value starts a new filter generation; a neutral one drops the filtered previews.
    /// Returns whether the change was accepted (also when the value did not change).
    fn set_adjustments(&mut self, adjustments: Adjustments) -> bool {
        if self.busy.is_some() || self.screen != Screen::Editor {
            return false;
        }
        let Some(collage) = self.collage.as_mut() else {
            return false;
        };
        let before = collage.adjustments();
        collage.set_adjustments(adjustments);
        let after = collage.adjustments();
        if after == before {
            return true;
        }
        self.filter_seq = self.filter_seq.wrapping_add(1);
        // A stuck compare button ends with the next filter change.
        self.comparing = false;
        if after.is_neutral() {
            self.images.clear_filtered();
            self.neutral_seq = self.filter_seq;
        }
        true
    }

    /// Chooses a preset at full intensity: all sliders move to its values (D-05). Choosing the same preset
    /// again returns to 100 %. Ignored for an unknown index, while busy and outside the editor.
    pub(crate) fn select_filter_preset(&mut self, index: i32) {
        let Some(preset) = usize::try_from(index)
            .ok()
            .and_then(|i| Preset::ALL.get(i).copied())
        else {
            return;
        };
        if self.set_adjustments(preset.adjustments().scaled(FULL_INTENSITY)) {
            self.filter_choice = FilterChoice::Preset(preset);
            self.filter_intensity = FULL_INTENSITY;
        }
    }

    /// Scales the chosen preset (D-07); the sliders follow. Ignored for NaN, for `Original`, for custom
    /// values, while busy and outside the editor. The value is rounded and clamped to 0..=100.
    pub(crate) fn set_filter_intensity(&mut self, value: f32) {
        let FilterChoice::Preset(preset) = self.filter_choice else {
            return;
        };
        if preset == Preset::Original || value.is_nan() {
            return;
        }
        // Clamped into the u8 range first, so the cast cannot wrap.
        let percent = value.round().clamp(0.0, f32::from(FULL_INTENSITY)) as u8;
        if self.set_adjustments(preset.adjustments().scaled(percent)) {
            self.filter_intensity = percent;
        }
    }

    /// The slider with the given index in the order of [`FilterSlider::ALL`].
    fn slider_at(index: i32) -> Option<FilterSlider> {
        usize::try_from(index)
            .ok()
            .and_then(|i| FilterSlider::ALL.get(i).copied())
    }

    /// Settles the filter choice after a real manual slider change: all sliders neutral means "Original" at
    /// 100 %, anything else is custom. Exact equality is enough because the sliders are integers.
    fn after_manual_filter_change(&mut self) {
        let neutral = self
            .collage
            .as_ref()
            .is_some_and(|collage| collage.adjustments().is_neutral());
        if neutral {
            self.filter_choice = FilterChoice::Preset(Preset::Original);
            self.filter_intensity = FULL_INTENSITY;
        } else {
            self.filter_choice = FilterChoice::Custom;
        }
    }

    /// Sets one filter slider; the value is rounded and clamped, NaN counts as 0, an unknown index is ignored.
    /// A real change makes the choice custom, or "Original" at 100 % when all sliders end up neutral.
    pub(crate) fn set_filter_slider(&mut self, index: i32, value: f32) {
        let Some(slider) = Self::slider_at(index) else {
            return;
        };
        let Some(current) = self.collage.as_ref().map(Collage::adjustments) else {
            return;
        };
        let value = if value.is_nan() { 0.0 } else { value.round() };
        // Clamped into the i8 range first, so the cast cannot wrap; the core clamps to the slider's range.
        let value = value.clamp(f32::from(i8::MIN), f32::from(i8::MAX)) as i8;
        // Only a real change updates the choice (a neutral slider reset under "Original" keeps it).
        if self.set_adjustments(current.with(slider, value))
            && self.collage.as_ref().map(Collage::adjustments) != Some(current)
        {
            self.after_manual_filter_change();
        }
    }

    /// Sets only one filter slider back to neutral. A real change makes the choice custom, or "Original" at
    /// 100 % when all sliders end up neutral.
    pub(crate) fn reset_filter_slider(&mut self, index: i32) {
        let Some(slider) = Self::slider_at(index) else {
            return;
        };
        let Some(current) = self.collage.as_ref().map(Collage::adjustments) else {
            return;
        };
        // Only a real change updates the choice (a neutral slider reset under "Original" keeps it).
        if self.set_adjustments(current.with(slider, 0))
            && self.collage.as_ref().map(Collage::adjustments) != Some(current)
        {
            self.after_manual_filter_change();
        }
    }

    /// The next filter job: the first image in cell order that is not filtered for the current adjustments.
    /// `None` while a job runs (one at a time), outside the editor, without a collage, for neutral
    /// adjustments or when every image is done.
    pub(crate) fn begin_filter(&mut self) -> Option<FilterJob> {
        if self.filter_in_flight || self.screen != Screen::Editor {
            return None;
        }
        let collage = self.collage.as_ref()?;
        let adjustments = collage.adjustments();
        if adjustments.is_neutral() {
            return None;
        }
        let order: Vec<ImageId> = collage.cells().iter().map(|c| c.image.id()).collect();
        let (image, source) = self.images.next_to_filter(&order, self.filter_seq)?;
        self.filter_in_flight = true;
        Some(FilterJob {
            seq: self.filter_seq,
            image,
            source,
            adjustments,
        })
    }

    /// Installs the result of a filter job if it is still wanted. Results of a neutral filter, of an older
    /// generation than the last neutral state and of images that are gone are dropped.
    pub(crate) fn finish_filter(&mut self, result: FilterResult) {
        self.filter_in_flight = false;
        let wanted = result.seq > self.neutral_seq
            && self
                .collage
                .as_ref()
                .is_some_and(|c| !c.adjustments().is_neutral());
        if !wanted {
            log::debug!("stale filter result dropped");
            return;
        }
        let image = match result.pixels {
            Ok(pixels) => Some(Image::from_rgba8(pixels)),
            Err(error) => {
                // Stored as "done" for this seq, so the same image is not retried until the next change.
                log::error!("cannot filter {:?}: {error}", result.image);
                None
            }
        };
        self.images.set_filtered(result.image, result.seq, image);
        if let Some(collage) = &self.collage {
            let order: Vec<ImageId> = collage.cells().iter().map(|c| c.image.id()).collect();
            if self
                .images
                .next_to_filter(&order, self.filter_seq)
                .is_none()
            {
                log::info!("filtered previews ready: {} images", order.len());
            }
        }
    }

    /// The filter thread could not be started; the previews stay unfiltered.
    pub(crate) fn filter_spawn_failed(&mut self) {
        self.filter_in_flight = false;
    }

    /// The thumbnail job of the collage: the first picked image rendered once for every preset. `None` outside
    /// the editor, without a collage, when thumbnails are stored, while a job runs or after a failure for
    /// the same source image.
    pub(crate) fn begin_thumbnails(&mut self) -> Option<ThumbnailJob> {
        if self.thumbnails_in_flight
            || self.screen != Screen::Editor
            || self.collage.is_none()
            || !self.images.preset_thumbnails().is_empty()
        {
            return None;
        }
        let (image, source) = self.images.thumbnail_source()?;
        if self.thumbnails_failed == Some(image) {
            return None;
        }
        self.thumbnails_in_flight = true;
        Some(ThumbnailJob { image, source })
    }

    /// Installs the thumbnails of a finished job while their source image is still stored; a failure is
    /// logged and remembered so the job is not retried.
    pub(crate) fn finish_thumbnails(&mut self, result: ThumbnailResult) {
        self.thumbnails_in_flight = false;
        match result.thumbs {
            Ok(thumbs) => {
                if !self.images.set_preset_thumbnails(result.image, thumbs) {
                    log::debug!("stale thumbnails dropped");
                }
            }
            Err(error) => {
                log::error!("cannot render preset thumbnails: {error}");
                self.thumbnails_failed = Some(result.image);
            }
        }
    }

    /// The thumbnail thread could not be started; the strip keeps its default images.
    pub(crate) fn thumbnail_spawn_failed(&mut self) {
        self.thumbnails_in_flight = false;
    }

    /// The compare button was pressed (`true`) or released. Pressing works only in the editor with a
    /// collage, not busy and without the share dialog.
    pub(crate) fn set_comparing(&mut self, held: bool) {
        self.comparing = held
            && self.screen == Screen::Editor
            && self.collage.is_some()
            && self.busy.is_none()
            && !self.confirm_new_collage
            && !self.confirm_share;
    }

    // --- settings (defaults for new collages and exports) ---
    // Each method returns whether the settings changed and must be saved; none touches an open collage.

    /// Runs `change` on the settings unless a background task runs; `true` if they changed.
    fn change_settings(&mut self, change: impl FnOnce(&mut AppSettings) -> bool) -> bool {
        let changed = self.busy.is_none() && change(&mut self.settings);
        self.settings_unsaved |= changed;
        changed
    }

    /// Whether changed settings still wait for a save; clears the flag, so the caller must save now.
    pub(crate) fn take_unsaved_settings(&mut self) -> bool {
        std::mem::take(&mut self.settings_unsaved)
    }

    /// Whether the settings need saving because the user left the screen with the default sliders (a slider
    /// may not have reported its release).
    pub(crate) fn unsaved_settings_after_leaving(&self) -> bool {
        self.settings_unsaved && self.screen != Screen::CollageDefaults
    }

    /// Default format by index into [`AspectRatio::ALL`].
    pub(crate) fn set_default_aspect(&mut self, index: i32) -> bool {
        self.change_settings(|s| s.set_aspect_index(index))
    }

    /// Default spacing in collage units (clamped like the editor slider).
    pub(crate) fn set_default_spacing(&mut self, value: f32) -> bool {
        self.change_settings(|s| s.set_spacing(value))
    }

    /// Default padding in collage units (clamped like the editor slider).
    pub(crate) fn set_default_padding(&mut self, value: f32) -> bool {
        self.change_settings(|s| s.set_padding(value))
    }

    /// Default corner radius in collage units (clamped like the editor slider).
    pub(crate) fn set_default_corner_radius(&mut self, value: f32) -> bool {
        self.change_settings(|s| s.set_corner_radius(value))
    }

    /// Default background by index into [`BACKGROUND_PRESETS`].
    pub(crate) fn set_default_background(&mut self, index: i32) -> bool {
        self.change_settings(|s| s.set_background_index(index))
    }

    /// Export long edge by index into [`crate::settings::EXPORT_SIZE_PRESETS`].
    pub(crate) fn set_export_size(&mut self, index: i32) -> bool {
        self.change_settings(|s| s.set_export_size_index(index))
    }

    /// Exact JPEG quality (rounded, clamped to the allowed range); used by the custom-quality slider.
    pub(crate) fn set_export_quality_value(&mut self, value: f32) -> bool {
        self.change_settings(|s| s.set_jpeg_quality(value))
    }

    /// Moves the JPEG quality by `delta` steps (the - and + buttons of the custom quality).
    pub(crate) fn step_export_quality(&mut self, delta: i32) -> bool {
        self.change_settings(|s| s.set_jpeg_quality(f32::from(s.jpeg_quality()) + delta as f32))
    }

    /// JPEG quality preset by index into [`crate::settings::JPEG_QUALITY_PRESETS`].
    pub(crate) fn set_export_quality(&mut self, index: i32) -> bool {
        if !self.busy.is_some()
            && usize::try_from(index).is_ok_and(|i| i < JPEG_QUALITY_PRESETS.len())
        {
            self.custom_quality_mode = false;
        }
        self.change_settings(|s| s.set_jpeg_quality_index(index))
    }

    /// Switches to the custom quality mode ("Eigene"): shows the slider without changing the value.
    pub(crate) fn select_custom_quality(&mut self) {
        if self.busy.is_none() {
            self.custom_quality_mode = true;
        }
    }

    /// Restores all defaults to the factory values.
    pub(crate) fn reset_settings_to_factory(&mut self) -> bool {
        if self.busy.is_none() {
            self.custom_quality_mode = false;
        }
        self.change_settings(AppSettings::reset)
    }

    /// Tells the user that the settings could not be stored (they still apply until the app closes).
    pub(crate) fn settings_save_failed(&mut self) {
        self.show_error(texts::SETTINGS_SAVE_FAILED);
    }

    // --- colour picker ---

    /// Opens the colour picker for the screen in front: the collage background in the editor, the default
    /// background on the collage defaults screen. `false` (nothing changed) elsewhere or while busy.
    pub(crate) fn open_color_picker(&mut self) -> bool {
        if self.busy.is_some() || self.confirm_new_collage || self.confirm_share {
            return false;
        }
        self.color_picker = match self.screen {
            Screen::Editor if self.collage.is_some() => Some(ColorTarget::Collage),
            Screen::CollageDefaults => Some(ColorTarget::Default),
            _ => return false,
        };
        true
    }

    /// Closes the picker without changing anything.
    pub(crate) fn close_color_picker(&mut self) {
        self.color_picker = None;
    }

    /// The colour the open picker starts with: the current colour of its target.
    pub(crate) fn color_picker_color(&self) -> Option<Rgba> {
        match self.color_picker? {
            ColorTarget::Collage => self.collage.as_ref().map(|c| c.style().background),
            ColorTarget::Default => Some(self.settings.background_color()),
        }
    }

    /// Applies the colour chosen in the picker to its target and closes it. Returns whether the settings
    /// changed and must be saved (only for the default background).
    pub(crate) fn apply_picker_color(&mut self, r: u8, g: u8, b: u8) -> bool {
        let Some(target) = self.color_picker.take() else {
            return false;
        };
        match target {
            ColorTarget::Collage => {
                if self.busy.is_none() {
                    self.update_style(|s| s.background = Rgba::new(r, g, b, 255));
                }
                false
            }
            ColorTarget::Default => self.change_settings(|s| s.set_background_color(r, g, b)),
        }
    }

    pub(crate) fn select_background(&mut self, index: i32) {
        if self.busy.is_some() {
            return;
        }
        let color = usize::try_from(index)
            .ok()
            .and_then(|i| BACKGROUND_PRESETS.get(i).copied());
        if let Some(color) = color {
            self.update_style(|s| s.background = color);
        }
    }
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// Notice after loading, if something was skipped or cut off.
fn load_notice(unreadable: usize, too_large: usize, truncated: bool) -> Option<String> {
    let mut parts = Vec::new();
    if unreadable > 0 {
        parts.push(texts::images_skipped(unreadable));
    }
    if too_large > 0 {
        parts.push(texts::images_too_large(too_large));
    }
    if truncated {
        parts.push(texts::too_many_images(MAX_IMAGES));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gallery::today_from;
    use crate::platform::{BatchKind, GalleryBatch, PhotoRecord};
    use collage_core::collage::MAX_SPACING;
    use collage_core::suggest::{FaceInfo, GeoPoint, SceneInfo, Suggestion};
    use slint::{Rgba8Pixel, SharedPixelBuffer};
    use std::collections::BTreeSet;

    /// An installation that answered the current photo explainer, so no renewal opens.
    pub(super) fn answered_state() -> AppState {
        let mut state = AppState::new();
        state.settings.gallery.photos_consent_version = CONSENT_TEXT_VERSION;
        state
    }

    fn incremental_state(location: bool) -> AppState {
        let mut state = answered_state();
        if location {
            state.settings.gallery.location = LocationConsent::Granted;
        }
        state.start_gallery(readable_gallery(location));
        state.gallery_batch(GalleryBatch {
            kind: crate::platform::BatchKind::Base,
            photos: vec![crate::platform::PhotoRecord {
                id: 1,
                change_stamp: Some(1),
                taken_utc_ms: Some(100),
                size: Some((640, 480)),
                ..Default::default()
            }],
        });
        state.gallery_batch(GalleryBatch {
            kind: crate::platform::BatchKind::Extra,
            photos: vec![crate::platform::PhotoRecord {
                id: 1,
                analysed: true,
                location_read: location,
                gps: location.then_some(collage_core::suggest::GeoPoint {
                    lat: 46.0,
                    lon: 8.0,
                }),
                faces: Some(collage_core::suggest::FaceInfo {
                    count: 1,
                    largest_area: 0.1,
                }),
                ..Default::default()
            }],
        });
        state.gallery.cache.store_colors(1, Some(some_colors()));
        state
    }

    #[test]
    fn gallery_incremental_removes_deleted_photos_after_a_complete_scan() {
        let mut state = incremental_state(false);
        state.start_gallery_scan();
        state.gallery_scan_done(state.gallery.scan_token, true);
        assert!(state.gallery.photos.is_empty() && state.gallery.cache.entries.is_empty());
    }

    #[test]
    fn gallery_incremental_keeps_photos_after_a_cancelled_scan() {
        let mut state = incremental_state(false);
        state.start_gallery_scan();
        state.gallery_scan_done(state.gallery.scan_token, false);
        assert_eq!(state.gallery.photos.len(), 1);
        assert_eq!(state.gallery.cache.entries.len(), 1);
    }

    #[test]
    fn gallery_incremental_partial_rescan_reuses_the_cache() {
        let mut state = incremental_state(false);
        state.gallery_scan_done(state.gallery.scan_token, true);
        state.gallery_access_changed(AccessFacts {
            selected: true,
            ..Default::default()
        });
        assert!(state.gallery.photos.is_empty());
        assert_eq!(state.known_photos(false).len(), 1);
    }

    #[test]
    fn gallery_incremental_partial_scan_drops_a_deselected_photo() {
        let mut state = incremental_state(true);
        state.gallery_scan_done(state.gallery.scan_token, true);
        assert_eq!(state.gallery.cache.locations.len(), 1);
        state.gallery_access_changed(AccessFacts {
            selected: true,
            location: true,
            ..Default::default()
        });
        // The selection no longer contains photo 1.
        state.gallery_scan_done(state.gallery.scan_token, true);
        assert!(state.gallery.cache.entries.is_empty());
        assert!(state.gallery.cache.locations.is_empty());
    }

    #[test]
    fn gallery_incremental_suggestions_off_clears_the_cache() {
        let mut state = incremental_state(true);
        state.set_suggestions_enabled(false);
        assert!(state.gallery.cache.entries.is_empty() && state.gallery.cache.locations.is_empty());
    }

    #[test]
    fn gallery_incremental_revoked_access_clears_the_cache() {
        let mut state = incremental_state(true);
        state.gallery_access_changed(AccessFacts::default());
        assert!(state.gallery.cache.entries.is_empty() && state.gallery.cache.locations.is_empty());
    }

    #[test]
    fn gallery_incremental_location_off_clears_only_locations() {
        let mut state = incremental_state(true);
        assert_eq!(state.gallery.cache.locations.len(), 1);
        state.set_location_enabled(false);
        assert_eq!(state.known_photos(false).len(), 1);
        assert!(state.gallery.cache.locations.is_empty());
        assert!(
            state
                .gallery
                .photos
                .values()
                .all(|photo| photo.gps.is_none())
        );
    }

    #[test]
    fn gallery_incremental_failed_analysis_is_retried() {
        let mut state = incremental_state(false);
        state.gallery.cache.entries.get_mut(&1).unwrap().analysed = false;
        assert!(state.known_photos(false).is_empty());
    }

    #[test]
    fn gallery_suggest_installs_results_and_queues_new_data() {
        let mut state = AppState::new();
        state.start_gallery(readable_gallery(false));
        let today = Date {
            year: 2026,
            month: 12,
            day: 15,
        };
        let batch = GalleryBatch {
            kind: crate::platform::BatchKind::Base,
            photos: (1..=5_i64)
                .map(|i| crate::platform::PhotoRecord {
                    id: u64::try_from(i).unwrap_or_default(),
                    taken_utc_ms: Some(today.days() * 86_400_000 + i * 60_000),
                    change_stamp: Some(i),
                    size: Some((640, 480)),
                    ..Default::default()
                })
                .collect(),
        };
        state.gallery_batch(batch.clone());
        let Some(job) = state.begin_suggest(today) else {
            unreachable!()
        };
        assert_eq!(job.photos.len(), 5);
        state.gallery_batch(batch);
        assert!(state.begin_suggest(today).is_none());
        assert!(state.finish_suggest(crate::gallery::run_suggest(job)));
        assert_eq!(state.gallery.suggestions.len(), 1);
        assert_eq!(state.gallery.start_cards, state.gallery.suggestions);
    }

    #[test]
    fn gallery_stale_suggest_result_is_dropped() {
        let mut state = AppState::new();
        let today = Date {
            year: 2026,
            month: 12,
            day: 15,
        };
        state.gallery.dirty = true;
        assert!(state.begin_suggest(today).is_none());
        state.start_gallery(readable_gallery(false));
        let Some(job) = state.begin_suggest(today) else {
            unreachable!()
        };
        state.set_suggestions_enabled(false);
        assert!(state.begin_suggest(today).is_none());
        let mut stale = crate::gallery::run_suggest(job);
        stale.start.push(0);
        assert!(!state.finish_suggest(stale));
        assert!(state.gallery.start_cards.is_empty());
    }

    pub(super) fn analyze_photo(id: u64) -> collage_core::suggest::PhotoInfo {
        collage_core::suggest::PhotoInfo {
            id,
            taken_utc_ms: 1_700_000_000_000,
            utc_offset_min: 0,
            date_exact: true,
            size: (640, 480),
            favorite: false,
            bucket: None,
            gps: None,
            altitude_m: None,
            front_camera: None,
            faces: None,
            scene: None,
            colors: None,
        }
    }

    fn analyze_state(photos: u64, with_thumbnail: impl Fn(u64) -> bool) -> AppState {
        let mut state = answered_state();
        state.start_gallery(readable_gallery(false));
        for id in 1..=photos {
            state.gallery.photos.insert(id, analyze_photo(id));
            if with_thumbnail(id) {
                state.gallery.thumbnails.insert(id, PathBuf::from("t.jpg"));
            }
        }
        state
    }

    fn some_colors() -> collage_core::suggest::ColorStats {
        collage_core::suggest::ColorStats {
            mean_saturation: 0.5,
            saturated_share: 0.5,
            hue_share: [0.0; 12],
        }
    }

    #[test]
    fn gallery_analyze_takes_photos_with_thumbnails_without_colors() {
        let mut state = analyze_state(100, |id| id != 3);
        if let Some(photo) = state.gallery.photos.get_mut(&1) {
            photo.colors = Some(some_colors());
        }
        let Some(job) = state.begin_analyze() else {
            unreachable!()
        };
        assert_eq!(job.items.len(), 64);
        assert!(job.items.iter().all(|(id, _)| *id != 1 && *id != 3));
        assert!(state.begin_analyze().is_none());
        let mut small = analyze_state(2, |_| false);
        assert!(small.begin_analyze().is_none());
    }

    #[test]
    fn gallery_calm_colors_start_with_the_newest() {
        let mut state = analyze_state(200, |_| true);
        for photo in state.gallery.photos.values_mut() {
            // Capture times and IDs disagree, and adjacent photos have the same time.
            photo.taken_utc_ms = 1_700_000_000_000 - i64::try_from((photo.id - 1) / 2).unwrap();
        }
        let job = state.begin_analyze().unwrap();
        let expected: Vec<u64> = (1..=32).flat_map(|pair| [pair * 2, pair * 2 - 1]).collect();
        assert_eq!(
            job.items.into_iter().map(|(id, _)| id).collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn gallery_analyze_failures_are_not_retried() {
        let mut state = analyze_state(2, |_| true);
        let Some(job) = state.begin_analyze() else {
            unreachable!()
        };
        state.finish_analyze(AnalyzeResult {
            seq: job.seq,
            colors: vec![(1, some_colors())],
            failed: vec![2],
        });
        assert!(state.begin_analyze().is_none());
        assert!(state.gallery.colors_failed.contains(&2));
    }

    #[test]
    fn analyze_panic_result_ends_the_flight_and_is_not_retried() {
        let mut state = analyze_state(3, |_| true);
        let Some(job) = state.begin_analyze() else {
            unreachable!()
        };
        // The shape `run_analyze` returns after a panic: no colours, every id of the job failed.
        state.finish_analyze(AnalyzeResult {
            seq: job.seq,
            colors: Vec::new(),
            failed: job.items.iter().map(|(id, _)| *id).collect(),
        });
        assert!(!state.gallery.analyze_in_flight);
        assert!(state.begin_analyze().is_none());
    }

    #[test]
    fn suggest_panic_result_ends_the_flight_without_a_reschedule_loop() {
        let mut state = analyze_state(1, |_| true);
        state.gallery.dirty = true;
        let day = collage_core::suggest::Date {
            year: 2026,
            month: 12,
            day: 15,
        };
        let Some(job) = state.begin_suggest(day) else {
            unreachable!()
        };
        // The shape `run_suggest` returns after a panic: empty, same seq.
        let again = state.finish_suggest(SuggestResult {
            seq: job.seq,
            suggestions: Vec::new(),
            start: Vec::new(),
        });
        assert!(!again && !state.gallery.suggest_in_flight && !state.gallery.dirty);
        assert!(state.begin_suggest(day).is_none());
    }

    #[test]
    fn gallery_analyze_result_marks_the_data_dirty() {
        let mut state = analyze_state(1, |_| true);
        state.gallery.dirty = false;
        let Some(job) = state.begin_analyze() else {
            unreachable!()
        };
        state.finish_analyze(AnalyzeResult {
            seq: job.seq,
            colors: vec![(1, some_colors())],
            failed: Vec::new(),
        });
        assert!(state.gallery.dirty && !state.gallery.analyze_in_flight);
        assert!(
            state
                .gallery
                .photos
                .get(&1)
                .is_some_and(|p| p.colors.is_some())
        );
        // A result of a cleared gallery is discarded.
        let mut state = analyze_state(1, |_| true);
        let Some(job) = state.begin_analyze() else {
            unreachable!()
        };
        state.gallery.clear();
        state.finish_analyze(AnalyzeResult {
            seq: job.seq,
            colors: vec![(1, some_colors())],
            failed: Vec::new(),
        });
        assert!(!state.gallery.dirty && state.gallery.photos.is_empty());
    }

    #[test]
    fn gallery_location_off_drops_location_suggestions_at_once() {
        use collage_core::suggest::{Criterion, Suggestion};
        let mut state = AppState::new();
        state.start_gallery(readable_gallery(true));
        let day = collage_core::suggest::Date {
            year: 2026,
            month: 12,
            day: 15,
        };
        let make = |criterion| Suggestion {
            criterion,
            title: collage_core::suggest::SuggestionTitle::Day(day),
            photos: vec![1, 2, 3, 4, 5],
            group_size: 5,
            score: 1.0,
            newest_utc_ms: 0,
        };
        state.gallery.suggestions = vec![
            make(Criterion::Trip),
            make(Criterion::Mountains),
            make(Criterion::SameDay),
        ];
        state.gallery.start_cards = state.gallery.suggestions.clone();
        state.gallery.refresh_card_keys();
        state.gallery.photos.insert(1, analyze_photo(1));
        state.gallery.dirty = true;
        let Some(job) = state.begin_suggest(day) else {
            unreachable!()
        };
        state.set_location_enabled(false);
        assert!(
            state
                .gallery
                .suggestions
                .iter()
                .all(|s| !s.criterion.uses_location())
        );
        assert_eq!(state.gallery.suggestions.len(), 1);
        assert!(
            state
                .gallery
                .start_cards
                .iter()
                .all(|item| !item.criterion.uses_location())
        );
        let mut stale = crate::gallery::run_suggest(job);
        stale.start.push(0);
        state.finish_suggest(stale);
        assert!(
            state
                .gallery
                .start_cards
                .iter()
                .all(|item| !item.criterion.uses_location())
        );
    }

    /// Without storage consent nothing may be stored, so every deletion covers both files.
    const DELETE_ALL: GalleryCommand = GalleryCommand::DeleteStored {
        analysis: true,
        locations: true,
    };

    fn with_deletion(mut commands: Vec<GalleryCommand>) -> Vec<GalleryCommand> {
        commands.push(DELETE_ALL);
        commands
    }

    pub(super) fn readable_gallery(location: bool) -> AccessFacts {
        AccessFacts {
            images: true,
            location,
            ..AccessFacts::default()
        }
    }

    #[test]
    fn gallery_access_granted_starts_one_scan() {
        let mut s = answered_state();
        assert_eq!(
            s.start_gallery(readable_gallery(false)),
            [
                GalleryCommand::Scan {
                    token: 1,
                    with_location: false
                },
                DELETE_ALL
            ]
        );
        assert!(s.gallery_access_changed(readable_gallery(false)).is_empty());
    }

    #[test]
    fn gallery_scan_uses_location_only_with_both_consents() {
        for (consent, location, expected) in [
            (LocationConsent::Granted, true, true),
            (LocationConsent::Granted, false, false),
            (LocationConsent::Declined, true, false),
            (LocationConsent::Unasked, true, false),
        ] {
            let mut s = answered_state();
            s.settings.gallery.location = consent;
            assert_eq!(
                s.start_gallery(readable_gallery(location)),
                [
                    GalleryCommand::Scan {
                        token: 1,
                        with_location: expected
                    },
                    DELETE_ALL
                ]
            );
        }
    }

    // --- places outside the analysis window ---

    const DAY_MS: i64 = 86_400_000;
    /// Far older than any analysis window.
    const LONG_AGO_MS: i64 = 1_400_000_000_000;

    fn old_photo(id: u64, day: i64) -> PhotoRecord {
        PhotoRecord {
            id,
            change_stamp: Some(1),
            taken_utc_ms: Some(
                LONG_AGO_MS + day * DAY_MS + i64::try_from(id).unwrap_or(0) * 60_000,
            ),
            date_exact: true,
            size: Some((400, 300)),
            ..PhotoRecord::default()
        }
    }

    fn place(id: u64, lat: f64) -> PhotoRecord {
        PhotoRecord {
            id,
            location_read: true,
            gps: Some(collage_core::suggest::GeoPoint { lat, lon: 8.5 }),
            ..PhotoRecord::default()
        }
    }

    /// Sixty days at home and three days about 150 km away, all years before the window.
    fn old_trip() -> Vec<(PhotoRecord, f64)> {
        let home = (0..60).map(|n| (old_photo(n + 1, i64::try_from(n).unwrap_or(0) * 6), 47.4));
        let trip = (0..9).map(|n| {
            let day = 200 + i64::try_from(n / 3).unwrap_or(0);
            (old_photo(100 + n, day), 46.0)
        });
        home.chain(trip).collect()
    }

    /// A consented app whose window scan just finished, waiting for the background pass (token 2).
    fn reading_older_places() -> AppState {
        let mut s = answered_state();
        s.settings.gallery.location = LocationConsent::Granted;
        s.start_gallery(readable_gallery(true));
        s.gallery_batch(GalleryBatch {
            kind: BatchKind::Base,
            photos: old_trip().into_iter().map(|(photo, _)| photo).collect(),
        });
        let commands = s.gallery_scan_done(1, true);
        assert!(commands.contains(&GalleryCommand::ReadOlderLocations { token: 2 }));
        assert!(!s.gallery.scanning && s.gallery.scan_complete);
        s
    }

    fn places_batch(s: &mut AppState) {
        s.gallery_batch(GalleryBatch {
            kind: BatchKind::Locations,
            photos: old_trip()
                .into_iter()
                .map(|(photo, lat)| place(photo.id, lat))
                .collect(),
        });
    }

    fn has_trip(s: &mut AppState) -> bool {
        let Some(job) = s.begin_suggest(Date::from_days(16_500)) else {
            return false;
        };
        s.finish_suggest(crate::gallery::run_suggest(job));
        s.gallery
            .suggestions
            .iter()
            .any(|item| item.criterion == Criterion::Trip)
    }

    #[test]
    fn places_outside_the_window_make_a_trip_and_are_marked_once() {
        let mut s = reading_older_places();
        assert!(!has_trip(&mut s), "without places there is no trip");
        places_batch(&mut s);
        assert!(!s.gallery.dirty, "a batch does not recompute");
        s.gallery_scan_done(2, true);
        assert!(s.gallery.dirty && s.gallery.older_read);
        assert!(has_trip(&mut s));
        assert!(!s.gallery.dirty, "once");
        // A place says nothing about an analysis.
        assert!(s.known_photos(true).is_empty() && s.known_photos(false).is_empty());
        assert_eq!(s.known_locations().len(), 69);
        assert!(s.gallery_access_changed(readable_gallery(true)).is_empty());
    }

    #[test]
    fn a_background_pass_without_new_coordinates_changes_no_suggestion() {
        let mut s = reading_older_places();
        has_trip(&mut s);
        s.gallery_batch(GalleryBatch {
            kind: BatchKind::Locations,
            photos: vec![PhotoRecord {
                id: 1,
                location_read: true,
                ..PhotoRecord::default()
            }],
        });
        s.gallery_scan_done(2, true);
        assert!(!s.gallery.dirty);
        assert_eq!(s.known_locations().len(), 1, "no GPS is an answer too");
    }

    #[test]
    fn a_failed_read_is_not_remembered() {
        let mut s = reading_older_places();
        s.gallery_batch(GalleryBatch {
            kind: BatchKind::Locations,
            photos: vec![PhotoRecord {
                id: 1,
                ..PhotoRecord::default()
            }],
        });
        assert!(s.known_locations().is_empty());
    }

    #[test]
    fn switching_location_off_during_the_background_pass_drops_everything() {
        let mut s = reading_older_places();
        places_batch(&mut s);
        let commands = s.set_location_enabled(false);
        assert!(commands.contains(&GalleryCommand::Scan {
            token: 3,
            with_location: false
        }));
        places_batch(&mut s);
        assert!(s.gallery_scan_done(2, false).is_empty());
        assert!(s.known_locations().is_empty());
        assert!(s.gallery.photos.values().all(|p| p.gps.is_none()));
        // No place is asked for without the right.
        assert!(
            !s.gallery_scan_done(3, true)
                .iter()
                .any(|c| matches!(c, GalleryCommand::ReadOlderLocations { .. }))
        );
    }

    #[test]
    fn losing_the_location_right_replaces_the_background_pass() {
        let mut s = reading_older_places();
        places_batch(&mut s);
        let commands = s.gallery_access_changed(readable_gallery(false));
        assert!(commands.contains(&GalleryCommand::Scan {
            token: 3,
            with_location: false
        }));
        assert!(s.known_locations().is_empty() && !s.gallery.reading_older_places());
    }

    #[test]
    fn switching_suggestions_off_cancels_the_background_pass() {
        let mut s = reading_older_places();
        assert!(
            s.set_suggestions_enabled(false)
                .contains(&GalleryCommand::CancelScan)
        );
        assert!(s.gallery.pending.is_none());
        assert!(s.gallery_scan_done(2, false).is_empty());
    }

    #[test]
    fn a_cancelled_background_pass_runs_again_after_a_resume() {
        // The access report may come before or after the end of the cancelled pass.
        let mut s = reading_older_places();
        assert!(s.gallery_access_changed(readable_gallery(true)).is_empty());
        assert!(
            s.gallery_scan_done(2, false)
                .contains(&GalleryCommand::ReadOlderLocations { token: 3 })
        );

        let mut s = reading_older_places();
        places_batch(&mut s);
        assert!(s.gallery_scan_done(2, false).contains(&older(3, true)));
        assert!(s.gallery.dirty, "what was read counts");
        assert_eq!(
            s.gallery_access_changed(readable_gallery(true)),
            [GalleryCommand::ReadOlderLocations { token: 4 }]
        );
    }

    // --- background analysis of the photos outside the window ---

    /// A consented app whose window scan just finished; the background analysis runs with token 2. The
    /// gallery holds twelve photos of three old days, none analysed.
    fn analysing_older(location: bool) -> AppState {
        let mut s = answered_state();
        if location {
            s.settings.gallery.location = LocationConsent::Granted;
        }
        s.start_gallery(readable_gallery(location));
        s.gallery_batch(GalleryBatch {
            kind: BatchKind::Base,
            photos: (0..12)
                .map(|n| {
                    let mut photo = old_photo(n + 1, i64::try_from(n / 4).unwrap_or(0) * 40);
                    // Hours apart, so that they do not count as one series.
                    if let Some(taken) = &mut photo.taken_utc_ms {
                        *taken += i64::try_from(n % 4).unwrap_or(0) * 3_600_000;
                    }
                    photo
                })
                .collect(),
        });
        let mut commands = s.gallery_scan_done(1, true);
        if location {
            assert!(commands.contains(&GalleryCommand::ReadOlderLocations { token: 2 }));
            commands = s.gallery_scan_done(2, true);
        }
        let token = if location { 3 } else { 2 };
        assert!(commands.contains(&older(token, location)), "{commands:?}");
        assert!(s.gallery.analysing_older() && !s.gallery.scanning && s.gallery.scan_complete);
        s
    }

    /// Analysis results of the background pass: animals on every photo.
    fn animals(ids: std::ops::RangeInclusive<u64>) -> GalleryBatch {
        let mut scores = [0.0; collage_core::suggest::SceneInfo::COUNT];
        if let Some(animal) = scores.get_mut(6) {
            *animal = 0.99;
        }
        GalleryBatch {
            kind: BatchKind::Backlog,
            photos: ids
                .map(|id| PhotoRecord {
                    id,
                    analysed: true,
                    faces: Some(collage_core::suggest::FaceInfo {
                        count: 0,
                        largest_area: 0.0,
                    }),
                    scene: collage_core::suggest::SceneInfo::from_scores(scores),
                    colors: Some(some_colors()),
                    ..PhotoRecord::default()
                })
                .collect(),
        }
    }

    fn recompute(s: &mut AppState) -> bool {
        let Some(job) = s.begin_suggest(Date::from_days(16_290)) else {
            return false;
        };
        s.finish_suggest(crate::gallery::run_suggest(job));
        true
    }

    fn has_animals(s: &AppState) -> bool {
        s.gallery
            .suggestions
            .iter()
            .any(|item| item.criterion == Criterion::Animals)
    }

    #[test]
    fn old_photos_become_motif_cards_at_intervals_and_at_the_end() {
        let mut s = analysing_older(false);
        assert!(recompute(&mut s));
        assert!(!has_animals(&s));
        s.gallery_batch(animals(1..=3));
        assert!(!recompute(&mut s), "a batch does not recompute");
        s.publish_backlog();
        assert!(recompute(&mut s));
        assert!(has_animals(&s));
        s.publish_backlog();
        assert!(!recompute(&mut s), "nothing new since");

        s.gallery_batch(animals(4..=12));
        s.gallery_scan_done(2, true);
        assert!(s.gallery.backlog_read && !s.gallery.analysing_older());
        assert!(recompute(&mut s), "once at the end");
        assert!(!recompute(&mut s));
        assert_eq!(s.known_photos(false).len(), 12, "never read again");
        assert!(s.gallery_access_changed(readable_gallery(false)).is_empty());
    }

    #[test]
    fn start_cards_and_an_open_preview_stay_while_older_photos_are_analysed() {
        let mut s = analysing_older(false);
        assert!(recompute(&mut s), "the free pick after the window scan");
        let start = s.gallery.start_cards.clone();
        assert!(!start.is_empty());
        let key = s.gallery.card_keys.key(&start[0].photos).unwrap();
        assert!(s.view_suggestion(key));
        let viewed: Vec<_> = s.viewer.as_ref().unwrap().items.clone();

        s.gallery_batch(animals(1..=12));
        s.publish_backlog();
        assert!(recompute(&mut s));
        assert!(has_animals(&s));
        assert_eq!(s.gallery.start_cards.get(..start.len()), Some(&start[..]));
        assert_eq!(s.viewer.as_ref().unwrap().items, viewed);
    }

    #[test]
    fn a_complete_background_analysis_picks_again_after_the_last_publication() {
        let mut s = analysing_older(false);
        recompute(&mut s);
        s.gallery_batch(animals(1..=12));
        s.publish_backlog();
        assert!(recompute(&mut s));
        s.gallery_scan_done(2, true);
        assert!(!s.gallery.hold_start());
        assert!(recompute(&mut s), "the free pick at the end");
    }

    #[test]
    fn a_failed_location_pass_does_not_hold_back_the_older_photos() {
        let mut s = reading_older_places();
        assert!(s.gallery_scan_done(2, false).contains(&older(3, true)));
        // Refused by a stopped platform: no loop, and the next access report asks for the places again.
        assert!(s.gallery_scan_done(3, false).is_empty());
        assert_eq!(
            s.gallery_access_changed(readable_gallery(true)),
            [GalleryCommand::ReadOlderLocations { token: 4 }]
        );

        // The same for the places of the window.
        let mut s = analysing_older(false);
        s.settings.gallery.location = LocationConsent::Granted;
        s.gallery_access_changed(readable_gallery(true));
        assert!(s.gallery_scan_done(3, false).contains(&older(4, true)));
    }

    #[test]
    fn a_failed_save_is_due_again_with_the_next_regular_save() {
        for locations in [false, true] {
            let mut s = analysing_older(false);
            s.settings.gallery.storage = StorageConsent::Allowed;
            s.gallery.cache.analysis_changed = false;
            s.gallery.cache.locations_changed = false;
            s.store_event(&StoreEvent::SaveFailed { locations });
            assert_eq!(s.gallery.cache.analysis_changed, !locations);
            assert_eq!(s.gallery.cache.locations_changed, locations);
        }
    }

    #[test]
    fn deferred_colours_are_not_stored_as_failed() {
        let mut s = analysing_older(false);
        let mut batch = animals(1..=2);
        for (record, deferred) in batch.photos.iter_mut().zip([true, false]) {
            record.colors = None;
            record.colors_deferred = deferred;
        }
        s.gallery_batch(batch);
        assert!(!s.gallery.cache.entries[&1].colors_failed);
        assert!(s.gallery.cache.entries[&2].colors_failed);
        let known: Vec<_> = s.known_photos(false).iter().map(|p| p.id).collect();
        assert_eq!(known, [2]);
    }

    #[test]
    fn a_stopped_background_analysis_saves_and_continues_after_the_resume() {
        let mut s = analysing_older(false);
        s.settings.gallery.storage = StorageConsent::Allowed;
        s.gallery_batch(animals(1..=3));
        let commands = s.gallery_scan_done(2, false);
        assert!(
            matches!(commands.as_slice(), [GalleryCommand::SaveStored { .. }]),
            "{commands:?}"
        );
        assert!(s.gallery.pending.is_none());
        assert_eq!(
            s.gallery_access_changed(readable_gallery(false)),
            [older(3, false)]
        );
        assert_eq!(s.known_photos(false).len(), 3);

        // The access report may also come before the end of the cancelled pass.
        assert!(s.gallery_access_changed(readable_gallery(false)).is_empty());
        assert!(s.gallery_scan_done(3, false).contains(&older(4, false)));
        // Without a resume a failed pass does not loop.
        assert!(s.gallery_scan_done(4, false).is_empty());
    }

    #[test]
    fn granting_location_during_the_background_analysis_reads_places_first() {
        let mut s = analysing_older(false);
        s.settings.gallery.location = LocationConsent::Granted;
        assert_eq!(
            s.gallery_access_changed(readable_gallery(true)),
            [GalleryCommand::ReadLocations { token: 3 }]
        );
        assert!(s.gallery_scan_done(2, false).is_empty());
        assert!(
            s.gallery_scan_done(3, true)
                .contains(&GalleryCommand::ReadOlderLocations { token: 4 })
        );
        assert!(s.gallery_scan_done(4, true).contains(&older(5, true)));
    }

    #[test]
    fn taking_the_location_back_restarts_without_places() {
        for by_switch in [true, false] {
            let mut s = analysing_older(true);
            let commands = if by_switch {
                s.set_location_enabled(false)
            } else {
                s.gallery_access_changed(readable_gallery(false))
            };
            assert!(commands.contains(&GalleryCommand::Scan {
                token: 4,
                with_location: false
            }));
            // A late batch of the replaced pass brings no place back.
            let mut late = animals(1..=1);
            late.photos[0].location_read = true;
            late.photos[0].gps = Some(collage_core::suggest::GeoPoint {
                lat: 46.0,
                lon: 8.0,
            });
            s.gallery_batch(late);
            assert!(s.gallery.photos.values().all(|p| p.gps.is_none()));
            assert!(s.known_locations().is_empty());
            assert!(s.gallery_scan_done(4, true).contains(&older(5, false)));
        }
    }

    #[test]
    fn revoke_switch_off_and_reanalyse_drop_the_background_analysis() {
        let stops: [fn(&mut AppState) -> Vec<GalleryCommand>; 3] = [
            |s| s.gallery_access_changed(AccessFacts::default()),
            |s| s.set_suggestions_enabled(false),
            |s| {
                s.screen = Screen::Settings;
                s.reanalyse_photos()
            },
        ];
        for stop in stops {
            let mut s = analysing_older(false);
            let commands = stop(&mut s);
            assert!(commands.contains(&GalleryCommand::CancelScan));
            assert!(!s.gallery.analysing_older());
            s.gallery_batch(animals(1..=12));
            assert!(s.gallery.cache.entries.is_empty());
            assert!(s.gallery_scan_done(2, false).is_empty());
        }
    }

    #[test]
    fn gallery_scan_done_follows_with_locations_only_after_success() {
        for complete in [false, true] {
            let mut s = AppState::new();
            s.settings.gallery.location = LocationConsent::Granted;
            s.start_gallery(readable_gallery(false));
            assert!(s.gallery_access_changed(readable_gallery(true)).is_empty());
            let commands = s.gallery_scan_done(1, complete);
            // The location report during the scan counts as a resume: an incomplete scan runs again once.
            assert_eq!(
                commands,
                if complete {
                    vec![GalleryCommand::ReadLocations { token: 2 }]
                } else {
                    vec![GalleryCommand::Scan {
                        token: 2,
                        with_location: true,
                    }]
                }
            );
        }
    }

    fn older(token: u64, with_location: bool) -> GalleryCommand {
        GalleryCommand::AnalyseOlder {
            token,
            with_location,
        }
    }

    fn scan_command(token: u64, with_location: bool) -> Vec<GalleryCommand> {
        vec![GalleryCommand::Scan {
            token,
            with_location,
        }]
    }

    #[test]
    fn superseded_scan_done_does_not_end_the_replacing_scan() {
        let mut s = answered_state();
        s.settings.gallery.location = LocationConsent::Granted;
        assert_eq!(
            s.start_gallery(readable_gallery(true)),
            with_deletion(scan_command(1, true))
        );
        // Location is turned off: scan B replaces scan A.
        assert_eq!(
            s.set_location_enabled(false),
            with_deletion(scan_command(2, false))
        );
        assert!(s.gallery_scan_done(1, false).is_empty());
        assert!(s.gallery.scanning && !s.gallery.scan_complete);
        assert_eq!(s.gallery_scan_done(2, true), [older(3, false)]);
        assert!(!s.gallery.scanning && s.gallery.scan_complete);
    }

    #[test]
    fn scan_replacing_a_location_read_ignores_the_old_done() {
        let mut s = AppState::new();
        s.settings.gallery.location = LocationConsent::Granted;
        s.start_gallery(readable_gallery(false));
        assert_eq!(
            s.gallery_scan_done(1, true),
            [older(2, false)],
            "no location yet: the older photos follow"
        );
        // The location grant arrives later and starts a location-only run (token 3).
        assert_eq!(
            s.gallery_access_changed(readable_gallery(true)),
            [GalleryCommand::ReadLocations { token: 3 }]
        );
        // The user turns location off: a new scan (token 4) supersedes the read.
        assert_eq!(
            s.set_location_enabled(false),
            with_deletion(scan_command(4, false))
        );
        assert!(s.gallery_scan_done(3, false).is_empty());
        assert!(s.gallery.scanning && s.gallery.pending.is_some());
        assert_eq!(s.gallery_scan_done(4, true), [older(5, false)]);
        assert!(s.gallery.scan_complete && !s.gallery.scanning);
    }

    #[test]
    fn resume_during_a_cancelled_scan_restarts_it_exactly_once() {
        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        // onStop cancelled the scan in the platform; the quick resume finds `scanning` still set.
        assert!(s.gallery_access_changed(readable_gallery(false)).is_empty());
        assert_eq!(s.gallery_scan_done(1, false), scan_command(2, false));
        // The restarted scan fails for real: it is not started a third time.
        assert!(s.gallery_scan_done(2, false).is_empty());
        assert!(!s.gallery.scanning && !s.gallery.scan_complete);
    }

    #[test]
    fn resume_during_a_scan_then_a_stop_does_not_loop() {
        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        s.gallery_access_changed(readable_gallery(false));
        // onStop cancels the pass, and the stopped platform refuses the restart at once.
        assert_eq!(s.gallery_scan_done(1, false), scan_command(2, false));
        assert!(s.gallery_scan_done(2, false).is_empty());
        assert!(!s.gallery.scanning && s.gallery.pending.is_none() && !s.gallery.resume_seen);
    }

    #[test]
    fn the_next_resume_continues_a_stopped_scan_and_keeps_analysed_photos() {
        let mut s = incremental_state(false);
        s.gallery_access_changed(readable_gallery(false));
        let stopped = s.gallery.scan_token;
        assert_eq!(
            s.gallery_scan_done(stopped, false),
            scan_command(stopped + 1, false)
        );
        assert!(s.gallery_scan_done(stopped + 1, false).is_empty());
        assert_eq!(
            s.gallery_access_changed(readable_gallery(false)),
            scan_command(stopped + 2, false)
        );
        assert_eq!(s.gallery.photos.len(), 1);
        assert_eq!(s.known_photos(false).len(), 1);
    }

    #[test]
    fn scan_progress_never_falls_and_never_exceeds_the_total() {
        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        assert_eq!(s.gallery.progress, None);
        for (done, total, expected) in [
            (320, 963, (320, 963)),
            (100, 963, (320, 963)),
            (2000, 963, (963, 963)),
        ] {
            s.gallery_progress(1, done, total);
            assert_eq!(s.gallery.progress, Some(expected));
        }
    }

    #[test]
    fn scan_progress_ignores_outdated_scans_and_a_missing_total() {
        let mut s = AppState::new();
        s.gallery_progress(0, 1, 2);
        s.start_gallery(readable_gallery(false));
        s.gallery_progress(9, 1, 2);
        s.gallery_progress(1, 0, 0);
        assert_eq!(s.gallery.progress, None);
    }

    #[test]
    fn scan_progress_ends_with_the_scan_and_restarts_with_the_next() {
        for complete in [true, false] {
            let mut s = AppState::new();
            s.start_gallery(readable_gallery(false));
            s.gallery_progress(1, 5, 9);
            s.gallery_scan_done(1, complete);
            assert_eq!(s.gallery.progress, None);
            s.gallery_progress(1, 6, 9);
            assert_eq!(s.gallery.progress, None);
        }
        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        s.gallery_progress(1, 5, 9);
        s.start_gallery_scan();
        assert_eq!(s.gallery.progress, None);
    }

    #[test]
    fn resume_marker_is_cleared_when_a_scan_starts() {
        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        s.gallery_access_changed(readable_gallery(false));
        assert_eq!(s.gallery_scan_done(1, false), scan_command(2, false));
        assert!(!s.gallery.resume_seen);
        assert!(s.gallery_scan_done(2, false).is_empty());
        // A failure without a resume in between leaves the scan stopped, as before.
        assert!(!s.gallery.scanning);
    }

    #[test]
    fn healthy_scan_with_a_resume_in_between_is_not_restarted() {
        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        // E.g. a permission dialog closes while the scan runs.
        assert!(s.gallery_access_changed(readable_gallery(false)).is_empty());
        assert_eq!(s.gallery_scan_done(1, true), [older(2, false)]);
        assert!(s.gallery.scan_complete && !s.gallery.scanning && !s.gallery.resume_seen);
    }

    #[test]
    fn done_after_clear_or_revoke_changes_nothing() {
        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        assert_eq!(
            s.gallery_access_changed(AccessFacts::default()),
            [GalleryCommand::CancelScan, DELETE_ALL]
        );
        assert!(s.gallery_scan_done(1, true).is_empty());
        assert!(!s.gallery.scan_complete && !s.gallery.scanning);

        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        assert_eq!(
            s.dismiss_gallery_card(),
            [GalleryCommand::CancelScan, DELETE_ALL]
        );
        s.gallery_access_changed(readable_gallery(false));
        assert!(s.gallery_scan_done(1, true).is_empty());
        assert!(!s.gallery.scan_complete && !s.gallery.scanning);
    }

    #[test]
    fn done_with_an_unknown_token_is_ignored() {
        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        assert!(s.gallery_scan_done(99, true).is_empty());
        assert!(s.gallery.scanning && s.gallery.pending.is_some());
    }

    #[test]
    fn gallery_revoke_clears_data_and_ignores_late_batches() {
        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        let batch = GalleryBatch {
            kind: crate::platform::BatchKind::Base,
            photos: vec![crate::platform::PhotoRecord {
                id: 1,
                taken_utc_ms: Some(42),
                size: Some((640, 480)),
                ..Default::default()
            }],
        };
        s.gallery_batch(batch.clone());
        assert_eq!(s.gallery.photos.len(), 1);
        assert_eq!(
            s.gallery_access_changed(AccessFacts::default()),
            [GalleryCommand::CancelScan, DELETE_ALL]
        );
        s.gallery_batch(batch);
        assert!(s.gallery.photos.is_empty());
    }

    #[test]
    fn gallery_partial_rescans_when_idle() {
        let mut s = answered_state();
        let partial = AccessFacts {
            selected: true,
            ..AccessFacts::default()
        };
        assert_eq!(
            s.start_gallery(partial),
            [
                GalleryCommand::Scan {
                    token: 1,
                    with_location: false
                },
                DELETE_ALL
            ]
        );
        assert!(s.gallery_access_changed(partial).is_empty());
        assert_eq!(s.gallery_scan_done(1, true), [older(2, false)]);
        assert_eq!(
            s.gallery_access_changed(partial),
            [GalleryCommand::Scan {
                token: 3,
                with_location: false
            }]
        );
    }

    #[test]
    fn gallery_batches_only_keep_gps_with_live_consent() {
        let mut s = AppState::new();
        s.settings.gallery.location = LocationConsent::Declined;
        s.start_gallery(readable_gallery(true));
        s.gallery_batch(GalleryBatch {
            kind: crate::platform::BatchKind::Base,
            photos: vec![crate::platform::PhotoRecord {
                id: 1,
                taken_utc_ms: Some(42),
                size: Some((640, 480)),
                ..Default::default()
            }],
        });
        let record = crate::platform::PhotoRecord {
            id: 1,
            gps: Some(collage_core::suggest::GeoPoint {
                lat: 47.0,
                lon: 8.0,
            }),
            ..Default::default()
        };
        s.gallery_batch(GalleryBatch {
            kind: crate::platform::BatchKind::Locations,
            photos: vec![record.clone()],
        });
        assert!(s.gallery.photos.get(&1).is_some_and(|p| p.gps.is_none()));
        s.settings.gallery.location = LocationConsent::Granted;
        s.gallery_batch(GalleryBatch {
            kind: crate::platform::BatchKind::Locations,
            photos: vec![record],
        });
        assert!(s.gallery.photos.get(&1).is_some_and(|p| p.gps.is_some()));
        s.set_location_enabled(false);
        assert!(s.gallery.photos.get(&1).is_some_and(|p| p.gps.is_none()));
    }

    #[test]
    fn gallery_catalog_and_criterion_have_a_back_chain() {
        let mut s = AppState::new();
        assert!(!s.open_criterion(Criterion::Event));
        assert!(s.open_catalog());
        assert!(s.open_criterion(Criterion::Event));
        assert_eq!(s.screen, Screen::CatalogCriterion(Criterion::Event));
        for screen in [Screen::Catalog, Screen::Start] {
            assert_eq!(s.request_back(), BackOutcome::Handled);
            assert_eq!(s.screen, screen);
        }
        assert_eq!(s.request_back(), BackOutcome::NotHandled);
    }

    pub(super) fn suggestion(
        criterion: Criterion,
        photos: &[u64],
        newest_utc_ms: i64,
    ) -> collage_core::suggest::Suggestion {
        collage_core::suggest::Suggestion {
            criterion,
            title: collage_core::suggest::SuggestionTitle::Day(Date {
                year: 2026,
                month: 12,
                day: 15,
            }),
            photos: photos.to_vec(),
            group_size: photos.len(),
            score: 1.0,
            newest_utc_ms,
        }
    }

    /// A readable gallery with these suggestions; `start` holds the start picks.
    pub(super) fn suggestion_state(
        suggestions: Vec<collage_core::suggest::Suggestion>,
        start: Vec<usize>,
    ) -> AppState {
        let mut state = answered_state();
        state.start_gallery(readable_gallery(false));
        state.gallery.start_cards = start
            .iter()
            .filter_map(|index| suggestions.get(*index).cloned())
            .collect();
        for id in suggestions.iter().flat_map(|item| item.photos.iter()) {
            state.gallery.photos.insert(*id, analyze_photo(*id));
            state.gallery.seen.insert(*id);
        }
        state.gallery.suggestions = suggestions;
        state.gallery.refresh_card_keys();
        state
    }

    fn calm_result(state: &mut AppState, suggestions: Vec<collage_core::suggest::Suggestion>) {
        for id in suggestions.iter().flat_map(|item| &item.photos) {
            state
                .gallery
                .photos
                .entry(*id)
                .or_insert_with(|| analyze_photo(*id));
        }
        let start = collage_core::suggest::pick_for_start(&suggestions, &SuggestParams::default());
        state.gallery.dirty = false;
        state.finish_suggest(SuggestResult {
            seq: state.gallery.suggest_seq,
            suggestions,
            start,
        });
    }

    fn named(mut card: Suggestion, name: &str) -> Suggestion {
        card.title = SuggestionTitle::NamedPlace {
            name: name.into(),
            original: Box::new(base_title(&card.title).clone()),
        };
        card
    }

    /// A place card on the start screen with its preview open.
    fn viewing_a_place(card: &Suggestion) -> AppState {
        let mut s = suggestion_state(vec![card.clone()], vec![0]);
        let key = s.gallery.card_keys.key(&card.photos).unwrap();
        assert!(s.view_suggestion(key));
        s
    }

    #[test]
    fn a_pack_change_keeps_cards_and_preview_but_rejects_the_running_result() {
        let old = named(suggestion(Criterion::Trip, &[1, 2, 3], 1), "Alt");
        let new = named(old.clone(), "Neu");
        let mut s = viewing_a_place(&old);
        s.gallery.dirty = true;
        let running = s.begin_suggest(today_from(0, 0)).unwrap();

        s.place_packs_changed();
        assert_eq!(s.gallery.start_cards, std::slice::from_ref(&old));
        assert_eq!(s.screen, Screen::Preview);

        let again = s.finish_suggest(SuggestResult {
            seq: running.seq,
            suggestions: vec![new.clone()],
            start: vec![0],
        });
        assert!(again, "a new run with the new packs");
        assert_eq!(s.gallery.start_cards, std::slice::from_ref(&old));

        calm_result(&mut s, vec![new.clone()]);
        assert_eq!(s.gallery.start_cards, std::slice::from_ref(&new));
        let viewer = s.viewer.as_ref().unwrap();
        assert_eq!(viewer.current().unwrap().title.as_ref(), Some(&new.title));
    }

    #[test]
    fn held_cards_take_a_new_place_name() {
        let old = named(suggestion(Criterion::Trip, &[1, 2, 3], 1), "Alt");
        let new = named(old.clone(), "Neu");
        let mut s = suggestion_state(vec![old], vec![0]);
        s.gallery.scanning = true;
        calm_result(&mut s, vec![new.clone()]);
        assert_eq!(s.gallery.start_cards, [new]);
    }

    #[test]
    fn refusing_the_location_still_removes_named_cards_and_the_preview_at_once() {
        let old = named(suggestion(Criterion::Trip, &[1, 2, 3], 1), "Alt");
        let mut s = viewing_a_place(&old);
        s.settings.gallery.location = LocationConsent::Granted;
        s.set_location_enabled(false);
        assert!(s.gallery.start_cards.is_empty() && s.gallery.suggestions.is_empty());
        assert!(s.viewer.is_none());
    }

    #[test]
    fn gallery_calm_shown_cards_keep_their_place() {
        let old = suggestion(Criterion::SameDay, &[1, 2, 3], 1);
        let second = suggestion(Criterion::Event, &[4, 5, 6], 2);
        let mut s = suggestion_state(vec![old.clone(), second.clone()], vec![0, 1]);
        s.gallery
            .previews
            .insert(old.photos.clone(), SharedPixelBuffer::new(2, 2));
        let mut newer = suggestion(Criterion::SameDay, &[10, 11, 12], 3);
        newer.score = 2.0;
        calm_result(&mut s, vec![newer, second.clone()]);
        assert_eq!(s.gallery.start_cards, [old.clone(), second]);
        assert!(s.gallery.preview(&old.photos).is_some());
        assert_eq!(s.wanted_suggestions().first(), Some(&old.photos));
    }

    #[test]
    fn gallery_calm_free_places_fill_up() {
        let old = suggestion(Criterion::SameDay, &[1, 2, 3], 1);
        let mut s = suggestion_state(vec![old.clone()], vec![0]);
        let second = suggestion(Criterion::Event, &[7, 8, 9], 2);
        let third = suggestion(Criterion::Selfies, &[10, 11, 12], 3);
        calm_result(
            &mut s,
            vec![
                suggestion(Criterion::SameDay, &[4, 5, 6], 5),
                second.clone(),
                third.clone(),
            ],
        );
        assert_eq!(s.gallery.start_cards, [old, second, third]);
    }

    #[test]
    fn gallery_calm_full_start_shows_new_finds_only_in_the_catalog() {
        let cards = vec![
            suggestion(Criterion::SameDay, &[1, 2, 3], 1),
            suggestion(Criterion::Event, &[4, 5, 6], 2),
            suggestion(Criterion::Favorites, &[7, 8, 9], 3),
        ];
        let mut s = suggestion_state(cards.clone(), vec![0, 1, 2]);
        let new = suggestion(Criterion::Selfies, &[10, 11, 12], 4);
        calm_result(&mut s, vec![new.clone()]);
        assert_eq!(s.gallery.start_cards, cards);
        assert_eq!(s.gallery.suggestions, [new]);
    }

    #[test]
    fn gallery_calm_start_picks_again_after_the_scan() {
        let old = suggestion(Criterion::SameDay, &[1, 2, 3], 1);
        let new = suggestion(Criterion::Selfies, &[4, 5, 6], 2);
        let mut s = suggestion_state(vec![old.clone()], vec![0]);
        calm_result(&mut s, vec![new.clone()]);
        assert_eq!(s.gallery.start_cards, [old, new.clone()]);
        let token = s.gallery.scan_token;
        s.gallery_scan_done(token, true);
        calm_result(&mut s, vec![new.clone()]);
        assert_eq!(s.gallery.start_cards, [new]);
    }

    #[test]
    fn gallery_calm_tap_opens_the_shown_photos() {
        let old = suggestion(Criterion::SameDay, &[1, 2, 3], 1);
        let new = suggestion(Criterion::SameDay, &[4, 5, 6], 2);
        let mut s = suggestion_state(vec![old.clone()], vec![0]);
        let key = s.gallery.card_keys.key(&old.photos).unwrap();
        let token = s.gallery.scan_token;
        s.gallery_scan_done(token, true);
        calm_result(&mut s, vec![new]);
        assert_eq!(
            s.open_suggestion(key),
            [GalleryCommand::OpenPhotos { ids: old.photos }]
        );
    }

    #[test]
    fn gallery_calm_unknown_key_opens_nothing() {
        let mut s = suggestion_state(vec![suggestion(Criterion::SameDay, &[1, 2, 3], 1)], vec![0]);
        assert!(s.open_suggestion(-1).is_empty());
        assert!(s.open_suggestion(i32::MAX).is_empty());
        assert!(s.busy.is_none());
    }

    #[test]
    fn gallery_calm_location_off_removes_location_cards_at_once() {
        let location = suggestion(Criterion::Trip, &[1, 2, 3], 1);
        let plain = suggestion(Criterion::SameDay, &[4, 5, 6], 2);
        let mut s = suggestion_state(vec![location.clone(), plain.clone()], vec![0, 1]);
        let location_key = s.gallery.card_keys.key(&location.photos).unwrap();
        let plain_key = s.gallery.card_keys.key(&plain.photos).unwrap();
        s.set_location_enabled(false);
        assert_eq!(s.gallery.start_cards, std::slice::from_ref(&plain));
        assert!(s.gallery.scanning);
        assert!(s.open_suggestion(location_key).is_empty());
        assert_eq!(
            s.gallery.card_keys.photos(plain_key),
            Some(plain.photos.as_slice())
        );
    }

    #[test]
    fn gallery_calm_clear_removes_all_cards() {
        let card = suggestion(Criterion::SameDay, &[1, 2, 3], 1);
        for disable in [true, false] {
            let mut s = suggestion_state(vec![card.clone()], vec![0]);
            let old = s.gallery.card_keys.key(&card.photos).unwrap();
            if disable {
                s.set_suggestions_enabled(false);
            } else {
                s.gallery_access_changed(AccessFacts::default());
            }
            assert!(s.gallery.start_cards.is_empty());
            assert!(s.gallery.card_keys.photos(old).is_none());
            assert!(s.open_suggestion(old).is_empty());
            s.set_suggestions_enabled(true);
            s.start_gallery(readable_gallery(false));
            calm_result(&mut s, vec![card.clone()]);
            assert!(
                s.gallery
                    .card_keys
                    .key(&card.photos)
                    .is_some_and(|key| key > old)
            );
        }
    }

    #[test]
    fn gallery_calm_missing_photos_remove_the_card() {
        let old = suggestion(Criterion::SameDay, &[1, 2, 3], 1);
        let mut s = suggestion_state(vec![old.clone()], vec![0]);
        let key = s.gallery.card_keys.key(&old.photos).unwrap();
        s.gallery.photos.remove(&2);
        s.finish_suggest(SuggestResult {
            seq: s.gallery.suggest_seq,
            suggestions: vec![old],
            start: vec![0],
        });
        assert!(s.gallery.start_cards.is_empty() && s.gallery.suggestions.is_empty());
        assert!(s.gallery.card_keys.photos(key).is_none());
        assert!(s.open_suggestion(key).is_empty());
    }

    #[test]
    fn gallery_calm_stale_results_change_nothing() {
        let old = suggestion(Criterion::SameDay, &[1, 2, 3], 1);
        let mut s = suggestion_state(vec![old.clone()], vec![0]);
        s.finish_suggest(SuggestResult {
            seq: s.gallery.suggest_seq.wrapping_add(1),
            suggestions: Vec::new(),
            start: Vec::new(),
        });
        assert_eq!(s.gallery.start_cards, [old]);
    }

    #[test]
    fn gallery_calm_cancelled_scan_ends_the_hold() {
        let old = suggestion(Criterion::SameDay, &[1, 2, 3], 1);
        let new = suggestion(Criterion::Selfies, &[4, 5, 6], 2);
        let mut s = suggestion_state(vec![old], vec![0]);
        give_thumbnails(&mut s, [1, 2, 3]);
        assert!(s.begin_analyze().is_some());
        s.gallery_scan_done(s.gallery.scan_token, false);
        assert!(!s.gallery.hold_start());
        calm_result(&mut s, vec![new.clone()]);
        assert_eq!(s.gallery.start_cards, [new]);
    }

    #[test]
    fn gallery_calm_holds_until_colors_finish_after_scan() {
        let old = suggestion(Criterion::SameDay, &[1, 2, 3], 1);
        let new = suggestion(Criterion::SameDay, &[4, 5, 6], 2);
        let mut s = suggestion_state(vec![old.clone()], vec![0]);
        give_thumbnails(&mut s, [1]);
        let job = s.begin_analyze().unwrap();
        s.gallery_scan_done(s.gallery.scan_token, true);
        calm_result(&mut s, vec![new.clone()]);
        assert_eq!(s.gallery.start_cards, [old]);
        s.finish_analyze(AnalyzeResult {
            seq: job.seq,
            colors: vec![(1, some_colors())],
            failed: Vec::new(),
        });
        calm_result(&mut s, vec![new.clone()]);
        assert_eq!(s.gallery.start_cards, [new]);
    }

    pub(super) fn give_thumbnails(state: &mut AppState, ids: impl IntoIterator<Item = u64>) {
        for id in ids {
            state
                .gallery
                .thumbnails
                .insert(id, PathBuf::from(format!("t{id}.jpg")));
        }
    }

    pub(super) fn preview_ok(state: &AppState, ids: &[u64]) -> PreviewResult {
        PreviewResult {
            seq: state.gallery.preview_seq,
            ids: ids.to_vec(),
            pixels: Ok(SharedPixelBuffer::<Rgba8Pixel>::new(1, 1)),
        }
    }

    #[test]
    fn gallery_open_suggestion_without_collage_starts_picking() {
        let mut s = suggestion_state(vec![suggestion(Criterion::Event, &[4, 5, 6], 1)], vec![]);
        s.screen = Screen::CatalogCriterion(Criterion::Event);
        assert_eq!(
            s.open_suggestion(1),
            [GalleryCommand::OpenPhotos { ids: vec![4, 5, 6] }]
        );
        assert_eq!(s.screen, Screen::Preview);
        assert_eq!(s.busy, Some(Busy::Picking));
        assert!(!s.confirm_new_collage && s.pending_open.is_none());
    }

    #[test]
    fn gallery_open_suggestion_goes_through_images_picked_like_a_pick() {
        let mut opened =
            suggestion_state(vec![suggestion(Criterion::Event, &[1, 2, 3], 1)], vec![0]);
        assert_eq!(opened.open_suggestion(1).len(), 1);
        let mut picked = AppState::new();
        assert!(picked.begin_picking());
        // The platform answers an open exactly like a pick: with the copied paths.
        let from_open = opened.begin_loading(paths(3));
        let from_pick = picked.begin_loading(paths(3));
        assert!(from_open.is_some());
        assert_eq!(from_open, from_pick);
        let Some(request) = from_open else {
            return;
        };
        // Not append mode: no kept images are reloaded and nothing was skipped.
        assert!(request.reload.is_empty() && !request.truncated);
        assert_eq!(request.paths, paths(3));
        let results = (0..3)
            .map(|i| Ok(loaded_at(&format!("img-{i}"), 10, 10)))
            .collect();
        opened.finish_loading(request, results, 0);
        assert_eq!(opened.screen, Screen::Editor);
        assert_eq!(opened.images.len(), 3);
        assert!(opened.busy.is_none());
    }

    #[test]
    fn gallery_open_suggestion_with_retained_collage_asks_first() {
        let retained = || {
            let mut s = retained_editor();
            s.settings.gallery.photos_consent_version = CONSENT_TEXT_VERSION;
            s.request_back();
            s.start_gallery(readable_gallery(false));
            s.gallery.suggestions = vec![suggestion(Criterion::Event, &[7, 8], 1)];
            s.gallery.start_cards = s.gallery.suggestions.clone();
            s.gallery.photos.insert(7, analyze_photo(7));
            s.gallery.photos.insert(8, analyze_photo(8));
            s.gallery.refresh_card_keys();
            s
        };

        let mut s = retained();
        assert!(s.open_suggestion(1).is_empty());
        assert!(s.confirm_new_collage && s.collage.is_some() && s.busy.is_none());
        assert_eq!(s.pending_open, Some(vec![7, 8]));
        assert_eq!(
            s.confirm_new_collage(),
            [GalleryCommand::OpenPhotos { ids: vec![7, 8] }]
        );
        assert!(s.collage.is_none() && !s.confirm_new_collage && s.pending_open.is_none());
        assert_eq!(s.screen, Screen::Preview);
        assert_eq!(s.busy, Some(Busy::Picking));

        let mut s = retained();
        s.open_suggestion(1);
        s.cancel_new_collage();
        assert!(s.collage.is_some() && s.pending_open.is_none() && s.busy.is_none());
        assert!(s.confirm_new_collage().is_empty());

        let mut s = retained();
        s.open_suggestion(1);
        assert_eq!(s.request_back(), BackOutcome::Handled);
        assert!(s.collage.is_some() && s.pending_open.is_none() && !s.confirm_new_collage);
        assert!(s.busy.is_none());
    }

    #[test]
    fn gallery_open_suggestion_refused_while_busy_dialog_or_bad_key() {
        let make = || suggestion_state(vec![suggestion(Criterion::Event, &[1, 2], 1)], vec![0]);
        let mut s = make();
        assert!(s.open_suggestion(0).is_empty() && s.open_suggestion(i32::MAX).is_empty());
        assert!(s.busy.is_none() && s.screen == Screen::Start);

        let mut s = make();
        s.busy = Some(Busy::Loading);
        assert!(s.open_suggestion(1).is_empty());
        assert_eq!(s.busy, Some(Busy::Loading));

        let mut s = make();
        s.confirm_share = true;
        assert!(s.open_suggestion(1).is_empty());
        assert!(s.busy.is_none());

        let mut s = make();
        s.screen = Screen::Editor;
        assert!(s.open_suggestion(1).is_empty());
        assert_eq!(s.screen, Screen::Editor);

        let mut s = make();
        s.gallery.suggestions = vec![suggestion(Criterion::Event, &[], 1)];
        s.gallery.refresh_card_keys();
        assert!(
            s.open_suggestion(s.gallery.card_keys.key(&[]).unwrap())
                .is_empty()
        );
    }

    #[test]
    fn gallery_begin_preview_takes_visible_first() {
        let suggestions = vec![
            suggestion(Criterion::Event, &[1, 2], 10),
            suggestion(Criterion::Event, &[3, 4], 30),
            suggestion(Criterion::SameDay, &[5, 6], 20),
        ];
        let mut s = suggestion_state(suggestions.clone(), vec![2]);
        give_thumbnails(&mut s, 1..=6);
        let (job, commands) = s.begin_preview();
        assert!(commands.is_empty());
        assert_eq!(job.map(|j| j.ids), Some(vec![5, 6]));

        let mut s = suggestion_state(suggestions.clone(), vec![2]);
        give_thumbnails(&mut s, 1..=6);
        s.screen = Screen::CatalogCriterion(Criterion::Event);
        let job = s.begin_preview().0;
        assert_eq!(job.as_ref().map(|j| j.ids.clone()), Some(vec![5, 6]));
        assert_eq!(job.map(|j| j.long_edge), Some(PREVIEW_LONG_EDGE));
        s.finish_preview(preview_ok(&s, &[5, 6]));
        assert_eq!(s.begin_preview().0.map(|j| j.ids), Some(vec![3, 4]));
        s.finish_preview(preview_ok(&s, &[3, 4]));
        assert_eq!(s.begin_preview().0.map(|j| j.ids), Some(vec![1, 2]));

        let mut s = suggestion_state(suggestions, vec![]);
        give_thumbnails(&mut s, 1..=6);
        s.screen = Screen::Catalog;
        // One suggestion per non-empty criterion in catalogue order; SameDay (K1) comes before Event (K2).
        assert_eq!(s.begin_preview().0.map(|j| j.ids), Some(vec![5, 6]));
    }

    #[test]
    fn gallery_begin_preview_requests_missing_thumbnails_once() {
        let mut s = suggestion_state(
            vec![
                suggestion(Criterion::Event, &[1, 2], 30),
                suggestion(Criterion::Event, &[3, 4], 10),
            ],
            vec![],
        );
        s.screen = Screen::CatalogCriterion(Criterion::Event);
        give_thumbnails(&mut s, [2, 3, 4]);
        let (job, commands) = s.begin_preview();
        assert_eq!(job.map(|j| j.ids), Some(vec![3, 4]));
        assert_eq!(
            commands,
            [GalleryCommand::PrepareThumbnails { ids: vec![1] }]
        );
        s.finish_preview(preview_ok(&s, &[3, 4]));
        let (job, commands) = s.begin_preview();
        assert!(job.is_none() && commands.is_empty());
        give_thumbnails(&mut s, [1]);
        let (job, commands) = s.begin_preview();
        assert_eq!(job.map(|j| j.ids), Some(vec![1, 2]));
        assert!(commands.is_empty());
    }

    #[test]
    fn gallery_only_one_preview_job_in_flight() {
        let mut s = suggestion_state(
            vec![
                suggestion(Criterion::Event, &[1], 1),
                suggestion(Criterion::SameDay, &[2], 1),
            ],
            vec![0, 1],
        );
        give_thumbnails(&mut s, [1, 2]);
        assert!(s.begin_preview().0.is_some());
        assert!(s.begin_preview().0.is_none());
        s.preview_spawn_failed();
        assert!(s.begin_preview().0.is_some());
    }

    #[test]
    fn gallery_previews_are_capped_at_sixty_keeping_wanted_ones() {
        let suggestions: Vec<_> = (0..5)
            .map(|i| {
                suggestion(
                    Criterion::Event,
                    &[i + 1],
                    i64::try_from(i).unwrap_or_default(),
                )
            })
            .collect();
        let mut s = suggestion_state(suggestions, vec![]);
        s.screen = Screen::CatalogCriterion(Criterion::Event);
        give_thumbnails(&mut s, 1..=5);
        assert!(s.begin_preview().0.is_some());
        for i in 0..60_u64 {
            s.gallery
                .previews
                .insert(vec![1000 + i], SharedPixelBuffer::<Rgba8Pixel>::new(1, 1));
        }
        for i in 1..=5_u64 {
            s.finish_preview(preview_ok(&s, &[i]));
            assert!(s.gallery.previews.len() <= MAX_PREVIEWS);
        }
        assert_eq!(s.gallery.previews.len(), MAX_PREVIEWS);
        assert!((1..=5_u64).all(|i| s.gallery.preview(&[i]).is_some()));
    }

    #[test]
    fn gallery_style_change_invalidates_previews() {
        let mut s = suggestion_state(
            vec![
                suggestion(Criterion::Event, &[1], 1),
                suggestion(Criterion::SameDay, &[2], 1),
            ],
            vec![0, 1],
        );
        give_thumbnails(&mut s, [1, 2]);
        let first = s.begin_preview().0;
        assert_eq!(first.as_ref().map(|j| j.aspect), Some(s.settings.aspect));
        let old = preview_ok(&s, &[1]);
        s.finish_preview(preview_ok(&s, &[1]));
        assert!(s.gallery.preview(&[1]).is_some());
        let second = s.begin_preview().0;
        assert!(second.is_some());
        s.settings.aspect = AspectRatio::Landscape16x9;
        // The running job is outdated: nothing new starts, the old result is dropped.
        assert!(s.begin_preview().0.is_none());
        assert!(s.gallery.previews.is_empty());
        s.finish_preview(old);
        assert!(s.gallery.previews.is_empty());
        let job = s.begin_preview().0;
        assert_eq!(job.map(|j| j.aspect), Some(AspectRatio::Landscape16x9));
    }

    #[test]
    fn gallery_failed_preview_is_not_retried() {
        let mut s = suggestion_state(vec![suggestion(Criterion::Event, &[1], 1)], vec![0]);
        give_thumbnails(&mut s, [1]);
        assert!(s.begin_preview().0.is_some());
        s.finish_preview(PreviewResult {
            seq: s.gallery.preview_seq,
            ids: vec![1],
            pixels: Err(CoreError::NoImages),
        });
        assert!(s.gallery.previews.is_empty());
        let (job, commands) = s.begin_preview();
        assert!(job.is_none() && commands.is_empty());
    }

    #[test]
    fn gallery_navigation_is_blocked_in_the_editor_or_behind_a_dialog() {
        let mut s = AppState::new();
        s.screen = Screen::Editor;
        assert!(!s.open_catalog() && !s.open_explainer(Permission::Photos));
        s.screen = Screen::Start;
        s.confirm_new_collage = true;
        assert!(!s.open_catalog() && !s.open_explainer(Permission::Photos));
        s.confirm_new_collage = false;
        s.busy = Some(Busy::Exporting);
        assert!(!s.open_catalog() && !s.open_explainer(Permission::Photos));
    }

    #[test]
    fn gallery_explainer_restores_its_origin() {
        for start in [Screen::Start, Screen::Catalog, Screen::Settings] {
            let mut s = AppState::new();
            s.screen = start;
            assert!(s.open_explainer(Permission::Photos));
            assert_eq!(s.request_back(), BackOutcome::Handled);
            assert_eq!(s.screen, start);
            assert!(!s.settings.gallery.photos_asked);
            assert!(s.open_explainer(Permission::Photos));
            s.explainer_dismiss();
            assert_eq!(s.screen, start);
            assert!(s.explainer_continue().is_empty());
        }
    }

    #[test]
    fn gallery_only_explainer_continue_requests_photos() {
        let mut s = AppState::new();
        assert!(s.explainer_continue().is_empty());
        assert!(s.open_explainer(Permission::Photos));
        assert_eq!(s.explainer_continue(), [GalleryCommand::RequestPhotos]);
        assert!(s.settings.gallery.photos_asked && s.take_unsaved_settings());
        assert!(s.explainer_continue().is_empty());
    }

    #[test]
    fn gallery_permanent_denial_uses_settings() {
        let mut s = AppState::new();
        s.settings.gallery.photos_asked = true;
        s.start_gallery(AccessFacts::default());
        s.open_explainer(Permission::Photos);
        assert_eq!(s.explainer_continue(), [GalleryCommand::OpenAppSettings]);
    }

    #[test]
    fn gallery_location_explainer_is_only_automatic_after_photo_request() {
        let mut s = answered_state();
        s.start_gallery(readable_gallery(false));
        assert_eq!(s.screen, Screen::Start);
        let mut s = answered_state();
        s.open_explainer(Permission::Photos);
        s.explainer_continue();
        s.gallery_access_changed(readable_gallery(false));
        assert_eq!(s.screen, Screen::Explain(Permission::Location));
        s.request_back();
        s.gallery_access_changed(readable_gallery(false));
        assert_eq!(s.screen, Screen::Start);
        assert_eq!(s.settings.gallery.location, LocationConsent::Declined);
    }

    #[test]
    fn gallery_location_continue_records_consent_and_requests_once() {
        let mut s = AppState::new();
        assert!(s.set_location_enabled(true).is_empty());
        assert_eq!(s.settings.gallery.location, LocationConsent::Unasked);
        assert_eq!(s.explainer_continue(), [GalleryCommand::RequestLocation]);
        assert_eq!(s.settings.gallery.location, LocationConsent::Granted);
        assert!(s.explainer_continue().is_empty());
    }

    #[test]
    fn gallery_declined_location_is_not_read_after_scan() {
        let mut s = answered_state();
        s.open_explainer(Permission::Location);
        s.explainer_dismiss();
        assert_eq!(s.settings.gallery.location, LocationConsent::Declined);
        assert_eq!(
            s.start_gallery(readable_gallery(true)),
            [
                GalleryCommand::Scan {
                    token: 1,
                    with_location: false
                },
                DELETE_ALL
            ]
        );
        assert_eq!(s.gallery_scan_done(1, true), [older(2, false)]);
    }

    #[test]
    fn gallery_dismiss_card_turns_suggestions_off_and_enabling_rescans() {
        let mut s = AppState::new();
        s.start_gallery(readable_gallery(false));
        assert_eq!(
            s.dismiss_gallery_card(),
            [GalleryCommand::CancelScan, DELETE_ALL]
        );
        assert!(
            !s.settings.gallery.suggestions && s.gallery.photos.is_empty() && !s.gallery.scanning
        );
        assert_eq!(
            s.set_suggestions_enabled(true),
            [GalleryCommand::Scan {
                token: 2,
                with_location: false
            }]
        );
    }

    #[test]
    fn restart_notice_is_a_persistent_error_on_the_start_screen() {
        let mut state = AppState::new();
        state.show_restart_notice();
        assert_eq!(state.screen, Screen::Start);
        let message = state.message.unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, texts::RESTARTED);
    }

    #[test]
    fn restart_notice_is_not_hidden_by_the_success_timer() {
        let mut state = AppState::new();
        state.show_restart_notice();
        state.expire_message(state.message_seq);
        assert_eq!(state.message.unwrap().text, texts::RESTARTED);
    }

    fn loaded(width: u32, height: u32) -> LoadedImage {
        LoadedImage {
            path: "test.png".into(),
            width,
            height,
            preview: SharedPixelBuffer::<Rgba8Pixel>::new(width.min(64), height.min(64)),
        }
    }

    /// Starts loading with `MAX_IMAGES` distinct paths, so any number of results fits.
    fn begin(state: &mut AppState) -> LoadRequest {
        state.begin_loading(paths(MAX_IMAGES)).unwrap()
    }

    pub(super) fn paths(count: usize) -> Vec<PathBuf> {
        (0..count).map(|i| format!("img-{i}").into()).collect()
    }

    pub(super) fn loaded_at(path: &str, width: u32, height: u32) -> LoadedImage {
        LoadedImage {
            path: path.into(),
            ..loaded(width, height)
        }
    }

    fn broken() -> Result<LoadedImage, CoreError> {
        Err(CoreError::InvalidImageSize {
            width: 0,
            height: 0,
        })
    }

    /// Editor state with `sizes.len()` images and a 300x300 px canvas.
    fn editor(sizes: &[(u32, u32)]) -> AppState {
        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(
            request,
            sizes.iter().map(|&(w, h)| Ok(loaded(w, h))).collect(),
            0,
        );
        state.set_canvas_area(300.0, 300.0);
        state.touch_target = 48.0;
        state
    }

    fn collage(state: &AppState) -> &Collage {
        state.collage.as_ref().unwrap()
    }

    fn image_ids(state: &AppState) -> Vec<u32> {
        collage(state)
            .cells()
            .iter()
            .map(|c| c.image.id().0)
            .collect()
    }

    fn center_of_cell(state: &AppState, cell: u32) -> (f32, f32) {
        let rect = collage(state)
            .placements()
            .into_iter()
            .find(|p| p.cell == CellId(cell))
            .unwrap()
            .rect;
        let c = rect.center();
        (c.x * 300.0, c.y * 300.0)
    }

    #[test]
    fn loading_images_opens_the_editor_with_first_template() {
        let state = editor(&[(100, 50), (50, 100), (80, 80)]);
        assert_eq!(state.screen, Screen::Editor);
        assert_eq!(collage(&state).cells().len(), 3);
        assert_eq!(state.template_index, Some(0));
        assert!(!state.templates.is_empty());
        assert!(state.busy.is_none());
        assert_eq!(state.message, None);
    }

    #[test]
    fn loading_one_and_max_images_works() {
        assert_eq!(collage(&editor(&[(10, 10)])).cells().len(), 1);
        let many = vec![(10, 10); MAX_IMAGES];
        assert_eq!(collage(&editor(&many)).cells().len(), MAX_IMAGES);
    }

    #[test]
    fn saved_success_shows_success_message() {
        let mut state = AppState::new();
        state.save_finished(Ok(()));
        assert_eq!(state.success_seq(), Some(state.message_seq));
        let message = state.message.unwrap();
        assert_eq!(message.kind, MessageKind::Success);
        assert_eq!(message.text, texts::SAVED);
    }

    #[test]
    fn expire_hides_the_success_message_it_was_armed_for() {
        let mut state = AppState::new();
        state.show_success("ok");
        let seq = state.success_seq().unwrap();
        state.expire_message(seq);
        assert_eq!(state.message, None);
        assert_eq!(state.success_seq(), None);
    }

    #[test]
    fn expire_ignores_a_newer_message() {
        let mut state = AppState::new();
        state.show_success("first");
        let old = state.success_seq().unwrap();
        state.show_success("second");
        state.expire_message(old);
        assert_eq!(state.message.as_ref().unwrap().text, "second");
    }

    #[test]
    fn expire_keeps_errors_and_notices() {
        let mut state = AppState::new();
        state.show_error("bad");
        state.expire_message(state.message_seq);
        assert_eq!(state.message.as_ref().unwrap().kind, MessageKind::Error);
        state.show_notice("fyi");
        state.expire_message(state.message_seq);
        assert_eq!(state.message.as_ref().unwrap().kind, MessageKind::Notice);
        assert_eq!(state.success_seq(), None);
    }

    #[test]
    fn every_message_gets_a_new_seq() {
        let mut state = AppState::new();
        let mut seen = Vec::new();
        state.show_error("a");
        seen.push(state.message.as_ref().unwrap().seq);
        state.show_notice("b");
        seen.push(state.message.as_ref().unwrap().seq);
        state.show_success("c");
        seen.push(state.message.as_ref().unwrap().seq);
        assert!(seen.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(state.message_seq, seen[2]);
    }

    fn too_large() -> Result<LoadedImage, CoreError> {
        Err(CoreError::ImageTooLarge {
            width: 20000,
            height: 20000,
        })
    }

    #[test]
    fn loading_reports_too_large_images_separately() {
        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(
            request,
            vec![Ok(loaded(10, 10)), too_large(), Ok(loaded(20, 10))],
            0,
        );
        assert_eq!(state.screen, Screen::Editor);
        assert_eq!(collage(&state).cells().len(), 2);
        let message = state.message.unwrap();
        assert_eq!(message.kind, MessageKind::Notice);
        assert_eq!(message.text, texts::images_too_large(1));
    }

    #[test]
    fn loading_reports_unreadable_and_too_large_together() {
        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(request, vec![Ok(loaded(10, 10)), broken(), too_large()], 0);
        let text = state.message.unwrap().text;
        assert!(text.contains(&texts::images_skipped(1)));
        assert!(text.contains(&texts::images_too_large(1)));
    }

    #[test]
    fn loading_only_too_large_images_explains_the_size() {
        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(request, vec![too_large(), too_large()], 0);
        assert_eq!(state.screen, Screen::Start);
        let message = state.message.unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, texts::images_too_large(2));

        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(request, vec![broken()], 0);
        assert_eq!(state.message.unwrap().text, texts::NO_IMAGES_LOADED);
    }

    #[test]
    fn late_loading_result_is_ignored_when_not_loading() {
        let mut state = AppState::new();
        let request = LoadRequest {
            paths: paths(1),
            truncated: false,
            max_edge: crate::images::PREVIEW_MAX_EDGE,
            reload: Vec::new(),
        };
        state.finish_loading(request.clone(), vec![Ok(loaded(10, 10))], 0);
        assert_eq!(state.screen, Screen::Start);
        assert!(state.collage.is_none());
        assert!(state.message.is_none());
        assert!(state.busy.is_none());

        state.busy = Some(Busy::Exporting);
        state.finish_loading(request, vec![Ok(loaded(10, 10))], 0);
        assert_eq!(state.screen, Screen::Start);
        assert_eq!(state.busy, Some(Busy::Exporting));
    }

    #[test]
    fn late_export_result_is_ignored_when_not_exporting() {
        let mut state = editor(&[(40, 30)]);
        assert_eq!(state.finish_export(Ok(vec![1])), None);
        assert!(state.busy.is_none());
        assert!(state.message.is_none());

        state.busy = Some(Busy::Loading);
        assert_eq!(state.finish_export(Err(CoreError::NoImages)), None);
        assert_eq!(state.busy, Some(Busy::Loading));
        assert!(state.message.is_none());
    }

    #[test]
    fn saved_failure_shows_error_message() {
        let mut state = AppState::new();
        state.save_finished(Err("nope".to_owned()));
        let message = state.message.unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, "nope");
    }

    #[test]
    fn shared_success_shows_no_message() {
        let mut state = AppState::new();
        state.share_finished(Ok(()));
        assert!(state.message.is_none());
    }

    #[test]
    fn shared_failure_shows_error_message() {
        let mut state = AppState::new();
        state.share_finished(Err("nope".to_owned()));
        let message = state.message.unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, "nope");
    }

    #[test]
    fn loading_skips_broken_images_with_a_notice() {
        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(
            request,
            vec![Ok(loaded(10, 10)), broken(), Ok(loaded(20, 10))],
            0,
        );
        assert_eq!(state.screen, Screen::Editor);
        assert_eq!(collage(&state).cells().len(), 2);
        let message = state.message.unwrap();
        assert_eq!(message.kind, MessageKind::Notice);
        assert!(message.text.contains("übersprungen"));
    }

    #[test]
    fn loading_counts_failed_copies_as_unreadable() {
        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(request, vec![Ok(loaded(10, 10)), Ok(loaded(20, 10))], 1);
        assert_eq!(state.screen, Screen::Editor);
        assert_eq!(collage(&state).cells().len(), 2);
        assert_eq!(state.message.unwrap().text, texts::images_skipped(1));
    }

    #[test]
    fn loading_only_broken_images_stays_on_start_with_error() {
        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(request, vec![broken(), broken()], 0);
        assert_eq!(state.screen, Screen::Start);
        assert!(state.collage.is_none());
        assert!(state.busy.is_none());
        assert_eq!(state.message.unwrap().kind, MessageKind::Error);
    }

    #[test]
    fn loading_nothing_shows_error() {
        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(request, Vec::new(), 0);
        assert_eq!(state.screen, Screen::Start);
        assert_eq!(state.message.unwrap().kind, MessageKind::Error);
    }

    #[test]
    fn truncation_is_reported() {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(MAX_IMAGES + 1)).unwrap();
        state.finish_loading(request, vec![Ok(loaded(10, 10))], 0);
        assert!(
            state
                .message
                .unwrap()
                .text
                .contains(&MAX_IMAGES.to_string())
        );
    }

    #[test]
    fn too_many_images_notice_names_the_cap() {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(MAX_IMAGES + 1)).unwrap();
        state.finish_loading(request, vec![Ok(loaded(10, 10))], 0);
        assert_eq!(
            state.message.unwrap().text,
            "Es werden nur die ersten 36 Bilder verwendet."
        );
    }

    #[test]
    fn many_images_load_into_the_editor_without_notice() {
        for count in [10, 12, 25, MAX_IMAGES] {
            let dir = std::env::temp_dir().join(format!(
                "dimuli-test-many_images-{count}-{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let edge = crate::images::preview_max_edge(count);
            let results: Vec<_> = (0..count)
                .map(|i| {
                    let path = dir.join(format!("{i}.png"));
                    let colour = image::Rgb([(i * 7) as u8, (i * 3) as u8, 255 - i as u8]);
                    image::RgbImage::from_pixel(16, 12, colour)
                        .save(&path)
                        .unwrap();
                    crate::images::load_image(&path, edge)
                })
                .collect();
            let _ = std::fs::remove_dir_all(&dir);

            let mut state = AppState::new();
            let request = begin(&mut state);
            state.finish_loading(request, results, 0);
            assert_eq!(state.screen, Screen::Editor, "count {count}");
            let collage = state.collage.as_ref().unwrap();
            assert_eq!(collage.cells().len(), count);
            assert!(state.message.is_none(), "no hint for {count} images");
            assert!((4..=6).contains(&state.templates.len()), "count {count}");
            assert_eq!(state.template_index, Some(0));

            state.set_canvas_area(411.0, 640.0);
            let collage = state.collage.as_ref().unwrap();
            let views = view::cell_views(
                collage,
                &state.images,
                state.canvas,
                SwapHighlight::default(),
                false,
            );
            assert_eq!(views.len(), count);
            assert!(views.iter().all(|v| v.width > 0.0 && v.height > 0.0));
        }
    }

    #[test]
    fn discard_truncated_paths_are_forgotten() {
        let mut state = AppState::new();
        let all = paths(MAX_IMAGES + 2);
        let request = state.begin_loading(all.clone()).unwrap();
        assert_eq!(request.paths, all[..MAX_IMAGES]);
        assert!(request.truncated);
        assert_eq!(state.take_discarded(), all[MAX_IMAGES..]);
    }

    #[test]
    fn discard_failed_results_are_forgotten() {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(3)).unwrap();
        state.finish_loading(
            request,
            vec![Ok(loaded_at("img-0", 10, 10)), broken(), too_large()],
            0,
        );
        assert_eq!(collage(&state).cells().len(), 1);
        assert_eq!(state.take_discarded(), paths(3)[1..]);
    }

    #[test]
    fn discard_refused_load_forgets_all_paths() {
        let mut state = editor(&[(10, 10)]);
        state.take_discarded();
        assert!(state.begin_loading(paths(3)).is_none());
        assert_eq!(state.take_discarded(), paths(3));
        assert_eq!(state.images.len(), 1);
    }

    #[test]
    fn discard_late_result_forgets_all_paths() {
        let mut state = AppState::new();
        let request = LoadRequest {
            paths: paths(2),
            truncated: false,
            max_edge: crate::images::PREVIEW_MAX_EDGE,
            reload: Vec::new(),
        };
        state.finish_loading(request, vec![Ok(loaded(10, 10)), Ok(loaded(10, 10))], 0);
        assert!(state.collage.is_none());
        assert_eq!(state.take_discarded(), paths(2));
    }

    #[test]
    fn discard_failed_loader_start_forgets_all_paths() {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(2)).unwrap();
        state.loading_failed(request);
        assert_eq!(state.screen, Screen::Start);
        assert_eq!(state.message.as_ref().unwrap().kind, MessageKind::Error);
        assert_eq!(state.take_discarded(), paths(2));
    }

    #[test]
    fn discard_new_collage_forgets_every_image_path() {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(3)).unwrap();
        let results = (0..3)
            .map(|i| Ok(loaded_at(&format!("img-{i}"), 10, 10)))
            .collect();
        state.finish_loading(request, results, 0);
        assert!(state.take_discarded().is_empty());
        state.request_back();
        assert!(state.take_discarded().is_empty());
        assert!(state.request_new_collage());
        state.confirm_new_collage();
        let mut forgotten = state.take_discarded();
        forgotten.sort();
        assert_eq!(forgotten, paths(3));
    }

    #[test]
    fn discard_successful_load_forgets_nothing() {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(3)).unwrap();
        let results = (0..3)
            .map(|i| Ok(loaded_at(&format!("img-{i}"), 10, 10)))
            .collect();
        state.finish_loading(request, results, 0);
        assert!(state.take_discarded().is_empty());
        assert!(state.take_discarded().is_empty());
    }

    #[test]
    fn discard_unbuildable_collage_forgets_every_path() {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(2)).unwrap();
        state.finish_loading(request, vec![broken(), broken()], 0);
        assert_eq!(state.take_discarded(), paths(2));
    }

    #[test]
    fn loading_cannot_start_twice() {
        let mut state = AppState::new();
        let request = begin(&mut state);
        assert!(state.begin_loading(paths(1)).is_none());
        state.loading_failed(request);
        assert!(state.busy.is_none());
        assert_eq!(state.message.unwrap().kind, MessageKind::Error);
    }

    /// An editor with 3 distinct paths, template 1, a non-default aspect, Warm and one zoomed cell.
    pub(super) fn retained_editor() -> AppState {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(3)).unwrap();
        let results = (0..3)
            .map(|i| Ok(loaded_at(&format!("img-{i}"), 10, 10)))
            .collect();
        state.finish_loading(request, results, 0);
        state.select_filter_preset(WARM);
        state
    }

    #[test]
    fn retained_back_in_the_editor_keeps_everything() {
        let mut state = retained_editor();
        let before = state.collage.clone();
        let template = state.template_index;
        let choice = state.filter_choice;
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Start);
        assert_eq!(state.collage, before);
        assert_eq!(state.template_index, template);
        assert_eq!(state.filter_choice, choice);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Warm));
        assert_eq!(state.images.len(), 3);
        assert!(!state.confirm_new_collage);
        assert!(state.take_discarded().is_empty());
    }

    #[test]
    fn retained_edit_collage_returns_to_the_unchanged_editor() {
        let mut state = retained_editor();
        let before = state.collage.clone();
        state.request_back();
        assert!(state.resume_editing());
        assert_eq!(state.screen, Screen::Editor);
        assert_eq!(state.collage, before);
        // The filter work continues (or is already done) once the editor is back.
        assert!(state.begin_filter().is_some() || state.filter_in_flight);

        let mut empty = AppState::new();
        assert!(!empty.resume_editing());

        let mut busy = retained_editor();
        busy.request_back();
        busy.busy = Some(Busy::Loading);
        assert!(!busy.resume_editing());

        let mut dialog = retained_editor();
        dialog.request_back();
        assert!(dialog.request_new_collage());
        assert!(!dialog.resume_editing());
        assert_eq!(dialog.screen, Screen::Start);
    }

    #[test]
    fn retained_new_collage_asks_and_discards_on_confirm() {
        let mut state = retained_editor();
        state.request_back();
        assert!(state.request_new_collage());
        assert!(state.confirm_new_collage);
        state.cancel_new_collage();
        assert!(!state.confirm_new_collage);
        assert!(state.collage.is_some());
        assert!(state.request_new_collage());
        state.confirm_new_collage();
        assert_eq!(state.screen, Screen::Start);
        assert!(state.collage.is_none());
        assert_eq!(state.images.len(), 0);
        assert!(!state.confirm_new_collage);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        assert_eq!(state.filter_intensity, 100);
        assert!(state.saved_export.is_none());
        let mut forgotten = state.take_discarded();
        forgotten.sort();
        assert_eq!(forgotten, paths(3));
    }

    #[test]
    fn retained_new_collage_is_refused_without_a_collage_in_the_editor_or_while_busy() {
        let mut state = AppState::new();
        assert!(!state.request_new_collage());

        let mut state = retained_editor();
        assert!(!state.request_new_collage());
        assert!(!state.confirm_new_collage);

        state.request_back();
        state.busy = Some(Busy::Loading);
        assert!(!state.request_new_collage());
        assert!(!state.confirm_new_collage);
    }

    #[test]
    fn retained_back_closes_the_dialog_then_closes_the_app() {
        let mut state = retained_editor();
        state.request_back();
        assert!(state.request_new_collage());
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(!state.confirm_new_collage);
        assert!(state.collage.is_some());
        assert_eq!(state.request_back(), BackOutcome::NotHandled);
    }

    #[test]
    fn retained_collage_open_follows_the_collage() {
        let mut state = AppState::new();
        assert!(!state.collage_open());
        let request = begin(&mut state);
        state.finish_loading(request, vec![Ok(loaded(10, 10))], 0);
        assert!(state.collage_open());
        state.request_back();
        assert!(state.collage_open());
        assert!(state.request_new_collage());
        state.confirm_new_collage();
        assert!(!state.collage_open());
    }

    #[test]
    fn retained_picking_appends_while_slots_are_free() {
        let mut state = retained_editor();
        state.request_back();
        assert!(state.begin_picking());
        assert_eq!(state.busy, Some(Busy::Picking));
        state.pick_cancelled();
        // At the cap picking is refused.
        let mut full = selection(MAX_IMAGES);
        assert!(!full.begin_picking());
        assert!(full.busy.is_none());
        assert!(full.request_new_collage());
        full.confirm_new_collage();
        assert!(full.begin_picking());
    }

    /// A retained collage on the start screen with `count` images `img-0..`, template 0, Warm done.
    fn selection(count: usize) -> AppState {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(count)).unwrap();
        let results = (0..count)
            .map(|i| Ok(loaded_at(&format!("img-{i}"), 10, 10)))
            .collect();
        state.finish_loading(request, results, 0);
        state.request_back();
        state
    }

    /// Like [`selection`], with Warm chosen and every preview filtered (so no filter job is pending).
    fn filtered_selection(count: usize) -> AppState {
        let mut state = selection(count);
        assert!(state.resume_editing());
        state.select_filter_preset(WARM);
        while let Some(job) = state.begin_filter() {
            run_filter(&mut state, job);
        }
        state.request_back();
        state
    }

    fn zoom_image(state: &mut AppState, cell: u32, factor: f32) {
        let collage = state.collage.as_mut().unwrap();
        collage
            .zoom(CellId(cell), factor, Vec2 { x: 0.5, y: 0.5 })
            .unwrap();
    }

    fn zoom_of(state: &AppState, image: u32) -> f32 {
        collage(state)
            .cells()
            .iter()
            .find(|c| c.image.id().0 == image)
            .unwrap()
            .transform
            .zoom()
    }

    fn names(templates: &[Template]) -> Vec<String> {
        templates.iter().map(|t| t.name().to_owned()).collect()
    }

    #[test]
    fn selection_remove_keeps_aspect_style_filter_and_framing() {
        let mut state = filtered_selection(3);
        state.resume_editing();
        state.select_aspect(1);
        state.set_spacing(0.03);
        zoom_image(&mut state, 1, 2.0);
        state.request_back();
        let before = collage(&state).clone();
        state.remove_image(0);
        let after = collage(&state);
        assert_eq!(after.cells().len(), 2);
        assert_eq!(image_ids(&state), vec![1, 2]);
        assert_eq!(after.aspect(), before.aspect());
        assert_eq!(after.style(), before.style());
        assert_eq!(after.adjustments(), before.adjustments());
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Warm));
        assert_eq!(state.filter_intensity, 100);
        assert!((zoom_of(&state, 1) - 2.0).abs() < 1e-4);
        assert_eq!(state.screen, Screen::Start);
    }

    #[test]
    fn selection_remove_rechooses_the_template_for_the_new_count() {
        let mut state = selection(3);
        state.remove_image(1);
        assert_eq!(names(&state.templates), names(&templates_for(2)));
        assert_eq!(state.template_index, Some(0));
        assert_eq!(collage(&state).cells().len(), 2);
    }

    #[test]
    fn selection_remove_forgets_only_the_removed_path() {
        let mut state = selection(3);
        state.remove_image(0);
        assert_eq!(state.take_discarded(), vec![PathBuf::from("img-0")]);
        assert_eq!(state.images.len(), 2);
        assert!(state.images.get(ImageId(0)).is_none());
    }

    #[test]
    fn selection_remove_of_the_thumbnail_source_drops_the_thumbnails() {
        let mut state = retained_editor();
        let job = state.begin_thumbnails().unwrap();
        assert_eq!(job.image, ImageId(0));
        state.finish_thumbnails(ThumbnailResult {
            image: job.image,
            thumbs: Ok(vec![SharedPixelBuffer::<Rgba8Pixel>::new(4, 4)]),
        });
        assert!(!state.images.preset_thumbnails().is_empty());
        state.request_back();
        state.remove_image(0);
        assert!(state.images.preset_thumbnails().is_empty());
        assert!(state.resume_editing());
        assert_eq!(state.begin_thumbnails().unwrap().image, ImageId(1));
    }

    #[test]
    fn selection_remove_of_the_last_image_returns_to_the_empty_start() {
        let mut state = filtered_selection(1);
        state.remove_image(0);
        assert!(state.collage.is_none());
        assert!(!state.collage_open());
        assert_eq!(state.screen, Screen::Start);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        assert_eq!(state.filter_intensity, 100);
        assert_eq!(state.take_discarded(), vec![PathBuf::from("img-0")]);
        assert_eq!(state.images.len(), 0);
    }

    #[test]
    fn selection_remove_ignores_bad_index_editor_busy_and_dialog() {
        let mut state = selection(3);
        let before = state.collage.clone();
        state.remove_image(-1);
        state.remove_image(3);
        state.remove_image(i32::MAX);
        assert_eq!(state.collage, before);

        state.busy = Some(Busy::Loading);
        state.remove_image(0);
        assert_eq!(state.collage, before);
        state.busy = None;

        assert!(state.request_new_collage());
        state.remove_image(0);
        assert_eq!(state.collage, before);
        state.cancel_new_collage();

        assert!(state.resume_editing());
        state.remove_image(0);
        assert_eq!(state.collage, before);
        assert_eq!(state.images.len(), 3);
        assert!(state.take_discarded().is_empty());
    }

    #[test]
    fn selection_remove_does_not_refilter_kept_images() {
        let mut state = filtered_selection(3);
        state.remove_image(1);
        assert!(state.resume_editing());
        assert!(state.begin_filter().is_none());
    }

    /// Starts an append pick and returns its request.
    fn add(state: &mut AppState, names: &[&str]) -> LoadRequest {
        let paths: Vec<PathBuf> = names.iter().map(PathBuf::from).collect();
        state.begin_loading(paths).unwrap()
    }

    fn finish_add(state: &mut AppState, request: LoadRequest) {
        let results = request
            .paths
            .iter()
            .map(|p| Ok(loaded_at(&p.to_string_lossy(), 10, 10)))
            .collect();
        state.finish_loading(request, results, 0);
    }

    #[test]
    fn selection_add_appends_after_the_kept_images_and_opens_the_editor() {
        let mut state = selection(2);
        state
            .collage
            .as_mut()
            .unwrap()
            .swap(CellId(0), CellId(1))
            .unwrap();
        assert!(state.begin_picking());
        let request = add(&mut state, &["new-a", "new-b"]);
        finish_add(&mut state, request);
        assert_eq!(image_ids(&state), vec![1, 0, 2, 3]);
        assert_eq!(state.screen, Screen::Editor);
        assert_eq!(names(&state.templates), names(&templates_for(4)));
        assert_eq!(state.template_index, Some(0));
        assert!(state.busy.is_none());
        assert!(state.take_discarded().is_empty());
    }

    #[test]
    fn selection_add_keeps_aspect_style_filter_and_framing() {
        let mut state = filtered_selection(2);
        state.resume_editing();
        state.select_aspect(2);
        state.set_padding(0.02);
        zoom_image(&mut state, 1, 2.0);
        state.request_back();
        let before = collage(&state).clone();
        let request = add(&mut state, &["new-a"]);
        finish_add(&mut state, request);
        let after = collage(&state);
        assert_eq!(after.cells().len(), 3);
        assert_eq!(after.aspect(), before.aspect());
        assert_eq!(after.style(), before.style());
        assert_eq!(after.adjustments(), before.adjustments());
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Warm));
        assert_eq!(state.filter_intensity, 100);
        assert!((zoom_of(&state, 1) - 2.0).abs() < 1e-4);
        assert!((zoom_of(&state, 2) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn selection_add_skips_paths_already_in_the_selection_without_forgetting_them() {
        let mut state = selection(2);
        let request = add(&mut state, &["img-0", "new-a"]);
        assert_eq!(request.paths, vec![PathBuf::from("new-a")]);
        finish_add(&mut state, request);
        assert_eq!(image_ids(&state), vec![0, 1, 2]);
        assert!(state.take_discarded().is_empty());
    }

    #[test]
    fn selection_add_with_only_duplicates_changes_nothing() {
        let mut state = selection(2);
        let before = state.collage.clone();
        assert!(state.begin_picking());
        assert!(
            state
                .begin_loading(vec!["img-0".into(), "img-1".into()])
                .is_none()
        );
        assert!(state.busy.is_none());
        assert_eq!(state.screen, Screen::Start);
        assert_eq!(state.collage, before);
        assert_eq!(state.images.len(), 2);
        assert!(state.take_discarded().is_empty());
    }

    #[test]
    fn selection_add_cuts_at_the_free_slots_and_forgets_the_tail() {
        let mut state = selection(MAX_IMAGES - 2);
        let request = add(&mut state, &["n-0", "n-1", "n-2", "n-3"]);
        assert_eq!(request.paths.len(), 2);
        assert!(request.truncated);
        assert_eq!(
            state.take_discarded(),
            vec![PathBuf::from("n-2"), PathBuf::from("n-3")]
        );
        finish_add(&mut state, request);
        assert_eq!(collage(&state).cells().len(), MAX_IMAGES);
        assert_eq!(state.screen, Screen::Editor);
        assert!(
            state
                .message
                .as_ref()
                .unwrap()
                .text
                .contains(&MAX_IMAGES.to_string())
        );
    }

    #[test]
    fn selection_add_with_only_failures_keeps_the_retained_collage() {
        let mut state = selection(3);
        let before = state.collage.clone();
        let request = add(&mut state, &["bad-a", "bad-b"]);
        state.finish_loading(request, vec![broken(), broken()], 0);
        assert_eq!(state.collage, before);
        assert_eq!(state.images.len(), 3);
        assert_eq!(state.screen, Screen::Start);
        assert!(state.busy.is_none());
        assert_eq!(state.message.as_ref().unwrap().kind, MessageKind::Error);
        assert_eq!(
            state.take_discarded(),
            vec![PathBuf::from("bad-a"), PathBuf::from("bad-b")]
        );
    }

    #[test]
    fn selection_add_loading_failed_keeps_the_retained_collage() {
        let mut state = selection(3);
        let before = state.collage.clone();
        let request = add(&mut state, &["n-0", "n-1"]);
        state.loading_failed(request);
        assert_eq!(state.collage, before);
        assert_eq!(state.images.len(), 3);
        assert!(state.busy.is_none());
        assert_eq!(state.message.as_ref().unwrap().kind, MessageKind::Error);
        assert_eq!(
            state.take_discarded(),
            vec![PathBuf::from("n-0"), PathBuf::from("n-1")]
        );
    }

    #[test]
    fn selection_add_is_refused_at_the_cap() {
        let mut full = selection(MAX_IMAGES);
        assert_eq!(full.remaining_slots(), 0);
        assert!(!full.begin_picking());
        let mut almost = selection(MAX_IMAGES - 1);
        assert_eq!(almost.remaining_slots(), 1);
        assert!(almost.begin_picking());
        assert_eq!(AppState::new().remaining_slots(), MAX_IMAGES);
    }

    #[test]
    fn selection_add_uses_the_preview_edge_of_the_new_total() {
        let mut state = selection(8);
        let request = add(&mut state, &["n-0", "n-1", "n-2", "n-3"]);
        assert_eq!(request.max_edge, crate::images::preview_max_edge(12));
        assert_ne!(request.max_edge, crate::images::preview_max_edge(4));
    }

    #[test]
    fn selection_add_filters_the_new_images() {
        let mut state = filtered_selection(2);
        let request = add(&mut state, &["new-a"]);
        finish_add(&mut state, request);
        assert_eq!(state.screen, Screen::Editor);
        let job = state.begin_filter().unwrap();
        assert_eq!(job.image, ImageId(2));
    }

    #[test]
    fn retained_filter_jobs_pause_on_start_and_resume_in_the_editor() {
        let mut state = retained_editor();
        state.request_back();
        assert!(state.begin_filter().is_none());
        assert!(state.begin_thumbnails().is_none());
        assert!(state.resume_editing());
        assert!(state.begin_filter().is_some());
        assert!(state.begin_thumbnails().is_some());
    }

    /// Runs "save and share" up to the pending gallery save; returns the rendered bytes.
    fn save_and_share_until_saving(state: &mut AppState) -> Vec<u8> {
        state.request_share();
        assert!(state.answer_share(true).is_some());
        let jpeg = state.finish_export(Ok(vec![7, 8, 9])).unwrap();
        assert_eq!(
            state.begin_saving_for_share(jpeg.clone()),
            Some(jpeg.clone())
        );
        jpeg
    }

    #[test]
    fn share_dialog_opens_only_when_sharing_is_supported() {
        let mut state = editor(&[(40, 30)]);
        state.share_supported = false;
        state.request_share();
        assert!(!state.confirm_share);
        assert!(state.busy.is_none());
        let message = state.message.as_ref().unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, texts::SHARE_UNAVAILABLE);
        assert!(state.answer_share(true).is_none());

        state.share_supported = true;
        state.request_share();
        assert!(state.confirm_share);
        assert!(
            state.busy.is_none(),
            "nothing is exported before the answer"
        );
    }

    #[test]
    fn share_dialog_is_refused_outside_the_editor_while_busy_or_with_another_dialog() {
        let mut state = AppState::new();
        state.request_share();
        assert!(!state.confirm_share);

        let mut state = editor(&[(40, 30)]);
        state.busy = Some(Busy::Loading);
        state.request_share();
        assert!(!state.confirm_share);

        state.busy = None;
        state.request_back();
        state.request_share();
        assert!(!state.confirm_share);
    }

    #[test]
    fn cancelling_the_share_dialog_exports_nothing() {
        let mut state = editor(&[(40, 30)]);
        state.request_share();
        state.cancel_share();
        assert!(!state.confirm_share);
        assert!(state.busy.is_none());
        assert!(state.answer_share(false).is_none());
        assert!(state.answer_share(true).is_none());
        assert!(state.busy.is_none());

        // Back (gesture) cancels as well and does not open the discard dialog.
        state.request_share();
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(!state.confirm_share);
        assert!(!state.confirm_new_collage);
        assert_eq!(state.screen, Screen::Editor);
    }

    #[test]
    fn share_only_exports_for_sharing_without_saving() {
        let mut state = editor(&[(40, 30)]);
        state.request_share();
        let job = state.answer_share(false).unwrap();
        assert_eq!(job.action, ExportAction::Share);
        assert!(!state.confirm_share);
        assert_eq!(state.busy, Some(Busy::Exporting));
        assert_eq!(state.finish_export(Ok(vec![1, 2])), Some(vec![1, 2]));
        assert!(state.busy.is_none());
        assert!(state.pending_share.is_none());
    }

    #[test]
    fn save_and_share_saves_first_then_hands_out_the_same_bytes() {
        let mut state = editor(&[(40, 30)]);
        state.request_share();
        let job = state.answer_share(true).unwrap();
        assert_eq!(job.action, ExportAction::SaveAndShare);
        let jpeg = state.finish_export(Ok(vec![7, 8, 9])).unwrap();
        let to_save = state.begin_saving_for_share(jpeg).unwrap();
        assert_eq!(state.busy, Some(Busy::Saving));
        assert!(Busy::Saving.is_visible());

        // After a successful save the gallery file is shared and the held bytes are released.
        assert_eq!(to_save, vec![7, 8, 9]);
        assert_eq!(state.save_finished(Ok(())), AfterSave::ShareSavedFile);
        assert!(state.busy.is_none());
        assert!(state.pending_share.is_none());
        let message = state.message.as_ref().unwrap();
        assert_eq!(message.kind, MessageKind::Success);
        assert_eq!(message.text, texts::SAVED);
        assert_eq!(state.success_seq(), Some(message.seq));
        // A second save answer does not share again.
        assert_eq!(state.save_finished(Ok(())), AfterSave::Nothing);
    }

    #[test]
    fn save_failure_shows_the_error_and_still_shares() {
        let mut state = editor(&[(40, 30)]);
        let jpeg = save_and_share_until_saving(&mut state);
        assert_eq!(
            state.save_finished(Err("full".to_owned())),
            AfterSave::ShareBytes(jpeg)
        );
        assert!(state.busy.is_none());
        assert!(state.pending_share.is_none());
        let message = state.message.as_ref().unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, "full");
    }

    #[test]
    fn back_is_swallowed_while_saving_for_share() {
        let mut state = editor(&[(40, 30)]);
        save_and_share_until_saving(&mut state);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.busy, Some(Busy::Saving));
        assert!(!state.confirm_new_collage);
        assert_eq!(state.screen, Screen::Editor);
        // Input stays blocked until the platform answers, then the lock is released.
        assert!(state.begin_export(ExportAction::Save).is_none());
        state.request_share();
        assert!(!state.confirm_share);
        state.save_finished(Ok(()));
        assert!(state.busy.is_none());
    }

    #[test]
    fn plain_save_result_never_shares() {
        let mut state = editor(&[(40, 30)]);
        state.begin_export(ExportAction::Save).unwrap();
        assert!(state.finish_export(Ok(vec![1])).is_some());
        assert!(state.begin_saving());
        assert_eq!(state.save_finished(Ok(())), AfterSave::Nothing);
        assert!(state.busy.is_none());
    }

    #[test]
    fn plain_save_locks_until_saved_so_a_late_answer_cannot_end_a_later_share() {
        let mut state = editor(&[(40, 30)]);
        state.begin_export(ExportAction::Save).unwrap();
        assert!(state.finish_export(Ok(vec![1])).is_some());
        assert!(state.begin_saving());
        assert_eq!(state.busy, Some(Busy::Saving));
        // While the save answer is outstanding, no second save or share can start.
        assert!(state.begin_export(ExportAction::Save).is_none());
        state.request_share();
        assert!(!state.confirm_share);
        assert!(!state.begin_saving());
        assert_eq!(state.begin_saving_for_share(vec![2]), None);
        assert!(state.pending_share.is_none());
        // The answer releases the lock without sharing.
        assert_eq!(state.save_finished(Ok(())), AfterSave::Nothing);
        assert!(state.busy.is_none());
        // Now "save and share" can start and is ended only by its own answer. The collage changed, so the
        // share button asks instead of sharing the saved file.
        state.set_spacing(0.03);
        state.request_share();
        let job = state.answer_share(true).unwrap();
        assert_eq!(job.action, ExportAction::SaveAndShare);
        assert!(state.finish_export(Ok(vec![3])).is_some());
        assert!(state.begin_saving_for_share(vec![3]).is_some());
        assert_eq!(state.save_finished(Ok(())), AfterSave::ShareSavedFile);
    }

    /// Saves the current state to the gallery (plain "save") with the given bytes.
    fn save_plainly(state: &mut AppState, jpeg: &[u8]) {
        state.begin_export(ExportAction::Save).unwrap();
        assert!(state.finish_export(Ok(jpeg.to_vec())).is_some());
        assert!(state.begin_saving());
        assert_eq!(state.save_finished(Ok(())), AfterSave::Nothing);
    }

    #[test]
    fn share_after_an_unchanged_save_shares_the_saved_file_without_dialog_or_export() {
        let mut state = editor(&[(40, 30), (30, 40)]);
        save_plainly(&mut state, &[7, 8, 9]);
        assert!(state.request_share());
        assert!(!state.confirm_share);
        assert!(state.busy.is_none());
        // Still shareable again.
        assert!(state.request_share());
    }

    #[test]
    fn share_after_save_and_share_is_direct() {
        let mut state = editor(&[(40, 30)]);
        save_and_share_until_saving(&mut state);
        assert_eq!(state.save_finished(Ok(())), AfterSave::ShareSavedFile);
        assert!(state.request_share());
        assert!(!state.confirm_share);
    }

    type Change = (&'static str, fn(&mut AppState));

    #[test]
    fn share_asks_again_after_any_change_since_the_save() {
        let changes: [Change; 13] = [
            ("divider", |s| {
                let c = s.collage.as_mut().unwrap();
                let id = c.dividers().first().unwrap().id;
                c.drag_divider(id, Vec2 { x: 0.05, y: 0.05 }).unwrap();
            }),
            ("pan", |s| {
                let c = s.collage.as_mut().unwrap();
                let id = c.layout().cell_ids()[0];
                c.zoom(id, 2.0, Vec2 { x: 0.5, y: 0.5 }).unwrap();
                c.pan(id, Vec2 { x: 0.1, y: 0.1 }).unwrap();
            }),
            ("zoom", |s| {
                let c = s.collage.as_mut().unwrap();
                let id = c.layout().cell_ids()[0];
                c.zoom(id, 1.5, Vec2 { x: 0.5, y: 0.5 }).unwrap();
            }),
            ("swap", |s| {
                let c = s.collage.as_mut().unwrap();
                let ids = c.layout().cell_ids();
                c.swap(ids[0], ids[1]).unwrap();
            }),
            ("template", |s| s.select_template(1)),
            ("spacing", |s| s.set_spacing(0.03)),
            ("padding", |s| s.set_padding(0.03)),
            ("corners", |s| s.set_corner_radius(0.03)),
            ("aspect", |s| s.select_aspect(1)),
            ("background", |s| s.select_background(1)),
            ("filter", |s| s.select_filter_preset(1)),
            ("export size", |s| {
                assert!(s.set_export_size(3));
            }),
            ("export quality", |s| {
                assert!(s.set_export_quality(0));
            }),
        ];
        for (name, change) in changes {
            let mut state = editor(&[(40, 30), (30, 40), (20, 20)]);
            save_plainly(&mut state, &[1]);
            change(&mut state);
            assert!(!state.request_share(), "{name}");
            assert!(state.confirm_share, "{name}");
        }
    }

    #[test]
    fn share_asks_after_a_failed_save() {
        let mut state = editor(&[(40, 30)]);
        state.begin_export(ExportAction::Save).unwrap();
        assert!(state.finish_export(Ok(vec![1])).is_some());
        assert!(state.begin_saving());
        state.save_finished(Err("full".to_owned()));
        assert!(!state.request_share());
        assert!(state.confirm_share);

        // A failed save of "save and share" remembers nothing either.
        let mut state = editor(&[(40, 30)]);
        save_and_share_until_saving(&mut state);
        state.save_finished(Err("full".to_owned()));
        assert!(!state.request_share());
        assert!(state.confirm_share);
    }

    #[test]
    fn failed_save_after_a_good_one_forgets_the_fingerprint() {
        let mut state = editor(&[(40, 30)]);
        save_plainly(&mut state, &[1]);
        state.begin_export(ExportAction::Save).unwrap();
        assert!(state.finish_export(Ok(vec![1])).is_some());
        assert!(state.begin_saving());
        state.save_finished(Err("full".to_owned()));
        assert!(!state.request_share());
        assert!(state.confirm_share);
    }

    #[test]
    fn failed_share_of_the_saved_file_makes_the_next_share_ask_again() {
        let mut state = editor(&[(40, 30)]);
        save_plainly(&mut state, &[1]);
        assert!(state.request_share());
        state.share_finished(Err("gone".to_owned()));
        assert_eq!(state.message.as_ref().unwrap().kind, MessageKind::Error);
        assert!(!state.request_share());
        assert!(state.confirm_share);
    }

    #[test]
    fn plain_save_of_an_unchanged_saved_collage_still_exports() {
        let mut state = editor(&[(40, 30)]);
        save_plainly(&mut state, &[1]);
        assert!(state.begin_export(ExportAction::Save).is_some());
    }

    #[test]
    fn confirm_without_open_dialog_changes_nothing() {
        let mut state = editor(&[(40, 30)]);
        let _ = state.take_discarded();
        state.request_back();
        state.confirm_new_collage();
        assert!(state.collage_open());
        assert_eq!(state.screen, Screen::Start);
        assert!(state.take_discarded().is_empty());
        state.resume_editing();
        state.confirm_new_collage();
        assert!(state.collage_open());
        assert!(state.take_discarded().is_empty());
    }

    #[test]
    fn discarding_the_collage_forgets_the_saved_jpeg() {
        let mut state = editor(&[(40, 30)]);
        save_plainly(&mut state, &[1]);
        state.request_back();
        assert!(state.request_new_collage());
        state.confirm_new_collage();
        assert!(state.saved_export.is_none());
        assert!(state.export_stamp.is_none());
    }

    #[test]
    fn unsupported_sharing_stays_unavailable_even_after_a_save() {
        let mut state = editor(&[(40, 30)]);
        save_plainly(&mut state, &[1]);
        state.share_supported = false;
        assert!(!state.request_share());
        assert!(!state.confirm_share);
        assert_eq!(
            state.message.as_ref().unwrap().text,
            texts::SHARE_UNAVAILABLE
        );
    }

    #[test]
    fn late_save_result_does_not_release_a_different_busy_state() {
        let mut state = editor(&[(40, 30)]);
        state.busy = Some(Busy::Loading);
        assert_eq!(state.save_finished(Ok(())), AfterSave::Nothing);
        assert_eq!(state.busy, Some(Busy::Loading));
    }

    #[test]
    fn discarding_the_collage_drops_a_pending_share() {
        let mut state = editor(&[(40, 30)]);
        state.request_back();
        assert!(state.request_new_collage());
        state.pending_share = Some(vec![1]);
        state.confirm_share = true;
        state.confirm_new_collage();
        assert!(state.pending_share.is_none());
        assert!(!state.confirm_share);
    }

    #[test]
    fn export_failure_after_the_share_dialog_releases_the_lock() {
        let mut state = editor(&[(40, 30)]);
        state.request_share();
        state.answer_share(true).unwrap();
        assert_eq!(state.finish_export(Err(CoreError::NoImages)), None);
        assert!(state.busy.is_none());
        assert!(state.pending_share.is_none());
        assert_eq!(state.message.as_ref().unwrap().kind, MessageKind::Error);

        state.request_share();
        state.answer_share(true).unwrap();
        state.export_failed();
        assert!(state.busy.is_none());
    }

    #[test]
    fn begin_saving_for_share_is_refused_while_busy() {
        let mut state = editor(&[(40, 30)]);
        state.busy = Some(Busy::Loading);
        assert_eq!(state.begin_saving_for_share(vec![1]), None);
        assert_eq!(state.busy, Some(Busy::Loading));
        assert!(state.pending_share.is_none());
    }

    #[test]
    fn settings_open_from_start_and_back_returns_to_start_handled() {
        let mut state = AppState::new();
        assert!(state.open_settings());
        assert_eq!(state.screen, Screen::Settings);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Start);
        assert!(!state.confirm_new_collage);
        // Back on the start screen is not handled again, so the app closes.
        assert_eq!(state.request_back(), BackOutcome::NotHandled);
    }

    #[test]
    fn about_is_reached_through_settings_and_back_returns_to_settings() {
        let mut state = AppState::new();
        assert!(!state.open_about());
        assert!(state.open_settings());
        assert!(state.open_about());
        assert_eq!(state.screen, Screen::About);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Settings);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Start);
    }

    #[test]
    fn collage_defaults_are_reached_through_settings_and_back_returns_step_by_step() {
        let mut state = AppState::new();
        assert!(!state.open_collage_defaults());
        assert!(state.open_settings());
        assert!(state.open_collage_defaults());
        assert_eq!(state.screen, Screen::CollageDefaults);
        // Its siblings are opened from the overview only.
        assert!(!state.open_about());
        assert!(!state.open_place_packs());
        assert!(!state.open_collage_defaults());
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Settings);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Start);
    }

    #[test]
    fn collage_defaults_cannot_be_opened_while_busy() {
        let mut state = AppState::new();
        assert!(state.open_settings());
        state.busy = Some(Busy::Picking);
        assert!(!state.open_collage_defaults());
        assert_eq!(state.screen, Screen::Settings);
    }

    #[test]
    fn settings_and_about_cannot_be_opened_while_busy_or_from_the_editor() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        assert!(!state.open_settings());
        assert_eq!(state.screen, Screen::Start);

        let mut state = editor(&[(10, 10)]);
        assert!(!state.open_settings());
        assert!(!state.open_about());
        assert_eq!(state.screen, Screen::Editor);
    }

    #[test]
    fn settings_and_about_cannot_start_picking_while_open() {
        let mut state = AppState::new();
        assert!(state.open_settings());
        assert!(!state.begin_picking());
        assert!(state.open_about());
        assert!(!state.begin_picking());
        state.request_back();
        assert!(state.open_collage_defaults());
        assert!(!state.begin_picking());
        assert!(state.busy.is_none());
    }

    #[test]
    fn back_on_start_screen_is_not_handled_and_back_again_closes_dialog() {
        let mut state = AppState::new();
        assert_eq!(state.request_back(), BackOutcome::NotHandled);
        assert!(!state.confirm_new_collage);
        begin(&mut state);
        assert_eq!(state.request_back(), BackOutcome::NotHandled);

        let mut state = editor(&[(10, 10)]);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Start);
        assert!(!state.confirm_new_collage);
        assert!(state.request_new_collage());
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(!state.confirm_new_collage);
        assert_eq!(state.request_back(), BackOutcome::NotHandled);
    }

    #[test]
    fn going_back_clears_the_editor_message() {
        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(request, vec![Ok(loaded(10, 10)), broken()], 0);
        assert!(state.message.is_some());
        state.request_back();
        assert_eq!(state.message, None);
        assert!(state.request_new_collage());
        state.confirm_new_collage();
        assert_eq!(state.message, None);
    }

    #[test]
    fn dragging_a_cell_pans_the_image_after_slop() {
        let mut state = editor(&[(400, 100)]);
        let before = collage(&state).cells()[0].transform;
        state.press(150.0, 150.0);
        state.move_to(153.0, 150.0);
        assert_eq!(collage(&state).cells()[0].transform, before, "inside slop");
        state.move_to(190.0, 150.0);
        let after = collage(&state).cells()[0].transform;
        assert!(
            after.center().x < before.center().x,
            "dragging right reveals the left side"
        );
        assert!(matches!(state.gesture, Gesture::Panning { .. }));
        state.release(190.0, 150.0);
        assert_eq!(state.gesture, Gesture::Idle);
    }

    #[test]
    fn pressing_in_a_gap_does_not_pan() {
        let mut state = editor(&[(400, 100), (400, 100)]);
        state.set_padding(0.1);
        state.press(1.0, 1.0);
        state.move_to(100.0, 100.0);
        assert!(matches!(state.gesture, Gesture::Pressed { cell: None, .. }));
    }

    #[test]
    fn long_press_then_release_over_other_cell_swaps_images() {
        let mut state = editor(&[(100, 100), (200, 100), (100, 200)]);
        let ids_before = image_ids(&state);
        let from = center_of_cell(&state, 0);
        let to = center_of_cell(&state, 2);
        state.press(from.0, from.1);
        state.long_press();
        assert!(matches!(
            state.gesture,
            Gesture::Swapping {
                source: CellId(0),
                target: None
            }
        ));
        state.move_to(to.0, to.1);
        let highlight = state.swap_highlight();
        assert_eq!(highlight.source, Some(CellId(0)));
        assert_eq!(highlight.target, Some(CellId(2)));
        state.release(to.0, to.1);
        let ids_after = image_ids(&state);
        assert_eq!(ids_after, vec![ids_before[2], ids_before[1], ids_before[0]]);
        assert_eq!(state.gesture, Gesture::Idle);
        assert_eq!(state.swap_highlight(), SwapHighlight::default());
    }

    #[test]
    fn releasing_a_swap_on_the_same_cell_or_outside_changes_nothing() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        let before = image_ids(&state);
        let p = center_of_cell(&state, 0);
        state.press(p.0, p.1);
        state.long_press();
        state.release(p.0, p.1);
        assert_eq!(image_ids(&state), before);

        state.press(p.0, p.1);
        state.long_press();
        state.move_to(-50.0, -50.0);
        state.release(-50.0, -50.0);
        assert_eq!(image_ids(&state), before);
    }

    #[test]
    fn releasing_a_swap_outside_every_cell_cancels_even_after_hovering_a_target() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        state.set_padding(0.1);
        let before = image_ids(&state);
        let from = center_of_cell(&state, 0);
        let to = center_of_cell(&state, 1);
        state.press(from.0, from.1);
        state.long_press();
        state.move_to(to.0, to.1);
        assert!(state.swap_highlight().target.is_some());
        state.release(1.0, 1.0); // in the padding
        assert_eq!(image_ids(&state), before);
    }

    #[test]
    fn picking_locks_input_without_showing_the_overlay() {
        let mut state = AppState::new();
        state.show_error("old");
        assert!(state.begin_picking());
        assert_eq!(state.busy, Some(Busy::Picking));
        assert!(!Busy::Picking.is_visible());
        assert_eq!(Busy::Picking.text(), crate::texts::LOADING);
        assert_eq!(state.message, None);
    }

    #[test]
    fn pick_copying_defers_the_overlay_until_revealed() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        let seq = state.pick_copying().unwrap();
        assert_eq!(state.busy, Some(Busy::Copying));
        assert!(!Busy::Copying.is_visible());
        assert!(!state.begin_picking());
        state.reveal_busy(seq);
        assert_eq!(state.busy, Some(Busy::CopyingShown));
        assert!(Busy::CopyingShown.is_visible());
    }

    #[test]
    fn stale_reveal_does_nothing() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        let old = state.pick_copying().unwrap();
        state.pick_cancelled();
        assert!(state.busy.is_none());
        state.reveal_busy(old);
        assert!(state.busy.is_none());
        assert!(state.begin_picking());
        let new = state.pick_copying().unwrap();
        state.reveal_busy(old);
        assert_eq!(state.busy, Some(Busy::Copying));
        state.reveal_busy(new);
        assert_eq!(state.busy, Some(Busy::CopyingShown));
    }

    #[test]
    fn fast_copy_and_load_never_shows_the_overlay() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        let seq = state.pick_copying().unwrap();
        let request = begin(&mut state);
        assert_eq!(state.busy, Some(Busy::Decoding));
        assert!(!Busy::Decoding.is_visible());
        state.finish_loading(request, vec![Ok(loaded(10, 10))], 0);
        assert_eq!(state.screen, Screen::Editor);
        assert!(state.busy.is_none());
        state.reveal_busy(seq);
        assert!(state.busy.is_none());
    }

    #[test]
    fn slow_copy_and_load_keeps_the_revealed_overlay() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        let seq = state.pick_copying().unwrap();
        state.reveal_busy(seq);
        let request = begin(&mut state);
        assert_eq!(state.busy, Some(Busy::Loading));
        state.finish_loading(request, vec![Ok(loaded(10, 10))], 0);
        assert!(state.busy.is_none());
    }

    #[test]
    fn reveal_during_decoding_shows_the_overlay() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        let seq = state.pick_copying().unwrap();
        begin(&mut state);
        state.reveal_busy(seq);
        assert_eq!(state.busy, Some(Busy::Loading));
        assert!(Busy::Loading.is_visible());
    }

    #[test]
    fn second_begin_loading_is_refused_while_decoding() {
        for reveal in [false, true] {
            let mut state = AppState::new();
            assert!(state.begin_picking());
            let seq = state.pick_copying().unwrap();
            begin(&mut state);
            if reveal {
                state.reveal_busy(seq);
            }
            let busy = state.busy;
            assert!(state.begin_loading(paths(1)).is_none());
            assert_eq!(state.busy, busy);
        }
    }

    #[test]
    fn begin_loading_in_the_editor_is_refused_in_every_picking_state() {
        // Expected: a late pick answer changes nothing; the collage and the busy state stay as they were.
        for busy in [Busy::Picking, Busy::Copying, Busy::CopyingShown] {
            let mut state = editor(&[(100, 100)]);
            state.busy = Some(busy);
            assert!(state.begin_loading(paths(1)).is_none());
            assert_eq!(state.busy, Some(busy));
            assert_eq!(state.screen, Screen::Editor);
            assert_eq!(state.images.len(), 1);
            assert!(state.collage.is_some());
        }
    }

    #[test]
    fn pick_copying_is_a_no_op_unless_picking() {
        let mut state = AppState::new();
        assert_eq!(state.pick_copying(), None);
        assert!(state.busy.is_none());
        for busy in [
            Busy::Loading,
            Busy::Exporting,
            Busy::Copying,
            Busy::CopyingShown,
            Busy::Decoding,
        ] {
            state.busy = Some(busy);
            assert_eq!(state.pick_copying(), None);
            assert_eq!(state.busy, Some(busy));
        }
    }

    #[test]
    fn cancel_or_failure_after_copying_releases_the_lock() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        state.pick_copying();
        state.pick_failed(crate::texts::PICK_FAILED);
        assert!(state.busy.is_none());
        assert!(state.begin_picking());
        state.pick_copying();
        state.pick_cancelled();
        assert!(state.busy.is_none());
    }

    #[test]
    fn pick_is_refused_while_waiting_busy_or_in_the_editor() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        assert!(!state.begin_picking());
        assert_eq!(state.busy, Some(Busy::Picking));

        for busy in [
            Busy::Copying,
            Busy::CopyingShown,
            Busy::Decoding,
            Busy::Loading,
            Busy::Exporting,
        ] {
            let mut state = AppState::new();
            state.busy = Some(busy);
            assert!(!state.begin_picking());
            assert_eq!(state.busy, Some(busy));
        }

        let mut state = editor(&[(100, 100)]);
        assert!(!state.begin_picking());
        assert!(state.busy.is_none());
    }

    #[test]
    fn pick_cancel_clears_the_loading_overlay() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        state.pick_cancelled();
        assert!(state.busy.is_none());
        assert_eq!(state.message, None);
        assert_eq!(state.screen, Screen::Start);
    }

    #[test]
    fn pick_failure_clears_the_overlay_and_shows_the_error() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        state.pick_failed(crate::texts::PICK_FAILED);
        assert!(state.busy.is_none());
        let message = state.message.unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, crate::texts::PICK_FAILED);
    }

    #[test]
    fn pick_result_starts_loading_from_the_waiting_state() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        let request = begin(&mut state);
        assert_eq!(state.busy, Some(Busy::Loading));
        state.finish_loading(request, vec![Ok(loaded(10, 10))], 0);
        assert_eq!(state.screen, Screen::Editor);
        assert!(state.busy.is_none());
    }

    #[test]
    fn pick_answers_do_not_touch_other_busy_states() {
        for busy in [Busy::Loading, Busy::Exporting] {
            let mut state = AppState::new();
            state.busy = Some(busy);
            state.pick_cancelled();
            assert_eq!(state.busy, Some(busy));
        }
        let mut state = AppState::new();
        state.busy = Some(Busy::Loading);
        state.pick_failed(crate::texts::PICK_FAILED);
        assert_eq!(state.busy, Some(Busy::Loading));
        assert_eq!(state.message.unwrap().text, crate::texts::PICK_FAILED);
    }

    #[test]
    fn begin_loading_is_refused_in_the_editor() {
        let mut state = editor(&[(100, 100)]);
        assert!(state.begin_loading(paths(1)).is_none());
        assert_eq!(state.images.len(), 1);
        assert!(state.busy.is_none());
    }

    #[test]
    fn long_press_after_dragging_is_ignored() {
        let mut state = editor(&[(400, 100)]);
        state.press(150.0, 150.0);
        state.move_to(200.0, 150.0);
        state.long_press();
        assert!(matches!(state.gesture, Gesture::Panning { .. }));
    }

    #[test]
    fn long_press_in_a_gap_does_nothing() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        state.set_padding(0.1);
        state.press(1.0, 1.0);
        state.long_press();
        assert!(matches!(state.gesture, Gesture::Pressed { cell: None, .. }));
    }

    #[test]
    fn cancelled_gesture_returns_to_idle_without_swap() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        let before = image_ids(&state);
        let p = center_of_cell(&state, 0);
        state.press(p.0, p.1);
        state.long_press();
        state.cancel_gesture();
        assert_eq!(state.gesture, Gesture::Idle);
        assert_eq!(image_ids(&state), before);
    }

    #[test]
    fn wheel_zooms_the_cell_under_the_pointer() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        let p = center_of_cell(&state, 1);
        state.scroll(60.0, p.0, p.1);
        let cells = collage(&state).cells();
        assert!(cells[1].transform.zoom() > 1.0);
        assert!((cells[0].transform.zoom() - 1.0).abs() < 1e-6);
        state.scroll(-600.0, p.0, p.1);
        assert!((collage(&state).cells()[1].transform.zoom() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn wheel_outside_cells_or_with_unknown_canvas_is_ignored() {
        let mut state = editor(&[(100, 100)]);
        state.scroll(60.0, -10.0, -10.0);
        assert!((collage(&state).cells()[0].transform.zoom() - 1.0).abs() < 1e-6);
        state.canvas = Size::default();
        state.scroll(60.0, 150.0, 150.0);
        assert!((collage(&state).cells()[0].transform.zoom() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn pinch_zooms_and_ignores_single_pointer_moves() {
        let mut state = editor(&[(100, 100)]);
        state.press(150.0, 150.0);
        state.pinch_started();
        assert_eq!(state.gesture, Gesture::Pinching { cell: None });
        state.pinch(2.0, 150.0, 150.0);
        let zoom = collage(&state).cells()[0].transform.zoom();
        assert!((zoom - 2.0).abs() < 1e-3);
        state.move_to(250.0, 250.0);
        assert_eq!(
            state.gesture,
            Gesture::Pinching {
                cell: Some(CellId(0))
            }
        );
        state.pinch(f32::NAN, 150.0, 150.0);
        assert!((collage(&state).cells()[0].transform.zoom() - zoom).abs() < 1e-6);
    }

    #[test]
    fn pinch_keeps_zooming_the_first_cell_when_the_center_drifts() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        let first = center_of_cell(&state, 0);
        let second = center_of_cell(&state, 1);
        state.pinch_started();
        state.pinch(2.0, first.0, first.1);
        state.pinch(1.5, second.0, second.1);
        let cells = collage(&state).cells();
        assert!((cells[0].transform.zoom() - 3.0).abs() < 1e-3);
        assert!((cells[1].transform.zoom() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn pinch_starting_in_a_gap_picks_the_cell_at_a_later_update() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        state.set_padding(0.1);
        let p = center_of_cell(&state, 1);
        state.pinch_started();
        state.pinch(2.0, 1.0, 1.0);
        assert_eq!(state.gesture, Gesture::Pinching { cell: None });
        state.pinch(2.0, p.0, p.1);
        assert!((collage(&state).cells()[1].transform.zoom() - 2.0).abs() < 1e-3);
    }

    #[test]
    fn pinch_without_pinch_start_is_ignored() {
        let mut state = editor(&[(100, 100)]);
        state.pinch(2.0, 150.0, 150.0);
        assert!((collage(&state).cells()[0].transform.zoom() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn pinch_undoes_the_pan_of_its_first_finger() {
        let mut state = editor(&[(400, 100)]);
        let before = collage(&state).cells()[0].transform;
        state.press(150.0, 150.0);
        state.move_to(190.0, 150.0);
        assert_ne!(collage(&state).cells()[0].transform, before);
        state.pinch_started();
        assert_eq!(collage(&state).cells()[0].transform, before);
    }

    /// Center of the first divider's handle in pixels.
    fn handle_center(state: &AppState) -> (f32, f32) {
        let handles = view::divider_handles(collage(state), state.canvas, state.touch_target);
        let c = handles[0].1.center();
        (c.x, c.y)
    }

    #[test]
    fn dragging_a_divider_handle_moves_the_divider() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        let before = collage(&state).placements();
        let (x, y) = handle_center(&state);
        state.press(x, y);
        assert!(matches!(state.gesture, Gesture::DraggingDivider { .. }));
        state.move_to(x + 30.0, y + 30.0);
        state.release(x + 30.0, y + 30.0);
        assert_ne!(collage(&state).placements(), before);
        assert_eq!(state.gesture, Gesture::Idle);
    }

    #[test]
    fn divider_stays_under_the_finger_after_hitting_a_limit() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        let id = collage(&state).dividers()[0].id;
        let (x, y) = handle_center(&state);
        state.press(x + 3.0, y + 3.0);
        // Far beyond the limit: the core stops the divider.
        state.move_to(x + 1000.0, y + 1000.0);
        // Back to a reachable position: the divider keeps the grab offset of 3 px to the finger, not the
        // overshoot.
        state.move_to(x + 30.0, y + 30.0);
        let (cx, cy) = state.divider_center_pixels(id).unwrap();
        match collage(&state).dividers()[0].dir {
            collage_core::SplitDir::LeftRight => assert!((cx - (x + 27.0)).abs() < 0.5),
            collage_core::SplitDir::TopBottom => assert!((cy - (y + 27.0)).abs() < 0.5),
        }
    }

    #[test]
    fn pressing_just_outside_the_handle_pans_instead() {
        let mut state = editor(&[(400, 100), (100, 100)]);
        let (x, y) = handle_center(&state);
        let outside = state.touch_target / 2.0 + 2.0;
        // Step sideways, across the divider, just beyond the square handle.
        let (px, py) = match collage(&state).dividers()[0].dir {
            collage_core::SplitDir::LeftRight => (x - outside, y),
            collage_core::SplitDir::TopBottom => (x, y - outside),
        };
        state.press(px, py);
        assert!(matches!(
            state.gesture,
            Gesture::Pressed { cell: Some(_), .. }
        ));
        state.move_to(px + 30.0, py + 30.0);
        assert!(matches!(state.gesture, Gesture::Panning { .. }));
    }

    #[test]
    fn divider_handle_works_without_spacing() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        state.set_spacing(0.0);
        let before = collage(&state).placements();
        let (x, y) = handle_center(&state);
        state.press(x, y);
        state.move_to(x + 20.0, y + 20.0);
        assert_ne!(collage(&state).placements(), before);
    }

    #[test]
    fn overlapping_handles_at_a_t_junction_pick_the_nearest() {
        let mut state = editor(&[(100, 100), (100, 100), (100, 100)]);
        state.set_spacing(0.0);
        let handles = view::divider_handles(collage(&state), state.canvas, state.touch_target);
        assert!(handles.len() >= 2);
        // Press exactly on the second handle's center; with overlap the nearest center must win.
        let (id, rect) = handles[1];
        let c = rect.center();
        state.press(c.x, c.y);
        assert!(matches!(state.gesture, Gesture::DraggingDivider { id: hit, .. } if hit == id));
    }

    #[test]
    fn divider_drag_with_unknown_canvas_or_invalid_delta_is_ignored() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        let before = collage(&state).placements();
        state.drag_divider(DividerId(0), (f32::NAN, 0.0));
        state.canvas = Size::default();
        state.drag_divider(DividerId(0), (10.0, 10.0));
        assert_eq!(collage(&state).placements(), before);
        assert_eq!(state.message, None);
    }

    #[test]
    fn unknown_divider_id_reports_an_error() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        state.drag_divider(DividerId(99), (10.0, 10.0));
        assert_eq!(state.message.unwrap().kind, MessageKind::Error);
    }

    #[test]
    fn selecting_a_template_changes_layout_and_marks_it_active() {
        let mut state = editor(&[(100, 100), (100, 100), (100, 100)]);
        assert!(state.templates.len() > 1);
        let before = collage(&state).placements();
        state.select_template(1);
        assert_eq!(state.template_index, Some(1));
        assert_ne!(collage(&state).placements(), before);
    }

    #[test]
    fn invalid_template_index_is_ignored() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        state.select_template(-1);
        state.select_template(1000);
        assert_eq!(state.template_index, Some(0));
    }

    #[test]
    fn style_changes_are_clamped_to_core_limits() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        state.set_spacing(10.0);
        state.set_padding(-1.0);
        state.set_corner_radius(f32::NAN);
        let style = collage(&state).style();
        assert!((style.spacing - MAX_SPACING).abs() < 1e-6);
        assert_eq!(style.padding, 0.0);
        assert_eq!(style.corner_radius, 0.0);
        state.set_spacing(0.0);
        assert_eq!(collage(&state).style().spacing, 0.0);
    }

    #[test]
    fn background_and_aspect_selection_validates_index() {
        let mut state = editor(&[(100, 100)]);
        state.select_background(1);
        assert_eq!(collage(&state).style().background, BACKGROUND_PRESETS[1]);
        state.select_background(99);
        state.select_background(-1);
        assert_eq!(collage(&state).style().background, BACKGROUND_PRESETS[1]);
        state.select_aspect(7);
        assert_eq!(collage(&state).aspect(), AspectRatio::Landscape16x9);
        state.select_aspect(8);
        assert_eq!(collage(&state).aspect(), AspectRatio::Landscape16x9);
    }

    #[test]
    fn significant_canvas_area_change_cancels_a_swap_gesture() {
        let mut state = editor(&[(100, 100), (100, 100), (100, 100)]);
        let (x, y) = (state.canvas.width * 0.1, state.canvas.height * 0.1);
        state.press(x, y);
        state.long_press();
        assert!(matches!(state.gesture, Gesture::Swapping { .. }));
        // Sub-pixel relayout keeps the gesture.
        let area = state.canvas_area;
        state.set_canvas_area(area.width + 0.25, area.height);
        assert!(matches!(state.gesture, Gesture::Swapping { .. }));
        // Rotation: the gesture and its highlight are gone.
        state.set_canvas_area(area.height, area.width + 50.0);
        assert_eq!(state.gesture, Gesture::Idle);
        assert_eq!(state.swap_highlight(), SwapHighlight::default());
    }

    #[test]
    fn invalid_canvas_sizes_are_sanitized() {
        let mut state = AppState::new();
        state.set_canvas_area(200.0, 100.0);
        state.set_canvas_area(f32::NAN, 5.0);
        state.set_canvas_area(-1.0, 5.0);
        assert_eq!(state.canvas_area, Size::new(200.0, 100.0));
        // No collage yet: a square canvas that fits the area.
        assert_eq!(state.canvas, Size::new(100.0, 100.0));
    }

    #[test]
    fn aspect_change_refits_canvas_and_cells_in_one_transition() {
        let mut state = editor(&[(100, 100), (100, 100)]);
        assert_eq!(state.canvas, Size::new(300.0, 300.0));
        state.select_aspect(7);
        let expected = view::fit_canvas(state.canvas_area, Size::new(1.0, 9.0 / 16.0));
        assert_eq!(state.canvas, expected);
        assert!((state.canvas.height - 168.75).abs() < 1e-3);
        let views = view::cell_views(
            collage(&state),
            &state.images,
            state.canvas,
            SwapHighlight::default(),
            false,
        );
        assert_eq!(views.len(), 2);
        for v in &views {
            assert!(v.y + v.height <= state.canvas.height + 1e-3);
            assert!(v.x + v.width <= state.canvas.width + 1e-3);
        }
        state.select_aspect(4);
        assert!((state.canvas.width - 168.75).abs() < 1e-3);
        assert!((state.canvas.height - 300.0).abs() < 1e-3);
    }

    #[test]
    fn share_unsupported_reports_unavailable_without_export_job() {
        let mut state = editor(&[(100, 100)]);
        state.share_supported = false;
        assert!(state.begin_export(ExportAction::Share).is_none());
        assert_eq!(state.busy, None);
        let message = state.message.as_ref().unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, texts::SHARE_UNAVAILABLE);
    }

    #[test]
    fn share_unsupported_still_allows_saving() {
        let mut state = editor(&[(100, 100)]);
        state.share_supported = false;
        assert!(state.begin_export(ExportAction::Save).is_some());
        assert_eq!(state.busy, Some(Busy::Exporting));
    }

    #[test]
    fn editing_without_collage_is_harmless() {
        let mut state = AppState::new();
        state.set_canvas_area(100.0, 100.0);
        state.press(10.0, 10.0);
        state.move_to(80.0, 80.0);
        state.long_press();
        state.release(80.0, 80.0);
        state.scroll(60.0, 10.0, 10.0);
        state.select_template(0);
        state.set_spacing(0.01);
        assert_eq!(state.message, None);
    }

    #[test]
    fn edits_while_exporting_change_nothing() {
        let mut state = editor(&[(100, 100), (100, 100), (100, 100)]);
        state.begin_export(ExportAction::Save).unwrap();
        let placements = collage(&state).placements();
        let cells: Vec<_> = collage(&state)
            .cells()
            .iter()
            .map(|c| c.transform)
            .collect();
        let ids = image_ids(&state);
        let style = collage(&state).style();
        let aspect = collage(&state).aspect();
        let (x, y) = center_of_cell(&state, 0);
        let (hx, hy) = handle_center(&state);

        state.press(x, y);
        state.move_to(x + 50.0, y);
        state.long_press();
        state.release(x + 50.0, y);
        state.press(hx, hy);
        state.move_to(hx + 30.0, hy + 30.0);
        state.release(hx + 30.0, hy + 30.0);
        state.scroll(60.0, x, y);
        state.pinch_started();
        state.pinch(2.0, x, y);
        state.select_template(1);
        state.select_aspect(7);
        state.set_spacing(0.02);
        state.set_padding(0.05);
        state.set_corner_radius(0.05);
        state.select_background(1);

        assert_eq!(state.gesture, Gesture::Idle);
        assert_eq!(state.template_index, Some(0));
        assert_eq!(collage(&state).placements(), placements);
        let after: Vec<_> = collage(&state)
            .cells()
            .iter()
            .map(|c| c.transform)
            .collect();
        assert_eq!(after, cells);
        assert_eq!(image_ids(&state), ids);
        assert_eq!(collage(&state).style(), style);
        assert_eq!(collage(&state).aspect(), aspect);
    }

    #[test]
    fn export_starts_in_the_editor_and_blocks_input() {
        let mut state = editor(&[(40, 30), (30, 40)]);
        state.show_notice("old");
        let job = state.begin_export(ExportAction::Share).unwrap();
        assert_eq!(job.action, ExportAction::Share);
        assert_eq!(job.sources.len(), 2);
        assert_eq!(job.collage.cells().len(), 2);
        assert_eq!(state.busy, Some(Busy::Exporting));
        assert_eq!(Busy::Exporting.text(), texts::EXPORTING);
        assert!(state.message.is_none());
    }

    #[test]
    fn export_is_refused_on_the_start_screen_and_while_busy() {
        let mut state = AppState::new();
        assert!(state.begin_export(ExportAction::Save).is_none());
        assert!(state.busy.is_none());

        let mut state = editor(&[(40, 30)]);
        assert!(state.begin_export(ExportAction::Save).is_some());
        assert!(state.begin_export(ExportAction::Save).is_none());
        assert!(state.begin_export(ExportAction::Share).is_none());
    }

    #[test]
    fn export_cannot_start_while_loading() {
        let mut state = editor(&[(40, 30)]);
        state.busy = Some(Busy::Loading);
        assert!(state.begin_export(ExportAction::Save).is_none());
    }

    #[test]
    fn starting_an_export_ends_a_running_gesture() {
        let mut state = editor(&[(40, 30), (30, 40)]);
        let (x, y) = center_of_cell(&state, 0);
        state.press(x, y);
        assert_ne!(state.gesture, Gesture::Idle);
        assert!(state.begin_export(ExportAction::Save).is_some());
        assert_eq!(state.gesture, Gesture::Idle);
    }

    #[test]
    fn finishing_an_export_returns_the_jpeg_and_unblocks() {
        let mut state = editor(&[(40, 30)]);
        state.begin_export(ExportAction::Save).unwrap();
        assert_eq!(state.finish_export(Ok(vec![1, 2, 3])), Some(vec![1, 2, 3]));
        assert!(state.busy.is_none());
        assert!(state.message.is_none());
        assert_eq!(state.screen, Screen::Editor);
    }

    #[test]
    fn failed_export_unblocks_and_shows_a_specific_error() {
        let mut state = editor(&[(40, 30)]);
        state.begin_export(ExportAction::Save).unwrap();
        let error = CoreError::MissingSource(collage_core::ImageId(0));
        assert_eq!(state.finish_export(Err(error)), None);
        assert!(state.busy.is_none());
        let message = state.message.as_ref().unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, texts::EXPORT_SOURCE_UNREADABLE);

        state.begin_export(ExportAction::Save).unwrap();
        state.finish_export(Err(CoreError::Encode("x".into())));
        assert_eq!(state.message.as_ref().unwrap().text, texts::GENERIC_ERROR);
    }

    #[test]
    fn export_thread_failure_unblocks() {
        let mut state = editor(&[(40, 30)]);
        state.begin_export(ExportAction::Save).unwrap();
        state.export_failed();
        assert!(state.busy.is_none());
        assert_eq!(state.message.as_ref().unwrap().kind, MessageKind::Error);
    }

    #[test]
    fn back_while_exporting_is_handled_and_changes_nothing() {
        let mut state = editor(&[(40, 30)]);
        state.begin_export(ExportAction::Save).unwrap();
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(!state.confirm_new_collage);
        assert_eq!(state.screen, Screen::Editor);
        assert!(state.collage.is_some());
        // After the export, back works as usual.
        state.finish_export(Ok(vec![0]));
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Start);
    }

    #[test]
    fn export_of_one_and_max_images_collects_all_sources() {
        for count in [1, MAX_IMAGES] {
            let mut state = editor(&vec![(40, 30); count]);
            let job = state.begin_export(ExportAction::Save).unwrap();
            assert_eq!(job.sources.len(), count);
        }
    }

    // --- settings ---

    fn state_with(settings: AppSettings) -> AppState {
        let mut state = AppState::new();
        state.settings = settings;
        let request = begin(&mut state);
        state.finish_loading(request, vec![Ok(loaded(40, 30)), Ok(loaded(30, 40))], 0);
        state
    }

    fn configured() -> AppSettings {
        let mut s = AppSettings::default();
        assert!(s.set_aspect_index(4));
        assert!(s.set_spacing(0.02));
        assert!(s.set_padding(0.05));
        assert!(s.set_corner_radius(0.03));
        assert!(s.set_background_index(1));
        assert!(s.set_export_size_index(3));
        assert!(s.set_jpeg_quality_index(0));
        s
    }

    #[test]
    fn new_collage_uses_factory_settings_by_default() {
        let state = editor(&[(40, 30)]);
        assert_eq!(collage(&state).aspect(), AspectRatio::default());
        assert_eq!(collage(&state).style(), Style::default());
    }

    #[test]
    fn new_collage_uses_the_stored_defaults() {
        let state = state_with(configured());
        assert_eq!(collage(&state).aspect(), AspectRatio::Story9x16);
        let style = collage(&state).style();
        assert!((style.spacing - 0.02).abs() < 1e-6);
        assert!((style.padding - 0.05).abs() < 1e-6);
        assert!((style.corner_radius - 0.03).abs() < 1e-6);
        assert_eq!(style.background, BACKGROUND_PRESETS[1]);
    }

    #[test]
    fn changing_defaults_does_not_touch_the_open_collage() {
        let mut state = editor(&[(40, 30), (30, 40)]);
        let before = (collage(&state).aspect(), collage(&state).style());
        assert!(state.set_default_aspect(3));
        assert!(state.set_default_spacing(0.04));
        assert!(state.set_default_padding(0.08));
        assert!(state.set_default_corner_radius(0.09));
        assert!(state.set_default_background(2));
        assert!(state.reset_settings_to_factory());
        assert_eq!(before, (collage(&state).aspect(), collage(&state).style()));
    }

    #[test]
    fn setting_methods_report_whether_a_save_is_needed() {
        let mut state = AppState::new();
        assert!(!state.set_default_aspect(0));
        assert!(!state.set_default_aspect(9));
        assert!(!state.set_default_spacing(0.0));
        assert!(state.set_default_spacing(1.0));
        assert!((state.settings.spacing - MAX_SPACING).abs() < 1e-6);
        assert!(!state.set_default_background(-1));
        assert!(!state.set_export_size(4));
        assert!(!state.set_export_quality(3)); // "custom" is a UI mode, not a value
        assert!(state.set_export_size(0));
        assert!(state.set_export_quality(0));
        assert!(state.reset_settings_to_factory());
        assert!(!state.reset_settings_to_factory());
        assert_eq!(state.settings, AppSettings::default());
    }

    #[test]
    fn settings_cannot_change_while_busy() {
        let mut state = editor(&[(40, 30)]);
        state.begin_export(ExportAction::Save).unwrap();
        assert!(!state.set_default_spacing(0.03));
        assert!(!state.reset_settings_to_factory());
        assert_eq!(state.settings, AppSettings::default());
    }

    #[test]
    fn export_job_uses_the_configured_size_and_quality() {
        let mut state = editor(&[(40, 30)]);
        assert_eq!(
            state.begin_export(ExportAction::Save).unwrap().options,
            ExportOptions::default()
        );
        state.busy = None;
        assert!(state.set_export_size(3));
        assert!(state.set_export_quality(0));
        let options = state.begin_export(ExportAction::Save).unwrap().options;
        assert_eq!(options.long_edge, 6000);
        assert_eq!(options.jpeg_quality, 75);
    }

    #[test]
    fn failed_settings_save_shows_a_german_error() {
        let mut state = AppState::new();
        state.settings_save_failed();
        let message = state.message.as_ref().unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, texts::SETTINGS_SAVE_FAILED);
    }

    #[test]
    fn slider_edits_are_unsaved_until_taken() {
        let mut state = AppState::new();
        assert!(!state.take_unsaved_settings());
        assert!(state.set_default_spacing(0.02));
        assert!(state.take_unsaved_settings());
        assert!(!state.take_unsaved_settings());
        // An unchanged value is nothing to save.
        assert!(!state.set_default_spacing(0.02));
        assert!(!state.take_unsaved_settings());
    }

    #[test]
    fn leaving_the_collage_defaults_with_pending_edits_needs_a_save() {
        let mut state = AppState::new();
        assert!(state.open_settings());
        assert!(state.open_collage_defaults());
        assert!(state.set_default_padding(0.05));
        // Still dragging: nothing to save yet.
        assert!(!state.unsaved_settings_after_leaving());
        state.request_back();
        assert_eq!(state.screen, Screen::Settings);
        assert!(state.unsaved_settings_after_leaving());
        state.request_back();
        assert!(state.unsaved_settings_after_leaving());
        assert!(state.take_unsaved_settings());
        assert!(!state.unsaved_settings_after_leaving());
    }

    #[test]
    fn reset_leaves_one_pending_save_and_no_more() {
        let mut state = AppState::new();
        assert!(state.set_default_spacing(0.02));
        assert!(state.reset_settings_to_factory());
        assert!(state.take_unsaved_settings());
        assert!(!state.take_unsaved_settings());
        assert_eq!(state.settings, AppSettings::default());
    }

    #[test]
    fn rejected_settings_changes_are_not_pending() {
        let mut state = editor(&[(40, 30)]);
        state.begin_export(ExportAction::Save).unwrap();
        assert!(!state.set_default_spacing(0.03));
        assert!(!state.take_unsaved_settings());
    }

    #[test]
    fn custom_export_quality_is_rounded_clamped_and_used_by_the_export() {
        let mut state = editor(&[(40, 30)]);
        assert!(state.set_export_quality_value(92.4));
        assert_eq!(state.settings.jpeg_quality(), 92);
        assert_eq!(
            state.settings.jpeg_quality_index(),
            crate::settings::CUSTOM_QUALITY_INDEX
        );
        assert!(!state.set_export_quality_value(f32::NAN));
        assert!(state.set_export_quality_value(1000.0));
        assert_eq!(state.settings.jpeg_quality(), 100);
        assert!(!state.set_export_quality_value(f32::INFINITY));
        assert!(state.set_export_quality_value(f32::NEG_INFINITY));
        assert_eq!(state.settings.jpeg_quality(), 25);
        assert!(state.take_unsaved_settings());
        assert!(state.set_export_quality_value(77.0));
        let options = state.begin_export(ExportAction::Save).unwrap().options;
        assert_eq!(options.jpeg_quality, 77);
    }

    #[test]
    fn quality_steps_stop_at_the_limits_and_selecting_a_preset_replaces_a_custom_value() {
        let mut state = AppState::new();
        assert!(state.step_export_quality(1));
        assert_eq!(state.settings.jpeg_quality(), 96);
        assert!(state.step_export_quality(-2));
        assert_eq!(state.settings.jpeg_quality(), 94);
        assert!(state.set_export_quality_value(100.0));
        assert!(!state.step_export_quality(1));
        assert!(state.set_export_quality_value(25.0));
        assert!(!state.step_export_quality(-1));
        assert!(state.set_export_quality(1));
        assert_eq!(state.settings.jpeg_quality(), 85);
        assert_eq!(state.settings.jpeg_quality_index(), 1);
    }

    #[test]
    fn every_aspect_can_be_chosen_as_default_and_is_used_for_new_collages() {
        for (index, aspect) in AspectRatio::ALL.into_iter().enumerate() {
            let mut state = AppState::new();
            let index = i32::try_from(index).unwrap();
            assert_eq!(state.set_default_aspect(index), index != 0);
            let request = begin(&mut state);
            state.finish_loading(request, vec![Ok(loaded(40, 30))], 0);
            assert_eq!(collage(&state).aspect(), aspect);
        }
    }

    #[test]
    fn color_picker_opens_in_editor_and_collage_defaults_only_and_not_while_busy() {
        let mut state = AppState::new();
        assert!(!state.open_color_picker());
        assert!(state.open_settings());
        assert!(!state.open_color_picker());
        assert!(state.open_collage_defaults());
        assert!(state.open_color_picker());
        assert_eq!(state.color_picker, Some(ColorTarget::Default));
        assert_eq!(state.color_picker_color(), Some(Rgba::WHITE));
        state.close_color_picker();
        state.request_back();
        assert!(state.open_about());
        assert!(!state.open_color_picker());

        let mut state = editor(&[(10, 10)]);
        assert!(state.open_color_picker());
        assert_eq!(state.color_picker, Some(ColorTarget::Collage));
        state.close_color_picker();
        state.begin_export(ExportAction::Save).unwrap();
        assert!(!state.open_color_picker());
        state.busy = None;
        state.request_back();
        assert_eq!(state.screen, Screen::Start);
        assert!(!state.open_color_picker());
    }

    #[test]
    fn applying_in_the_editor_changes_only_the_open_collage() {
        let mut state = editor(&[(10, 10)]);
        assert!(state.open_color_picker());
        assert_eq!(
            state.color_picker_color(),
            Some(collage(&state).style().background)
        );
        assert!(!state.apply_picker_color(10, 20, 30));
        assert!(state.color_picker.is_none());
        assert_eq!(
            collage(&state).style().background,
            Rgba::new(10, 20, 30, 255)
        );
        assert_eq!(state.settings, AppSettings::default());
        assert!(!state.take_unsaved_settings());
    }

    #[test]
    fn applying_on_the_collage_defaults_changes_the_default_and_needs_a_save() {
        let mut state = AppState::new();
        assert!(state.open_settings());
        assert!(state.open_collage_defaults());
        assert!(state.open_color_picker());
        assert!(state.apply_picker_color(1, 2, 3));
        assert_eq!(state.settings.background_color(), Rgba::new(1, 2, 3, 255));
        assert!(state.take_unsaved_settings());
        // A second apply without an open picker does nothing.
        assert!(!state.apply_picker_color(9, 9, 9));
        assert_eq!(state.settings.background_color(), Rgba::new(1, 2, 3, 255));
        // New collages start with the custom colour.
        state.request_back();
        state.request_back();
        let request = begin(&mut state);
        state.finish_loading(request, vec![Ok(loaded(40, 30))], 0);
        assert_eq!(collage(&state).style().background, Rgba::new(1, 2, 3, 255));
    }

    #[test]
    fn back_cancels_the_picker_first_without_changes_or_leaving_the_screen() {
        let mut state = AppState::new();
        assert!(state.open_settings());
        assert!(state.open_collage_defaults());
        assert!(state.open_color_picker());
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(state.color_picker.is_none());
        assert_eq!(state.screen, Screen::CollageDefaults);
        assert_eq!(state.settings, AppSettings::default());
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Settings);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Start);

        let mut state = editor(&[(10, 10)]);
        assert!(state.open_color_picker());
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(state.color_picker.is_none());
        assert_eq!(state.screen, Screen::Editor);
        assert_eq!(
            collage(&state).style().background,
            Style::default().background
        );
    }

    #[test]
    fn custom_quality_mode_survives_equal_values_and_ends_with_a_preset_or_reset() {
        let mut state = AppState::new();
        assert!(!state.custom_quality_mode);
        state.select_custom_quality();
        assert!(state.custom_quality_mode);
        // The value is untouched and no save is pending.
        assert_eq!(state.settings, AppSettings::default());
        assert!(!state.take_unsaved_settings());
        assert!(state.set_export_quality_value(80.0));
        assert!(state.custom_quality_mode);
        // An invalid index keeps the mode, a preset ends it.
        state.set_export_quality(9);
        assert!(state.custom_quality_mode);
        state.set_export_quality(0);
        assert!(!state.custom_quality_mode);

        state.select_custom_quality();
        assert!(state.reset_settings_to_factory());
        assert!(!state.custom_quality_mode);
        // The reset ends the mode even when nothing else changed.
        state.select_custom_quality();
        assert!(!state.reset_settings_to_factory());
        assert!(!state.custom_quality_mode);
    }

    // --- filter ---

    const SATURATION: i32 = 4;

    /// A loaded image whose preview is one opaque colour.
    fn coloured(rgb: (u8, u8, u8)) -> Result<LoadedImage, CoreError> {
        let mut preview = SharedPixelBuffer::<Rgba8Pixel>::new(16, 12);
        for pixel in preview.make_mut_slice() {
            *pixel = Rgba8Pixel {
                r: rgb.0,
                g: rgb.1,
                b: rgb.2,
                a: 255,
            };
        }
        Ok(LoadedImage {
            path: "c.png".into(),
            width: 16,
            height: 12,
            preview,
        })
    }

    fn colour_editor() -> AppState {
        let mut state = AppState::new();
        let request = begin(&mut state);
        state.finish_loading(
            request,
            vec![coloured((200, 80, 40)), coloured((40, 80, 200))],
            0,
        );
        state.set_canvas_area(300.0, 300.0);
        state.touch_target = 48.0;
        state
    }

    /// Runs `job` the way the filter thread does and reports it back.
    fn run_filter(state: &mut AppState, job: FilterJob) {
        let pixels = crate::images::filter_preview(&job.source, job.adjustments);
        state.finish_filter(FilterResult {
            seq: job.seq,
            image: job.image,
            pixels,
        });
    }

    /// Runs jobs until nothing is left; returns how many ran.
    fn filter_all(state: &mut AppState) -> usize {
        let mut count = 0;
        while let Some(job) = state.begin_filter() {
            run_filter(state, job);
            count += 1;
        }
        count
    }

    fn cell_images(state: &AppState, comparing: bool) -> Vec<slint::Image> {
        view::cell_views(
            collage(state),
            &state.images,
            state.canvas,
            SwapHighlight::default(),
            comparing,
        )
        .into_iter()
        .map(|v| v.image)
        .collect()
    }

    fn preview_of(state: &AppState, id: ImageId) -> slint::Image {
        state.images.get(id).unwrap().preview.clone()
    }

    fn cell_ids(state: &AppState) -> Vec<ImageId> {
        collage(state)
            .cells()
            .iter()
            .map(|c| c.image.id())
            .collect()
    }

    #[test]
    fn filter_preset_sets_all_sliders_and_starts_a_job() {
        let mut state = colour_editor();
        let sepia = Preset::ALL
            .iter()
            .position(|&p| p == Preset::Sepia)
            .and_then(|i| i32::try_from(i).ok())
            .unwrap();
        state.select_filter_preset(sepia);
        assert_eq!(collage(&state).adjustments(), Preset::Sepia.adjustments());
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Sepia));
        assert!(state.begin_filter().is_some());
    }

    #[test]
    fn filter_preset_ignores_unknown_index() {
        let mut state = colour_editor();
        state.select_filter_preset(-1);
        state.select_filter_preset(8);
        assert!(collage(&state).adjustments().is_neutral());
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
    }

    const WARM: i32 = 2;

    #[test]
    fn filter_intensity_scales_the_preset() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.set_filter_intensity(50.0);
        let a = collage(&state).adjustments();
        assert_eq!((a.warmth, a.saturation, a.tint), (23, 5, 3));
        assert_eq!(state.filter_intensity, 50);
        state.set_filter_intensity(0.0);
        assert!(collage(&state).adjustments().is_neutral());
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Warm));
        state.set_filter_intensity(1000.0);
        assert_eq!(state.filter_intensity, 100);
        state.set_filter_intensity(-5.0);
        assert_eq!(state.filter_intensity, 0);
    }

    #[test]
    fn filter_preset_retap_resets_intensity_to_full() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.set_filter_intensity(50.0);
        state.select_filter_preset(WARM);
        assert_eq!(collage(&state).adjustments(), Preset::Warm.adjustments());
        assert_eq!(state.filter_intensity, 100);
    }

    #[test]
    fn filter_intensity_is_ignored_for_original_custom_and_nan() {
        let mut state = colour_editor();
        state.set_filter_intensity(50.0);
        assert_eq!(state.filter_intensity, 100, "Original");
        state.select_filter_preset(WARM);
        state.set_filter_intensity(f32::NAN);
        assert_eq!(state.filter_intensity, 100);
        assert_eq!(collage(&state).adjustments(), Preset::Warm.adjustments());
        state.set_filter_slider(SATURATION, 20.0);
        let before = collage(&state).adjustments();
        state.set_filter_intensity(10.0);
        assert_eq!(collage(&state).adjustments(), before, "Custom");
        assert_eq!(state.filter_intensity, 100);
    }

    const WARMTH: i32 = 5;
    const TINT: i32 = 6;

    #[test]
    fn filter_neutral_after_slider_moves_returns_to_original() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.set_filter_slider(WARMTH, 0.0);
        state.set_filter_slider(SATURATION, 0.0);
        assert_eq!(state.filter_choice, FilterChoice::Custom);
        state.set_filter_slider(TINT, 0.0);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        assert_eq!(state.filter_intensity, 100);
        assert!(collage(&state).adjustments().is_neutral());
        assert!(state.begin_filter().is_none());
    }

    #[test]
    fn filter_neutral_after_double_tap_reset_returns_to_original() {
        let mut state = colour_editor();
        state.set_filter_slider(SATURATION, 40.0);
        assert_eq!(state.filter_choice, FilterChoice::Custom);
        state.reset_filter_slider(SATURATION);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        assert_eq!(state.filter_intensity, 100);
    }

    #[test]
    fn filter_neutral_after_scaled_preset_returns_to_full_intensity() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.set_filter_intensity(30.0);
        assert_eq!(state.filter_intensity, 30);
        state.set_filter_slider(WARMTH, 0.0);
        state.set_filter_slider(SATURATION, 0.0);
        state.set_filter_slider(TINT, 0.0);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        assert_eq!(state.filter_intensity, 100);
    }

    #[test]
    fn filter_neutral_by_zero_intensity_keeps_the_preset() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.set_filter_intensity(0.0);
        assert!(collage(&state).adjustments().is_neutral());
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Warm));
    }

    #[test]
    fn filter_slider_change_switches_to_custom() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.set_filter_slider(SATURATION, 40.0);
        assert_eq!(state.filter_choice, FilterChoice::Custom);
        let a = collage(&state).adjustments();
        assert_eq!((a.warmth, a.saturation), (45, 40), "other values are kept");
    }

    #[test]
    fn filter_slider_reset_switches_to_custom() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.reset_filter_slider(SATURATION);
        assert_eq!(state.filter_choice, FilterChoice::Custom);
        assert_eq!(collage(&state).adjustments().saturation, 0);
        assert_eq!(collage(&state).adjustments().warmth, 45);
    }

    #[test]
    fn filter_original_resets_everything() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.set_filter_slider(SATURATION, 40.0);
        state.select_filter_preset(0);
        assert!(collage(&state).adjustments().is_neutral());
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        assert_eq!(state.filter_intensity, 100);
    }

    #[test]
    fn filter_new_collage_starts_at_original() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.set_filter_intensity(40.0);
        state.request_back();
        assert!(state.request_new_collage());
        state.confirm_new_collage();
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        assert_eq!(state.filter_intensity, 100);
        state.select_filter_preset(WARM);
        state.set_filter_intensity(40.0);
        let request = begin(&mut state);
        state.finish_loading(request, vec![coloured((1, 2, 3))], 0);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        assert_eq!(state.filter_intensity, 100);
        assert!(collage(&state).adjustments().is_neutral());
    }

    #[test]
    fn filter_choice_survives_template_and_aspect_change() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.set_filter_intensity(50.0);
        let before = collage(&state).adjustments();
        state.select_template(0);
        state.select_aspect(1);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Warm));
        assert_eq!(state.filter_intensity, 50);
        assert_eq!(collage(&state).adjustments(), before);
    }

    #[test]
    fn filter_preset_and_intensity_are_blocked_while_busy() {
        let mut state = colour_editor();
        state.select_filter_preset(WARM);
        state.busy = Some(Busy::Exporting);
        state.select_filter_preset(0);
        state.set_filter_intensity(50.0);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Warm));
        assert_eq!(state.filter_intensity, 100);
        assert_eq!(collage(&state).adjustments(), Preset::Warm.adjustments());
    }

    #[test]
    fn filter_job_tracer_slider_reaches_the_cell_images() {
        let mut state = colour_editor();
        state.set_filter_slider(SATURATION, -100.0);
        assert_eq!(collage(&state).adjustments().saturation, -100);
        let ids = cell_ids(&state);

        let job = state.begin_filter().unwrap();
        assert_eq!(job.image, ids[0]);
        assert!(state.begin_filter().is_none());
        run_filter(&mut state, job);

        let images = cell_images(&state, false);
        assert!(images[0] != preview_of(&state, ids[0]));
        assert!(images[1] == preview_of(&state, ids[1]));
        let pixels = images[0].to_rgba8().unwrap();
        let first = pixels.as_slice().first().unwrap();
        let spread = [first.r, first.g, first.b];
        let (lo, hi) = (spread.iter().min().unwrap(), spread.iter().max().unwrap());
        assert!(hi - lo <= 2, "not grey: {spread:?}");

        let job = state.begin_filter().unwrap();
        assert_eq!(job.image, ids[1]);
        run_filter(&mut state, job);
        assert!(state.begin_filter().is_none());
    }

    #[test]
    fn filter_job_one_in_flight_and_newest_values_win() {
        let mut state = colour_editor();
        let ids = cell_ids(&state);
        state.set_filter_slider(SATURATION, -50.0);
        let old = state.begin_filter().unwrap();
        state.set_filter_slider(SATURATION, -100.0);
        assert!(state.begin_filter().is_none(), "one job at a time");

        // The late result of the older value is installed; the never-filtered image is next (round-robin),
        // then the first one again with the newest values.
        run_filter(&mut state, old);
        let first_shown = cell_images(&state, false)[0].clone();
        let next = state.begin_filter().unwrap();
        assert_eq!((next.image, next.seq), (ids[1], 2));
        assert_eq!(next.adjustments.saturation, -100);
        run_filter(&mut state, next);
        let again = state.begin_filter().unwrap();
        assert_eq!((again.image, again.seq), (ids[0], 2));
        run_filter(&mut state, again);
        assert!(cell_images(&state, false)[0] != first_shown);
        assert!(state.begin_filter().is_none());
    }

    #[test]
    fn filter_job_round_robin_during_continuous_drag() {
        let mut state = colour_editor();
        let ids = cell_ids(&state);
        state.set_filter_slider(SATURATION, -10.0);
        let first = state.begin_filter().unwrap();
        assert_eq!(first.image, ids[0]);
        run_filter(&mut state, first);
        // The value changes mid-run: image 1 (never filtered) comes before image 0 again.
        state.set_filter_slider(SATURATION, -20.0);
        let second = state.begin_filter().unwrap();
        assert_eq!((second.image, second.seq), (ids[1], 2));
        run_filter(&mut state, second);
        // Another change: image 0 (seq 1) is older than image 1 (seq 2).
        state.set_filter_slider(SATURATION, -30.0);
        let third = state.begin_filter().unwrap();
        assert_eq!((third.image, third.seq), (ids[0], 3));
    }

    #[test]
    fn resetting_a_neutral_slider_keeps_the_filter_choice() {
        let mut state = colour_editor();
        state.reset_filter_slider(SATURATION);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        state.set_filter_slider(SATURATION, 0.0);
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        state.set_filter_slider(SATURATION, 10.0);
        assert_eq!(state.filter_choice, FilterChoice::Custom);
    }

    #[test]
    fn filter_job_drops_stale_and_unknown_results() {
        let mut state = colour_editor();
        let ids = cell_ids(&state);
        state.set_filter_slider(SATURATION, -50.0);
        let job = state.begin_filter().unwrap();
        // Unknown image: dropped, the flag ends, nothing is shown.
        state.finish_filter(FilterResult {
            seq: job.seq,
            image: ImageId(999),
            pixels: Ok(job.source.clone()),
        });
        assert!(!state.filter_in_flight);
        assert!(cell_images(&state, false)[0] == preview_of(&state, ids[0]));

        // A result older than the stored one does not replace it.
        state.set_filter_slider(SATURATION, -60.0);
        state.set_filter_slider(SATURATION, -70.0);
        let job = state.begin_filter().unwrap();
        assert_eq!(job.seq, 3);
        run_filter(&mut state, job);
        let stored = cell_images(&state, false)[0].clone();
        let mut old_pixels = SharedPixelBuffer::<Rgba8Pixel>::new(16, 12);
        old_pixels.make_mut_slice().fill(Rgba8Pixel {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        });
        assert!(state.begin_filter().is_some());
        state.finish_filter(FilterResult {
            seq: 1,
            image: ids[0],
            pixels: Ok(old_pixels),
        });
        assert!(cell_images(&state, false)[0] == stored);
    }

    #[test]
    fn filter_job_result_from_before_neutral_is_dropped() {
        let mut state = colour_editor();
        let ids = cell_ids(&state);
        state.set_filter_slider(SATURATION, -50.0);
        let job = state.begin_filter().unwrap();
        state.set_filter_slider(SATURATION, 0.0);
        run_filter(&mut state, job);
        assert!(cell_images(&state, false)[0] == preview_of(&state, ids[0]));
        assert!(state.begin_filter().is_none());

        // Same with a new non-neutral value in between: the old result is below the neutral floor.
        state.set_filter_slider(SATURATION, -30.0);
        let job = state.begin_filter().unwrap();
        assert_eq!(job.seq, 3);
        state.set_filter_slider(SATURATION, 0.0);
        state.set_filter_slider(SATURATION, -40.0);
        run_filter(&mut state, job);
        assert!(cell_images(&state, false)[0] == preview_of(&state, ids[0]));
        assert_eq!(state.begin_filter().unwrap().seq, 5);
    }

    #[test]
    fn filter_job_neutral_clears_filtered_previews() {
        let mut state = colour_editor();
        state.set_filter_slider(SATURATION, -80.0);
        assert_eq!(filter_all(&mut state), 2);
        let ids = cell_ids(&state);
        assert!(cell_images(&state, false)[1] != preview_of(&state, ids[1]));

        state.set_filter_slider(SATURATION, 0.0);
        let images = cell_images(&state, false);
        assert!(images[0] == preview_of(&state, ids[0]));
        assert!(images[1] == preview_of(&state, ids[1]));
        assert!(state.begin_filter().is_none());
    }

    #[test]
    fn filter_job_failure_is_not_retried_for_the_same_seq() {
        let mut state = colour_editor();
        let ids = cell_ids(&state);
        state.set_filter_slider(SATURATION, -80.0);
        for expected in [ids[0], ids[1]] {
            let job = state.begin_filter().unwrap();
            assert_eq!(job.image, expected);
            state.finish_filter(FilterResult {
                seq: job.seq,
                image: job.image,
                pixels: Err(CoreError::Encode("filter panicked".to_owned())),
            });
        }
        assert!(state.begin_filter().is_none());
        let images = cell_images(&state, false);
        assert!(images[0] == preview_of(&state, ids[0]));
        assert!(images[1] == preview_of(&state, ids[1]));
        // A new value tries again.
        state.set_filter_slider(SATURATION, -20.0);
        assert!(state.begin_filter().is_some());
    }

    #[test]
    fn filter_job_survives_template_aspect_and_gestures() {
        let mut state = colour_editor();
        state.set_filter_slider(SATURATION, -80.0);
        filter_all(&mut state);
        let before = cell_images(&state, false);
        let ids = cell_ids(&state);
        assert!(before[0] != preview_of(&state, ids[0]));

        assert!(state.templates.len() > 1);
        state.select_template(1);
        assert!(state.begin_filter().is_none());
        state.select_aspect(3);
        assert!(state.begin_filter().is_none());
        let (x, y) = center_of_cell(&state, 0);
        state.press(x, y);
        state.move_to(x + 40.0, y + 5.0);
        state.release(x + 40.0, y + 5.0);
        assert!(state.begin_filter().is_none());
        assert!(!state.filter_in_flight);

        let after = cell_images(&state, false);
        assert!(after[0] == before[0] && after[1] == before[1]);
        assert_eq!(collage(&state).adjustments().saturation, -80);
    }

    #[test]
    fn filter_result_started_before_a_preview_replacement_is_dropped() {
        let mut state = colour_editor();
        state.set_filter_slider(SATURATION, -80.0);
        let job = state.begin_filter().unwrap();
        let id = job.image;
        let path = state.images.get(id).unwrap().path.clone();
        let smaller = LoadedImage {
            path: path.clone(),
            width: 16,
            height: 12,
            preview: SharedPixelBuffer::<Rgba8Pixel>::new(8, 6),
        };
        state.apply_reloads(&[(id, path)], vec![Ok(smaller)]);
        run_filter(&mut state, job);
        // The old-resolution result was not installed, so the image is filtered again for the new seq.
        let order = [id];
        assert!(
            state
                .images
                .next_to_filter(&order, state.filter_seq)
                .is_some()
        );
        let again = state.begin_filter().unwrap();
        assert_eq!(again.image, id);
        assert_eq!(again.seq, state.filter_seq);
        assert_eq!(again.source.width(), 8);
    }

    #[test]
    fn filter_job_reset_on_new_collage_and_back() {
        let mut state = colour_editor();
        state.set_filter_slider(SATURATION, -80.0);
        let job = state.begin_filter().unwrap();
        state.request_back();
        assert!(state.request_new_collage());
        state.confirm_new_collage();
        assert!(state.begin_filter().is_none());
        // The late result is dropped and ends the in-flight flag.
        run_filter(&mut state, job);
        assert!(!state.filter_in_flight);

        let request = begin(&mut state);
        state.finish_loading(request, vec![coloured((9, 9, 9))], 0);
        assert!(collage(&state).adjustments().is_neutral());
        assert!(state.begin_filter().is_none());
        assert!(!state.comparing);
    }

    #[test]
    fn filter_job_is_blocked_while_busy() {
        let mut state = colour_editor();
        assert!(state.begin_export(ExportAction::Save).is_some());
        state.set_filter_slider(SATURATION, -80.0);
        state.reset_filter_slider(SATURATION);
        assert!(collage(&state).adjustments().is_neutral());
        assert!(state.begin_filter().is_none());
    }

    #[test]
    fn filter_compare_shows_unfiltered_previews() {
        let mut state = colour_editor();
        let ids = cell_ids(&state);
        state.set_filter_slider(SATURATION, -80.0);
        filter_all(&mut state);

        state.set_comparing(true);
        let images = cell_images(&state, state.comparing);
        assert!(images[0] == preview_of(&state, ids[0]));
        assert!(images[1] == preview_of(&state, ids[1]));
        state.set_comparing(false);
        let images = cell_images(&state, state.comparing);
        assert!(images[0] != preview_of(&state, ids[0]));

        // Refused outside the editor, with a dialog open and while busy.
        let mut start = AppState::new();
        start.set_comparing(true);
        assert!(!start.comparing);
        state.confirm_new_collage = true;
        state.set_comparing(true);
        assert!(!state.comparing);
        state.cancel_new_collage();
        assert!(state.begin_export(ExportAction::Save).is_some());
        state.set_comparing(true);
        assert!(!state.comparing);
    }

    #[test]
    fn filter_compare_is_released_by_export_back_and_filter_change() {
        let mut state = colour_editor();
        state.set_filter_slider(SATURATION, -80.0);

        state.set_comparing(true);
        assert!(state.comparing);
        state.set_filter_slider(SATURATION, -60.0);
        assert!(!state.comparing, "a filter change releases compare");

        state.set_comparing(true);
        state.reset_filter_slider(SATURATION);
        assert!(!state.comparing);

        state.set_filter_slider(SATURATION, -80.0);
        state.set_comparing(true);
        assert!(state.begin_export(ExportAction::Save).is_some());
        assert!(!state.comparing);
        state.export_failed();

        state.set_comparing(true);
        state.request_back();
        assert!(!state.comparing);
        state.set_comparing(true);
        assert!(!state.comparing, "refused outside the editor");
        state.resume_editing();
        state.set_comparing(true);
        state.request_back();
        assert!(state.request_new_collage());
        state.confirm_new_collage();
        assert!(!state.comparing);
    }

    #[test]
    fn filter_slider_reset_sets_one_slider_to_neutral() {
        let mut state = colour_editor();
        let brightness = 0;
        state.set_filter_slider(SATURATION, -80.0);
        state.set_filter_slider(brightness, 30.0);
        filter_all(&mut state);

        state.reset_filter_slider(SATURATION);
        let adjustments = collage(&state).adjustments();
        assert_eq!((adjustments.saturation, adjustments.brightness), (0, 30));
        assert!(state.begin_filter().is_some(), "values changed, re-filter");

        state.reset_filter_slider(99);
        state.reset_filter_slider(-1);
        assert_eq!(collage(&state).adjustments().brightness, 30);

        // Resetting the last non-neutral slider drops the filtered previews.
        let mut state = colour_editor();
        let ids = cell_ids(&state);
        state.set_filter_slider(SATURATION, -80.0);
        filter_all(&mut state);
        state.reset_filter_slider(SATURATION);
        assert!(cell_images(&state, false)[0] == preview_of(&state, ids[0]));
        assert!(state.begin_filter().is_none());
    }

    #[test]
    fn filter_slider_input_is_sanitized() {
        let mut state = colour_editor();
        state.set_filter_slider(SATURATION, f32::NAN);
        assert!(collage(&state).adjustments().is_neutral());
        state.set_filter_slider(SATURATION, f32::INFINITY);
        assert_eq!(collage(&state).adjustments().saturation, 100);
        state.set_filter_slider(SATURATION, f32::NEG_INFINITY);
        assert_eq!(collage(&state).adjustments().saturation, -100);
        state.set_filter_slider(SATURATION, 33.6);
        assert_eq!(collage(&state).adjustments().saturation, 34);
        state.set_filter_slider(9, 50.0);
        state.set_filter_slider(-1, 50.0);
        assert_eq!(collage(&state).adjustments().brightness, 0);
    }

    /// Runs `job` the way the thumbnails thread does and reports it back.
    fn run_thumbnails(state: &mut AppState, job: ThumbnailJob) {
        let thumbs = crate::images::preset_thumbnails(&job.source);
        state.finish_thumbnails(ThumbnailResult {
            image: job.image,
            thumbs,
        });
    }

    #[test]
    fn filter_thumbnails_are_computed_once_per_collage() {
        let mut state = colour_editor();
        let ids = cell_ids(&state);
        state.swap(CellId(0), CellId(1));
        let job = state.begin_thumbnails().unwrap();
        assert_eq!(
            job.image,
            ids.iter().copied().min_by_key(|id| id.0).unwrap()
        );
        assert!(state.begin_thumbnails().is_none(), "one job in flight");
        run_thumbnails(&mut state, job);
        assert_eq!(state.images.preset_thumbnails().len(), Preset::ALL.len());
        assert!(state.begin_thumbnails().is_none());
    }

    #[test]
    fn filter_thumbnails_failure_is_not_retried() {
        let mut state = colour_editor();
        let job = state.begin_thumbnails().unwrap();
        state.finish_thumbnails(ThumbnailResult {
            image: job.image,
            thumbs: Err(CoreError::Encode("boom".to_owned())),
        });
        assert!(state.images.preset_thumbnails().is_empty());
        assert!(state.begin_thumbnails().is_none());
    }

    #[test]
    fn filter_thumbnails_follow_a_new_collage() {
        let mut state = colour_editor();
        let job = state.begin_thumbnails().unwrap();
        let first = job.image;
        run_thumbnails(&mut state, job);
        state.request_back();
        assert!(state.request_new_collage());
        state.confirm_new_collage();
        assert!(state.images.preset_thumbnails().is_empty());
        assert!(state.begin_thumbnails().is_none(), "not in the editor");
        let request = begin(&mut state);
        state.finish_loading(
            request,
            vec![coloured((10, 20, 30)), coloured((30, 20, 10))],
            0,
        );
        assert!(state.images.preset_thumbnails().is_empty());
        let job = state.begin_thumbnails().unwrap();
        assert!(job.image.0 > first.0);
    }

    #[test]
    fn filter_thumbnails_of_a_discarded_collage_are_dropped() {
        let mut state = colour_editor();
        let old = state.begin_thumbnails().unwrap();
        let old_image = old.image;
        state.request_back();
        assert!(state.request_new_collage());
        state.confirm_new_collage();
        let request = begin(&mut state);
        state.finish_loading(request, vec![coloured((10, 20, 30))], 0);
        assert!(state.begin_thumbnails().is_none(), "old job still runs");
        run_thumbnails(&mut state, old);
        assert!(state.images.preset_thumbnails().is_empty());
        let job = state.begin_thumbnails().unwrap();
        assert!(job.image.0 > old_image.0);
    }

    // --- preview budget ---

    /// A loaded image with a thin preview (cheap to create, long edge as a real one).
    fn thin(path: &str, preview_width: u32) -> LoadedImage {
        LoadedImage {
            path: path.into(),
            width: 4000,
            height: 4,
            preview: SharedPixelBuffer::<Rgba8Pixel>::new(preview_width, 2),
        }
    }

    /// A retained selection of `count` images (ids from 0, paths `img-N`) with 2048x2 previews.
    fn thin_selection(count: usize) -> AppState {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(count)).unwrap();
        assert!(request.reload.is_empty());
        let results = (0..count)
            .map(|i| Ok(thin(&format!("img-{i}"), 2048)))
            .collect();
        state.finish_loading(request, results, 0);
        state.request_back();
        state
    }

    fn preview_size_of(state: &AppState, id: u32) -> (u32, u32) {
        state.images.get(ImageId(id)).unwrap().preview_size
    }

    /// Results for `request`: thin new previews at its edge, then `reload` ones at the same edge.
    fn budget_results(request: &LoadRequest) -> Vec<Result<LoadedImage, CoreError>> {
        request
            .paths
            .iter()
            .chain(request.reload.iter().map(|(_, path)| path))
            .map(|path| Ok(thin(&path.to_string_lossy(), request.max_edge)))
            .collect()
    }

    #[test]
    fn preview_budget_add_reloads_oversized_kept_previews() {
        let mut state = thin_selection(9);
        let request = add(&mut state, &["new-a", "new-b", "new-c"]);
        assert_eq!(request.max_edge, preview_max_edge(12));
        assert_eq!(request.max_edge, 1773);
        let expected: Vec<(ImageId, PathBuf)> = (0..9)
            .map(|i| (ImageId(i), PathBuf::from(format!("img-{i}"))))
            .collect();
        assert_eq!(request.reload, expected);

        let results = budget_results(&request);
        state.finish_loading(request, results, 0);
        assert_eq!(collage(&state).cells().len(), 12);
        for id in 0..9 {
            assert_eq!(preview_size_of(&state, id), (1773, 2));
            let stored = state.images.get(ImageId(id)).unwrap();
            assert_eq!(stored.path, PathBuf::from(format!("img-{id}")));
        }
        assert!(state.take_discarded().is_empty());
    }

    #[test]
    fn preview_budget_reload_failure_keeps_the_old_preview_and_path() {
        let mut state = thin_selection(9);
        let request = add(&mut state, &["new-a"]);
        let mut results = budget_results(&request);
        // Results: 1 new, then the 9 reloads; break the reload of image 4.
        *results.get_mut(1 + 4).unwrap() = broken();
        state.finish_loading(request, results, 0);
        assert_eq!(preview_size_of(&state, 4), (2048, 2));
        assert_eq!(preview_size_of(&state, 3).0, preview_max_edge(10));
        assert_eq!(
            state.images.get(ImageId(4)).unwrap().path,
            PathBuf::from("img-4")
        );
        assert!(state.take_discarded().is_empty());
    }

    #[test]
    fn preview_budget_first_pick_and_small_adds_have_no_reloads() {
        let mut state = AppState::new();
        let request = state.begin_loading(paths(20)).unwrap();
        assert!(request.reload.is_empty());

        let mut state = thin_selection(4);
        let request = add(&mut state, &["a", "b", "c", "d", "e"]);
        assert_eq!(request.max_edge, 2048);
        assert!(request.reload.is_empty());
    }

    #[test]
    fn preview_budget_late_or_failed_add_never_forgets_kept_paths() {
        // Late result.
        let mut state = thin_selection(9);
        let request = add(&mut state, &["new-a"]);
        assert_eq!(request.reload.len(), 9);
        state.busy = None;
        let results = budget_results(&request);
        state.finish_loading(request, results, 0);
        assert_eq!(state.take_discarded(), vec![PathBuf::from("new-a")]);
        assert_eq!(preview_size_of(&state, 0), (2048, 2));

        // Loader could not start.
        let mut state = thin_selection(9);
        let request = add(&mut state, &["new-a"]);
        state.loading_failed(request);
        assert_eq!(state.take_discarded(), vec![PathBuf::from("new-a")]);
        assert_eq!(state.images.len(), 9);

        // Every new image unreadable: kept previews stay as they are.
        let mut state = thin_selection(9);
        let request = add(&mut state, &["new-a"]);
        let mut results = budget_results(&request);
        *results.get_mut(0).unwrap() = broken();
        state.finish_loading(request, results, 0);
        assert_eq!(state.take_discarded(), vec![PathBuf::from("new-a")]);
        assert_eq!(preview_size_of(&state, 0), (2048, 2));
        assert_eq!(state.images.len(), 9);
    }

    #[test]
    fn preview_budget_replaced_previews_are_refiltered() {
        let mut state = thin_selection(9);
        assert!(state.resume_editing());
        state.select_filter_preset(WARM);
        assert_eq!(filter_all(&mut state), 9);
        state.request_back();

        let request = add(&mut state, &["new-a"]);
        let results = budget_results(&request);
        state.finish_loading(request, results, 0);
        // Nothing was filtered for the new count yet: 9 replaced plus 1 new image.
        let mut seen = Vec::new();
        while let Some(job) = state.begin_filter() {
            seen.push(job.image.0);
            run_filter(&mut state, job);
        }
        seen.sort_unstable();
        assert_eq!(seen, (0..10).collect::<Vec<_>>());
    }

    #[test]
    fn preview_budget_export_sources_keep_the_original_paths() {
        let mut state = thin_selection(9);
        let before = state.images.sources(collage(&state));
        let request = add(&mut state, &["new-a", "new-b"]);
        assert!(!request.reload.is_empty());
        let results = budget_results(&request);
        state.finish_loading(request, results, 0);
        let after = state.images.sources(collage(&state));
        for source in &before {
            let same = after.iter().find(|s| s.id == source.id).unwrap();
            assert_eq!(same.path, source.path);
        }
        assert_eq!(after.len(), 11);
    }

    /// An installation that consented to the old texts and has full access.
    fn old_installation(location: LocationConsent) -> AppState {
        let mut state = AppState::new();
        state.settings.gallery.photos_asked = true;
        state.settings.gallery.location = location;
        state
    }

    fn saves(commands: &[GalleryCommand]) -> bool {
        commands
            .iter()
            .any(|command| matches!(command, GalleryCommand::SaveStored { .. }))
    }

    /// Starts the app and reports one fully analysed photo, like a scan would.
    fn scan_one(state: &mut AppState, location: bool) -> Vec<GalleryCommand> {
        let mut commands = state.start_gallery(readable_gallery(location));
        state.sync_gallery_version(Some("gallery-1".to_owned()));
        for kind in [BatchKind::Base, BatchKind::Extra] {
            state.gallery_batch(GalleryBatch {
                kind,
                photos: vec![PhotoRecord {
                    id: 1,
                    change_stamp: Some(1),
                    taken_utc_ms: Some(100),
                    size: Some((640, 480)),
                    analysed: true,
                    faces: Some(FaceInfo {
                        count: 1,
                        largest_area: 0.1,
                    }),
                    scene: SceneInfo::from_scores([0.5; SceneInfo::COUNT]),
                    location_read: location,
                    gps: location.then_some(GeoPoint {
                        lat: 46.0,
                        lon: 8.0,
                    }),
                    ..PhotoRecord::default()
                }],
            });
        }
        commands.extend(state.gallery_scan_done(state.gallery.scan_token, true));
        commands
    }

    #[test]
    fn consent_existing_installation_sees_the_photo_explainer_once() {
        let mut state = old_installation(LocationConsent::Unasked);
        let commands = state.start_gallery(readable_gallery(false));
        assert!(
            commands
                .iter()
                .any(|c| matches!(c, GalleryCommand::Scan { .. }))
        );
        assert!(!commands.contains(&GalleryCommand::RequestPhotos));
        assert_eq!(state.screen, Screen::Explain(Permission::Photos));
        assert_eq!(state.explain_purpose, ExplainPurpose::Storage);
        state.explainer_continue();
        state.gallery_access_changed(readable_gallery(false));
        assert_eq!(state.screen, Screen::Start);
    }

    #[test]
    fn consent_nothing_is_stored_before_the_answer() {
        let mut state = old_installation(LocationConsent::Granted);
        let commands = scan_one(&mut state, true);
        assert!(!saves(&commands));
        assert!(state.save_command().is_none());
    }

    #[test]
    fn consent_continue_without_a_system_dialog() {
        let mut state = old_installation(LocationConsent::Unasked);
        scan_one(&mut state, false);
        let commands = state.explainer_continue();
        assert!(matches!(
            commands.as_slice(),
            [GalleryCommand::SaveStored { .. }]
        ));
        assert_eq!(state.settings.gallery.storage, StorageConsent::Allowed);
        assert!(state.take_unsaved_settings());
    }

    #[test]
    fn consent_decline_keeps_suggestions_and_stores_nothing() {
        for by_back in [false, true] {
            let mut state = old_installation(LocationConsent::Granted);
            scan_one(&mut state, true);
            let commands = if by_back {
                state.request_back();
                state.take_back_commands()
            } else {
                state.explainer_dismiss()
            };
            assert!(!saves(&commands), "by back: {by_back}");
            assert_eq!(state.screen, Screen::Start);
            assert!(state.settings.gallery.suggestions);
            assert_eq!(state.settings.gallery.storage, StorageConsent::Declined);
            assert_eq!(state.settings.gallery.location, LocationConsent::Granted);
            assert_eq!(state.settings.gallery.location_consent_version, 0);
            state.set_suggestions_enabled(false);
            state.set_suggestions_enabled(true);
            let commands = scan_one(&mut state, true);
            assert!(!saves(&commands));
            assert_eq!(state.screen, Screen::Start);
        }
    }

    #[test]
    fn consent_new_installation_asks_the_system_after_continue() {
        let mut state = AppState::new();
        assert!(state.open_explainer(Permission::Photos));
        assert_eq!(state.explainer_continue(), [GalleryCommand::RequestPhotos]);
        assert_eq!(state.settings.gallery.storage, StorageConsent::Allowed);
        state.gallery_access_changed(readable_gallery(true));
        assert_eq!(state.screen, Screen::Explain(Permission::Location));
        assert_eq!(state.explain_purpose, ExplainPurpose::Request);
        let commands = state.explainer_continue();
        assert!(commands.contains(&GalleryCommand::RequestLocation));
        assert_eq!(
            state.settings.gallery.location_consent_version,
            CONSENT_TEXT_VERSION
        );
        assert_eq!(state.screen, Screen::Start);
    }

    #[test]
    fn consent_change_selection_does_not_change_a_declined_storage() {
        let mut state = old_installation(LocationConsent::Declined);
        state.start_gallery(readable_gallery(false));
        state.explainer_dismiss();
        assert!(state.open_explainer(Permission::Photos));
        state.explainer_continue();
        assert_eq!(state.settings.gallery.storage, StorageConsent::Declined);
        // The location text then says that nothing is stored, so it is no consent to storing.
        state.settings.gallery.location = LocationConsent::Unasked;
        assert!(state.open_explainer(Permission::Location));
        state.explainer_continue();
        assert_eq!(state.settings.gallery.location_consent_version, 0);
        assert_eq!(state.settings.gallery.storage, StorageConsent::Declined);
    }

    #[test]
    fn consent_location_explainer_follows_only_after_storage_is_allowed() {
        let mut allowed = old_installation(LocationConsent::Granted);
        allowed.start_gallery(readable_gallery(true));
        allowed.explainer_continue();
        assert_eq!(allowed.screen, Screen::Explain(Permission::Location));
        assert_eq!(allowed.explain_purpose, ExplainPurpose::Storage);

        // Without an answer it comes back with the next start.
        let mut restarted = AppState::new();
        restarted.settings = allowed.settings;
        restarted.start_gallery(readable_gallery(true));
        assert_eq!(restarted.screen, Screen::Explain(Permission::Location));
        assert!(
            !restarted
                .explainer_continue()
                .contains(&GalleryCommand::RequestLocation)
        );

        let mut declined = old_installation(LocationConsent::Granted);
        declined.start_gallery(readable_gallery(true));
        declined.explainer_dismiss();
        assert_eq!(declined.screen, Screen::Start);
    }

    #[test]
    fn consent_location_refusal_on_the_new_text_ends_location_use() {
        for by_back in [false, true] {
            let mut state = old_installation(LocationConsent::Granted);
            state.start_gallery(readable_gallery(true));
            state.sync_gallery_version(Some("gallery-1".to_owned()));
            state.gallery_batch(GalleryBatch {
                kind: BatchKind::Base,
                photos: vec![PhotoRecord {
                    id: 1,
                    change_stamp: Some(1),
                    taken_utc_ms: Some(100),
                    size: Some((640, 480)),
                    gps: Some(GeoPoint {
                        lat: 46.0,
                        lon: 8.0,
                    }),
                    location_read: true,
                    ..PhotoRecord::default()
                }],
            });
            state.explainer_continue();
            let commands = if by_back {
                state.request_back();
                state.take_back_commands()
            } else {
                state.explainer_dismiss()
            };
            assert_eq!(state.settings.gallery.location, LocationConsent::Declined);
            assert_eq!(state.settings.gallery.storage, StorageConsent::Allowed);
            assert!(state.gallery.photos.values().all(|p| p.gps.is_none()));
            assert!(matches!(
                commands.as_slice(),
                [
                    GalleryCommand::Scan {
                        with_location: false,
                        ..
                    },
                    GalleryCommand::DeleteStored {
                        analysis: false,
                        locations: true
                    }
                ]
            ));
            state.gallery_batch(GalleryBatch {
                kind: BatchKind::Extra,
                photos: vec![PhotoRecord {
                    id: 1,
                    location_read: true,
                    gps: Some(GeoPoint {
                        lat: 46.0,
                        lon: 8.0,
                    }),
                    ..PhotoRecord::default()
                }],
            });
            assert!(state.gallery.photos.values().all(|p| p.gps.is_none()));
            state.set_location_enabled(true);
            assert_eq!(state.screen, Screen::Explain(Permission::Location));
            state.explainer_continue();
            assert!(state.location_allowed());
        }
    }

    #[test]
    fn consent_allow_storage_from_the_settings_returns_there() {
        let mut state = old_installation(LocationConsent::Granted);
        scan_one(&mut state, true);
        state.explainer_dismiss();
        state.allow_storage();
        assert_eq!(state.screen, Screen::Start, "only from the settings");
        assert!(state.open_settings());
        state.allow_storage();
        assert_eq!(state.screen, Screen::Explain(Permission::Photos));
        assert_eq!(state.explain_purpose, ExplainPurpose::Storage);
        assert!(saves(&state.explainer_continue()));
        assert_eq!(state.screen, Screen::Explain(Permission::Location));
        state.explainer_continue();
        assert_eq!(state.screen, Screen::Settings);
        assert!(state.stored_rights().locations);
    }

    #[test]
    fn stored_locations_and_altitude_are_back_after_a_restart() {
        let point = GeoPoint {
            lat: 46.0,
            lon: 8.0,
        };
        let record = |location: bool| PhotoRecord {
            id: 1,
            change_stamp: Some(1),
            taken_utc_ms: Some(100),
            size: Some((640, 480)),
            analysed: true,
            faces: Some(FaceInfo {
                count: 0,
                largest_area: 0.0,
            }),
            scene: SceneInfo::from_scores([0.5; SceneInfo::COUNT]),
            location_read: location,
            gps: location.then_some(point),
            altitude_m: location.then_some(1800.0),
            ..PhotoRecord::default()
        };
        let mut first = answered_state();
        first.settings.gallery.storage = StorageConsent::Allowed;
        first.settings.gallery.location = LocationConsent::Granted;
        // Stored locations need a consent to the text that mentions storing them.
        first.settings.gallery.location_consent_version = CONSENT_TEXT_VERSION;
        first.start_gallery(readable_gallery(true));
        first.sync_gallery_version(Some("gallery-1".to_owned()));
        for kind in [BatchKind::Base, BatchKind::Extra] {
            first.gallery_batch(GalleryBatch {
                kind,
                photos: vec![record(kind == BatchKind::Extra)],
            });
        }
        first.gallery.cache.store_colors(1, None);
        let (analysis, locations) = first.gallery.cache.complete_results();

        let mut second = answered_state();
        second.settings = first.settings;
        second.start_gallery(readable_gallery(true));
        second.sync_gallery_version(Some("gallery-1".to_owned()));
        second.install_stored("gallery-1", analysis, locations);
        second.gallery_batch(GalleryBatch {
            kind: BatchKind::Base,
            photos: vec![record(false)],
        });
        let photo = second.gallery.photos.get(&1);
        assert_eq!(photo.and_then(|p| p.gps), Some(point));
        assert_eq!(photo.and_then(|p| p.altitude_m), Some(1800.0));

        // Locations that arrive later ask for new suggestions.
        second.gallery.dirty = false;
        second.gallery_batch(GalleryBatch {
            kind: BatchKind::Locations,
            photos: vec![record(true)],
        });
        assert!(second.gallery.dirty);
    }

    #[test]
    fn consent_loaded_results_make_photos_known() {
        let mut first = answered_state();
        first.settings.gallery.storage = StorageConsent::Allowed;
        scan_one(&mut first, false);
        first.gallery.cache.store_colors(1, None);
        let (analysis, locations) = first.gallery.cache.complete_results();

        let mut second = answered_state();
        second.settings.gallery.storage = StorageConsent::Allowed;
        second.start_gallery(readable_gallery(false));
        second.sync_gallery_version(Some("gallery-1".to_owned()));
        second.install_stored("gallery-1", analysis.clone(), locations.clone());
        assert_eq!(second.known_photos(false).len(), 1);
        assert!(second.save_command().is_none(), "nothing changed");

        let mut other_version = answered_state();
        other_version.settings = second.settings;
        other_version.start_gallery(readable_gallery(false));
        other_version.sync_gallery_version(Some("gallery-2".to_owned()));
        other_version.install_stored("gallery-1", analysis, locations);
        assert!(other_version.known_photos(false).is_empty());
    }

    #[test]
    fn consent_late_load_after_switch_off_is_dropped() {
        let mut first = answered_state();
        first.settings.gallery.storage = StorageConsent::Allowed;
        scan_one(&mut first, false);
        let (analysis, locations) = first.gallery.cache.complete_results();
        first.set_suggestions_enabled(false);
        first.install_stored("gallery-1", analysis, locations);
        assert!(first.gallery.cache.entries.is_empty());
    }

    #[test]
    fn consent_only_completely_analysed_photos_are_stored() {
        let mut state = answered_state();
        state.settings.gallery.storage = StorageConsent::Allowed;
        scan_one(&mut state, false);
        if let Some(entry) = state.gallery.cache.entries.get_mut(&1) {
            entry.scene = None;
        }
        assert!(state.gallery.cache.complete_results().0.is_empty());
    }

    /// The ids of the next thumbnail request, empty if there is none.
    fn requested(state: &mut AppState) -> Vec<u64> {
        state
            .begin_preview()
            .1
            .into_iter()
            .flat_map(|command| match command {
                GalleryCommand::PrepareThumbnails { ids } => ids,
                _ => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn preview_requests_are_capped_and_eventually_cover_every_missing_thumbnail() {
        let suggestions: Vec<_> = (0..30_u64)
            .map(|n| {
                let ids: Vec<u64> = (n * 5 + 1..=n * 5 + 5).collect();
                suggestion(Criterion::Event, &ids, 1)
            })
            .collect();
        let mut state = suggestion_state(suggestions, vec![]);
        state.screen = Screen::CatalogCriterion(Criterion::Event);
        let mut all = BTreeSet::new();
        for _ in 0..10 {
            let ids = requested(&mut state);
            assert!(ids.len() <= 64, "{} ids in one command", ids.len());
            all.extend(ids);
        }
        assert_eq!(all, (1..=150).collect());
        // Failed thumbnails never arrive; they are not asked for again and again.
        assert!(requested(&mut state).is_empty());
    }

    #[test]
    fn preview_request_is_repeated_after_a_new_scan() {
        let mut state = suggestion_state(vec![suggestion(Criterion::Event, &[1, 2], 1)], vec![0]);
        assert_eq!(requested(&mut state), [1, 2]);
        assert!(requested(&mut state).is_empty());
        state.start_gallery_scan();
        assert_eq!(requested(&mut state), [1, 2]);
    }

    #[test]
    fn preview_request_is_repeated_after_resume_without_a_scan() {
        let mut state = suggestion_state(vec![suggestion(Criterion::Event, &[1, 2], 1)], vec![0]);
        let token = state.gallery.scan_token;
        state.gallery.seen.extend([1, 2]);
        state.gallery_scan_done(token, true);
        assert_eq!(requested(&mut state), [1, 2]);
        let commands = state.gallery_access_changed(readable_gallery(false));
        assert!(commands.is_empty(), "no scan needed: {commands:?}");
        assert_eq!(requested(&mut state), [1, 2]);
    }

    #[test]
    fn consent_texts_match_the_decision() {
        let texts = include_str!("../ui/texts.slint");
        for text in [
            "Aufnahmedatum, Bildgröße, Favoriten-Markierung, Album, Kameraangabe und kleine Vorschaubilder für Farben, Motive und Gesichter (nur Anzahl und Größe, keine Personenerkennung).",
            "Was gespeichert wird",
            "Die Ergebnisse dieser Analyse, damit Vorschläge beim nächsten Start schneller da sind. Sie liegen nur lokal auf deinem Gerät. Du kannst sie jederzeit löschen: Schalte dazu in den Einstellungen \u{201e}Vorschläge anzeigen\u{201c} aus.",
            "Deine Fotos und die Ergebnisse verlassen das Gerät nie. Internet nutzt dimuli nur für Ortsdaten: für die Paketliste, wenn du \u{201e}Ortsdaten verwalten\u{201c} öffnest, und für die Daten, die du lädst.",
            "Die Aufnahmeorte deiner Fotos, nur lokal auf deinem Gerät. Du kannst sie jederzeit löschen: Schalte dazu in den Einstellungen \u{201e}Ortsdaten nutzen\u{201c} aus.",
            "Foto-Koordinaten bleiben auf diesem Gerät. dimuli sucht Ortsnamen lokal.",
            "Ausschalten löscht die gespeicherten Daten sofort. Deine Fotos bleiben erhalten.",
            "Ohne Speicherung funktionieren die Vorschläge weiter. dimuli analysiert deine Fotos dann aber bei jedem Start neu. Das dauert länger und braucht mehr Akku.",
        ] {
            assert!(texts.contains(&format!("@tr(\"{text}\")")), "{text}");
        }
    }
}
