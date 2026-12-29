//! The boundary to the operating system: image picking, saving, sharing and the back gesture.
//!
//! Everything platform-specific lives behind [`Platform`]; results come back asynchronously as
//! [`PlatformEvent`]s in the UI thread. `cfg(target_os = "android")` code belongs in this directory only.

#[cfg(target_os = "android")]
mod android;
mod desktop;
mod desktop_large;
#[cfg(any(target_os = "android", test))]
mod large_event;
#[cfg(any(target_os = "android", test))]
mod native_events;

use std::{io, path::PathBuf, sync::Arc};

use crate::place_packages::Fetch;
use collage_core::suggest::{ColorStats, FaceInfo, GeoPoint, SceneInfo};

pub use desktop::{DesktopArgs, DesktopPlatform, parse_cli};

/// Raw platform permission facts. The application classifies the access state.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AccessFacts {
    /// Full photo access.
    pub images: bool,
    /// Access to user-selected photos.
    pub selected: bool,
    /// Whether the system advises explaining the photo request again.
    pub rationale: bool,
    /// Access to photo location metadata.
    pub location: bool,
}

/// Limits for the expensive gallery analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanWindow {
    /// Earliest accepted capture time, in UTC milliseconds.
    pub since_utc_ms: i64,
    /// Maximum number of photos in the analysis window.
    pub max_photos: u32,
}

/// Which fields a batch adds to gallery records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchKind {
    /// Cheap metadata for all matching photos.
    Base,
    /// Analysis results and thumbnails.
    Extra,
    /// Location metadata only.
    Locations,
    /// Analysis results of the background pass over the photos outside the window: with colours,
    /// without thumbnails.
    Backlog,
}

/// Most photos one [`Platform::prepare_thumbnails`] request may name.
pub(crate) const MAX_THUMBNAIL_REQUEST: usize = 64;

/// Identity and change stamp of a previously analysed photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownPhoto {
    /// Platform photo ID.
    pub id: u64,
    /// Platform change stamp.
    pub stamp: i64,
}

/// One platform gallery entry. Absent fields are not supplied by this batch.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PhotoRecord {
    /// Platform photo ID.
    pub id: u64,
    /// Change stamp, absent when the platform cannot establish one.
    pub change_stamp: Option<i64>,
    /// Recognition finished successfully.
    pub analysed: bool,
    /// The original location metadata was read, even if no GPS was present.
    pub location_read: bool,
    /// Resolved capture or fallback time in UTC milliseconds.
    pub taken_utc_ms: Option<i64>,
    /// Whether the timestamp is an actual capture time.
    pub date_exact: bool,
    /// Capture offset from UTC, in minutes.
    pub utc_offset_min: Option<i16>,
    /// Image dimensions in pixels after orientation.
    pub size: Option<(u32, u32)>,
    /// Platform favourite state.
    pub favorite: Option<bool>,
    /// Album or folder name.
    pub bucket: Option<Arc<str>>,
    /// Front camera indicator when known.
    pub front_camera: Option<bool>,
    /// Available face measurements.
    pub faces: Option<FaceInfo>,
    /// Available scene measurements.
    pub scene: Option<SceneInfo>,
    /// Location when allowed and available.
    pub gps: Option<GeoPoint>,
    /// Altitude in metres when available.
    pub altitude_m: Option<f32>,
    /// App-owned thumbnail path.
    pub thumbnail: Option<PathBuf>,
    /// Colour measurements, only supplied by the background pass.
    pub colors: Option<ColorStats>,
    /// The picture cannot be decoded; it is not read again until the file changes.
    pub unreadable: bool,
    /// No memory for the colours right now: they are open, not failed for good.
    pub colors_deferred: bool,
}

/// A batch of gallery records delivered to the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub struct GalleryBatch {
    /// Stage that produced the batch.
    pub kind: BatchKind,
    /// Records contributed by the stage.
    pub photos: Vec<PhotoRecord>,
}

