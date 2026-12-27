//! The only place that changes the [`AppState`]: reacts to UI callbacks and platform events, then refreshes the
//! UI from the new state.
//!
//! Rules: the state is borrowed only for the duration of a single transition, never across a call into Slint,
//! another callback or `invoke_from_event_loop`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use collage_core::suggest::{Criterion, SuggestParams, place_diagnostics};
use collage_core::{CoreError, render};
use slint::ComponentHandle;

use crate::analysis_cache::{AnalysisEntry, LocationEntry};
use crate::analysis_store::{self, AnalysisSnapshot, LocationSnapshot, StoreEvent, StoreHandle};
use crate::gallery::{
    AnalyzeResult, GalleryCommand, Permission, PreviewResult, SUGGEST_DEBOUNCE_MS, SuggestResult,
    analysis_window, run_analyze, run_preview, run_suggest, today_from,
};
use crate::images;
use crate::place_packages::{self, Action as PackAction, Inventory};
use crate::platform::{BatchKind, Platform, PlatformEvent};
use crate::settings;
use crate::state::{
    AfterSave, AppState, BackOutcome, Busy, ExportAction, ExportJob, FilterJob, FilterResult,
    Screen, ThumbnailJob, ThumbnailResult,
};
use crate::ui::{AppWindow, Backend, Theme};
use crate::view::Models;

mod large;

/// How long copying and decoding picked images may take before the busy overlay appears; shorter waits
/// finish without any flash.
const BUSY_OVERLAY_DELAY: Duration = Duration::from_millis(250);

/// How long a success message stays visible. Errors and notices stay until dismissed.
const MESSAGE_HIDE_AFTER: Duration = Duration::from_secs(3);

thread_local! {
    /// The controller of this (UI) thread, so events from other threads can find it.
    static CURRENT: RefCell<Weak<Controller>> = const { RefCell::new(Weak::new()) };
}

/// How often a running scan writes its results to the storage.
const SAVE_INTERVAL: Duration = Duration::from_secs(5);
/// The same during the background passes, whose files hold the whole gallery.
const BACKGROUND_SAVE_INTERVAL: Duration = Duration::from_secs(30);
/// How often the suggestions take in the results of the background analysis.
const BACKLOG_PUBLISH_INTERVAL: Duration = Duration::from_secs(60);

/// Stored results are read once, before the first gallery scan of the process.
#[derive(Debug, Default)]
enum StoredLoad {
    #[default]
    Pending,
    Running {
        gallery_version: String,
        /// The token and location flag of the scan that waits for the results.
        scan: Option<(u64, bool)>,
        /// Cleared by a deletion meanwhile: what was read before it must not come back.
        analysis: bool,
        locations: bool,
    },
    Done,
}

impl StoredLoad {
    /// Takes over a scan command. `true` if the scan has to wait for the stored results.
    fn defer_scan(
        &mut self,
        store: Option<&StoreHandle>,
        state: &AppState,
        token: u64,
        with_location: bool,
    ) -> bool {
        match self {
            Self::Running { scan, .. } => {
                *scan = Some((token, with_location));
                true
            }
            Self::Done => false,
            Self::Pending => {
                let version = state.gallery.cache.gallery_version.clone();
                if let (Some(store), Some(version)) = (store, version)
                    && state.stored_rights().analysis
                    && store.load(analysis_store::model_key(), version.clone())
                {
                    *self = Self::Running {
                        gallery_version: version,
                        scan: Some((token, with_location)),
                        analysis: true,
                        locations: true,
                    };
                    true
                } else {
                    *self = Self::Done;
                    false
                }
            }
        }
    }

    fn running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    fn cancel_scan(&mut self) {
        if let Self::Running { scan, .. } = self {
            *scan = None;
        }
    }

    fn deleted(&mut self, drop_analysis: bool, drop_locations: bool) {
        if let Self::Running {
            analysis,
            locations,
            ..
        } = self
        {
            *analysis &= !drop_analysis;
            *locations &= !drop_locations;
        }
    }

    /// Installs what was read (empty maps after a failure) and returns the scan to start now, if it is
    /// still the current one.
    fn finish(
        &mut self,
        state: &mut AppState,
        mut analysis: BTreeMap<u64, AnalysisEntry>,
        mut locations: BTreeMap<u64, LocationEntry>,
    ) -> Option<(u64, bool)> {
        if !self.running() {
            return None;
        }
        let Self::Running {
            gallery_version,
            scan,
            analysis: keep_analysis,
            locations: keep_locations,
        } = std::mem::replace(self, Self::Done)
        else {
            return None;
        };
        if !keep_analysis {
            analysis.clear();
        }
        if !keep_locations {
            locations.clear();
        }
        state.install_stored(&gallery_version, analysis, locations);
        scan.filter(|&(token, _)| {
            state.gallery.pending.is_some() && state.gallery.scan_token == token
        })
    }
}

/// Runs `action` with the controller in the UI thread. May be called from any thread.
/// Silently dropped (with a log entry) if the event loop or controller is gone, e.g. during shutdown.
pub(crate) fn post(action: impl FnOnce(&Controller) + Send + 'static) {
    let result = slint::invoke_from_event_loop(move || {
        let controller = CURRENT.with(|current| current.borrow().upgrade());
        match controller {
            Some(controller) => action(&controller),
            None => log::warn!("event dropped: no controller"),
        }
    });
    if let Err(error) = result {
        log::error!("cannot post event to the UI thread: {error}");
    }
}

fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX),
        Err(error) => -i64::try_from(error.duration().as_millis()).unwrap_or(i64::MAX),
    }
}

pub(crate) struct Controller {
    window: slint::Weak<AppWindow>,
    platform: Rc<dyn Platform>,
    /// `None` without a data directory or worker thread: then nothing is stored.
    store: Option<StoreHandle>,
    load: RefCell<StoredLoad>,
    /// Limits the writes of a running scan to one per [`SAVE_INTERVAL`].
    save_timer: slint::Timer,
    /// Recomputes the suggestions once per [`BACKLOG_PUBLISH_INTERVAL`] of the background analysis.
    publish_timer: slint::Timer,
    /// Photos and locations in the files written last, for the log.
    saved_counts: Cell<(usize, usize)>,
    state: RefCell<AppState>,
    models: Models,
    /// Hides success messages; restarted when a new success message appears.
    message_timer: slint::Timer,
    /// Reveals the busy overlay when copying/loading takes longer than [`BUSY_OVERLAY_DELAY`].
    overlay_timer: slint::Timer,
    /// Sequence number of the success message the timer was started for.
    armed_seq: Cell<Option<u64>>,
    collage_open_pushed: Cell<Option<bool>>,
    gallery_started: Cell<Option<Instant>>,
    first_suggestions_started: Cell<Option<Instant>>,
    first_preview_started: Cell<Option<Instant>>,
    suggest_timer: slint::Timer,
    place_inventory: RefCell<Inventory>,
    place_packs_busy: Cell<bool>,
}

impl Controller {
    /// Creates the controller and connects all callbacks of `window` to it.
    pub(crate) fn install(window: &AppWindow, platform: Rc<dyn Platform>) -> Rc<Self> {
        let data_dir = platform.data_dir();
        let store = data_dir.clone().and_then(spawn_store);
        let controller = Rc::new(Self {
            window: window.as_weak(),
            platform,
            store,
            load: RefCell::default(),
            save_timer: slint::Timer::default(),
            publish_timer: slint::Timer::default(),
            saved_counts: Cell::new((0, 0)),
            state: RefCell::new(AppState::new()),
            models: Models::new(),
            message_timer: slint::Timer::default(),
            overlay_timer: slint::Timer::default(),
            armed_seq: Cell::new(None),
            collage_open_pushed: Cell::new(None),
            gallery_started: Cell::new(None),
            first_suggestions_started: Cell::new(None),
            first_preview_started: Cell::new(None),
            suggest_timer: slint::Timer::default(),
            place_inventory: RefCell::default(),
            place_packs_busy: Cell::default(),
        });
        CURRENT.with(|current| *current.borrow_mut() = Rc::downgrade(&controller));
        // One source for the touch-target size: the theme. Rust needs it for divider hit-testing.
        let touch_target = window.global::<Theme>().get_touch_target();
        let share_supported = controller.platform.share_supported();
        let restored = controller.platform.restored_after_close();
        let loaded_settings =
            data_dir.map_or_else(settings::AppSettings::default, |dir| settings::load(&dir));
        {
            let mut state = controller.state.borrow_mut();
            state.touch_target = touch_target;
            state.share_supported = share_supported;
            state.settings = loaded_settings;
            if restored {
                state.show_restart_notice();
            }
        }
        controller.models.attach(window);
        controller.connect(&window.global::<Backend>());
        let facts = controller.platform.gallery_access();
        controller.update_gallery(|state| state.start_gallery(facts));
        controller
    }

    fn connect(self: &Rc<Self>, backend: &Backend<'_>) {
        // Each closure owns a clone of the controller; the controller only holds a weak window handle,
        // so there is no reference cycle.
        macro_rules! on {
            ($register:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
                let $c = self.clone();
                backend.$register(move |$($arg),*| $body);
            }};
        }

