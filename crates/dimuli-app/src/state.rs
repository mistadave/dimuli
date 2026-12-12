//! The single app state and its transitions.
//!
//! Only the controller owns and mutates an [`AppState`], always in the UI thread. All methods here are plain
//! Rust without any window, so the behavior can be unit-tested.

use collage_core::{
    Adjustments, AspectRatio, CellId, CellTransform, Collage, CoreError, DividerId, ExportOptions,
    FilterSlider, ImageId, ImageSource, MAX_IMAGES, Preset, Rgba, Size, Style, Template, Vec2,
    templates_for,
};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::images::{ImageStore, LoadedImage};
use crate::settings::{AppSettings, JPEG_QUALITY_PRESETS};
use crate::texts;
use crate::view::{self, BACKGROUND_PRESETS, SwapHighlight};

/// Movement in pixels after which a press becomes a drag instead of a (long) press.
const DRAG_SLOP_PX: f32 = 10.0;
/// Canvas area change (px per axis) above which a running gesture is cancelled (rotation, not rounding).
const CANVAS_RESET_TOLERANCE: f32 = 1.0;

/// Which screen is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Start,
    Editor,
    /// App defaults; reached from the start screen (gear icon).
    Settings,
    /// Info screen with version and open-source licenses; reached from the settings screen.
    About,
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

/// Everything the UI shows.
pub(crate) struct AppState {
    pub(crate) screen: Screen,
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
    pub(crate) confirm_back: bool,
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
}