/// One photo decoded for the large preview: upright, `width * height * 4` bytes of RGBA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LargePixels {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Row-major RGBA bytes.
    pub rgba: Vec<u8>,
}

/// Platform services. All methods return immediately; the outcome arrives as a [`PlatformEvent`].
pub trait Platform {
    /// A worker-side network reader for the place-pack service, if supported.
    fn place_pack_fetch(&self) -> Option<Fetch> {
        None
    }
    /// Cuts the connection of a running place-pack download so that a blocked read ends; the job's
    /// control says that it was cancelled. Returns at once.
    fn cancel_place_pack(&self) {}
    /// Returns a worker-side reader of the bundled Swiss place names.
    fn swiss_place_asset(&self) -> Box<dyn FnOnce() -> io::Result<Vec<u8>> + Send> {
        #[cfg(not(target_os = "android"))]
        {
            Box::new(|| {
                Ok(
                    include_bytes!("../../../../android/app/src/main/assets/places/CH.dat")
                        .to_vec(),
                )
            })
        }
        #[cfg(target_os = "android")]
        {
            Box::new(|| Err(io::Error::from(io::ErrorKind::Unsupported)))
        }
    }
    /// Lets the user choose images; `max` is a hint for the picker's selection limit. Answers with
    /// [`PlatformEvent::ImagesPicked`] (an empty list means "cancelled") or [`PlatformEvent::PickFailed`].
    /// The answer may contain more than `max` paths: the controller cuts the list and tells the user.
    fn pick_images(&self, max: usize);
    /// Stores a JPEG in the gallery. Answers with [`PlatformEvent::Saved`].
    fn save_to_gallery(&self, jpeg: Vec<u8>);
    /// Whether [`Platform::share`] can open a share dialog. Checked before rendering, so a platform without
    /// one answers at once instead of after an export.
    fn share_supported(&self) -> bool;
    /// Whether the system closed the previous process while a collage was open.
    fn restored_after_close(&self) -> bool;
    /// Reports whether a collage is currently open for saved-state detection.
    fn set_collage_open(&self, open: bool);
    /// Opens the system share dialog for a JPEG. Answers with [`PlatformEvent::Shared`].
    fn share(&self, jpeg: Vec<u8>);
    /// Opens the system share dialog for the file the last successful [`Platform::save_to_gallery`] wrote to the
    /// gallery (no copy). Answers with [`PlatformEvent::Shared`]; an error means the file is gone or unknown.
    fn share_saved(&self);
    /// A writable directory for this installation's settings, or `None` if there is none. Android: the
    /// app-private internal storage (no permission, removed on uninstall); desktop: the user's config directory.
    fn data_dir(&self) -> Option<PathBuf>;
    /// Forgets copies of picked images that the app made and no longer uses. Returns at once; no answer event.
    /// Android deletes the cache copies; the desktop does nothing (the paths are the user's own files).
    fn forget_images(&self, paths: Vec<PathBuf>);
    /// Closes the app, e.g. after a back gesture on the start screen that the app did not use.
    fn close_app(&self);
    /// Returns the current gallery permission facts synchronously.
    fn gallery_access(&self) -> AccessFacts;
    /// Starts the system photo-permission flow. Answers with [`PlatformEvent::GalleryAccessChanged`].
    fn request_gallery_access(&self);
    /// Starts the photo-location permission flow. Answers with [`PlatformEvent::GalleryAccessChanged`].
    fn request_location_access(&self);
    /// Opens the OS app settings and returns at once.
    fn open_app_settings(&self);
    /// Starts a gallery scan. Answers with gallery batches and one [`PlatformEvent::GalleryScanDone`]
    /// carrying `token`, also when the scan is cancelled or replaced.
    fn scan_gallery(
        &self,
        token: u64,
        with_location: bool,
        window: ScanWindow,
        known: &[KnownPhoto],
    );
    /// Version of the gallery identity namespace.
    fn gallery_version(&self) -> Option<String>;
    /// Starts a location-only pass over `window`, or over all photos without one, newest first. Photos in
    /// `known` with an unchanged stamp are skipped. Answers with location batches and one
    /// [`PlatformEvent::GalleryScanDone`] carrying `token`. A photo that cannot be read is not reported as
    /// read.
    fn read_locations(&self, token: u64, window: Option<ScanWindow>, known: &[KnownPhoto]);
    /// Analyses the photos outside `window`, newest first, skipping those in `known` with an unchanged
    /// stamp. Answers with [`BatchKind::Backlog`] batches, [`PlatformEvent::GalleryProgress`] over the
    /// photos outside the window and one [`PlatformEvent::GalleryScanDone`] carrying `token`. A new scan,
    /// a location read and a cancel end it early.
    fn analyse_older(
        &self,
        token: u64,
        with_location: bool,
        window: ScanWindow,
        known: &[KnownPhoto],
    );
    /// Requests priority analysis. Answers with an extra gallery batch when available and never with
    /// [`PlatformEvent::GalleryScanDone`]: that event ends the running scan pass, not this request.
    fn prepare_thumbnails(&self, ids: &[u64], with_location: bool);
    /// Decodes photos for the large preview, the long edge at most about `edge` pixels. Replaces an earlier
    /// load. Answers with one [`PlatformEvent::LargeImage`] per photo unless cancelled or replaced, or the app
    /// leaves the foreground.
    fn load_large_images(&self, token: u64, ids: &[u64], edge: u32);
    /// Stops the running [`Platform::load_large_images`].
    fn cancel_large_images(&self);
    /// Opens gallery photos. Answers with [`PlatformEvent::ImagesPicked`] or [`PlatformEvent::PickFailed`].
    fn open_photos(&self, ids: &[u64]);
    /// Stops gallery work and clears app-owned thumbnails.
    fn cancel_gallery_scan(&self);
    /// Returns the current local UTC offset in minutes synchronously.
    fn local_utc_offset_min(&self) -> i16;
}