        on!(on_pick_images, |c| c.pick_images());
        // Tapping a card shows it large; `edit-preview` opens it in the editor.
        on!(on_open_suggestion, |c, key| c.update(|s| {
            s.view_suggestion(key);
        }));
        on!(on_edit_preview, |c| c
            .update_gallery(AppState::edit_preview));
        on!(on_preview_step, |c, delta| c
            .update(|s| s.preview_step(delta)));
        on!(on_preview_pressed, |c| c
            .state
            .borrow_mut()
            .preview_pressed(Instant::now()));
        on!(on_preview_released, |c, dx, dy, width| c.update(
            |s| s.preview_released(dx, dy, width, Instant::now())
        ));
        on!(on_more_suggestions, |c| {
            c.update(|s| {
                s.open_catalog();
            });
        });
        on!(on_gallery_allow, |c| c.open_photo_explainer());
        on!(on_change_selection, |c| c.open_photo_explainer());
        on!(on_gallery_not_now, |c| c
            .update_gallery(|s| { s.dismiss_gallery_card() }));
        on!(on_explain_continue, |c| c
            .update_gallery(AppState::explainer_continue));
        on!(on_explain_dismiss, |c| c
            .update_gallery(AppState::explainer_dismiss));
        on!(on_open_criterion, |c, number| {
            // Criterion numbers are 1..=24 (K1..K24); anything else is ignored.
            let criterion = usize::try_from(number)
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| Criterion::ALL.get(i).copied());
            if let Some(criterion) = criterion {
                // A criterion opened from the catalogue starts at the top.
                if let Some(window) = c.window.upgrade() {
                    window.global::<Backend>().set_criterion_offset(0.0);
                }
                c.update_gallery(|s| {
                    s.open_criterion(criterion);
                    Vec::new()
                });
            }
        });
        on!(on_allow_storage, |c| c.update(AppState::allow_storage));
        on!(on_allow_location, |c| c.update(|s| {
            s.open_explainer(Permission::Location);
        }));
        on!(on_suggestions_toggled, |c, on| c
            .update_gallery(|s| s.set_suggestions_enabled(on)));
        on!(on_location_toggled, |c, on| c
            .update_gallery(|s| s.set_location_enabled(on)));
        on!(on_reanalyse, |c| c
            .update_gallery(AppState::reanalyse_photos));
        on!(on_open_permissions, |c| c
            .update_gallery(AppState::open_permission_settings));
        on!(on_settings_requested, |c| {
            c.update(|s| {
                s.open_settings();
            });
            c.manage_place_packs(PackAction::Read);
        });
        on!(on_place_pack_refresh, |c| c
            .manage_place_packs(PackAction::Refresh));
        on!(on_place_pack_selected, |c| c.sync_place_pack_selection());
        on!(on_place_pack_install, |c| c
            .manage_place_packs(PackAction::Install));
        on!(on_place_pack_remove, |c| c
            .manage_place_packs(PackAction::Remove));
        on!(on_about_requested, |c| {
            if let Some(window) = c.window.upgrade() {
                c.models.ensure_licenses(&window);
            }
            c.update(|s| {
                s.open_about();
            });
        });
        on!(on_back_requested, |c| c.back(false));
        on!(on_new_collage_confirmed, |c| {
            c.update_gallery(AppState::confirm_new_collage)
        });
        on!(on_new_collage_cancelled, |c| {
            c.update(AppState::cancel_new_collage)
        });
        on!(on_new_collage_requested, |c| c.update(|s| {
            s.request_new_collage();
        }));
        on!(on_edit_collage_requested, |c| c.update(|s| {
            s.resume_editing();
        }));
        on!(on_remove_image, |c, index| c
            .update(|s| s.remove_image(index)));
        on!(on_save_requested, |c| c.start_export(ExportAction::Save));
        on!(on_share_requested, |c| c.request_share());
        on!(on_share_cancelled, |c| c.update(AppState::cancel_share));
        on!(on_share_only_chosen, |c| c.answer_share(false));
        on!(on_share_and_save_chosen, |c| c.answer_share(true));
        on!(on_dismiss_message, |c| c.update(AppState::dismiss_message));

        on!(on_canvas_area_resized, |c, w, h| c
            .update(|s| s.set_canvas_area(w, h)));
        on!(on_canvas_pressed, |c, x, y| c.update(|s| s.press(x, y)));
        on!(on_canvas_moved, |c, x, y| c
            .update_gesture(|s| s.move_to(x, y)));
        on!(on_canvas_released, |c, x, y| c.update(|s| s.release(x, y)));
        on!(on_canvas_cancelled, |c| c.update(AppState::cancel_gesture));
        on!(on_canvas_long_pressed, |c| c.update(AppState::long_press));
        on!(on_canvas_scrolled, |c, delta, x, y| c
            .update_gesture(|s| s.scroll(delta, x, y)));
        on!(on_canvas_pinch_started, |c| c
            .update(AppState::pinch_started));
        on!(on_canvas_pinched, |c, scale, x, y| c
            .update_gesture(|s| s.pinch(scale, x, y)));

        on!(on_template_selected, |c, i| c
            .update(|s| s.select_template(i)));
        on!(on_aspect_selected, |c, i| c.update(|s| s.select_aspect(i)));
        on!(on_spacing_changed, |c, v| c.update(|s| s.set_spacing(v)));
        on!(on_padding_changed, |c, v| c.update(|s| s.set_padding(v)));
        on!(on_corner_radius_changed, |c, v| c
            .update(|s| s.set_corner_radius(v)));
        on!(on_background_selected, |c, i| c
            .update(|s| s.select_background(i)));
        on!(on_filter_slider_changed, |c, index, value| c
            .update(|s| s.set_filter_slider(index, value)));
        on!(on_filter_slider_reset, |c, index| c
            .update(|s| s.reset_filter_slider(index)));
        on!(on_preset_selected, |c, index| c
            .update(|s| s.select_filter_preset(index)));
        on!(on_filter_intensity_changed, |c, value| c
            .update(|s| s.set_filter_intensity(value)));
        on!(on_compare_changed, |c, held| c
            .update(|s| s.set_comparing(held)));

        on!(on_default_aspect_selected, |c, i| c
            .change_settings(|s| s.set_default_aspect(i)));
        on!(on_default_spacing_changed, |c, v| c
            .edit_settings(|s| s.set_default_spacing(v)));
        on!(on_default_padding_changed, |c, v| c
            .edit_settings(|s| s.set_default_padding(v)));
        on!(on_default_corner_radius_changed, |c, v| c
            .edit_settings(|s| s.set_default_corner_radius(v)));
        on!(on_default_background_selected, |c, i| c
            .change_settings(|s| s.set_default_background(i)));
        on!(on_export_size_selected, |c, i| c
            .change_settings(|s| s.set_export_size(i)));
        on!(on_export_quality_selected, |c, i| c
            .change_settings(|s| s.set_export_quality(i)));
        on!(on_export_quality_custom_selected, |c| c
            .update(AppState::select_custom_quality));
        on!(on_export_quality_changed, |c, v| c
            .edit_settings(|s| s.set_export_quality_value(v)));
        on!(on_export_quality_stepped, |c, d| c
            .change_settings(|s| s.step_export_quality(d)));
        on!(on_color_picker_requested, |c| c.update(|s| {
            s.open_color_picker();
        }));
        on!(on_color_picker_cancelled, |c| c
            .update(AppState::close_color_picker));
        on!(on_color_picker_applied, |c, color| c.change_settings(|s| s
            .apply_picker_color(
                color.red(),
                color.green(),
                color.blue()
            )));
        on!(on_settings_committed, |c| c.commit_settings());
        on!(on_settings_reset, |c| c
            .change_settings(AppState::reset_settings_to_factory));
    }

    /// "Erlauben" and "Auswahl ändern": always the in-app explainer first, never a system dialog.
    fn open_photo_explainer(&self) {
        self.update(|s| {
            s.open_explainer(Permission::Photos);
        });
    }

    /// Applies one state transition and refreshes the UI. A transition that changed the adjustments starts
    /// the re-filter afterwards; the check is a cheap no-op when the filter is neutral, finished or a job runs.
    fn update(&self, transition: impl FnOnce(&mut AppState)) {
        transition(&mut self.state.borrow_mut());
        self.refresh();
        self.schedule_filter();
        self.schedule_thumbnails();
        self.schedule_preview();
    }

    /// Starts the next filter job, if there is one: one image per short-lived thread, one thread at a time.
    /// Its result comes back through [`Controller::finish_filter`], which schedules the next image.
    fn schedule_filter(&self) {
        // The borrow ends with this statement; the spawn below runs without it.
        let job = self.state.borrow_mut().begin_filter();
        let Some(job) = job else {
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("filter".into())
            .spawn(move || {
                let result = filter_job(job);
                post(move |controller| controller.finish_filter(result));
            });
        if let Err(error) = spawned {
            log::error!("cannot start filter thread: {error}");
            self.state.borrow_mut().filter_spawn_failed();
        }
    }

    fn finish_filter(&self, result: FilterResult) {
        self.update(|s| s.finish_filter(result));
    }

    /// Starts the preset thumbnail job of the collage, if it is due: one short-lived thread, once per collage.
    /// Its result comes back through [`Controller::finish_thumbnails`].
    fn schedule_thumbnails(&self) {
        // The borrow ends with this statement; the spawn below runs without it.
        let job = self.state.borrow_mut().begin_thumbnails();
        let Some(job) = job else {
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("thumbnails".into())
            .spawn(move || {
                let result = thumbnail_job(job);
                post(move |controller| controller.finish_thumbnails(result));
            });
        if let Err(error) = spawned {
            log::error!("cannot start thumbnails thread: {error}");
            self.state.borrow_mut().thumbnail_spawn_failed();
        }
    }

    fn finish_thumbnails(&self, result: ThumbnailResult) {
        self.update(|s| s.finish_thumbnails(result));
    }

    /// Applies a settings change from a button and saves it at once.
    fn change_settings(&self, change: impl FnOnce(&mut AppState) -> bool) {
        change(&mut self.state.borrow_mut());
        self.save_pending_settings();
        self.refresh();
        self.schedule_preview();
    }

    /// Applies a settings change from a slider drag without saving: the save happens once on release
    /// ([`Controller::commit_settings`]) or when the settings screen is left, not on every drag step.
    fn edit_settings(&self, change: impl FnOnce(&mut AppState) -> bool) {
        change(&mut self.state.borrow_mut());
        self.refresh();
    }

    /// Saves pending slider edits (the slider was released).
    fn commit_settings(&self) {
        self.save_pending_settings();
        self.refresh();
        self.schedule_preview();
    }

    /// Saves the settings if they changed since the last save. Settings file IO runs in the UI thread on
    /// purpose: the file is tiny and written only on a tap or a slider release.
    fn save_pending_settings(&self) {
        let (pending, settings) = {
            let mut state = self.state.borrow_mut();
            (state.take_unsaved_settings(), state.settings)
        };
        if !pending {
            return;
        }
        let Some(dir) = self.platform.data_dir() else {
            log::error!("no directory for the settings");
            self.state.borrow_mut().settings_save_failed();
            return;
        };
        if let Err(error) = settings::save(&dir, &settings) {
            log::error!("cannot save settings to {}: {error}", dir.display());
            self.state.borrow_mut().settings_save_failed();
        }
    }

    /// Fast path for pan, pinch and wheel events: rewrites only the changed cell rows. Falls back to a full
    /// refresh when the transition raised a message or changed the screen, so those still reach the UI.
    fn update_gesture(&self, transition: impl FnOnce(&mut AppState)) {
        let (seq, screen) = {
            let state = self.state.borrow();
            (state.message_seq, state.screen)
        };
        let changed = {
            let mut state = self.state.borrow_mut();
            transition(&mut state);
            state.message_seq != seq || state.screen != screen
        };
        if changed {
            self.refresh();
            return;
        }
        self.models.fill_gesture_rows(&self.state.borrow());
        self.models.apply_gesture_rows();
    }

    fn refresh(&self) {
        // A slider may have missed its release (e.g. the screen changed mid-drag): save when leaving.
        if self.state.borrow().unsaved_settings_after_leaving() {
            self.save_pending_settings();
        }
        self.state.borrow_mut().validate_viewer();
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let (snapshot, success_seq, open, awaiting_reveal) = {
            let state = self.state.borrow();
            (
                self.models.snapshot(&state),
                state.success_seq(),
                state.collage_open(),
                matches!(state.busy, Some(Busy::Copying | Busy::Decoding)),
            )
        };
        // The reveal timer is only useful while the overlay is still hidden and a wait is going on.
        if !awaiting_reveal {
            self.overlay_timer.stop();
        }
        self.models.apply(&window, snapshot);
        // Own short borrow: the platform call below runs without the state borrowed.
        let discarded = self.state.borrow_mut().take_discarded();
        if !discarded.is_empty() {
            self.platform.forget_images(discarded);
        }
        if self.collage_open_pushed.get() != Some(open) {
            self.collage_open_pushed.set(Some(open));
            self.platform.set_collage_open(open);
        }
        self.arm_message_timer(success_seq);
        self.schedule_large();
    }

    /// Starts the hide timer for a new success message; stops it when there is none.
    fn arm_message_timer(&self, success_seq: Option<u64>) {
        match success_seq {
            Some(seq) if self.armed_seq.get() != Some(seq) => {
                self.armed_seq.set(Some(seq));
                // The closure holds no `Rc`: it finds the controller through `CURRENT` (UI thread).
                self.message_timer.start(
                    slint::TimerMode::SingleShot,
                    MESSAGE_HIDE_AFTER,
                    move || {
                        let controller = CURRENT.with(|current| current.borrow().upgrade());
                        if let Some(controller) = controller {
                            controller.update(|s| s.expire_message(seq));
                        }
                    },
                );
            }
            Some(_) => {}
            None => {
                self.message_timer.stop();
                self.armed_seq.set(None);
            }
        }
    }

    fn pick_images(&self) {
        // The borrow ends with this block; the platform call below runs without it.
        let (started, free) = {
            let mut state = self.state.borrow_mut();
            (state.begin_picking(), state.remaining_slots())
        };
        self.refresh();
        if started {
            self.platform.pick_images(free);
        }
    }

    /// Reacts to something the platform reported.
    pub(crate) fn handle_platform_event(&self, event: PlatformEvent) {
        match event {
            PlatformEvent::ImagesPicked { paths, failed } => self.start_loading(paths, failed),
            PlatformEvent::PickCopying => {
                let seq = self.state.borrow_mut().pick_copying();
                if let Some(seq) = seq {
                    // The closure holds no `Rc`: it finds the controller through `CURRENT` (UI thread).
                    self.overlay_timer.start(
                        slint::TimerMode::SingleShot,
                        BUSY_OVERLAY_DELAY,
                        move || {
                            let controller = CURRENT.with(|current| current.borrow().upgrade());
                            if let Some(controller) = controller {
                                controller.update(|s| s.reveal_busy(seq));
                            }
                        },
                    );
                }
            }
            PlatformEvent::PickFailed(message) => {
                log::error!("picking images failed: {message}");
                self.update(|s| s.pick_failed(message));
            }
            PlatformEvent::Saved(result) => {
                // A "save and share" shares after the save, whatever its outcome: the gallery file if it
                // was written, else the held bytes through the cache.
                let next = self.state.borrow_mut().save_finished(result);
                self.refresh();
                match next {
                    AfterSave::Nothing => {}
                    AfterSave::ShareSavedFile => self.platform.share_saved(),
                    AfterSave::ShareBytes(jpeg) => self.platform.share(jpeg),
                }
            }
            PlatformEvent::Shared(result) => self.update(|s| s.share_finished(result)),
            PlatformEvent::GalleryAccessChanged(facts) => {
                self.update_gallery(|state| state.gallery_access_changed(facts));
            }
            // Background results change nothing visible at once; no redraw per batch.
            PlatformEvent::GalleryBatch(batch)
                if batch.kind == BatchKind::Backlog
                    || (batch.kind == BatchKind::Locations
                        && self.state.borrow().gallery.reading_older_places()) =>
            {
                self.state.borrow_mut().gallery_batch(batch);
                self.schedule_save();
                self.schedule_publish();
            }
            PlatformEvent::GalleryBatch(batch) => {
                self.update(|state| state.gallery_batch(batch));
                self.schedule_analyze();
                self.schedule_suggest();
                self.schedule_save();
                self.schedule_publish();
            }
            PlatformEvent::GalleryProgress { token, done, total } => {
                self.update(|state| state.gallery_progress(token, done, total));
            }
            PlatformEvent::GalleryScanDone { token, complete } => {
                let current = {
                    let gallery = &self.state.borrow().gallery;
                    gallery.pending.is_some() && gallery.scan_token == token
                };
                if !current {
                    // Done event of a cancelled or replaced pass: nothing to log or change.
                    log::debug!("gallery: ignoring done of an outdated scan");
                    return;
                }
                let elapsed = self
                    .gallery_started
                    .take()
                    .map_or(0, |started| started.elapsed().as_millis());
                let (photos, gps) = {
                    let state = self.state.borrow();
                    let gallery = &state.gallery;
                    (
                        gallery.photos.len(),
                        gallery.photos.values().filter(|p| p.gps.is_some()).count(),
                    )
                };
                // A different label for the background pass: scripts time the scan by its line.
                let pass = {
                    let gallery = &self.state.borrow().gallery;
                    if gallery.reading_older_places() {
                        "places"
                    } else if gallery.analysing_older() {
                        "older photos"
                    } else {
                        "scan"
                    }
                };
                log::info!(
                    "gallery: {pass} done complete={complete} photos={photos} gps={gps} after {elapsed} ms"
                );
                self.update_gallery(|state| state.gallery_scan_done(token, complete));
                // A location read may follow the scan; report once everything is in, or as soon
                // as a pass fails. The background analysis reads no new places.
                let places_in = {
                    let gallery = &self.state.borrow().gallery;
                    gallery.pending.is_none() || gallery.analysing_older()
                };
                if pass != "older photos" && (!complete || places_in) {
                    self.log_places();
                }
            }
            PlatformEvent::LargeImage { token, id, image } => {
                self.large_image(token, id, image);
            }
            PlatformEvent::BackPressed => self.back(true),
        }
    }

    fn back(&self, from_system: bool) {
        let (outcome, commands) = {
            let mut state = self.state.borrow_mut();
            let outcome = state.request_back();
            (outcome, state.take_back_commands())
        };
        // Leaving an explainer is an answer; a no-op otherwise.
        self.save_pending_settings();
        self.refresh();
        // After saving: if the app dies in between, the next start deletes.
        self.run_gallery_commands(commands);
        // Like the decline button: a refusal can change the suggestions.
        self.schedule_suggest();
        if from_system && outcome == BackOutcome::NotHandled {
            self.platform.close_app();
            return;
        }
        // The system gesture can return to suggestions too.
        self.schedule_filter();
        self.schedule_thumbnails();
        self.schedule_preview();
    }

    /// Applies one gallery transition and makes platform calls after releasing the state.
    pub(crate) fn update_gallery(
        &self,
        transition: impl FnOnce(&mut AppState) -> Vec<GalleryCommand>,
    ) {
        let commands = transition(&mut self.state.borrow_mut());
        self.save_pending_settings();
        self.refresh();
        self.run_gallery_commands(commands);
        self.schedule_suggest();
        self.schedule_preview();
    }

    fn run_gallery_commands(&self, mut commands: Vec<GalleryCommand>) {
        // Deletions first: a scan reads the stored results and must not find anything forbidden.
        commands.sort_by_key(|command| !matches!(command, GalleryCommand::DeleteStored { .. }));
        for command in commands {
            match command {
                GalleryCommand::RequestPhotos => self.platform.request_gallery_access(),
                GalleryCommand::RequestLocation => self.platform.request_location_access(),
                GalleryCommand::OpenAppSettings => self.platform.open_app_settings(),
                GalleryCommand::Scan {
                    token,
                    with_location,
                } => {
                    let started = Instant::now();
                    self.gallery_started.set(Some(started));
                    self.first_suggestions_started.set(Some(started));
                    self.first_preview_started.set(Some(started));
                    let version = self.platform.gallery_version();
                    self.state.borrow_mut().sync_gallery_version(version);
                    let deferred = self.load.borrow_mut().defer_scan(
                        self.store.as_ref(),
                        &self.state.borrow(),
                        token,
                        with_location,
                    );
                    if !deferred {
                        self.start_platform_scan(token, with_location);
                    }
                }
                GalleryCommand::ReadLocations { token } => {
                    self.gallery_started.set(Some(Instant::now()));
                    let known = self.state.borrow().known_locations();
                    self.platform
                        .read_locations(token, Some(analysis_window(now_ms())), &known);
                }
                GalleryCommand::ReadOlderLocations { token } => {
                    self.gallery_started.set(Some(Instant::now()));
                    let known = self.state.borrow().known_locations();
                    self.platform.read_locations(token, None, &known);
                }
                GalleryCommand::AnalyseOlder {
                    token,
                    with_location,
                } => {
                    self.gallery_started.set(Some(Instant::now()));
                    // Places are the business of the location passes: an analysis is enough here.
                    let known = self.state.borrow().known_photos(false);
                    self.platform.analyse_older(
                        token,
                        with_location,
                        analysis_window(now_ms()),
                        &known,
                    );
                }
                GalleryCommand::PrepareThumbnails { ids } => {
                    let with_location = self.state.borrow().location_allowed();
                    self.platform.prepare_thumbnails(&ids, with_location);
                }
                GalleryCommand::OpenPhotos { ids } => self.platform.open_photos(&ids),
                GalleryCommand::CancelScan => {
                    self.load.borrow_mut().cancel_scan();
                    self.first_suggestions_started.set(None);
                    self.first_preview_started.set(None);
                    self.platform.cancel_gallery_scan();
                }
                command @ GalleryCommand::DeleteStored {
                    analysis,
                    locations,
                } => {
                    self.load.borrow_mut().deleted(analysis, locations);
                    match &self.store {
                        Some(store) => run_store_command(store, &command, &self.state.borrow()),
                        None => log::error!("no gallery store: cannot delete stored results"),
                    }
                }
                command @ GalleryCommand::SaveStored { .. } => {
                    if self.load.borrow().running() {
                        // Writing now would replace the files with less than they hold.
                        self.state.borrow_mut().gallery.cache.mark_changed();
                    } else if let Some(store) = &self.store {
                        run_store_command(store, &command, &self.state.borrow());
                    }
                }
            }
        }
    }

    fn start_platform_scan(&self, token: u64, with_location: bool) {
        let known = self.state.borrow().known_photos(with_location);
        self.platform
            .scan_gallery(token, with_location, analysis_window(now_ms()), &known);
    }

    /// Takes the results of the background analysis into the suggestions after
    /// [`BACKLOG_PUBLISH_INTERVAL`], unless that is already due.
    fn schedule_publish(&self) {
        if self.state.borrow().gallery.backlog_found && !self.publish_timer.running() {
            self.publish_timer.start(
                slint::TimerMode::SingleShot,
                BACKLOG_PUBLISH_INTERVAL,
                || {
                    if let Some(controller) = CURRENT.with(|current| current.borrow().upgrade()) {
                        controller.state.borrow_mut().publish_backlog();
                        controller.schedule_suggest();
                    }
                },
            );
        }
    }

    /// Writes changed results after [`SAVE_INTERVAL`], unless a write is already due.
    fn schedule_save(&self) {
        let (due, background) = {
            let state = self.state.borrow();
            let gallery = &state.gallery;
            (
                gallery.cache.changed() && state.stored_rights().analysis,
                gallery.reading_older_places() || gallery.analysing_older(),
            )
        };
        let interval = if background {
            BACKGROUND_SAVE_INTERVAL
        } else {
            SAVE_INTERVAL
        };
        if due && !self.save_timer.running() {
            self.save_timer
                .start(slint::TimerMode::SingleShot, interval, || {
                    if let Some(controller) = CURRENT.with(|current| current.borrow().upgrade()) {
                        controller.save_now();
                    }
                });
        }
    }

    fn save_now(&self) {
        let command = self.state.borrow_mut().save_command();
        self.run_gallery_commands(command.into_iter().collect());
    }

    fn handle_store_event(&self, event: StoreEvent) {
        match event {
            StoreEvent::Loaded {
                analysis,
                locations,
                ms,
            } => {
                log::info!(
                    "store: loaded photos={} locations={} ms={ms}",
                    analysis.len(),
                    locations.len()
                );
                self.finish_load(analysis, locations);
            }
            StoreEvent::Saved { locations, count } => {
                let (mut photos, mut places) = self.saved_counts.get();
                if locations {
                    places = count;
                } else {
                    photos = count;
                }
                self.saved_counts.set((photos, places));
                log::info!("store: saved photos={photos} locations={places}");
            }
            event => {
                if let StoreEvent::Deleted { locations } = event {
                    let (photos, places) = self.saved_counts.get();
                    self.saved_counts
                        .set(if locations { (photos, 0) } else { (0, places) });
                }
                // Without its worker the store never answers: scan without stored results.
                if event == StoreEvent::Failed {
                    self.finish_load(BTreeMap::new(), BTreeMap::new());
                }
                self.update(|s| s.store_event(&event));
            }
        }
    }

    fn finish_load(
        &self,
        analysis: BTreeMap<u64, AnalysisEntry>,
        locations: BTreeMap<u64, LocationEntry>,
    ) {
        let scan = self
            .load
            .borrow_mut()
            .finish(&mut self.state.borrow_mut(), analysis, locations);
        if let Some((token, with_location)) = scan {
            self.start_platform_scan(token, with_location);
        }
    }

    /// Logs counts that tell why trip or mountain suggestions are missing; no places or dates.
    fn log_places(&self) {
        let photos = self.state.borrow().gallery.snapshot();
        let today = today_from(now_ms(), self.platform.local_utc_offset_min());
        let spawned = std::thread::Builder::new()
            .name("places".into())
            .spawn(move || {
                let counts = place_diagnostics(&photos, today, &SuggestParams::default());
                log::info!("places: {counts}");
            });
        if let Err(error) = spawned {
            log::error!("cannot start place diagnostics: {error}");
        }
    }

    fn schedule_suggest(&self) {
        let ready = {
            let state = self.state.borrow();
            state.gallery.dirty
                && !state.gallery.suggest_in_flight
                && state.gallery.access.readable()
                && state.settings.gallery.suggestions
        };
        if ready && !self.suggest_timer.running() {
            self.suggest_timer.start(
                slint::TimerMode::SingleShot,
                Duration::from_millis(SUGGEST_DEBOUNCE_MS),
                || {
                    if let Some(controller) = CURRENT.with(|current| current.borrow().upgrade()) {
                        controller.start_suggest();
                    }
                },
            );
        }
    }

    fn start_suggest(&self) {
        let today = today_from(now_ms(), self.platform.local_utc_offset_min());
        let job = self.state.borrow_mut().begin_suggest(today);
        let Some(mut job) = job else { return };
        let read_places = self.platform.swiss_place_asset();
        let place_packs = crate::place_packages::storage(self.platform.data_dir());
        if let Err(error) = std::thread::Builder::new()
            .name("suggest".into())
            .spawn(move || {
                if job.photos.iter().any(|photo| photo.gps.is_some()) {
                    job.places = crate::gallery::read_swiss_places(read_places);
                    job.place_packs = place_packs;
                }
                let result = run_suggest(job);
                post(move |controller| controller.finish_suggest(result));
            })
        {
            log::error!("cannot start gallery suggestions: {error}");
            self.state.borrow_mut().suggest_spawn_failed();
        }
    }

    fn manage_place_packs(&self, action: PackAction) {
        if self.place_packs_busy.get() {
            return;
        }
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let backend = window.global::<Backend>();
        let fetch = self.platform.place_pack_fetch();
        let online = fetch.is_some() && place_packages::ROOT.is_some();
        backend.set_place_pack_online(online);
        let Some(root) = place_packages::storage(self.platform.data_dir()) else {
            backend.set_place_pack_status("Kein App-Speicher für Ortsdaten verfügbar.".into());
            return;
        };
        let scope = usize::try_from(backend.get_place_pack_index())
            .ok()
            .and_then(|index| {
                self.place_inventory
                    .borrow()
                    .scopes()
                    .into_iter()
                    .nth(index)
            });
        let fetch = fetch.unwrap_or_else(|| {
            Box::new(|_, _, _| Err(std::io::Error::from(std::io::ErrorKind::Unsupported)))
        });
        self.place_packs_busy.set(true);
        backend.set_place_pack_busy(true);
        backend.set_place_pack_status(match action {
            PackAction::Read => "".into(),
            _ => "Ortsdaten werden bearbeitet …".into(),
        });
        let spawned = std::thread::Builder::new()
            .name("place-packs".into())
            .spawn(move || {
                let result = place_packages::manage(
                    &root,
                    place_packages::ROOT,
                    action,
                    scope.as_ref(),
                    &fetch,
                );
                let inventory = place_packages::read_inventory(&root);
                post(move |controller| {
                    controller.place_packs_finished(action, result, inventory, online)
                });
            });
        if let Err(error) = spawned {
            self.place_packs_busy.set(false);
            backend.set_place_pack_busy(false);
            backend.set_place_pack_status("Ortsdaten konnten nicht geöffnet werden.".into());
            log::error!("cannot start place pack worker: {error}");
        }
    }

    fn place_packs_finished(
        &self,
        action: PackAction,
        result: std::io::Result<()>,
        inventory: std::io::Result<Inventory>,
        online: bool,
    ) {
        self.place_packs_busy.set(false);
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let backend = window.global::<Backend>();
        backend.set_place_pack_busy(false);
        let problem = result.err().or_else(|| {
            inventory
                .as_ref()
                .err()
                .map(|e| std::io::Error::from(e.kind()))
        });
        if let Ok(inventory) = inventory {
            *self.place_inventory.borrow_mut() = inventory;
            let areas = self.place_inventory.borrow().scopes();
            backend.set_place_pack_regions(slint::ModelRc::new(slint::VecModel::from(
                areas
                    .iter()
                    .map(|scope| slint::SharedString::from(scope.name.as_str()))
                    .collect::<Vec<_>>(),
            )));
            if backend.get_place_pack_index() < 0
                || usize::try_from(backend.get_place_pack_index())
                    .is_ok_and(|index| index >= areas.len())
            {
                backend.set_place_pack_index(0);
            }
        }
        self.sync_place_pack_selection();
        if let Some(error) = problem {
            log::error!("cannot manage place packs: {error}");
            backend.set_place_pack_status(
                "Vorgang fehlgeschlagen. Bereits installierte Ortsdaten bleiben verfügbar.".into(),
            );
        } else if !online {
            backend
                .set_place_pack_status("Download-Katalog in diesem Build nicht verfügbar.".into());
        } else if matches!(action, PackAction::Refresh) {
            backend.set_place_pack_status("Paketliste ist aktuell.".into());
        } else {
            backend.set_place_pack_status("".into());
        }
        if matches!(action, PackAction::Install | PackAction::Remove) {
            self.state.borrow_mut().place_packs_changed();
            self.refresh();
            self.schedule_suggest();
        }
    }

    fn sync_place_pack_selection(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let backend = window.global::<Backend>();
        let inventory = self.place_inventory.borrow();
        let area = usize::try_from(backend.get_place_pack_index())
            .ok()
            .and_then(|index| inventory.scopes().into_iter().nth(index));
        let (remaining, installed, updates) = area
            .as_ref()
            .map_or((0, 0, 0), |area| inventory.sizes(area));
        backend.set_place_pack_installable(remaining > 0 && backend.get_place_pack_online());
        backend.set_place_pack_removable(installed > 0);
        backend.set_place_pack_size(
            format!(
                "Download {} KB · installiert {} KB · Updates {}",
                remaining.div_ceil(1_000),
                installed.div_ceil(1_000),
                updates
            )
            .into(),
        );
    }

    /// Starts the colour analysis of the next thumbnails: one short-lived thread, one job at a time.
    fn schedule_analyze(&self) {
        // The borrow ends with this statement; the spawn below runs without it.
        let job = self.state.borrow_mut().begin_analyze();
        let Some(job) = job else { return };
        let count = job.items.len();
        let spawned = std::thread::Builder::new()
            .name("analyze".into())
            .spawn(move || {
                let started = Instant::now();
                let result = run_analyze(job);
                log::debug!(
                    "gallery: analyzed {count} thumbnails ({} failed) in {} ms",
                    result.failed.len(),
                    started.elapsed().as_millis()
                );
                post(move |controller| controller.finish_analyze(result));
            });
        if let Err(error) = spawned {
            log::error!("cannot start gallery analysis: {error}");
            self.state.borrow_mut().analyze_spawn_failed();
        }
    }

    fn finish_analyze(&self, result: AnalyzeResult) {
        self.state.borrow_mut().finish_analyze(result);
        self.schedule_analyze();
        self.schedule_suggest();
        self.schedule_publish();
        let idle = {
            let gallery = &self.state.borrow().gallery;
            !gallery.scanning && !gallery.analyze_in_flight && !gallery.analysing_older()
        };
        if idle {
            self.save_now();
        } else {
            self.schedule_save();
        }
    }

    fn finish_suggest(&self, result: SuggestResult) {
        let (again, count, start) = {
            let mut state = self.state.borrow_mut();
            let again = state.finish_suggest(result);
            (
                again,
                state.gallery.suggestions.len(),
                state.gallery.start_cards.len(),
            )
        };
        if count > 0
            && let Some(started) = self.first_suggestions_started.take()
        {
            log::info!(
                "gallery: first suggestions after {} ms ({count} suggestions, {start} on start)",
                started.elapsed().as_millis()
            );
        }
        self.refresh();
        if again {
            self.schedule_suggest();
        }
        self.schedule_preview();
    }

    /// Starts the next mini preview, if one is due: one short-lived "preview" thread at a time. Only on the
    /// screens that show suggestions; thumbnails the next candidates lack are requested from the platform.
    /// The result comes back through [`Controller::finish_preview`], which schedules the next one.
    fn schedule_preview(&self) {
        let shows_suggestions = matches!(
            self.state.borrow().screen,
            Screen::Start | Screen::Catalog | Screen::CatalogCriterion(_) | Screen::Preview
        );
        if !shows_suggestions {
            return;
        }
        // The borrow ends with this statement; the commands and the spawn below run without it.
        let (job, commands) = self.state.borrow_mut().begin_preview();
        self.run_gallery_commands(commands);
        let Some(job) = job else { return };
        let spawned = std::thread::Builder::new()
            .name("preview".into())
            .spawn(move || {
                let result = run_preview(job);
                post(move |controller| controller.finish_preview(result));
            });
        if let Err(error) = spawned {
            log::error!("cannot start preview thread: {error}");
            self.state.borrow_mut().preview_spawn_failed();
        }
    }

    fn finish_preview(&self, result: PreviewResult) {
        let any = {
            let mut state = self.state.borrow_mut();
            state.finish_preview(result);
            !state.gallery.previews.is_empty()
        };
        if any && let Some(started) = self.first_preview_started.take() {
            log::info!(
                "gallery: first preview after {} ms",
                started.elapsed().as_millis()
            );
        }
        self.refresh();
        self.schedule_preview();
    }

    /// Decodes the picked images in the background, then builds the collage.
    fn start_loading(&self, paths: Vec<PathBuf>, failed: usize) {
        if paths.is_empty() {
            // Cancelled by the user: release the waiting overlay.
            self.update(AppState::pick_cancelled);
            return;
        }
        // The state cuts the list at the free slots and forgets what it does not keep.
        let request = self.state.borrow_mut().begin_loading(paths);
        self.refresh();
        let Some(request) = request else {
            return;
        };

        // New paths first, then the kept images whose previews shrink to the new edge (one job).
        let for_loader: Vec<PathBuf> = request
            .paths
            .iter()
            .cloned()
            .chain(request.reload.iter().map(|(_, path)| path.clone()))
            .collect();
        let for_failure = request.clone();
        let max_edge = request.max_edge;
        let spawned = images::load_in_background(for_loader, max_edge, move |results| {
            post(move |controller| {
                controller.update(|s| s.finish_loading(request, results, failed));
            });
        });
        if let Err(error) = spawned {
            log::error!("cannot start image loader: {error}");
            self.update(|s| s.loading_failed(for_failure));
        }
    }

    /// Renders the collage in the background, then hands the JPEG to the platform. The busy overlay ends when
    /// the render finishes; the platform's answer arrives later: `Saved` shows a notice, `Shared` only
    /// shows a message on failure (D-11).
    fn start_export(&self, action: ExportAction) {
        let job = self.state.borrow_mut().begin_export(action);
        self.run_export(job);
    }

    /// The share button: opens the dialog, or shares the file already saved to the gallery directly if nothing changed since.
    fn request_share(&self) {
        let share_saved = self.state.borrow_mut().request_share();
        self.refresh();
        if share_saved {
            self.platform.share_saved();
        }
    }

    /// The user's answer to the share dialog: export, and save to the gallery first if `save_too`.
    fn answer_share(&self, save_too: bool) {
        let job = self.state.borrow_mut().answer_share(save_too);
        self.run_export(job);
    }

    /// Renders `job` on a background thread; `None` (the export must not start) only refreshes the view.
    fn run_export(&self, job: Option<ExportJob>) {
        self.refresh();
        let Some(job) = job else {
            return;
        };

        let action = job.action;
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

    fn finish_export(&self, action: ExportAction, result: Result<Vec<u8>, CoreError>) {
        let jpeg = self.state.borrow_mut().finish_export(result);
        let Some(jpeg) = jpeg else {
            self.refresh();
            return;
        };
        match action {
            // Locked until `PlatformEvent::Saved`, so a late answer cannot end a later "save and share".
            ExportAction::Save => {
                if self.state.borrow_mut().begin_saving() {
                    self.platform.save_to_gallery(jpeg);
                }
            }
            ExportAction::Share => self.platform.share(jpeg),
            // The share dialog follows once the save answers (`PlatformEvent::Saved`).
            ExportAction::SaveAndShare => {
                let to_save = self.state.borrow_mut().begin_saving_for_share(jpeg);
                if let Some(to_save) = to_save {
                    self.platform.save_to_gallery(to_save);
                }
            }
        }
        self.refresh();
    }
}

/// Starts the storage worker; its events come back to the UI thread.
fn spawn_store(dir: PathBuf) -> Option<StoreHandle> {
    let done = |event: StoreEvent| post(move |controller| controller.handle_store_event(event));
    match StoreHandle::spawn(dir, done) {
        Ok(store) => Some(store),
        Err(error) => {
            log::error!("cannot start the gallery store: {error}");
            None
        }
    }
}

/// Hands a storage command to the store; every other command is the platform's business. Without a window,
/// so that tests check the state transitions against real files. The rights are read here, at the last moment.
fn run_store_command(store: &StoreHandle, command: &GalleryCommand, state: &AppState) {
    match *command {
        GalleryCommand::DeleteStored {
            analysis,
            locations,
        } => {
            if analysis {
                store.delete_analysis();
            }
            if locations {
                store.delete_locations();
            }
        }
        GalleryCommand::SaveStored {
            analysis,
            locations: places,
        } => {
            let rights = state.stored_rights();
            let Some(gallery_version) = state.gallery.cache.gallery_version.clone() else {
                return;
            };
            if !rights.analysis {
                return;
            }
            let cache = &state.gallery.cache;
            if analysis {
                store.save_analysis(AnalysisSnapshot {
                    model_key: analysis_store::model_key(),
                    gallery_version: gallery_version.clone(),
                    entries: cache.complete_analyses(),
                });
            }
            if places && rights.locations {
                store.save_locations(LocationSnapshot {
                    gallery_version,
                    entries: cache.complete_locations(),
                });
            }
        }
        _ => {}
    }
}

/// Renders on the export thread. A panic (e.g. in a decoder) becomes an error, so the busy state always ends.
fn render_job(job: &ExportJob) -> Result<Vec<u8>, CoreError> {
    std::panic::catch_unwind(AssertUnwindSafe(|| {
        render(&job.collage, &job.sources, job.options)
    }))
    .unwrap_or_else(|_| Err(CoreError::Encode("renderer panicked".to_owned())))
}

/// Filters one preview on the filter thread. A panic becomes an error, so the in-flight flag always ends.
fn filter_job(job: FilterJob) -> FilterResult {
    let pixels = std::panic::catch_unwind(AssertUnwindSafe(|| {
        images::filter_preview(&job.source, job.adjustments)
    }))
    .unwrap_or_else(|_| Err(CoreError::Encode("filter panicked".to_owned())));
    FilterResult {
        seq: job.seq,
        image: job.image,
        pixels,
    }
}

/// Renders the preset thumbnails on the thumbnails thread. A panic becomes an error, so the in-flight flag
/// always ends.
fn thumbnail_job(job: ThumbnailJob) -> ThumbnailResult {
    let thumbs =
        std::panic::catch_unwind(AssertUnwindSafe(|| images::preset_thumbnails(&job.source)))
            .unwrap_or_else(|_| Err(CoreError::Encode("thumbnails panicked".to_owned())));
    ThumbnailResult {
        image: job.image,
        thumbs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};

    use collage_core::suggest::{
        Criterion, Date, FaceInfo, GeoPoint, SceneInfo, Suggestion, SuggestionTitle,
    };

    use crate::analysis_cache::fnv1a64;
    use crate::gallery::{GalleryAccess, StoredRights};
    use crate::platform::{AccessFacts, BatchKind, GalleryBatch, PhotoRecord};
    use crate::settings::{CONSENT_TEXT_VERSION, LocationConsent, StorageConsent};

    type TestResult = Result<(), Box<dyn Error>>;

    const SAVE_ALL: GalleryCommand = GalleryCommand::SaveStored {
        analysis: true,
        locations: true,
    };

    fn saves(commands: &[GalleryCommand]) -> bool {
        commands
            .iter()
            .any(|command| matches!(command, GalleryCommand::SaveStored { .. }))
    }

    const WAIT: Duration = Duration::from_secs(10);
    const MODEL: u64 = 7;
    const VERSION: &str = "gallery-1";
    const LATITUDE: f64 = 47.3769;
    const LONGITUDE: f64 = 8.5417;
    const STORE_FILES: [&str; 4] = [
        "analysis.bin",
        "analysis.bin.tmp",
        "locations.bin",
        "locations.bin.tmp",
    ];

    /// A directory owned by one test; removed when the test ends.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> std::io::Result<Self> {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "dimuli-deletion-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path)?;
            Ok(Self(path))
        }

        fn has(&self, name: &str) -> bool {
            self.0.join(name).exists()
        }

        fn is_empty_of_store_files(&self) -> bool {
            STORE_FILES.iter().all(|name| !self.has(name))
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn analysis_snapshot() -> AnalysisSnapshot {
        let entry = AnalysisEntry {
            stamp: 1,
            size: (400, 300),
            faces: None,
            scene: None,
            colors: None,
            colors_failed: false,
            front_camera: None,
            exif_offset_min: None,
            analysed: true,
            unreadable: false,
        };
        AnalysisSnapshot {
            model_key: MODEL,
            gallery_version: VERSION.into(),
            entries: BTreeMap::from([(1, entry)]),
        }
    }

    fn location_snapshot() -> LocationSnapshot {
        let entry = LocationEntry {
            stamp: 1,
            size: (400, 300),
            gps: Some(GeoPoint {
                lat: LATITUDE,
                lon: LONGITUDE,
            }),
            altitude_m: None,
        };
        LocationSnapshot {
            gallery_version: VERSION.into(),
            entries: BTreeMap::from([(1, entry)]),
        }
    }

    fn fill(dir: &TestDir) -> TestResult {
        let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
        store.save_analysis(analysis_snapshot());
        store.save_locations(location_snapshot());
        drop(store);
        assert!(dir.has("analysis.bin") && dir.has("locations.bin"));
        Ok(())
    }

    /// A store whose first write stays just before publication until [`BlockedStore::finish`].
    struct BlockedStore {
        store: StoreHandle,
        resume: Sender<()>,
    }

    impl BlockedStore {
        fn new(dir: &TestDir) -> Result<Self, Box<dyn Error>> {
            let (ready_tx, ready_rx) = mpsc::channel();
            let (resume, resume_rx): (Sender<()>, Receiver<()>) = mpsc::channel();
            let store = StoreHandle::spawn_with_hook(
                dir.0.clone(),
                |_| {},
                move || {
                    let _ = ready_tx.send(());
                    // Later writes pass: the sender is gone by then.
                    let _ = resume_rx.recv_timeout(WAIT);
                },
            )?;
            store.save_analysis(analysis_snapshot());
            ready_rx.recv_timeout(WAIT)?;
            assert!(dir.has("analysis.bin.tmp"));
            // These stay queued behind the blocked write.
            store.save_analysis(analysis_snapshot());
            store.save_locations(location_snapshot());
            Ok(Self { store, resume })
        }

        /// Releases the writer and waits until every queued command ran.
        fn finish(self) -> TestResult {
            self.resume.send(())?;
            drop(self.resume);
            drop(self.store);
            Ok(())
        }
    }

    fn run(store: &StoreHandle, commands: &[GalleryCommand]) {
        for command in commands {
            run_store_command(store, command, &AppState::new());
        }
    }

    /// Runs `commands` on a fresh store and waits for it.
    fn run_on_disk(dir: &TestDir, commands: &[GalleryCommand]) -> TestResult {
        let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
        run(&store, commands);
        drop(store);
        Ok(())
    }

    fn facts(images: bool, location: bool) -> AccessFacts {
        AccessFacts {
            images,
            location,
            ..AccessFacts::default()
        }
    }

    /// An app state in which storing everything was consented to.
    fn consented() -> AppState {
        let mut state = AppState::new();
        state.settings.gallery.storage = StorageConsent::Allowed;
        state.settings.gallery.location = LocationConsent::Granted;
        state.settings.gallery.photos_consent_version = CONSENT_TEXT_VERSION;
        state.settings.gallery.location_consent_version = CONSENT_TEXT_VERSION;
        state
    }

    /// A consented state with full access and a running scan.
    fn scanning() -> AppState {
        let mut state = consented();
        state.start_gallery(facts(true, true));
        assert!(state.gallery.scanning);
        state
    }

    fn batch() -> GalleryBatch {
        GalleryBatch {
            kind: BatchKind::Base,
            photos: vec![PhotoRecord {
                id: 1,
                change_stamp: Some(1),
                size: Some((400, 300)),
                ..PhotoRecord::default()
            }],
        }
    }

    fn delete(analysis: bool, locations: bool) -> GalleryCommand {
        GalleryCommand::DeleteStored {
            analysis,
            locations,
        }
    }

    fn deletes(commands: &[GalleryCommand]) -> bool {
        commands
            .iter()
            .any(|c| matches!(c, GalleryCommand::DeleteStored { .. }))
    }

    #[test]
    fn deletion_rights_follow_settings_and_access() {
        use GalleryAccess::{Denied, DeniedPermanently, Granted, Partial, Unknown};
        use LocationConsent as Location;
        use StorageConsent::{Allowed, Declined, Unasked};

        const NOW: u32 = CONSENT_TEXT_VERSION;
        const OLD: u32 = 0;
        const BOTH: (bool, bool) = (true, true);
        const PHOTOS: (bool, bool) = (true, false);
        const NONE: (bool, bool) = (false, false);
        const YES: Location = Location::Granted;
        // suggestions, access, storage, photo version, location answer, location version, system right
        let table = [
            (true, Granted, Allowed, NOW, YES, NOW, true, BOTH),
            (true, Partial, Allowed, NOW, YES, NOW, true, BOTH),
            (false, Granted, Allowed, NOW, YES, NOW, true, NONE),
            (true, Unknown, Allowed, NOW, YES, NOW, true, NONE),
            (true, Denied, Allowed, NOW, YES, NOW, true, NONE),
            (true, DeniedPermanently, Allowed, NOW, YES, NOW, true, NONE),
            (true, Granted, Unasked, NOW, YES, NOW, true, NONE),
            (true, Granted, Declined, NOW, YES, NOW, true, NONE),
            (true, Granted, Allowed, OLD, YES, NOW, true, NONE),
            (true, Granted, Allowed, NOW + 1, YES, NOW, true, NONE),
            (true, Granted, Allowed, NOW, YES, OLD, true, PHOTOS),
            (
                true,
                Granted,
                Allowed,
                NOW,
                Location::Unasked,
                NOW,
                true,
                PHOTOS,
            ),
            (
                true,
                Granted,
                Allowed,
                NOW,
                Location::Declined,
                NOW,
                true,
                PHOTOS,
            ),
            (true, Granted, Allowed, NOW, YES, NOW, false, PHOTOS),
        ];
        for (index, row) in table.into_iter().enumerate() {
            let (suggestions, access, storage, photos, location, version, right, expected) = row;
            let mut state = AppState::new();
            state.settings.gallery.suggestions = suggestions;
            state.settings.gallery.storage = storage;
            state.settings.gallery.photos_consent_version = photos;
            state.settings.gallery.location = location;
            state.settings.gallery.location_consent_version = version;
            state.gallery.access = access;
            state.gallery.facts = facts(access.readable(), right);
            let (analysis, locations) = expected;
            assert_eq!(
                state.stored_rights(),
                StoredRights {
                    analysis,
                    locations
                },
                "row {index}"
            );
        }
    }

    #[test]
    fn deletion_suggestions_off_removes_both_files() -> TestResult {
        let dir = TestDir::new()?;
        fill(&dir)?;
        let mut state = scanning();
        let blocked = BlockedStore::new(&dir)?;

        let commands = state.set_suggestions_enabled(false);
        assert_eq!(commands, [GalleryCommand::CancelScan, delete(true, true)]);
        run(&blocked.store, &commands);
        state.gallery_batch(batch());
        assert!(state.gallery.photos.is_empty());
        blocked.finish()?;

        assert!(dir.is_empty_of_store_files());
        Ok(())
    }

    #[test]
    fn deletion_location_off_removes_only_locations() -> TestResult {
        let dir = TestDir::new()?;
        fill(&dir)?;
        let mut state = scanning();
        let blocked = BlockedStore::new(&dir)?;

        let commands = state.set_location_enabled(false);
        assert!(commands.contains(&delete(false, true)));
        run(&blocked.store, &commands);
        blocked.finish()?;

        assert!(!dir.has("locations.bin") && !dir.has("locations.bin.tmp"));
        let bytes = fs::read(dir.0.join("analysis.bin"))?;
        for coordinate in [LATITUDE, LONGITUDE] {
            assert!(!bytes.windows(8).any(|b| b == coordinate.to_le_bytes()));
        }
        let (tx, rx) = mpsc::channel();
        let store = StoreHandle::spawn(dir.0.clone(), move |event| {
            let _ = tx.send(event);
        })?;
        store.load(MODEL, VERSION.into());
        let StoreEvent::Loaded { analysis, .. } = rx.recv_timeout(WAIT)? else {
            return Err("expected the loaded event".into());
        };
        assert_eq!(analysis, analysis_snapshot().entries);
        Ok(())
    }

    #[test]
    fn deletion_location_refusal_removes_locations() -> TestResult {
        for by_back in [false, true] {
            let dir = TestDir::new()?;
            fill(&dir)?;
            let mut state = consented();
            state.settings.gallery.location = LocationConsent::Unasked;
            state.start_gallery(facts(true, false));
            assert!(state.gallery.scanning);
            assert!(state.open_explainer(Permission::Location));
            let commands = if by_back {
                assert_eq!(state.request_back(), BackOutcome::Handled);
                state.take_back_commands()
            } else {
                state.explainer_dismiss()
            };
            assert_eq!(commands, [delete(false, true)], "by back: {by_back}");
            assert!(state.take_back_commands().is_empty());
            run_on_disk(&dir, &commands)?;
            assert!(dir.has("analysis.bin") && !dir.has("locations.bin"));
        }
        Ok(())
    }

    #[test]
    fn deletion_missing_location_permission_removes_locations() -> TestResult {
        let dir = TestDir::new()?;
        fill(&dir)?;
        let mut state = scanning();
        let commands = state.gallery_access_changed(facts(true, false));
        assert!(commands.contains(&delete(false, true)));
        run_on_disk(&dir, &commands)?;
        assert!(dir.has("analysis.bin") && !dir.has("locations.bin"));

        fill(&dir)?;
        let commands = consented().start_gallery(facts(true, false));
        assert!(commands.contains(&delete(false, true)));
        run_on_disk(&dir, &commands)?;
        assert!(dir.has("analysis.bin") && !dir.has("locations.bin"));
        Ok(())
    }

    #[test]
    fn deletion_revoked_access_removes_both_files() -> TestResult {
        let dir = TestDir::new()?;
        fill(&dir)?;
        let mut state = scanning();
        let blocked = BlockedStore::new(&dir)?;
        let commands = state.gallery_access_changed(facts(false, true));
        assert_eq!(commands, [GalleryCommand::CancelScan, delete(true, true)]);
        run(&blocked.store, &commands);
        blocked.finish()?;
        assert!(dir.is_empty_of_store_files());
        Ok(())
    }

    #[test]
    fn deletion_revoked_while_the_app_was_closed_deletes_at_start() -> TestResult {
        let dir = TestDir::new()?;
        fill(&dir)?;
        let commands = consented().start_gallery(facts(false, false));
        assert_eq!(commands, [delete(true, true)]);
        run_on_disk(&dir, &commands)?;
        assert!(dir.is_empty_of_store_files());
        Ok(())
    }

    /// Partial access keeps the files; the next complete scan shrinks them to the selection.
    #[test]
    fn deletion_partial_access_alone_keeps_the_files() -> TestResult {
        let dir = TestDir::new()?;
        fill(&dir)?;
        let partial = AccessFacts {
            selected: true,
            location: true,
            ..AccessFacts::default()
        };
        let mut commands = consented().start_gallery(partial);
        let mut state = scanning();
        commands.extend(state.gallery_access_changed(partial));
        assert!(!deletes(&commands));
        run_on_disk(&dir, &commands)?;
        assert!(dir.has("analysis.bin") && dir.has("locations.bin"));
        Ok(())
    }

    #[test]
    fn deletion_partial_scan_removes_deselected_photos_from_the_files() -> TestResult {
        let dir = TestDir::new()?;
        first_run(&dir, consented().settings)?;
        let partial = AccessFacts {
            selected: true,
            location: true,
            ..AccessFacts::default()
        };
        {
            let (tx, rx) = mpsc::channel();
            let store = StoreHandle::spawn(dir.0.clone(), move |event| {
                let _ = tx.send(event);
            })?;
            let mut state = consented();
            let token = scan_token(&state.start_gallery(partial)).ok_or("no scan")?;
            state.sync_gallery_version(Some(VERSION.to_owned()));
            let mut load = StoredLoad::default();
            assert!(load.defer_scan(Some(&store), &state, token, true));
            let StoreEvent::Loaded {
                analysis,
                locations,
                ..
            } = rx.recv_timeout(WAIT)?
            else {
                return Err("expected the loaded event".into());
            };
            load.finish(&mut state, analysis, locations);
            // Photo 3 is no longer selected; nothing else changed.
            state.gallery_batch(GalleryBatch {
                kind: BatchKind::Base,
                photos: vec![photo(1, 1, false), photo(2, 1, false)],
            });
            let commands = state.gallery_scan_done(token, true);
            run_with(&store, &state, &commands);
        }
        let state = second_run(&dir, consented().settings)?;
        let analysed: Vec<_> = state.gallery.cache.entries.keys().copied().collect();
        let located: Vec<_> = state.gallery.cache.locations.keys().copied().collect();
        assert_eq!(analysed, [1, 2]);
        assert_eq!(located, [1, 2]);
        Ok(())
    }

    #[test]
    fn deletion_at_start_when_suggestions_are_off() -> TestResult {
        let dir = TestDir::new()?;
        fill(&dir)?;
        fs::write(dir.0.join("analysis.bin.tmp"), b"left over")?;
        let mut state = consented();
        state.settings.gallery.suggestions = false;
        let commands = state.start_gallery(facts(true, true));
        assert_eq!(commands, [delete(true, true)]);
        run_on_disk(&dir, &commands)?;
        assert!(dir.is_empty_of_store_files());
        Ok(())
    }

    #[test]
    fn deletion_declined_storage_removes_both_files() -> TestResult {
        let dir = TestDir::new()?;
        fill(&dir)?;
        let mut declined = consented().settings;
        declined.gallery.storage = StorageConsent::Declined;
        settings::save(&dir.0, &declined)?;
        let mut state = AppState::new();
        state.settings = settings::load(&dir.0);
        let commands = state.start_gallery(facts(true, true));
        assert!(commands.contains(&delete(true, true)));
        run_on_disk(&dir, &commands)?;
        assert!(dir.is_empty_of_store_files());
        Ok(())
    }

    #[test]
    fn deletion_failure_shows_the_message_and_is_retried_at_start() -> TestResult {
        let dir = TestDir::new()?;
        // A directory cannot be removed like a file, so the deletion fails.
        fs::create_dir(dir.0.join("analysis.bin"))?;
        let mut state = consented();
        let (tx, rx) = mpsc::channel();
        let store = StoreHandle::spawn(dir.0.clone(), move |event| {
            let _ = tx.send(event);
        })?;
        run(&store, &state.start_gallery(facts(false, false)));
        drop(store);
        for event in rx.try_iter() {
            state.store_event(&event);
        }
        assert_eq!(
            state.message.as_ref().map(|m| m.text.as_str()),
            Some(crate::texts::STORE_DELETE_FAILED)
        );
        assert!(dir.has("analysis.bin"));

        fs::remove_dir(dir.0.join("analysis.bin"))?;
        fs::write(dir.0.join("analysis.bin"), b"left over")?;
        run_on_disk(&dir, &consented().start_gallery(facts(false, false)))?;
        assert!(dir.is_empty_of_store_files());
        Ok(())
    }

    // --- the real write path ---

    fn photo(id: u64, stamp: i64, location: bool) -> PhotoRecord {
        PhotoRecord {
            id,
            change_stamp: Some(stamp),
            taken_utc_ms: Some(100),
            size: Some((400, 300)),
            analysed: true,
            faces: Some(FaceInfo {
                count: 1,
                largest_area: 0.1,
            }),
            scene: SceneInfo::from_scores([0.5; SceneInfo::COUNT]),
            thumbnail: Some(PathBuf::from("unused.jpg")),
            location_read: location,
            gps: location.then_some(GeoPoint {
                lat: LATITUDE,
                lon: LONGITUDE,
            }),
            ..PhotoRecord::default()
        }
    }

    /// Base rows, analysis results and colours of the photos 1 to 3, as a scan reports them.
    fn report_photos(state: &mut AppState) {
        state.sync_gallery_version(Some(VERSION.to_owned()));
        for kind in [BatchKind::Base, BatchKind::Extra] {
            state.gallery_batch(GalleryBatch {
                kind,
                photos: (1..=3).map(|id| photo(id, 1, true)).collect(),
            });
        }
        if let Some(job) = state.begin_analyze() {
            state.finish_analyze(AnalyzeResult {
                seq: job.seq,
                colors: Vec::new(),
                failed: job.items.iter().map(|(id, _)| *id).collect(),
            });
        }
    }

    fn scan_token(commands: &[GalleryCommand]) -> Option<u64> {
        commands.iter().find_map(|command| match command {
            GalleryCommand::Scan { token, .. } => Some(*token),
            _ => None,
        })
    }

    fn run_with(store: &StoreHandle, state: &AppState, commands: &[GalleryCommand]) {
        for command in commands {
            run_store_command(store, command, state);
        }
    }

    /// One complete app run that scans three photos, writing into `dir`.
    fn first_run(dir: &TestDir, settings: settings::AppSettings) -> TestResult {
        let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
        let mut state = AppState::new();
        state.settings = settings;
        let commands = state.start_gallery(facts(true, true));
        run_with(&store, &state, &commands);
        let token = scan_token(&commands).ok_or("no scan")?;
        report_photos(&mut state);
        let commands = state.gallery_scan_done(token, true);
        run_with(&store, &state, &commands);
        Ok(())
    }

    /// The start of the next run up to the scan: loads through the same gate as the app.
    fn second_run(
        dir: &TestDir,
        settings: settings::AppSettings,
    ) -> Result<AppState, Box<dyn Error>> {
        let (tx, rx) = mpsc::channel();
        let store = StoreHandle::spawn(dir.0.clone(), move |event| {
            let _ = tx.send(event);
        })?;
        let mut state = AppState::new();
        state.settings = settings;
        let token = scan_token(&state.start_gallery(facts(true, true))).ok_or("no scan")?;
        state.sync_gallery_version(Some(VERSION.to_owned()));
        let mut load = StoredLoad::default();
        if load.defer_scan(Some(&store), &state, token, true) {
            let StoreEvent::Loaded {
                analysis,
                locations,
                ..
            } = rx.recv_timeout(WAIT)?
            else {
                return Err("expected the loaded event".into());
            };
            let scan = load.finish(&mut state, analysis, locations);
            assert_eq!(scan, Some((token, true)));
        }
        Ok(state)
    }

    fn known_ids(state: &AppState) -> Vec<u64> {
        let mut ids: Vec<_> = state.known_photos(true).iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn stored_places_outside_the_window_are_not_asked_again_after_a_restart() -> TestResult {
        let dir = TestDir::new()?;
        let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
        let mut state = consented();
        let commands = state.start_gallery(facts(true, true));
        run_with(&store, &state, &commands);
        state.sync_gallery_version(Some(VERSION.to_owned()));
        // Photo 1 has a place, photo 2 has none, photo 3 could not be read. None is analysed.
        let records = |location: bool| (1..=3).map(move |id| photo(id, 1, location && id == 1));
        state.gallery_batch(GalleryBatch {
            kind: BatchKind::Base,
            photos: records(false).collect(),
        });
        let commands = state.gallery_scan_done(1, true);
        run_with(&store, &state, &commands);
        let mut places: Vec<_> = records(true).take(2).collect();
        if let Some(without_gps) = places.get_mut(1) {
            without_gps.location_read = true;
        }
        state.gallery_batch(GalleryBatch {
            kind: BatchKind::Locations,
            photos: places,
        });
        let commands = state.gallery_scan_done(2, true);
        run_with(&store, &state, &commands);
        drop(store);

        let mut state = second_run(&dir, consented().settings)?;
        let mut known: Vec<_> = state.known_locations().iter().map(|p| p.id).collect();
        known.sort_unstable();
        assert_eq!(known, [1, 2]);
        assert!(known_ids(&state).is_empty(), "a place is not an analysis");
        state.gallery_batch(GalleryBatch {
            kind: BatchKind::Base,
            photos: records(false).collect(),
        });
        let gps: Vec<_> = state
            .gallery
            .photos
            .values()
            .map(|p| p.gps.is_some())
            .collect();
        assert_eq!(gps, [true, false, false]);
        Ok(())
    }

    #[test]
    fn a_restart_continues_the_background_analysis_with_the_rest() -> TestResult {
        let dir = TestDir::new()?;
        let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
        let mut state = consented();
        let commands = state.start_gallery(facts(true, false));
        run_with(&store, &state, &commands);
        state.sync_gallery_version(Some(VERSION.to_owned()));
        let base = || GalleryBatch {
            kind: BatchKind::Base,
            photos: (1..=3).map(|id| photo(id, 1, false)).collect(),
        };
        state.gallery_batch(base());
        let commands = state.gallery_scan_done(1, true);
        run_with(&store, &state, &commands);
        // Photo 1 is analysed, photo 2 cannot be decoded, photo 3 is not reached.
        let mut analysed = photo(1, 1, false);
        analysed.analysed = true;
        analysed.faces = Some(FaceInfo {
            count: 0,
            largest_area: 0.0,
        });
        analysed.scene = SceneInfo::from_scores([0.5; SceneInfo::COUNT]);
        let unreadable = PhotoRecord {
            id: 2,
            unreadable: true,
            ..PhotoRecord::default()
        };
        state.gallery_batch(GalleryBatch {
            kind: BatchKind::Backlog,
            photos: vec![analysed, unreadable],
        });
        let commands = state.gallery_scan_done(2, false);
        run_with(&store, &state, &commands);
        drop(store);

        let mut state = second_run(&dir, consented().settings)?;
        let mut known: Vec<_> = state.known_photos(false).iter().map(|p| p.id).collect();
        known.sort_unstable();
        assert_eq!(known, [1, 2]);
        state.gallery_batch(base());
        assert!(state.gallery.photos[&1].scene.is_some());
        Ok(())
    }

    #[test]
    fn stored_restart_makes_every_unchanged_photo_known() -> TestResult {
        let dir = TestDir::new()?;
        first_run(&dir, consented().settings)?;
        assert!(dir.has("analysis.bin") && dir.has("locations.bin"));

        let mut state = second_run(&dir, consented().settings)?;
        assert_eq!(known_ids(&state), [1, 2, 3]);
        state.gallery_batch(GalleryBatch {
            kind: BatchKind::Base,
            photos: vec![photo(1, 1, false), photo(2, 9, false), photo(3, 1, false)],
        });
        assert_eq!(known_ids(&state), [1, 3]);
        let restored = state.gallery.photos.get(&1).ok_or("photo 1")?;
        assert!(restored.faces.is_some() && restored.scene.is_some() && restored.gps.is_some());
        Ok(())
    }

    /// The files as version 0.3 wrote them: one nature value in an analysis record of 93 bytes,
    /// and the location file, whose format did not change.
    fn former_files(model_key: u64) -> (Vec<u8>, Vec<u8>) {
        fn header(magic: &[u8; 4], model_key: Option<u64>) -> Vec<u8> {
            let mut bytes = magic.to_vec();
            bytes.extend(1u32.to_le_bytes());
            bytes.extend(model_key.into_iter().flat_map(u64::to_le_bytes));
            bytes.extend(fnv1a64(VERSION.as_bytes()).to_le_bytes());
            bytes.extend(3u32.to_le_bytes());
            bytes
        }
        fn key(bytes: &mut Vec<u8>, id: u64) {
            bytes.extend(id.to_le_bytes());
            bytes.extend(1i64.to_le_bytes());
            bytes.extend(400u32.to_le_bytes());
            bytes.extend(300u32.to_le_bytes());
        }
        let mut analysis = header(b"DMLA", Some(model_key));
        let mut locations = header(b"DMLL", None);
        for id in 1..=3u64 {
            key(&mut analysis, id);
            // Faces, scene, colours and analysed.
            analysis.extend(0b1000_0111u16.to_le_bytes());
            analysis.push(1);
            analysis.extend(0i16.to_le_bytes());
            // Face area, nature, saturation, saturated share and twelve hues.
            for value in [0.1f32, 0.5].into_iter().chain([0.0; 14]) {
                analysis.extend(value.to_le_bytes());
            }
            key(&mut locations, id);
            locations.push(1);
            locations.extend(LATITUDE.to_le_bytes());
            locations.extend(LONGITUDE.to_le_bytes());
            locations.extend(0f32.to_le_bytes());
        }
        assert_eq!(analysis.len(), 28 + 3 * 93);
        assert_eq!(locations.len(), 20 + 3 * 45);
        for bytes in [&mut analysis, &mut locations] {
            let checksum = fnv1a64(bytes);
            bytes.extend(checksum.to_le_bytes());
        }
        (analysis, locations)
    }

    /// The photo IDs with a place in the location file.
    fn places_on_disk(dir: &TestDir) -> Result<Vec<u64>, Box<dyn Error>> {
        let (tx, rx) = mpsc::channel();
        let store = StoreHandle::spawn(dir.0.clone(), move |event| {
            let _ = tx.send(event);
        })?;
        store.load(analysis_store::model_key(), VERSION.into());
        let StoreEvent::Loaded { locations, .. } = rx.recv_timeout(WAIT)? else {
            return Err("expected the loaded event".into());
        };
        Ok(locations.into_keys().collect())
    }

    #[test]
    fn scene_cache_upgrade_keeps_locations() -> TestResult {
        // The key of recognition version 3, and the current one: the format alone rejects the file.
        let mut former_key = crate::recognition::MANIFEST.as_bytes().to_vec();
        former_key.extend(3u32.to_le_bytes());
        for model_key in [fnv1a64(&former_key), analysis_store::model_key()] {
            let (analysis, locations) = former_files(model_key);
            for location_consent in [true, false] {
                let dir = TestDir::new()?;
                fs::write(dir.0.join("analysis.bin"), &analysis)?;
                fs::write(dir.0.join("locations.bin"), &locations)?;
                let mut settings = consented().settings;
                if !location_consent {
                    settings.gallery.location_consent_version = 0;
                }
                let mut state = second_run(&dir, settings)?;
                assert!(!dir.has("analysis.bin"));
                assert!(state.gallery.cache.entries.is_empty());
                let stored: Vec<_> = state.gallery.cache.locations.keys().copied().collect();
                if !location_consent {
                    assert!(stored.is_empty());
                    continue;
                }
                assert_eq!(stored, [1, 2, 3]);
                assert!(known_ids(&state).is_empty() && state.known_photos(false).is_empty());

                // The places apply as soon as the gallery lists the photos.
                state.gallery_batch(GalleryBatch {
                    kind: BatchKind::Base,
                    photos: (1..=3).map(|id| photo(id, 1, false)).collect(),
                });
                let place = |state: &AppState, id| {
                    state.gallery.photos.get(&id).and_then(|photo| photo.gps)
                };
                let expected = Some(GeoPoint {
                    lat: LATITUDE,
                    lon: LONGITUDE,
                });
                assert!((1..=3).all(|id| place(&state, id) == expected));
                assert!(known_ids(&state).is_empty());

                // The first save, before any photo is analysed again, keeps every place.
                let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
                run_with(&store, &state, &[SAVE_ALL]);
                drop(store);
                assert_eq!(places_on_disk(&dir)?, [1, 2, 3]);

                // A partial scan: photos 2 and 3 stay unanalysed, like those outside the window.
                let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
                state.gallery_batch(GalleryBatch {
                    kind: BatchKind::Extra,
                    photos: vec![photo(1, 1, true)],
                });
                run_with(&store, &state, &[SAVE_ALL]);
                drop(store);
                assert_eq!(places_on_disk(&dir)?, [1, 2, 3]);

                // After a restart the places are back on the photos, which are still to be analysed.
                let mut state = second_run(&dir, settings)?;
                state.gallery_batch(GalleryBatch {
                    kind: BatchKind::Base,
                    photos: (1..=3).map(|id| photo(id, 1, false)).collect(),
                });
                assert!((1..=3).all(|id| place(&state, id) == expected));
                assert!(known_ids(&state).is_empty());

                let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
                state.gallery_batch(GalleryBatch {
                    kind: BatchKind::Extra,
                    photos: vec![photo(2, 1, true), photo(3, 1, true)],
                });
                run_with(&store, &state, &[SAVE_ALL]);
                drop(store);
                assert_eq!(places_on_disk(&dir)?, [1, 2, 3]);

                // Withdrawing the location right removes the places from memory and disk.
                let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
                let commands = state.gallery_access_changed(facts(true, false));
                run_with(&store, &state, &commands);
                drop(store);
                assert!(state.gallery.cache.locations.is_empty());
                assert!(!dir.has("locations.bin"));
            }
        }
        Ok(())
    }

    /// A consented state on the settings screen with a finished scan of three stored photos.
    fn analysed_in_settings(
        dir: &TestDir,
        store: &StoreHandle,
    ) -> Result<AppState, Box<dyn Error>> {
        let mut state = consented();
        let commands = state.start_gallery(facts(true, true));
        run_with(store, &state, &commands);
        let token = scan_token(&commands).ok_or("no scan")?;
        report_photos(&mut state);
        let commands = state.gallery_scan_done(token, true);
        run_with(store, &state, &commands);
        state.open_settings();
        assert_eq!(state.screen, Screen::Settings);
        assert_eq!(known_ids(&state), [1, 2, 3]);
        assert!(!dir.is_empty_of_store_files());
        Ok(state)
    }

    #[test]
    fn reanalyse_drops_all_results_and_scans_without_known_photos() -> TestResult {
        let dir = TestDir::new()?;
        first_run(&dir, consented().settings)?;
        let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
        let mut state = analysed_in_settings(&dir, &store)?;
        let settings = state.settings;
        let old_token = state.gallery.scan_token;

        let commands = state.reanalyse_photos();
        assert_eq!(
            commands[..2],
            [GalleryCommand::CancelScan, delete(true, true)]
        );
        let token = scan_token(&commands).ok_or("no scan")?;
        assert_ne!(token, old_token);
        run_with(&store, &state, &commands);
        drop(store);

        assert!(dir.is_empty_of_store_files());
        assert!(state.known_photos(true).is_empty() && state.known_photos(false).is_empty());
        assert!(state.gallery.photos.is_empty() && state.gallery.thumbnails.is_empty());
        assert!(state.gallery.start_cards.is_empty() && state.gallery.suggestions.is_empty());
        assert!(state.gallery.scanning);
        assert_eq!(state.settings, settings);
        Ok(())
    }

    #[test]
    fn reanalyse_ignores_late_results_of_the_old_scan_and_repeated_taps() -> TestResult {
        let dir = TestDir::new()?;
        let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
        first_run(&dir, consented().settings)?;
        let mut state = analysed_in_settings(&dir, &store)?;
        let old_token = state.gallery.scan_token;
        let token = scan_token(&state.reanalyse_photos()).ok_or("no scan")?;

        assert!(state.reanalyse_photos().is_empty(), "locked while scanning");
        assert!(state.gallery_scan_done(old_token, false).is_empty());
        assert!(state.gallery.scanning);
        state.gallery_progress(old_token, 2, 3);
        assert_eq!(state.gallery.progress, None);
        // An analysis of the old pass that arrives before the new pass listed the photo.
        state.gallery_batch(GalleryBatch {
            kind: BatchKind::Extra,
            photos: vec![photo(1, 1, true)],
        });
        assert!(state.gallery.photos.is_empty() && state.gallery.cache.entries.is_empty());

        state.gallery_scan_done(token, true);
        assert!(!state.reanalyse_photos().is_empty(), "active again");
        Ok(())
    }

    #[test]
    fn reanalyse_unlocks_after_an_interrupted_scan_which_the_resume_repeats() -> TestResult {
        let mut state = consented();
        state.start_gallery(facts(true, true));
        state.gallery_scan_done(state.gallery.scan_token, true);
        state.open_settings();
        let token = scan_token(&state.reanalyse_photos()).ok_or("no scan")?;
        state.gallery_scan_done(token, false);
        assert!(!state.gallery.scanning);
        let commands = state.gallery_access_changed(facts(true, true));
        assert!(scan_token(&commands).is_some() && state.gallery.scanning);
        Ok(())
    }

    #[test]
    fn reanalyse_needs_suggestions_consent_and_access() {
        let ready = || {
            let mut state = consented();
            state.start_gallery(facts(true, true));
            state.gallery_scan_done(state.gallery.scan_token, true);
            state.open_settings();
            state
        };
        assert!(!ready().reanalyse_photos().is_empty());

        let mut state = ready();
        state.settings.gallery.suggestions = false;
        assert!(!state.can_reanalyse() && state.reanalyse_photos().is_empty());

        let mut state = ready();
        state.settings.gallery.photos_consent_version = 0;
        assert!(!state.can_reanalyse() && state.reanalyse_photos().is_empty());

        let mut state = ready();
        state.gallery_access_changed(facts(false, false));
        assert!(!state.can_reanalyse() && state.reanalyse_photos().is_empty());
    }

    #[test]
    fn reanalyse_with_declined_storage_stores_nothing() -> TestResult {
        let dir = TestDir::new()?;
        let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
        let mut state = consented();
        state.settings.gallery.storage = StorageConsent::Declined;
        state.start_gallery(facts(true, true));
        state.gallery_scan_done(state.gallery.scan_token, true);
        state.open_settings();
        let commands = state.reanalyse_photos();
        let token = scan_token(&commands).ok_or("no scan")?;
        run_with(&store, &state, &commands);
        report_photos(&mut state);
        let commands = state.gallery_scan_done(token, true);
        assert!(!saves(&commands));
        run_with(&store, &state, &commands);
        drop(store);
        assert!(dir.is_empty_of_store_files());
        assert_eq!(state.settings.gallery.storage, StorageConsent::Declined);
        Ok(())
    }

    #[test]
    fn stored_restart_with_the_old_consent_leaves_no_file() -> TestResult {
        let dir = TestDir::new()?;
        fs::write(
            dir.0.join("settings.txt"),
            "version=1\nsuggestions=on\ngallery_location=granted\ngallery_asked=true\n",
        )?;
        first_run(&dir, settings::load(&dir.0))?;
        let state = second_run(&dir, settings::load(&dir.0))?;
        assert!(known_ids(&state).is_empty());
        let files: Vec<_> = fs::read_dir(&dir.0)?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect::<Result<_, _>>()?;
        assert_eq!(files, ["settings.txt"]);
        Ok(())
    }

    #[test]
    fn consent_locations_stay_out_until_their_text_is_answered() -> TestResult {
        let dir = TestDir::new()?;
        let store = StoreHandle::spawn(dir.0.clone(), |_| {})?;
        let mut state = AppState::new();
        state.settings.gallery.location = LocationConsent::Granted;
        state.start_gallery(facts(true, true));
        report_photos(&mut state);
        let commands = state.explainer_continue();
        assert_eq!(state.screen, Screen::Explain(Permission::Location));
        run_with(&store, &state, &commands);
        drop(store);
        assert!(dir.has("analysis.bin") && !dir.has("locations.bin"));
        Ok(())
    }

    #[test]
    fn consent_locations_are_stored_only_with_the_current_location_consent() -> TestResult {
        for (version, stored) in [(0, false), (CONSENT_TEXT_VERSION, true)] {
            let dir = TestDir::new()?;
            let mut settings = consented().settings;
            settings.gallery.location_consent_version = version;
            first_run(&dir, settings)?;
            assert!(dir.has("analysis.bin"));
            assert_eq!(dir.has("locations.bin"), stored);
            let bytes = fs::read(dir.0.join("analysis.bin"))?;
            for coordinate in [LATITUDE, LONGITUDE] {
                assert!(!bytes.windows(8).any(|b| b == coordinate.to_le_bytes()));
            }
        }
        Ok(())
    }

    #[test]
    fn deletion_during_the_load_keeps_the_results_out() -> TestResult {
        let dir = TestDir::new()?;
        first_run(&dir, consented().settings)?;
        let (tx, rx) = mpsc::channel();
        let store = StoreHandle::spawn(dir.0.clone(), move |event| {
            let _ = tx.send(event);
        })?;
        let mut state = consented();
        let token = scan_token(&state.start_gallery(facts(true, true))).ok_or("no scan")?;
        state.sync_gallery_version(Some(VERSION.to_owned()));
        let mut load = StoredLoad::default();
        assert!(load.defer_scan(Some(&store), &state, token, true));
        let StoreEvent::Loaded {
            analysis,
            locations,
            ..
        } = rx.recv_timeout(WAIT)?
        else {
            return Err("expected the loaded event".into());
        };
        // Switched off and on again while the answer is on its way.
        state.set_suggestions_enabled(false);
        load.cancel_scan();
        load.deleted(true, true);
        let token = scan_token(&state.set_suggestions_enabled(true)).ok_or("no scan")?;
        state.sync_gallery_version(Some(VERSION.to_owned()));
        assert!(load.defer_scan(Some(&store), &state, token, true));
        assert_eq!(
            load.finish(&mut state, analysis, locations),
            Some((token, true))
        );
        assert!(state.gallery.cache.entries.is_empty());
        assert!(state.gallery.cache.locations.is_empty());
        Ok(())
    }

    /// A consented running scan whose real write is held just before publication.
    fn blocked_save(
        dir: &TestDir,
    ) -> Result<(AppState, GalleryCommand, BlockedStore), Box<dyn Error>> {
        let mut state = scanning();
        report_photos(&mut state);
        let command = state.save_command().ok_or("nothing to save")?;
        let (ready_tx, ready_rx) = mpsc::channel();
        let (resume, resume_rx): (Sender<()>, Receiver<()>) = mpsc::channel();
        let store = StoreHandle::spawn_with_hook(
            dir.0.clone(),
            |_| {},
            move || {
                let _ = ready_tx.send(());
                let _ = resume_rx.recv_timeout(WAIT);
            },
        )?;
        run_store_command(&store, &command, &state);
        ready_rx.recv_timeout(WAIT)?;
        Ok((state, command, BlockedStore { store, resume }))
    }

    #[test]
    fn deletion_suggestions_off_wins_over_the_real_save() -> TestResult {
        let dir = TestDir::new()?;
        let (mut state, save, blocked) = blocked_save(&dir)?;
        let commands = state.set_suggestions_enabled(false);
        run_with(&blocked.store, &state, &commands);
        state.gallery_batch(GalleryBatch {
            kind: BatchKind::Extra,
            photos: vec![photo(1, 1, true)],
        });
        run_store_command(&blocked.store, &save, &state);
        blocked.finish()?;
        assert!(dir.is_empty_of_store_files());
        Ok(())
    }

    #[test]
    fn deletion_location_off_wins_over_the_real_save() -> TestResult {
        let dir = TestDir::new()?;
        let (mut state, save, blocked) = blocked_save(&dir)?;
        let commands = state.set_location_enabled(false);
        run_with(&blocked.store, &state, &commands);
        state.gallery_batch(GalleryBatch {
            kind: BatchKind::Extra,
            photos: vec![photo(1, 1, true)],
        });
        run_store_command(&blocked.store, &save, &state);
        blocked.finish()?;
        assert!(dir.has("analysis.bin"));
        assert!(!dir.has("locations.bin") && !dir.has("locations.bin.tmp"));
        Ok(())
    }

    // --- location revocation with mixed suggestions ---

    /// Away from [`LATITUDE`]/[`LONGITUDE`] by about 110 km and 220 km.
    const TRIP_LATITUDE: f64 = 48.4;
    const JUMP_LATITUDE: f64 = 49.4;
    const HOUR_MS: i64 = 3_600_000;

    fn mixed_today() -> Date {
        today_from(1_800_000_000_000, 0)
    }

    /// One analysed photo `hours` after the start of the day `days_ago`.
    fn placed(id: u64, days_ago: i64, hours: i64, latitude: f64, mountain: bool) -> PhotoRecord {
        let mut scores = [0.0; SceneInfo::COUNT];
        scores[1] = if mountain { 1.0 } else { 0.0 };
        let day = mixed_today().days() - days_ago;
        PhotoRecord {
            // A minute apart per id, so that no two photos form a burst.
            taken_utc_ms: Some((day * 24 + hours) * HOUR_MS + i64::from(id as u32 % 100) * 60_000),
            date_exact: true,
            faces: Some(FaceInfo {
                count: 0,
                largest_area: 0.0,
            }),
            scene: SceneInfo::from_scores(scores),
            gps: Some(GeoPoint {
                lat: latitude,
                lon: LONGITUDE,
            }),
            altitude_m: Some(if mountain { 2350.0 } else { 400.0 }),
            ..photo(id, 1, true)
        }
    }

    /// Everyday photos at home, a trip with three mountain photos, and a day on which the place jumps.
    fn mixed_gallery() -> Vec<PhotoRecord> {
        let mut photos: Vec<_> = (0..20_u64)
            .map(|i| placed(100 + i, 300 - 5 * i as i64, 12, LATITUDE, false))
            .collect();
        for day in 0..3_u64 {
            for hour in 0..3_u64 {
                let id = 200 + 3 * day + hour;
                let at = 9 + 4 * hour as i64;
                photos.push(placed(id, 60 - day as i64, at, TRIP_LATITUDE, hour == 0));
            }
        }
        for i in 0..10_u64 {
            let latitude = if i < 5 { LATITUDE } else { JUMP_LATITUDE };
            photos.push(placed(300 + i, 30, 10 + i as i64 / 5, latitude, false));
        }
        photos
    }

    fn report(state: &mut AppState, kind: BatchKind) {
        state.gallery_batch(GalleryBatch {
            kind,
            photos: mixed_gallery(),
        });
    }

    fn suggest_now(state: &mut AppState) -> Result<(), Box<dyn Error>> {
        let job = state
            .begin_suggest(mixed_today())
            .ok_or("nothing to suggest")?;
        state.finish_suggest(run_suggest(job));
        Ok(())
    }

    fn of(state: &AppState, criterion: Criterion) -> Vec<Suggestion> {
        let found = state.gallery.suggestions.iter();
        found
            .filter(|s| s.criterion == criterion)
            .cloned()
            .collect()
    }

    fn shows_location(state: &AppState) -> bool {
        let gallery = &state.gallery;
        let cards = gallery.suggestions.iter().chain(&gallery.start_cards);
        // Listed here rather than asked from `uses_location`, which is under test.
        cards.into_iter().any(|card| {
            use Criterion::{
                Event, GoldenHour, Mountains, Orientation, Period, Revisits, SamePlace, Trip,
            };
            matches!(
                card.criterion,
                SamePlace | Trip | Revisits | GoldenHour | Mountains | Event | Period | Orientation
            )
        })
    }

    fn holds_coordinates(state: &AppState) -> bool {
        let photos = state.gallery.photos.values();
        photos
            .into_iter()
            .any(|p| p.gps.is_some() || p.altitude_m.is_some())
            || !state.gallery.cache.locations.is_empty()
    }

    /// How the location is withdrawn, and what the preview is doing at that moment.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Revocation {
        Toggle,
        SystemOnPreview,
        SystemWhileOpening,
    }

    fn revoke_mixed_suggestions(way: Revocation) -> TestResult {
        let dir = TestDir::new()?;
        let mut state = consented();
        let commands = state.start_gallery(facts(true, true));
        let old_token = scan_token(&commands).ok_or("no scan")?;
        state.sync_gallery_version(Some(VERSION.to_owned()));
        report(&mut state, BatchKind::Base);
        report(&mut state, BatchKind::Extra);
        let job = state.begin_analyze().ok_or("no analysis")?;
        state.finish_analyze(AnalyzeResult {
            seq: job.seq,
            colors: Vec::new(),
            failed: job.items.iter().map(|(id, _)| *id).collect(),
        });
        suggest_now(&mut state)?;
        state.gallery_progress(old_token, 20, 39);

        let mountains = of(&state, Criterion::Mountains);
        assert!(matches!(
            mountains.first().map(|s| &s.title),
            Some(SuggestionTitle::Mountains {
                altitude_m: 2350,
                ..
            })
        ));
        for criterion in [Criterion::Trip, Criterion::SamePlace] {
            assert!(!of(&state, criterion).is_empty(), "{criterion:?}");
        }
        let jumped = |s: &Suggestion| s.photos.iter().all(|id| *id >= 300);
        let events = of(&state, Criterion::Event);
        assert_eq!(events.iter().filter(|s| jumped(s)).count(), 2);
        assert!(shows_location(&state) && !state.gallery.start_cards.is_empty());

        // A save is held just before publication, the scan and a suggestion job are still running.
        let save = state.save_command().ok_or("nothing to save")?;
        let (ready_tx, ready_rx) = mpsc::channel();
        let (resume, resume_rx): (Sender<()>, Receiver<()>) = mpsc::channel();
        let store = StoreHandle::spawn_with_hook(
            dir.0.clone(),
            |_| {},
            move || {
                let _ = ready_tx.send(());
                let _ = resume_rx.recv_timeout(WAIT);
            },
        )?;
        run_store_command(&store, &save, &state);
        ready_rx.recv_timeout(WAIT)?;
        state.gallery.dirty = true;
        let stale = state.begin_suggest(mixed_today()).ok_or("no job")?;

        let old_keys: Vec<_> = mountains
            .iter()
            .filter_map(|s| state.gallery.card_keys.key(&s.photos))
            .collect();
        assert!(!old_keys.is_empty());
        state.screen = Screen::CatalogCriterion(Criterion::Mountains);
        if way == Revocation::Toggle {
            state.screen = Screen::Settings;
            state.pending_open = mountains.first().map(|s| s.photos.clone());
            state.confirm_new_collage = true;
        } else {
            assert!(state.view_suggestion(old_keys[0]));
            if way == Revocation::SystemWhileOpening {
                assert!(!state.edit_preview().is_empty());
            }
        }
        let thumbnails = state.gallery.thumbnails.clone();
        let analysis = state.gallery.cache.entries.clone();
        let known = state.known_photos(false).len();

        let commands = if way == Revocation::Toggle {
            state.set_location_enabled(false)
        } else {
            state.gallery_access_changed(facts(true, false))
        };

        // Immediately, before anything is computed again.
        assert!(!shows_location(&state) && !holds_coordinates(&state));
        assert!(state.viewer.is_none() && state.screen != Screen::Preview);
        assert!(state.pending_open.is_none() && !state.confirm_new_collage);
        state.screen = Screen::CatalogCriterion(Criterion::Mountains);
        assert!(old_keys.iter().all(|key| !state.view_suggestion(*key)));
        let scans: Vec<_> = commands
            .iter()
            .filter(|c| matches!(c, GalleryCommand::Scan { .. }))
            .collect();
        let token = scan_token(&commands).ok_or("no scan")?;
        assert_eq!(
            scans,
            [&GalleryCommand::Scan {
                token,
                with_location: false
            }]
        );
        assert_ne!(token, old_token);

        run_with(&store, &state, &commands);
        resume.send(())?;
        drop(resume);
        run_store_command(&store, &save, &state);

        // Late answers of the replaced scan and of the old suggestion job.
        state.finish_suggest(run_suggest(stale));
        assert!(!shows_location(&state));
        state.gallery_progress(old_token, 30, 39);
        assert_eq!(state.gallery.progress, None);
        assert!(state.gallery_scan_done(old_token, true).is_empty());
        assert!(state.gallery.scanning);
        report(&mut state, BatchKind::Extra);
        assert!(!holds_coordinates(&state));

        // Allowed results stay, so nothing has to be analysed again.
        assert_eq!(state.gallery.cache.entries, analysis);
        assert_eq!(state.gallery.thumbnails, thumbnails);
        assert_eq!(state.known_photos(false).len(), known);
        assert_eq!(known, mixed_gallery().len());

        state.gallery.dirty = true;
        suggest_now(&mut state)?;
        let rebuilt = of(&state, Criterion::Mountains);
        assert_eq!(
            rebuilt.first().map(|s| &s.photos),
            mountains.first().map(|s| &s.photos)
        );
        assert!(matches!(
            rebuilt.first().map(|s| &s.title),
            Some(SuggestionTitle::Motif { .. })
        ));
        for card in state
            .gallery
            .suggestions
            .iter()
            .chain(&state.gallery.start_cards)
        {
            assert!(!card.criterion.needs_location(), "{card:?}");
            assert!(!matches!(card.title, SuggestionTitle::Mountains { .. }));
        }
        // Without places the jump no longer splits the day. The day then forms one group, which
        // duplicate detection folds into the same-day suggestion.
        let split = state.gallery.suggestions.iter();
        assert!(!split.clone().any(|s| jumped(s) && s.group_size == 5));
        assert!(split.clone().any(|s| jumped(s) && s.group_size == 10));
        report(&mut state, BatchKind::Base);
        let commands = state.gallery_scan_done(token, true);
        run_with(&store, &state, &commands);
        drop(store);
        assert!(!holds_coordinates(&state));
        assert!(!dir.has("locations.bin") && !dir.has("locations.bin.tmp"));
        let bytes = fs::read(dir.0.join("analysis.bin"))?;
        for coordinate in [LATITUDE, LONGITUDE, TRIP_LATITUDE] {
            assert!(!bytes.windows(8).any(|b| b == coordinate.to_le_bytes()));
        }
        Ok(())
    }

    #[test]
    fn mixed_suggestions_rebuilt_after_location_revocation() -> TestResult {
        for way in [
            Revocation::Toggle,
            Revocation::SystemOnPreview,
            Revocation::SystemWhileOpening,
        ] {
            revoke_mixed_suggestions(way)?;
        }
        Ok(())
    }

    #[test]
    fn motif_card_opens_original_selection() -> TestResult {
        let mut state = consented();
        state.start_gallery(facts(true, true));
        state.sync_gallery_version(Some(VERSION.to_owned()));
        // Three beach photos of one day among others.
        let photos: Vec<_> = (1..=5_u64)
            .map(|id| {
                let mut record = placed(id, 20, 8 + id as i64, LATITUDE, false);
                let mut scores = [0.0; SceneInfo::COUNT];
                scores[2] = if id <= 3 { 1.0 } else { 0.0 };
                record.scene = SceneInfo::from_scores(scores);
                record
            })
            .collect();
        for kind in [BatchKind::Base, BatchKind::Extra] {
            state.gallery_batch(GalleryBatch {
                kind,
                photos: photos.clone(),
            });
        }
        let job = state.begin_analyze().ok_or("no analysis")?;
        state.finish_analyze(AnalyzeResult {
            seq: job.seq,
            colors: Vec::new(),
            failed: job.items.iter().map(|(id, _)| *id).collect(),
        });
        suggest_now(&mut state)?;
        let beach = of(&state, Criterion::Beach);
        let card = beach.first().ok_or("no beach card")?;
        assert_eq!(card.photos, [1, 2, 3]);
        let key = state.gallery.card_keys.key(&card.photos).ok_or("no key")?;
        assert!(state.open_catalog() || state.screen == Screen::Catalog);
        state.screen = Screen::CatalogCriterion(Criterion::Beach);
        assert!(state.view_suggestion(key));
        assert_eq!(
            state.edit_preview(),
            [GalleryCommand::OpenPhotos { ids: vec![1, 2, 3] }]
        );

        // Withdrawing the location drops the held card and the running opening at once.
        state.gallery.start_cards = beach.clone();
        state.gallery.refresh_card_keys();
        state.set_location_enabled(false);
        assert!(state.viewer.is_none() && state.screen == Screen::Start);
        assert!(of(&state, Criterion::Beach).is_empty());
        assert!(
            state
                .gallery
                .start_cards
                .iter()
                .all(|s| s.criterion != Criterion::Beach)
        );
        assert!(!state.view_suggestion(key));

        state.gallery.dirty = true;
        suggest_now(&mut state)?;
        let rebuilt = of(&state, Criterion::Beach);
        assert_eq!(
            rebuilt.first().map(|s| s.photos.as_slice()),
            Some(&[1, 2, 3][..])
        );
        Ok(())
    }

    #[test]
    fn refusing_a_never_active_location_keeps_the_suggestions() -> TestResult {
        let mut state = consented();
        state.settings.gallery.location = LocationConsent::Unasked;
        state.start_gallery(facts(true, false));
        state.sync_gallery_version(Some(VERSION.to_owned()));
        let photos: Vec<_> = (1..=5_u64)
            .map(|id| {
                let mut record = placed(id, 20, 8 + id as i64, LATITUDE, false);
                record.gps = None;
                record.altitude_m = None;
                let mut scores = [0.0; SceneInfo::COUNT];
                scores[2] = if id <= 3 { 1.0 } else { 0.0 };
                record.scene = SceneInfo::from_scores(scores);
                record
            })
            .collect();
        for kind in [BatchKind::Base, BatchKind::Extra] {
            state.gallery_batch(GalleryBatch {
                kind,
                photos: photos.clone(),
            });
        }
        let job = state.begin_analyze().ok_or("no analysis")?;
        state.finish_analyze(AnalyzeResult {
            seq: job.seq,
            colors: Vec::new(),
            failed: job.items.iter().map(|(id, _)| *id).collect(),
        });
        suggest_now(&mut state)?;
        let beach = of(&state, Criterion::Beach);
        let card = beach.first().ok_or("no beach card")?;
        let key = state.gallery.card_keys.key(&card.photos).ok_or("no key")?;
        state.gallery.start_cards = beach.clone();
        state.gallery.refresh_card_keys();
        let suggestions = state.gallery.suggestions.clone();

        // "Nein danke" on the explainer.
        assert!(state.open_explainer(Permission::Location));
        state.explainer_dismiss();
        assert_eq!(state.settings.gallery.location, LocationConsent::Declined);
        assert_eq!(state.gallery.suggestions, suggestions);
        assert_eq!(state.gallery.start_cards, beach);

        // The same with a preview open.
        state.screen = Screen::CatalogCriterion(Criterion::Beach);
        assert!(state.view_suggestion(key));
        state.set_location_enabled(false);
        assert!(state.viewer.is_some());
        assert_eq!(state.gallery.suggestions, suggestions);
        assert_eq!(state.gallery.start_cards, beach);
        Ok(())
    }

    /// Three visible sunsets without location, one photo with the sun low and no visible sunset, one
    /// with both, and an outing that only the sun makes an evening.
    fn evening_gallery() -> Vec<PhotoRecord> {
        let at = |id: u64, days_ago, hours, visual: bool, located: bool| {
            let mut record = placed(id, days_ago, hours, LATITUDE, false);
            let mut scores = [0.0; SceneInfo::COUNT];
            scores[8] = if visual { 1.0 } else { 0.0 };
            record.scene = SceneInfo::from_scores(scores);
            if !located {
                record.gps = None;
                record.altitude_m = None;
            }
            record
        };
        vec![
            at(1, 20, 14, true, false),
            at(2, 20, 14, true, false),
            at(3, 20, 14, true, false),
            at(4, 20, 15, false, true),
            at(5, 20, 15, true, true),
            at(11, 10, 15, false, true),
            at(12, 10, 15, false, true),
            at(13, 10, 15, false, true),
        ]
    }

    #[test]
    fn golden_hour_revoke_keeps_only_visual() -> TestResult {
        for toggle in [true, false] {
            let mut state = consented();
            state.start_gallery(facts(true, true));
            state.sync_gallery_version(Some(VERSION.to_owned()));
            let photos = evening_gallery();
            // The premise of the solar photos.
            for record in photos.iter().filter(|r| r.gps.is_some()) {
                let (time, gps) = record.taken_utc_ms.zip(record.gps).ok_or("unplaced")?;
                let elevation = collage_core::suggest::geo::sun_elevation_deg(time, gps);
                assert!((-4.0..=6.0).contains(&elevation), "{elevation}");
            }
            for kind in [BatchKind::Base, BatchKind::Extra] {
                state.gallery_batch(GalleryBatch {
                    kind,
                    photos: photos.clone(),
                });
            }
            let job = state.begin_analyze().ok_or("no analysis")?;
            state.finish_analyze(AnalyzeResult {
                seq: job.seq,
                colors: Vec::new(),
                failed: job.items.iter().map(|(id, _)| *id).collect(),
            });
            suggest_now(&mut state)?;

            let sizes = |state: &AppState| {
                let mut sizes: Vec<_> = of(state, Criterion::GoldenHour)
                    .iter()
                    .map(|s| s.group_size)
                    .collect();
                sizes.sort_unstable();
                sizes
            };
            assert_eq!(sizes(&state), [3, 5]);
            let same_day = of(&state, Criterion::SameDay);
            assert!(!same_day.is_empty());

            // A card that only the sun explains is being opened from its preview.
            let golden = of(&state, Criterion::GoldenHour);
            let solar = golden
                .iter()
                .find(|s| s.photos.iter().all(|id| *id >= 11))
                .ok_or("no solar card")?;
            let key = state.gallery.card_keys.key(&solar.photos).ok_or("no key")?;
            state.gallery.start_cards = golden.clone();
            state.gallery.refresh_card_keys();
            state.screen = Screen::CatalogCriterion(Criterion::GoldenHour);
            assert!(state.view_suggestion(key));
            assert!(!state.edit_preview().is_empty());

            if toggle {
                state.set_location_enabled(false);
            } else {
                state.gallery_access_changed(facts(true, false));
            }

            assert!(of(&state, Criterion::GoldenHour).is_empty());
            let cards = &state.gallery.start_cards;
            assert!(cards.iter().all(|s| s.criterion != Criterion::GoldenHour));
            assert!(state.viewer.is_none() && state.screen == Screen::Start);
            assert!(!holds_coordinates(&state));
            assert_eq!(of(&state, Criterion::SameDay), same_day);

            state.gallery.dirty = true;
            suggest_now(&mut state)?;
            let rebuilt = of(&state, Criterion::GoldenHour);
            assert_eq!(sizes(&state), [4]);
            assert!(
                rebuilt
                    .iter()
                    .flat_map(|s| &s.photos)
                    .all(|id| [1, 2, 3, 5].contains(id))
            );
            assert!(!state.view_suggestion(key));
        }
        Ok(())
    }
}