impl AppState {
    pub(crate) fn new() -> Self {
        Self {
            screen: Screen::Start,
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
            confirm_back: false,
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
        }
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
    /// picker. `false` (nothing changed) unless the start screen is shown and nothing is busy.
    pub(crate) fn begin_picking(&mut self) -> bool {
        if self.busy.is_some() || self.screen != Screen::Start {
            return false;
        }
        self.busy = Some(Busy::Picking);
        self.message = None;
        true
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

    /// Marks loading as started. `false` if loading is already running or the editor is open.
    /// Only possible on the start screen: a late pick result must not wipe an open collage.
    /// Accepted from exactly: no busy state, [`Busy::Picking`], [`Busy::Copying`] and [`Busy::CopyingShown`].
    /// Afterwards the state is [`Busy::Decoding`] (from `Copying`, overlay delay keeps running) or
    /// [`Busy::Loading`] (otherwise), so a second call while the loader runs is refused.
    pub(crate) fn begin_loading(&mut self) -> bool {
        let waiting = matches!(
            self.busy,
            None | Some(Busy::Picking | Busy::Copying | Busy::CopyingShown)
        );
        if !waiting || self.screen != Screen::Start {
            return false;
        }
        self.busy = Some(if self.busy == Some(Busy::Copying) {
            Busy::Decoding
        } else {
            Busy::Loading
        });
        self.message = None;
        self.images.clear();
        true
    }

    /// Ends loading without a result (e.g. the loader thread could not start).
    pub(crate) fn loading_failed(&mut self) {
        self.busy = None;
        self.images.clear();
        self.show_error(texts::GENERIC_ERROR);
    }

    /// Builds the collage from the loaded images; unreadable ones are skipped with a notice.
    /// `truncated` tells that more images were chosen than [`MAX_IMAGES`].
    pub(crate) fn finish_loading(
        &mut self,
        results: Vec<Result<LoadedImage, CoreError>>,
        truncated: bool,
        failed_copies: usize,
    ) {
        // A result that arrives after the app left the loading state (e.g. a recreated activity) is stale.
        if !matches!(self.busy, Some(Busy::Loading | Busy::Decoding)) {
            log::warn!("late loading result dropped");
            return;
        }
        self.busy = None;
        let mut unreadable = failed_copies;
        let mut too_large = 0usize;
        let mut metas = Vec::new();
        for result in results {
            match result {
                Ok(loaded) => match self.images.insert(loaded) {
                    Some(meta) => metas.push(meta),
                    None => unreadable += 1,
                },
                Err(CoreError::ImageTooLarge { .. }) => too_large += 1,
                Err(_) => unreadable += 1,
            }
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
                if !metas.is_empty() {
                    log::error!("cannot create collage: {error}");
                    self.show_error(texts::GENERIC_ERROR);
                } else if unreadable == 0 && too_large > 0 {
                    self.show_error(texts::images_too_large(too_large));
                } else {
                    self.show_error(texts::NO_IMAGES_LOADED);
                }
            }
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
            || self.confirm_back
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
        self.confirm_back = false;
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

    /// The back button or system back gesture: closes the confirmation dialog if open, returns from the info
    /// screen to the settings and from there to the start screen, otherwise asks for confirmation in the
    /// editor. On the start screen (also while loading) there is nothing to go back to.
    /// While exporting, back is swallowed: neither the app closes nor the collage is discarded mid-render.
    pub(crate) fn request_back(&mut self) -> BackOutcome {
        if matches!(self.busy, Some(Busy::Exporting | Busy::Saving)) {
            BackOutcome::Handled
        } else if self.confirm_share {
            self.confirm_share = false;
            BackOutcome::Handled
        } else if self.confirm_back {
            self.confirm_back = false;
            BackOutcome::Handled
        } else if self.color_picker.take().is_some() {
            // Back cancels the dialog instead of leaving the screen behind it.
            BackOutcome::Handled
        } else if self.screen == Screen::About {
            self.screen = Screen::Settings;
            BackOutcome::Handled
        } else if self.screen == Screen::Settings {
            self.screen = Screen::Start;
            BackOutcome::Handled
        } else if self.screen == Screen::Editor {
            self.confirm_back = true;
            self.comparing = false;
            BackOutcome::Handled
        } else {
            BackOutcome::NotHandled
        }
    }

    pub(crate) fn cancel_back(&mut self) {
        self.confirm_back = false;
    }

    /// Discards the collage and returns to the start screen.
    pub(crate) fn confirm_back(&mut self) {
        self.confirm_back = false;
        self.confirm_share = false;
        self.pending_share = None;
        self.export_stamp = None;
        self.saved_export = None;
        self.screen = Screen::Start;
        self.collage = None;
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

    /// Sets one filter slider; the value is rounded and clamped, NaN counts as 0, an unknown index is ignored.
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
        // Only a real change makes the choice custom (a neutral slider reset under "Original" keeps it).
        if self.set_adjustments(current.with(slider, value))
            && self.collage.as_ref().map(Collage::adjustments) != Some(current)
        {
            self.filter_choice = FilterChoice::Custom;
        }
    }

    /// Sets only one filter slider back to neutral.
    pub(crate) fn reset_filter_slider(&mut self, index: i32) {
        let Some(slider) = Self::slider_at(index) else {
            return;
        };
        let Some(current) = self.collage.as_ref().map(Collage::adjustments) else {
            return;
        };
        // Only a real change makes the choice custom (a neutral slider reset under "Original" keeps it).
        if self.set_adjustments(current.with(slider, 0))
            && self.collage.as_ref().map(Collage::adjustments) != Some(current)
        {
            self.filter_choice = FilterChoice::Custom;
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
    /// collage, not busy and without the back dialog.
    pub(crate) fn set_comparing(&mut self, held: bool) {
        self.comparing = held
            && self.screen == Screen::Editor
            && self.collage.is_some()
            && self.busy.is_none()
            && !self.confirm_back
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

    /// Whether the settings need saving because the user left the settings screen (a slider may not have
    /// reported its release).
    pub(crate) fn unsaved_settings_after_leaving(&self) -> bool {
        self.settings_unsaved && self.screen != Screen::Settings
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
    /// background in the settings. `false` (nothing changed) elsewhere or while busy.
    pub(crate) fn open_color_picker(&mut self) -> bool {
        if self.busy.is_some() || self.confirm_back || self.confirm_share {
            return false;
        }
        self.color_picker = match self.screen {
            Screen::Editor if self.collage.is_some() => Some(ColorTarget::Collage),
            Screen::Settings => Some(ColorTarget::Default),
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
    #[test]
    fn restart_notice_is_a_persistent_error_on_the_start_screen() {
        let mut state = super::AppState::new();
        state.show_restart_notice();
        assert_eq!(state.screen, super::Screen::Start);
        let message = state.message.unwrap();
        assert_eq!(message.kind, super::MessageKind::Error);
        assert_eq!(message.text, crate::texts::RESTARTED);
    }

    #[test]
    fn restart_notice_is_not_hidden_by_the_success_timer() {
        let mut state = super::AppState::new();
        state.show_restart_notice();
        state.expire_message(state.message_seq);
        assert_eq!(state.message.unwrap().text, crate::texts::RESTARTED);
    }
    use super::*;
    use collage_core::collage::MAX_SPACING;
    use slint::{Rgba8Pixel, SharedPixelBuffer};

    fn loaded(width: u32, height: u32) -> LoadedImage {
        LoadedImage {
            path: "test.png".into(),
            width,
            height,
            preview: SharedPixelBuffer::<Rgba8Pixel>::new(width.min(64), height.min(64)),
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
        assert!(state.begin_loading());
        state.finish_loading(
            sizes.iter().map(|&(w, h)| Ok(loaded(w, h))).collect(),
            false,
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
        state.begin_loading();
        state.finish_loading(
            vec![Ok(loaded(10, 10)), too_large(), Ok(loaded(20, 10))],
            false,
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
        state.begin_loading();
        state.finish_loading(vec![Ok(loaded(10, 10)), broken(), too_large()], false, 0);
        let text = state.message.unwrap().text;
        assert!(text.contains(&texts::images_skipped(1)));
        assert!(text.contains(&texts::images_too_large(1)));
    }

    #[test]
    fn loading_only_too_large_images_explains_the_size() {
        let mut state = AppState::new();
        state.begin_loading();
        state.finish_loading(vec![too_large(), too_large()], false, 0);
        assert_eq!(state.screen, Screen::Start);
        let message = state.message.unwrap();
        assert_eq!(message.kind, MessageKind::Error);
        assert_eq!(message.text, texts::images_too_large(2));

        let mut state = AppState::new();
        state.begin_loading();
        state.finish_loading(vec![broken()], false, 0);
        assert_eq!(state.message.unwrap().text, texts::NO_IMAGES_LOADED);
    }

    #[test]
    fn late_loading_result_is_ignored_when_not_loading() {
        let mut state = AppState::new();
        state.finish_loading(vec![Ok(loaded(10, 10))], false, 0);
        assert_eq!(state.screen, Screen::Start);
        assert!(state.collage.is_none());
        assert!(state.message.is_none());
        assert!(state.busy.is_none());

        state.busy = Some(Busy::Exporting);
        state.finish_loading(vec![Ok(loaded(10, 10))], false, 0);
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
        state.begin_loading();
        state.finish_loading(
            vec![Ok(loaded(10, 10)), broken(), Ok(loaded(20, 10))],
            false,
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
        state.begin_loading();
        state.finish_loading(vec![Ok(loaded(10, 10)), Ok(loaded(20, 10))], false, 1);
        assert_eq!(state.screen, Screen::Editor);
        assert_eq!(collage(&state).cells().len(), 2);
        assert_eq!(state.message.unwrap().text, texts::images_skipped(1));
    }

    #[test]
    fn loading_only_broken_images_stays_on_start_with_error() {
        let mut state = AppState::new();
        state.begin_loading();
        state.finish_loading(vec![broken(), broken()], false, 0);
        assert_eq!(state.screen, Screen::Start);
        assert!(state.collage.is_none());
        assert!(state.busy.is_none());
        assert_eq!(state.message.unwrap().kind, MessageKind::Error);
    }

    #[test]
    fn loading_nothing_shows_error() {
        let mut state = AppState::new();
        state.begin_loading();
        state.finish_loading(Vec::new(), false, 0);
        assert_eq!(state.screen, Screen::Start);
        assert_eq!(state.message.unwrap().kind, MessageKind::Error);
    }

    #[test]
    fn truncation_is_reported() {
        let mut state = AppState::new();
        state.begin_loading();
        state.finish_loading(vec![Ok(loaded(10, 10))], true, 0);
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
        state.begin_loading();
        state.finish_loading(vec![Ok(loaded(10, 10))], true, 0);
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
            assert!(state.begin_loading());
            state.finish_loading(results, false, 0);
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
    fn loading_cannot_start_twice() {
        let mut state = AppState::new();
        assert!(state.begin_loading());
        assert!(!state.begin_loading());
        state.loading_failed();
        assert!(state.busy.is_none());
        assert_eq!(state.message.unwrap().kind, MessageKind::Error);
    }

    #[test]
    fn back_asks_for_confirmation_and_discards_on_confirm() {
        let mut state = editor(&[(10, 10), (10, 10)]);
        state.request_back();
        assert!(state.confirm_back);
        assert_eq!(state.screen, Screen::Editor);
        state.cancel_back();
        assert!(!state.confirm_back);
        state.request_back();
        state.confirm_back();
        assert_eq!(state.screen, Screen::Start);
        assert!(state.collage.is_none());
        assert_eq!(state.images.len(), 0);
        assert!(!state.confirm_back);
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
        assert!(!state.confirm_back);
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
        assert!(!state.confirm_back);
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
    fn discarding_the_collage_forgets_the_saved_jpeg() {
        let mut state = editor(&[(40, 30)]);
        save_plainly(&mut state, &[1]);
        state.confirm_back();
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
        state.pending_share = Some(vec![1]);
        state.confirm_share = true;
        state.confirm_back();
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
        assert!(!state.confirm_back);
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
        assert!(state.busy.is_none());
    }

    #[test]
    fn back_on_start_screen_is_not_handled_and_back_again_closes_dialog() {
        let mut state = AppState::new();
        assert_eq!(state.request_back(), BackOutcome::NotHandled);
        assert!(!state.confirm_back);
        assert!(state.begin_loading());
        assert_eq!(state.request_back(), BackOutcome::NotHandled);

        let mut state = editor(&[(10, 10)]);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(state.confirm_back);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(!state.confirm_back);
    }

    #[test]
    fn going_back_clears_the_editor_message() {
        let mut state = AppState::new();
        state.begin_loading();
        state.finish_loading(vec![Ok(loaded(10, 10)), broken()], false, 0);
        assert!(state.message.is_some());
        state.request_back();
        state.confirm_back();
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
        assert!(state.begin_loading());
        assert_eq!(state.busy, Some(Busy::Decoding));
        assert!(!Busy::Decoding.is_visible());
        state.finish_loading(vec![Ok(loaded(10, 10))], false, 0);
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
        assert!(state.begin_loading());
        assert_eq!(state.busy, Some(Busy::Loading));
        state.finish_loading(vec![Ok(loaded(10, 10))], false, 0);
        assert!(state.busy.is_none());
    }

    #[test]
    fn reveal_during_decoding_shows_the_overlay() {
        let mut state = AppState::new();
        assert!(state.begin_picking());
        let seq = state.pick_copying().unwrap();
        assert!(state.begin_loading());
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
            assert!(state.begin_loading());
            if reveal {
                state.reveal_busy(seq);
            }
            let busy = state.busy;
            assert!(!state.begin_loading());
            assert_eq!(state.busy, busy);
        }
    }

    #[test]
    fn begin_loading_in_the_editor_is_refused_in_every_picking_state() {
        // Expected: a late pick answer changes nothing; the collage and the busy state stay as they were.
        for busy in [Busy::Picking, Busy::Copying, Busy::CopyingShown] {
            let mut state = editor(&[(100, 100)]);
            state.busy = Some(busy);
            assert!(!state.begin_loading());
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
        assert!(state.begin_loading());
        assert_eq!(state.busy, Some(Busy::Loading));
        state.finish_loading(vec![Ok(loaded(10, 10))], false, 0);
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
        assert!(!state.begin_loading());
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
        assert!(!state.confirm_back);
        assert_eq!(state.screen, Screen::Editor);
        assert!(state.collage.is_some());
        // After the export, back works as usual.
        state.finish_export(Ok(vec![0]));
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(state.confirm_back);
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
        assert!(state.begin_loading());
        state.finish_loading(vec![Ok(loaded(40, 30)), Ok(loaded(30, 40))], false, 0);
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
    fn leaving_the_settings_screen_with_pending_edits_needs_a_save() {
        let mut state = AppState::new();
        assert!(state.open_settings());
        assert!(state.set_default_padding(0.05));
        assert!(!state.unsaved_settings_after_leaving());
        assert!(state.open_about());
        assert!(state.unsaved_settings_after_leaving());
        state.request_back();
        assert!(!state.unsaved_settings_after_leaving());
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
            assert!(state.begin_loading());
            state.finish_loading(vec![Ok(loaded(40, 30))], false, 0);
            assert_eq!(collage(&state).aspect(), aspect);
        }
    }

    #[test]
    fn color_picker_opens_in_editor_and_settings_only_and_not_while_busy() {
        let mut state = AppState::new();
        assert!(!state.open_color_picker());
        assert!(state.open_settings());
        assert!(state.open_color_picker());
        assert_eq!(state.color_picker, Some(ColorTarget::Default));
        assert_eq!(state.color_picker_color(), Some(Rgba::WHITE));
        state.close_color_picker();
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
        assert!(state.confirm_back);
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
    fn applying_in_the_settings_changes_the_default_and_needs_a_save() {
        let mut state = AppState::new();
        assert!(state.open_settings());
        assert!(state.open_color_picker());
        assert!(state.apply_picker_color(1, 2, 3));
        assert_eq!(state.settings.background_color(), Rgba::new(1, 2, 3, 255));
        assert!(state.take_unsaved_settings());
        // A second apply without an open picker does nothing.
        assert!(!state.apply_picker_color(9, 9, 9));
        assert_eq!(state.settings.background_color(), Rgba::new(1, 2, 3, 255));
        // New collages start with the custom colour.
        state.request_back();
        assert!(state.begin_loading());
        state.finish_loading(vec![Ok(loaded(40, 30))], false, 0);
        assert_eq!(collage(&state).style().background, Rgba::new(1, 2, 3, 255));
    }

    #[test]
    fn back_cancels_the_picker_first_without_changes_or_leaving_the_screen() {
        let mut state = AppState::new();
        assert!(state.open_settings());
        assert!(state.open_color_picker());
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(state.color_picker.is_none());
        assert_eq!(state.screen, Screen::Settings);
        assert_eq!(state.settings, AppSettings::default());
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Start);

        let mut state = editor(&[(10, 10)]);
        assert!(state.open_color_picker());
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(state.color_picker.is_none());
        assert!(!state.confirm_back);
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
        assert!(state.begin_loading());
        state.finish_loading(
            vec![coloured((200, 80, 40)), coloured((40, 80, 200))],
            false,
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
        state.confirm_back();
        assert_eq!(state.filter_choice, FilterChoice::Preset(Preset::Original));
        assert_eq!(state.filter_intensity, 100);
        state.select_filter_preset(WARM);
        state.set_filter_intensity(40.0);
        assert!(state.begin_loading());
        state.finish_loading(vec![coloured((1, 2, 3))], false, 0);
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
    fn filter_job_reset_on_new_collage_and_back() {
        let mut state = colour_editor();
        state.set_filter_slider(SATURATION, -80.0);
        let job = state.begin_filter().unwrap();
        state.request_back();
        state.confirm_back();
        assert!(state.begin_filter().is_none());
        // The late result is dropped and ends the in-flight flag.
        run_filter(&mut state, job);
        assert!(!state.filter_in_flight);

        assert!(state.begin_loading());
        state.finish_loading(vec![coloured((9, 9, 9))], false, 0);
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

        // Refused outside the editor, with the back dialog open and while busy.
        let mut start = AppState::new();
        start.set_comparing(true);
        assert!(!start.comparing);
        state.request_back();
        state.set_comparing(true);
        assert!(!state.comparing);
        state.cancel_back();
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
        assert!(!state.comparing, "refused with the dialog open");
        state.cancel_back();
        state.set_comparing(true);
        state.confirm_back();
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
        state.confirm_back();
        assert!(state.images.preset_thumbnails().is_empty());
        assert!(state.begin_thumbnails().is_none(), "not in the editor");
        assert!(state.begin_loading());
        state.finish_loading(
            vec![coloured((10, 20, 30)), coloured((30, 20, 10))],
            false,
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
        state.confirm_back();
        assert!(state.begin_loading());
        state.finish_loading(vec![coloured((10, 20, 30))], false, 0);
        assert!(state.begin_thumbnails().is_none(), "old job still runs");
        run_thumbnails(&mut state, old);
        assert!(state.images.preset_thumbnails().is_empty());
        let job = state.begin_thumbnails().unwrap();
        assert!(job.image.0 > old_image.0);
    }
}