/// Something that happened outside the app's own UI.
#[derive(Debug, Clone, PartialEq)]
pub enum PlatformEvent {
    /// Readable copies and the count of failed copies; empty paths and zero failures means cancelled.
    ImagesPicked { paths: Vec<PathBuf>, failed: usize },
    /// The user chose images and the platform now copies them; [`PlatformEvent::ImagesPicked`] follows.
    PickCopying,
    /// Picking was not possible; carries a message for the user.
    PickFailed(String),
    /// Result of saving to the gallery; the error is a message for the user.
    Saved(Result<(), String>),
    /// Result of sharing; the error is a message for the user.
    Shared(Result<(), String>),
    /// The system back button or gesture was used.
    BackPressed,
    /// Permission facts changed or were returned after a request.
    GalleryAccessChanged(AccessFacts),
    /// New gallery metadata is available.
    GalleryBatch(GalleryBatch),
    /// `done` of the `total` photos in the analysis window of the pass `token` are finished; already
    /// known photos count as finished. Sent while the pass analyses, at least about once a second when
    /// photos finish.
    GalleryProgress { token: u64, done: u32, total: u32 },
    /// One photo of the large-preview load `token`; `None` if it cannot be read.
    LargeImage {
        token: u64,
        id: u64,
        image: Option<LargePixels>,
    },
    /// The gallery pass started with `token` finished. An interrupted or failed pass reports false. The
    /// app ignores the event unless `token` belongs to the pass it is waiting for.
    GalleryScanDone { token: u64, complete: bool },
}

/// Delivers `event` to the controller in the UI thread. May be called from any thread.
pub(crate) fn post_event(event: PlatformEvent) {
    crate::controller::post(move |controller| controller.handle_platform_event(event));
}
