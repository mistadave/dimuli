//! The only place that changes the [`AppState`]: reacts to UI callbacks and platform events, then refreshes the
//! UI from the new state.
//!
//! Rules: the state is borrowed only for the duration of a single transition, never across a call into Slint,
//! another callback or `invoke_from_event_loop`.

use std::cell::{Cell, RefCell};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use collage_core::suggest::Criterion;
use collage_core::{CoreError, render};
use slint::ComponentHandle;

use crate::analysis_store::{StoreEvent, StoreHandle};
use crate::gallery::{
    AnalyzeResult, GalleryCommand, Permission, PreviewResult, SUGGEST_DEBOUNCE_MS, SuggestResult,
    analysis_window, run_analyze, run_preview, run_suggest, today_from,
};
use crate::images;
use crate::platform::{Platform, PlatformEvent};
use crate::settings;
use crate::state::{
    AfterSave, AppState, BackOutcome, Busy, ExportAction, ExportJob, FilterJob, FilterResult,
    Screen, ThumbnailJob, ThumbnailResult,
};
use crate::ui::{AppWindow, Backend, Theme};
use crate::view::Models;

/// How long copying and decoding picked images may take before the busy overlay appears; shorter waits
/// finish without any flash.
const BUSY_OVERLAY_DELAY: Duration = Duration::from_millis(250);

/// How long a success message stays visible. Errors and notices stay until dismissed.
const MESSAGE_HIDE_AFTER: Duration = Duration::from_secs(3);

thread_local! {
    /// The controller of this (UI) thread, so events from other threads can find it.
    static CURRENT: RefCell<Weak<Controller>> = const { RefCell::new(Weak::new()) };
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
        on!(on_open_suggestion, |c, key| c
            .update_gallery(|s| s.open_suggestion(key)));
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
            // Criterion numbers are 1..=18 (K1..K18); anything else is ignored.
            let criterion = usize::try_from(number)
                .ok()
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| Criterion::ALL.get(i).copied());
            if let Some(criterion) = criterion {
                c.update_gallery(|s| {
                    s.open_criterion(criterion);
                    Vec::new()
                });
            }
        });
        on!(on_allow_location, |c| c.update(|s| {
            s.open_explainer(Permission::Location);
        }));
        on!(on_suggestions_toggled, |c, on| c
            .update_gallery(|s| s.set_suggestions_enabled(on)));
        on!(on_location_toggled, |c, on| c
            .update_gallery(|s| s.set_location_enabled(on)));
        on!(on_open_permissions, |c| c
            .update_gallery(AppState::open_permission_settings));
        on!(on_settings_requested, |c| c.update(|s| {
            s.open_settings();
        }));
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
            PlatformEvent::GalleryBatch(batch) => {
                self.update(|state| state.gallery_batch(batch));
                self.schedule_analyze();
                self.schedule_suggest();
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
                log::info!(
                    "gallery: scan done complete={complete} photos={photos} gps={gps} after {elapsed} ms"
                );
                self.update_gallery(|state| state.gallery_scan_done(token, complete));
            }
            PlatformEvent::BackPressed => self.back(true),
        }
    }

    fn back(&self, from_system: bool) {
        let (outcome, location_explainer, commands) = {
            let mut state = self.state.borrow_mut();
            let location_explainer = state.screen == Screen::Explain(Permission::Location);
            let outcome = state.request_back();
            (outcome, location_explainer, state.take_back_commands())
        };
        if location_explainer {
            self.save_pending_settings();
        }
        self.refresh();
        // After saving: if the app dies in between, the next start deletes.
        self.run_gallery_commands(commands);
        if from_system {
            if outcome == BackOutcome::NotHandled {
                self.platform.close_app();
            }
        } else {
            self.schedule_filter();
            self.schedule_thumbnails();
            self.schedule_preview();
        }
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

    fn run_gallery_commands(&self, commands: Vec<GalleryCommand>) {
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
                    let known = self.state.borrow().known_photos(with_location);
                    self.platform.scan_gallery(
                        token,
                        with_location,
                        analysis_window(now_ms()),
                        &known,
                    );
                }
                GalleryCommand::ReadLocations { token } => {
                    self.gallery_started.set(Some(Instant::now()));
                    self.platform
                        .read_locations(token, analysis_window(now_ms()));
                }
                GalleryCommand::PrepareThumbnails { ids } => {
                    let with_location = self.state.borrow().location_allowed();
                    self.platform.prepare_thumbnails(&ids, with_location);
                }
                GalleryCommand::OpenPhotos { ids } => self.platform.open_photos(&ids),
                GalleryCommand::CancelScan => {
                    self.first_suggestions_started.set(None);
                    self.first_preview_started.set(None);
                    self.platform.cancel_gallery_scan();
                }
                command @ GalleryCommand::DeleteStored { .. } => match &self.store {
                    Some(store) => run_store_command(store, &command),
                    None => log::error!("no gallery store: cannot delete stored results"),
                },
            }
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
        let Some(job) = job else { return };
        if let Err(error) = std::thread::Builder::new()
            .name("suggest".into())
            .spawn(move || {
                let result = run_suggest(job);
                post(move |controller| controller.finish_suggest(result));
            })
        {
            log::error!("cannot start gallery suggestions: {error}");
            self.state.borrow_mut().suggest_spawn_failed();
        }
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
            Screen::Start | Screen::Catalog | Screen::CatalogCriterion(_)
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
    let done =
        |event: StoreEvent| post(move |controller| controller.update(|s| s.store_event(&event)));
    match StoreHandle::spawn(dir, done) {
        Ok(store) => Some(store),
        Err(error) => {
            log::error!("cannot start the gallery store: {error}");
            None
        }
    }
}

/// Hands a deletion to the store; every other command is the platform's business. Without a window, so
/// that tests can check the state transitions against real files.
fn run_store_command(store: &StoreHandle, command: &GalleryCommand) {
    if let GalleryCommand::DeleteStored {
        analysis,
        locations,
    } = *command
    {
        if analysis {
            store.delete_analysis();
        }
        if locations {
            store.delete_locations();
        }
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
    use std::collections::BTreeMap;
    use std::error::Error;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};

    use collage_core::suggest::GeoPoint;

    use crate::analysis_cache::{AnalysisEntry, LocationEntry};
    use crate::analysis_store::{AnalysisSnapshot, LocationSnapshot};
    use crate::gallery::{GalleryAccess, StoredRights};
    use crate::platform::{AccessFacts, BatchKind, GalleryBatch, PhotoRecord};
    use crate::settings::{CONSENT_TEXT_VERSION, LocationConsent, StorageConsent};

    type TestResult = Result<(), Box<dyn Error>>;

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
            run_store_command(store, command);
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

    #[test]
    fn deletion_partial_access_keeps_the_files() -> TestResult {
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
}
