//! Desktop implementation used for development: images come from the command line.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use collage_core::suggest::color_stats;
use collage_core::{EXIF_HEAD_BYTES, front_camera};
use image::{ImageDecoder, codecs::jpeg::JpegEncoder, metadata::Orientation};

use super::{
    AccessFacts, BatchKind, GalleryBatch, KnownPhoto, MAX_THUMBNAIL_REQUEST, PhotoRecord, Platform,
    PlatformEvent, ScanWindow, desktop_large, post_event,
};
#[cfg(not(target_os = "android"))]
use crate::place_packages::{Fetch, directory_fetch};
use crate::recognition::{Analysis, RECOGNITION_VERSION, Recognizer};
use crate::texts;

/// Desktop platform. "Picking" returns the paths given on the command line
/// (`cargo run -p dimuli-app -- a.jpg b.jpg`); there is no file dialog.
pub struct DesktopPlatform {
    paths: Vec<PathBuf>,
    gallery: Option<PathBuf>,
    thumbs: PathBuf,
    gallery_state: Arc<Mutex<GalleryState>>,
    /// Generation of the large-preview load; a new load or a cancel ends the older one.
    large: Arc<AtomicU64>,
}

impl DesktopPlatform {
    /// Creates the platform with the image paths passed at startup.
    pub fn new(paths: Vec<PathBuf>, gallery: Option<PathBuf>) -> Self {
        Self {
            paths,
            gallery,
            thumbs: std::env::temp_dir().join(format!("dimuli-suggest-{}", std::process::id())),
            gallery_state: Arc::default(),
            large: Arc::default(),
        }
    }
}

/// A desktop invocation separates gallery input from explicit picker paths.
pub struct DesktopArgs {
    /// Files returned by the existing desktop picker.
    pub paths: Vec<PathBuf>,
    /// Directory used as the gallery source.
    pub gallery: Option<PathBuf>,
}

/// Parses the optional `--gallery DIR` argument and preserves the other paths.
pub fn parse_cli(args: Vec<OsString>) -> DesktopArgs {
    let mut parsed = DesktopArgs {
        paths: Vec::new(),
        gallery: None,
    };
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        if arg == "--" {
            parsed.paths.extend(args.map(PathBuf::from));
            break;
        }
        if arg == "--gallery" {
            if args
                .peek()
                .is_some_and(|next| next != "--gallery" && next != "--")
            {
                parsed.gallery = args.next().map(PathBuf::from);
            }
        } else {
            parsed.paths.push(PathBuf::from(arg));
        }
    }
    parsed
}

#[derive(Default)]
struct GalleryState {
    generation: u64,
    scanning: bool,
    /// Token of the running scan, for the done event of a cancelled one.
    token: u64,
    cache_owned: bool,
    next_id: u64,
    files: BTreeMap<u64, PathBuf>,
    /// The analysis window of the last scan; `None` takes every photo.
    window: Option<ScanWindow>,
    recognizer: Arc<OnceLock<Option<Recognizer>>>,
}

impl GalleryState {
    fn update_files(&mut self, paths: Vec<PathBuf>) {
        let previous: BTreeMap<_, _> = std::mem::take(&mut self.files)
            .into_iter()
            .map(|(id, path)| (path, id))
            .collect();
        for path in paths {
            let id = previous.get(&path).copied().unwrap_or_else(|| {
                self.next_id += 1;
                self.next_id
            });
            self.files.insert(id, path);
        }
    }
}

fn state_lock(state: &Mutex<GalleryState>) -> std::sync::MutexGuard<'_, GalleryState> {
    state.lock().unwrap_or_else(|error| error.into_inner())
}

fn access_facts_for(gallery: Option<&Path>) -> AccessFacts {
    AccessFacts {
        images: gallery.is_some(),
        ..AccessFacts::default()
    }
}

fn list_gallery(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut dirs = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        for entry in fs::read_dir(dir)?.flatten() {
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => continue,
            };
            let path = entry.path();
            if kind.is_dir() && depth < 4 && !excluded_folder(&path) {
                dirs.push((path, depth + 1));
            } else if kind.is_file()
                && path.extension().is_some_and(|ext| {
                    ["jpg", "jpeg", "png"]
                        .iter()
                        .any(|suffix| ext.eq_ignore_ascii_case(suffix))
                })
            {
                files.push(path);
            }
        }
    }
    files.sort_unstable();
    Ok(files)
}

fn excluded_folder(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name.eq_ignore_ascii_case("Screenshots")
            || (name.eq_ignore_ascii_case("dimuli")
                && path
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|parent| parent.eq_ignore_ascii_case("Pictures")))
    })
}

fn base_record(id: u64, path: &Path) -> Option<PhotoRecord> {
    let metadata = path.metadata().ok()?;
    let mtime = metadata.modified().ok()?;
    let taken = match mtime.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_millis()).ok()?,
        Err(error) => -i64::try_from(error.duration().as_millis()).ok()?,
    };
    let mut decoder = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    let size = match decoder.orientation().ok() {
        Some(
            Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH,
        ) => (height, width),
        _ => (width, height),
    };
    let mut identity = path.as_os_str().as_encoded_bytes().to_vec();
    let duration = match mtime.duration_since(UNIX_EPOCH) {
        Ok(value) => value,
        Err(error) => error.duration(),
    };
    identity.extend_from_slice(&duration.as_nanos().to_le_bytes());
    identity.extend_from_slice(&metadata.len().to_le_bytes());
    let stamp = i64::from_ne_bytes(crate::analysis_cache::fnv1a64(&identity).to_ne_bytes());
    Some(PhotoRecord {
        id,
        change_stamp: Some(stamp),
        taken_utc_ms: Some(taken),
        date_exact: true,
        utc_offset_min: Some(0),
        size: Some(size),
        bucket: path
            .parent()
            .and_then(Path::file_name)
            .map(|name| Arc::from(name.to_string_lossy().as_ref())),
        ..PhotoRecord::default()
    })
}

const GALLERY_BATCH_SIZE: usize = 200;
const LOG_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);
/// A slow scan still shows results and progress this often.
const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// Only a process-owned directory directly under the system temp directory can be removed.
fn remove_thumbnail_dir(path: &Path) -> io::Result<()> {
    let name = format!("dimuli-suggest-{}", std::process::id());
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid thumbnail directory"))?;
    if path.file_name().is_none_or(|part| part != name.as_str())
        || parent.canonicalize()? != std::env::temp_dir().canonicalize()?
    {
        return Err(io::Error::other("invalid thumbnail directory"));
    }
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => fs::remove_dir_all(path),
        Ok(_) => Err(io::Error::other("thumbnail path is not a directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn load_desktop_recognizer(directory: &Path) -> Option<Recognizer> {
    let started = std::time::Instant::now();
    match Recognizer::load(&|name| fs::read(directory.join(name))) {
        Ok(model) => {
            log::info!(
                "recognition: ready version={RECOGNITION_VERSION} ms={}",
                started.elapsed().as_millis()
            );
            if let Some(error) = model.scene_load_error() {
                log::error!("recognition: scenes unavailable: {error}");
            }
            Some(model)
        }
        Err(error) => {
            log::error!("recognition: unavailable: {error}");
            None
        }
    }
}

fn desktop_models_dir() -> PathBuf {
    std::env::var_os("DIMULI_MODELS_DIR").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("models"),
        PathBuf::from,
    )
}

/// Calls of the large scene model so far; 0 before the models are loaded.
fn large_runs(state: &Mutex<GalleryState>) -> u64 {
    let recognizer = Arc::clone(&state_lock(state).recognizer);
    recognizer
        .get()
        .and_then(Option::as_ref)
        .map_or(0, Recognizer::large_runs)
}

/// Reads the lens name like the Android scan does; unknown if the file cannot be read.
fn front_camera_of(path: &Path) -> Option<bool> {
    let mut head = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(EXIF_HEAD_BYTES as u64).read_to_end(&mut head))
        .ok()?;
    front_camera(&head)
}

fn thumbnail_record(
    id: u64,
    path: &Path,
    thumbs: &Path,
    state: &Mutex<GalleryState>,
    generation: u64,
) -> Option<PhotoRecord> {
    if state_lock(state).generation != generation {
        return None;
    }
    let Ok(image) = collage_core::decode_image(path) else {
        return Some(PhotoRecord {
            id,
            unreadable: true,
            ..PhotoRecord::default()
        });
    };
    let analysis = analyse_image(&image, state);
    let mut bytes = Vec::new();
    let size = Some((image.width(), image.height()));
    JpegEncoder::new_with_quality(&mut bytes, 85)
        .encode_image(&image.thumbnail(256, 256).to_rgb8())
        .ok()?;
    let mut current = state_lock(state);
    if current.generation != generation {
        return None;
    }
    if !current.cache_owned {
        fs::create_dir(thumbs).ok()?;
        current.cache_owned = true;
    }
    let thumbnail = thumbs.join(format!("t-{id}.jpg"));
    let temp = thumbs.join(format!("t-{id}.tmp"));
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)
        .ok()?;
    write_or_remove(file, &temp, &bytes).ok()?;
    if fs::rename(&temp, &thumbnail).is_err() {
        let _ = fs::remove_file(temp);
        return None;
    }
    Some(PhotoRecord {
        id,
        size,
        analysed: analysis.is_complete(),
        faces: analysis.faces,
        scene: analysis.scene,
        front_camera: front_camera_of(path),
        thumbnail: Some(thumbnail),
        ..PhotoRecord::default()
    })
}

fn analyse_image(image: &image::DynamicImage, state: &Mutex<GalleryState>) -> Analysis {
    let recognizer = Arc::clone(&state_lock(state).recognizer);
    let model = recognizer.get_or_init(|| load_desktop_recognizer(&desktop_models_dir()));
    model.as_ref().map_or_else(Analysis::default, |model| {
        let preview = image
            .resize(512, 512, image::imageops::FilterType::Triangle)
            .to_rgba8();
        let analysis = model.analyse(preview.as_raw(), preview.width(), preview.height());
        if let Some(failure) = model.take_failure() {
            log::error!("recognition: analysis failed: {failure}");
        }
        analysis
    })
}

/// One photo of the background pass: analysis and colours, no thumbnail.
fn older_record(id: u64, path: &Path, state: &Mutex<GalleryState>) -> PhotoRecord {
    let Ok(image) = collage_core::decode_image(path) else {
        return PhotoRecord {
            id,
            unreadable: true,
            ..PhotoRecord::default()
        };
    };
    let analysis = analyse_image(&image, state);
    PhotoRecord {
        id,
        size: Some((image.width(), image.height())),
        analysed: analysis.is_complete(),
        faces: analysis.faces,
        scene: analysis.scene,
        front_camera: front_camera_of(path),
        colors: Some(color_stats(&image.thumbnail(256, 256).to_rgb8())),
        ..PhotoRecord::default()
    }
}

/// Splits `records` (newest first) into the analysis window and the older rest.
fn split_window(
    records: Vec<PhotoRecord>,
    window: Option<ScanWindow>,
) -> (Vec<PhotoRecord>, Vec<PhotoRecord>) {
    let Some(window) = window else {
        return (records, Vec::new());
    };
    let max = usize::try_from(window.max_photos).unwrap_or(usize::MAX);
    let mut inside = Vec::new();
    let mut older = Vec::new();
    for record in records {
        let recent = record
            .taken_utc_ms
            .is_some_and(|taken| taken >= window.since_utc_ms);
        if recent && inside.len() < max {
            inside.push(record);
        } else {
            older.push(record);
        }
    }
    (inside, older)
}

fn sort_newest_first(records: &mut [PhotoRecord]) {
    records.sort_unstable_by_key(|record| std::cmp::Reverse((record.taken_utc_ms, record.id)));
}

/// The background pass: the photos outside the window of the last scan, newest first.
fn run_older(
    state: &Mutex<GalleryState>,
    generation: u64,
    token: u64,
    post: &mut dyn FnMut(PlatformEvent),
    window: ScanWindow,
    known: &[KnownPhoto],
) {
    let current = || state_lock(state).generation == generation;
    let started = std::time::Instant::now();
    let files = state_lock(state).files.clone();
    let mut records: Vec<_> = files
        .iter()
        .filter_map(|(id, path)| base_record(*id, path))
        .collect();
    sort_newest_first(&mut records);
    let (_, older) = split_window(records, Some(window));
    let known: BTreeMap<_, _> = known.iter().map(|photo| (photo.id, photo.stamp)).collect();
    let remaining: Vec<_> = older
        .iter()
        .filter(|record| {
            record.change_stamp.is_none() || record.change_stamp != known.get(&record.id).copied()
        })
        .collect();
    let total = u32::try_from(older.len()).unwrap_or(u32::MAX);
    let mut done = total.saturating_sub(u32::try_from(remaining.len()).unwrap_or(u32::MAX));
    log::info!("scan: backlog start total={total} known={done}");
    let mut photos = Vec::new();
    let mut failed = 0;
    let mut flushed = std::time::Instant::now();
    let mut logged = std::time::Instant::now();
    for (index, record) in remaining.iter().enumerate() {
        if !current() {
            break;
        }
        done = done.saturating_add(1);
        if let Some(path) = files.get(&record.id) {
            let photo = older_record(record.id, path, state);
            failed += usize::from(!photo.analysed);
            photos.push(photo);
        }
        let last = index + 1 == remaining.len();
        if photos.len() == GALLERY_BATCH_SIZE || flushed.elapsed() >= PROGRESS_INTERVAL || last {
            if current() {
                post(PlatformEvent::GalleryBatch(GalleryBatch {
                    kind: BatchKind::Backlog,
                    photos: std::mem::take(&mut photos),
                }));
                post(PlatformEvent::GalleryProgress { token, done, total });
            }
            flushed = std::time::Instant::now();
        }
        if logged.elapsed() >= LOG_INTERVAL {
            log::info!("scan: backlog done={done} of {total} failed={failed}");
            logged = std::time::Instant::now();
        }
    }
    let complete = current();
    log::info!(
        "scan: backlog end complete={complete} done={done} of {total} failed={failed} ms={}",
        started.elapsed().as_millis()
    );
    post(PlatformEvent::GalleryScanDone { token, complete });
}

fn open_photos_event(files: &BTreeMap<u64, PathBuf>, ids: &[u64]) -> PlatformEvent {
    let paths: Vec<_> = ids
        .iter()
        .take(collage_core::MAX_IMAGES)
        .filter_map(|id| files.get(id).cloned())
        .collect();
    if paths.is_empty() {
        PlatformEvent::PickFailed(texts::PICK_FAILED.to_owned())
    } else {
        PlatformEvent::ImagesPicked { paths, failed: 0 }
    }
}

fn run_scan(
    dir: &Path,
    thumbs: &Path,
    state: &Mutex<GalleryState>,
    generation: u64,
    token: u64,
    post: &mut dyn FnMut(PlatformEvent),
    known: &[KnownPhoto],
) -> io::Result<()> {
    let paths = list_gallery(dir)?;
    let files = {
        let mut current = state_lock(state);
        if current.generation != generation {
            drop(current);
            post(PlatformEvent::GalleryScanDone {
                token,
                complete: false,
            });
            return Ok(());
        }
        current.update_files(paths);
        current.files.clone()
    };
    let mut records: Vec<_> = files
        .iter()
        .filter_map(|(id, path)| {
            (state_lock(state).generation == generation)
                .then(|| base_record(*id, path))
                .flatten()
        })
        .collect();
    for batch in records.chunks(GALLERY_BATCH_SIZE) {
        if state_lock(state).generation != generation {
            break;
        }
        post(PlatformEvent::GalleryBatch(GalleryBatch {
            kind: BatchKind::Base,
            photos: batch.to_vec(),
        }));
    }
    let known: BTreeMap<_, _> = known.iter().map(|photo| (photo.id, photo.stamp)).collect();
    let started = std::time::Instant::now();
    let large_runs_before = large_runs(state);
    sort_newest_first(&mut records);
    let window = state_lock(state).window;
    let (records, _) = split_window(records, window);
    let is_known = |record: &PhotoRecord| {
        record.change_stamp.is_some() && record.change_stamp == known.get(&record.id).copied()
    };
    let skipped = records.iter().filter(|record| is_known(record)).count();
    let total = u32::try_from(records.len()).unwrap_or(u32::MAX);
    // Known photos count as finished from the start.
    let mut done = u32::try_from(skipped).unwrap_or(u32::MAX);
    let mut analysed = 0;
    let mut faces_found = 0u64;
    let mut unknown = 0;
    let mut nature_known = 0;
    let mut front = 0;
    if state_lock(state).generation == generation {
        post(PlatformEvent::GalleryProgress { token, done, total });
    }
    let mut photos = Vec::new();
    let mut flushed = std::time::Instant::now();
    let mut remaining = records.iter().filter(|record| !is_known(record)).peekable();
    while let Some(record) = remaining.next() {
        if state_lock(state).generation != generation {
            break;
        }
        done = done.saturating_add(1);
        if let Some(photo) = files
            .get(&record.id)
            .and_then(|path| thumbnail_record(record.id, path, thumbs, state, generation))
        {
            analysed += usize::from(photo.analysed);
            unknown += usize::from(!photo.analysed);
            nature_known += usize::from(photo.scene.is_some());
            front += usize::from(photo.front_camera == Some(true));
            faces_found += photo.faces.map_or(0, |faces| u64::from(faces.count));
            photos.push(photo);
        }
        if photos.len() == GALLERY_BATCH_SIZE
            || flushed.elapsed() >= PROGRESS_INTERVAL
            || remaining.peek().is_none()
        {
            if !photos.is_empty() {
                post(PlatformEvent::GalleryBatch(GalleryBatch {
                    kind: BatchKind::Extra,
                    photos: std::mem::take(&mut photos),
                }));
            }
            post(PlatformEvent::GalleryProgress { token, done, total });
            flushed = std::time::Instant::now();
        }
    }
    let large_runs = large_runs(state).saturating_sub(large_runs_before);
    log::info!(
        "scan: stage2 analysed={analysed} known={skipped} faces_found={faces_found} unknown={unknown} nature_known={nature_known} large_runs={large_runs} front={front} ms={}",
        started.elapsed().as_millis()
    );
    let complete = state_lock(state).generation == generation;
    post(PlatformEvent::GalleryScanDone { token, complete });
    Ok(())
}

/// The event answering a pick request: all paths, even more than allowed (the controller cuts and reports).
fn pick_event(paths: &[PathBuf]) -> PlatformEvent {
    if paths.is_empty() {
        PlatformEvent::PickFailed(texts::NO_IMAGE_ARGUMENTS.to_owned())
    } else {
        PlatformEvent::ImagesPicked {
            paths: paths.to_vec(),
            failed: 0,
        }
    }
}

impl Platform for DesktopPlatform {
    /// Serves the packs from the folder in `DIMULI_PLACE_PACK_DIR`; without it there is no
    /// download.
    #[cfg(not(target_os = "android"))]
    fn place_pack_fetch(&self) -> Option<Fetch> {
        std::env::var_os("DIMULI_PLACE_PACK_DIR")
            .filter(|dir| !dir.is_empty())
            .map(|dir| directory_fetch(dir.into()))
    }

    fn pick_images(&self, _max: usize) {
        post_event(pick_event(&self.paths));
    }

    fn forget_images(&self, _paths: Vec<PathBuf>) {
        // The picked paths are the user's own files: the desktop never deletes or moves them.
    }

    fn close_app(&self) {
        if let Err(error) = slint::quit_event_loop() {
            log::error!("cannot quit the event loop: {error}");
        }
    }

    fn save_to_gallery(&self, jpeg: Vec<u8>) {
        let result = save_in_working_dir(&jpeg).map_err(|error| {
            log::error!("cannot save the collage: {error}");
            texts::SAVE_FAILED.to_owned()
        });
        post_event(PlatformEvent::Saved(result));
    }

    fn share_supported(&self) -> bool {
        false
    }

    fn data_dir(&self) -> Option<PathBuf> {
        config_dir(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        )
    }

    fn restored_after_close(&self) -> bool {
        false
    }

    fn set_collage_open(&self, _open: bool) {}

    fn share(&self, _jpeg: Vec<u8>) {
        post_event(PlatformEvent::Shared(Err(
            texts::SHARE_UNAVAILABLE.to_owned()
        )));
    }

    fn share_saved(&self) {
        self.share(Vec::new());
    }
    fn gallery_access(&self) -> AccessFacts {
        access_facts_for(self.gallery.as_deref())
    }

    fn request_gallery_access(&self) {
        post_event(PlatformEvent::GalleryAccessChanged(self.gallery_access()));
    }

    fn request_location_access(&self) {
        self.request_gallery_access();
    }

    fn open_app_settings(&self) {
        log::info!("the desktop gallery has no system permission settings");
    }

    fn gallery_version(&self) -> Option<String> {
        Some("desktop-v1".to_owned())
    }

    fn scan_gallery(
        &self,
        token: u64,
        _with_location: bool,
        window: ScanWindow,
        known: &[KnownPhoto],
    ) {
        let known = known.to_vec();
        let Some(dir) = self.gallery.clone() else {
            post_event(PlatformEvent::GalleryScanDone {
                token,
                complete: false,
            });
            return;
        };
        let thumbs = self.thumbs.clone();
        let state = self.gallery_state.clone();
        let generation = {
            let mut current = state_lock(&state);
            current.generation += 1;
            current.scanning = true;
            current.token = token;
            current.window = Some(window);
            current.generation
        };
        let spawn = std::thread::Builder::new()
            .name("gallery".into())
            .spawn(move || {
                let mut post = |event| {
                    let mut current = state_lock(&state);
                    if current.generation == generation {
                        if matches!(event, PlatformEvent::GalleryScanDone { .. }) {
                            current.scanning = false;
                        }
                        post_event(event);
                    }
                };
                if let Err(error) =
                    run_scan(&dir, &thumbs, &state, generation, token, &mut post, &known)
                {
                    log::error!("cannot scan the desktop gallery: {error}");
                    post(PlatformEvent::GalleryScanDone {
                        token,
                        complete: false,
                    });
                }
            });
        if let Err(error) = spawn {
            state_lock(&self.gallery_state).scanning = false;
            log::error!("cannot start the desktop gallery scan: {error}");
            post_event(PlatformEvent::GalleryScanDone {
                token,
                complete: false,
            });
        }
    }

    fn analyse_older(
        &self,
        token: u64,
        _with_location: bool,
        window: ScanWindow,
        known: &[KnownPhoto],
    ) {
        let known = known.to_vec();
        let state = self.gallery_state.clone();
        let generation = {
            let mut current = state_lock(&state);
            current.scanning = true;
            current.token = token;
            current.generation
        };
        let spawn = std::thread::Builder::new()
            .name("gallery-older".into())
            .spawn(move || {
                let mut post = |event| {
                    let mut current = state_lock(&state);
                    if current.generation == generation {
                        if matches!(event, PlatformEvent::GalleryScanDone { .. }) {
                            current.scanning = false;
                        }
                        post_event(event);
                    }
                };
                run_older(&state, generation, token, &mut post, window, &known);
            });
        if let Err(error) = spawn {
            state_lock(&self.gallery_state).scanning = false;
            log::error!("cannot start analysing older photos: {error}");
            post_event(PlatformEvent::GalleryScanDone {
                token,
                complete: false,
            });
        }
    }

    /// Desktop photos carry no location, so both passes end at once.
    fn read_locations(&self, token: u64, _window: Option<ScanWindow>, _known: &[KnownPhoto]) {
        post_event(PlatformEvent::GalleryScanDone {
            token,
            complete: true,
        });
    }

    fn prepare_thumbnails(&self, ids: &[u64], _with_location: bool) {
        let (generation, files) = {
            let current = state_lock(&self.gallery_state);
            let files: Vec<_> = ids
                .iter()
                .take(MAX_THUMBNAIL_REQUEST)
                .filter_map(|id| current.files.get(id).map(|path| (*id, path.clone())))
                .collect();
            (current.generation, files)
        };
        let thumbs = self.thumbs.clone();
        let state = self.gallery_state.clone();
        let spawn = std::thread::Builder::new()
            .name("gallery-thumbs".into())
            .spawn(move || {
                let photos = files
                    .iter()
                    .filter_map(|(id, path)| {
                        thumbnail_record(*id, path, &thumbs, &state, generation)
                    })
                    .collect();
                let current = state_lock(&state);
                if current.generation == generation {
                    post_event(PlatformEvent::GalleryBatch(GalleryBatch {
                        kind: BatchKind::Extra,
                        photos,
                    }));
                }
            });
        if let Err(error) = spawn {
            log::error!("cannot start desktop thumbnail preparation: {error}");
        }
    }

    fn load_large_images(&self, token: u64, ids: &[u64], edge: u32) {
        let files = {
            let current = state_lock(&self.gallery_state);
            ids.iter()
                .map(|id| (*id, current.files.get(id).cloned()))
                .collect()
        };
        desktop_large::load(files, self.large.clone(), token, edge);
    }

    fn cancel_large_images(&self) {
        self.large.fetch_add(1, Ordering::SeqCst);
    }

    fn open_photos(&self, ids: &[u64]) {
        post_event(open_photos_event(
            &state_lock(&self.gallery_state).files,
            ids,
        ));
    }

    fn cancel_gallery_scan(&self) {
        let mut current = state_lock(&self.gallery_state);
        current.generation += 1;
        if std::mem::take(&mut current.scanning) {
            post_event(PlatformEvent::GalleryScanDone {
                token: current.token,
                complete: false,
            });
        }
        if current.cache_owned {
            match remove_thumbnail_dir(&self.thumbs) {
                Ok(()) => current.cache_owned = false,
                Err(error) => log::error!("cannot clear desktop thumbnails: {error}"),
            }
        }
    }

    fn local_utc_offset_min(&self) -> i16 {
        // Desktop gallery dates are treated as UTC.
        0
    }
}

/// `$XDG_CONFIG_HOME/dimuli`, else `$HOME/.config/dimuli`. Relative or empty values are ignored, as the
/// XDG specification requires, so the settings never end up in the working directory.
fn config_dir(xdg_config_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute =
        |value: Option<OsString>| value.map(PathBuf::from).filter(|path| path.is_absolute());
    absolute(xdg_config_home)
        .or_else(|| absolute(home).map(|home| home.join(".config")))
        .map(|base| base.join("dimuli"))
}

/// Writes `jpeg` as `dimuli-<unix seconds>.jpg` into the working directory and logs the full path.
fn save_in_working_dir(jpeg: &[u8]) -> io::Result<()> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let path = write_unique(Path::new("."), seconds, jpeg)?;
    let shown = path.canonicalize().unwrap_or(path);
    log::info!("saved the collage to {}", shown.display());
    Ok(())
}

/// Writes `data` to `dimuli-<seconds>.jpg` in `dir`; if that exists, to `dimuli-<seconds>-1.jpg`, `-2`, ….
/// Runs in the UI thread: acceptable on the desktop (Android saves through Kotlin later).
/// Never overwrites: the file is created with `create_new`, so a race with another writer also just moves on.
fn write_unique(dir: &Path, seconds: u64, data: &[u8]) -> io::Result<PathBuf> {
    for attempt in 0..=MAX_NAME_ATTEMPTS {
        let name = if attempt == 0 {
            format!("dimuli-{seconds}.jpg")
        } else {
            format!("dimuli-{seconds}-{attempt}.jpg")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => {
                write_or_remove(file, &path, data)?;
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free file name",
    ))
}

/// Writes `data` and flushes; on failure removes the partially written file at `path` (logging a failed
/// removal) so no truncated JPEG looks like a valid save. The writer is dropped (closed) before removing.
fn write_or_remove<W: Write>(mut writer: W, path: &Path, data: &[u8]) -> io::Result<()> {
    let result = writer.write_all(data).and_then(|()| writer.flush());
    drop(writer);
    if result.is_err()
        && let Err(remove_error) = std::fs::remove_file(path)
    {
        log::error!(
            "cannot remove partial file {}: {remove_error}",
            path.display()
        );
    }
    result
}

/// How many numbered alternatives are tried before giving up.
const MAX_NAME_ATTEMPTS: u32 = 1000;

#[cfg(test)]
mod tests {
    use super::*;

    fn state_without_recognition() -> Mutex<GalleryState> {
        Mutex::new(GalleryState {
            recognizer: Arc::new(OnceLock::from(None)),
            ..GalleryState::default()
        })
    }

    fn paths(count: usize) -> Vec<PathBuf> {
        (0..count)
            .map(|i| PathBuf::from(format!("{i}.jpg")))
            .collect()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dimuli-desktop-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_cli_splits_gallery_from_image_paths() {
        let args = parse_cli(
            ["a.jpg", "--gallery", "dir", "b.png"]
                .into_iter()
                .map(OsString::from)
                .collect(),
        );
        assert_eq!(args.paths, [PathBuf::from("a.jpg"), PathBuf::from("b.png")]);
        assert_eq!(args.gallery, Some(PathBuf::from("dir")));
        let missing = parse_cli(["--gallery"].into_iter().map(OsString::from).collect());
        assert!(missing.gallery.is_none() && missing.paths.is_empty());
    }

    #[test]
    fn list_gallery_is_sorted_and_filtered() -> io::Result<()> {
        let root = temp_dir("gallery-filter");
        for name in [
            "DCIM/Camera/z.jpg",
            "DCIM/Camera/a.PNG",
            "Pictures/Screenshots/s.png",
            "Pictures/dimuli/e.jpg",
            "notes.txt",
        ] {
            let path = root.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, [])?;
        }
        assert_eq!(
            list_gallery(&root)?,
            [
                root.join("DCIM/Camera/a.PNG"),
                root.join("DCIM/Camera/z.jpg")
            ]
        );
        fs::remove_dir_all(root)
    }

    #[test]
    fn run_scan_posts_base_then_extra_then_done() -> Result<(), Box<dyn std::error::Error>> {
        let root = temp_dir("gallery-scan");
        for i in 1..=3 {
            let path = root.join(format!("{i}.png"));
            image::RgbImage::new(480, 320).save(&path)?;
            fs::File::open(path)?
                .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1000))?;
        }
        let cache = root.join("cache");
        let state = state_without_recognition();
        let mut events = Vec::new();
        run_scan(
            &root,
            &cache,
            &state,
            0,
            7,
            &mut |event| events.push(event),
            &[],
        )?;
        let [
            PlatformEvent::GalleryBatch(base),
            PlatformEvent::GalleryProgress {
                done: 0, total: 3, ..
            },
            PlatformEvent::GalleryBatch(extra),
            PlatformEvent::GalleryProgress {
                done: 3, total: 3, ..
            },
            PlatformEvent::GalleryScanDone {
                token: 7,
                complete: true,
            },
        ] = events.as_slice()
        else {
            return Err("expected base, extra and done".into());
        };
        assert_eq!(base.kind, BatchKind::Base);
        assert_eq!(extra.kind, BatchKind::Extra);
        assert_eq!(base.photos.len(), 3);
        assert_eq!(extra.photos.len(), 3);
        assert!(base.photos.iter().all(|p| p.taken_utc_ms == Some(1_000_000)
            && p.date_exact
            && p.size == Some((480, 320))));
        for record in &extra.photos {
            let path = record.thumbnail.as_deref().ok_or("missing thumbnail")?;
            assert_eq!(image::image_dimensions(path)?, (256, 171));
        }
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn desktop_scan_without_models_keeps_faces_unknown() -> io::Result<()> {
        let root = temp_dir("gallery-no-models");
        image::RgbImage::new(48, 32)
            .save(root.join("a.png"))
            .map_err(io::Error::other)?;
        let state = Mutex::new(GalleryState {
            recognizer: Arc::new(OnceLock::from(load_desktop_recognizer(
                &root.join("missing"),
            ))),
            ..GalleryState::default()
        });
        let mut events = Vec::new();
        run_scan(
            &root,
            &root.join("cache"),
            &state,
            0,
            1,
            &mut |event| events.push(event),
            &[],
        )?;
        assert!(events.iter().any(|event| matches!(
            event,
            PlatformEvent::GalleryBatch(batch)
                if batch.kind == BatchKind::Extra && batch.photos.len() == 1
                    && batch.photos.iter().all(|photo| photo.faces.is_none() && !photo.analysed)
        )));
        fs::remove_dir_all(root)
    }

    fn progress_of(events: &[PlatformEvent]) -> Vec<(u32, u32)> {
        events
            .iter()
            .filter_map(|event| match event {
                PlatformEvent::GalleryProgress { done, total, .. } => Some((*done, *total)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn desktop_scan_reports_progress_and_counts_known_photos_as_done() -> io::Result<()> {
        let root = temp_dir("gallery-progress");
        let gallery = root.join("gallery");
        fs::create_dir(&gallery)?;
        for name in ["a.png", "b.png", "c.png"] {
            image::RgbImage::new(48, 32)
                .save(gallery.join(name))
                .map_err(io::Error::other)?;
        }
        let state = state_without_recognition();
        let mut events = Vec::new();
        let cache = root.join("cache");
        run_scan(&gallery, &cache, &state, 0, 1, &mut |e| events.push(e), &[])?;
        let progress = progress_of(&events);
        assert_eq!(progress.first(), Some(&(0, 3)));
        assert_eq!(progress.last(), Some(&(3, 3)));
        assert!(progress.is_sorted());
        let known: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                PlatformEvent::GalleryBatch(batch) if batch.kind == BatchKind::Base => {
                    Some(&batch.photos)
                }
                _ => None,
            })
            .flatten()
            .take(2)
            .filter_map(|p| p.change_stamp.map(|stamp| KnownPhoto { id: p.id, stamp }))
            .collect();
        events.clear();
        run_scan(
            &gallery,
            &cache,
            &state,
            0,
            2,
            &mut |e| events.push(e),
            &known,
        )?;
        let progress = progress_of(&events);
        assert_eq!(progress.first(), Some(&(2, 3)));
        assert_eq!(progress.last(), Some(&(3, 3)));
        fs::remove_dir_all(root)
    }

    #[test]
    fn desktop_photo_is_analysed_only_with_faces_and_scene() -> io::Result<()> {
        let root = temp_dir("gallery-scene");
        let gallery = root.join("gallery");
        fs::create_dir(&gallery)?;
        image::RgbImage::new(48, 32)
            .save(gallery.join("a.png"))
            .map_err(io::Error::other)?;
        // A models folder without the scene files: only faces can be recognised.
        let faces_only = root.join("faces-only");
        fs::create_dir(&faces_only)?;
        for name in ["manifest.tsv", "yunet.onnx"] {
            fs::copy(desktop_models_dir().join(name), faces_only.join(name))?;
        }
        for (models, complete) in [(desktop_models_dir(), true), (faces_only, false)] {
            let state = Mutex::new(GalleryState {
                recognizer: Arc::new(OnceLock::from(load_desktop_recognizer(&models))),
                ..GalleryState::default()
            });
            let mut events = Vec::new();
            run_scan(
                &gallery,
                &root.join(if complete {
                    "cache-full"
                } else {
                    "cache-faces"
                }),
                &state,
                0,
                1,
                &mut |event| events.push(event),
                &[],
            )?;
            assert!(events.iter().any(|event| matches!(
                event,
                PlatformEvent::GalleryBatch(batch)
                    if batch.kind == BatchKind::Extra && batch.photos.len() == 1
                        && batch.photos.iter().all(|photo| photo.faces.is_some()
                            && photo.scene.is_some() == complete
                            && photo.analysed == complete)
            )));
        }
        fs::remove_dir_all(root)
    }

    #[test]
    fn desktop_scan_takes_the_window_and_the_background_pass_the_rest()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = temp_dir("gallery-older");
        let gallery = root.join("gallery");
        fs::create_dir(&gallery)?;
        for (name, time) in [("a.png", 10), ("b.png", 30), ("c.png", 20)] {
            let path = gallery.join(name);
            image::RgbImage::new(48, 32).save(&path)?;
            fs::File::open(path)?
                .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(time))?;
        }
        fs::write(gallery.join("broken.png"), b"not an image")?;
        let window = ScanWindow {
            since_utc_ms: 25_000,
            max_photos: 3000,
        };
        let state = state_without_recognition();
        state_lock(&state).window = Some(window);
        let mut events = Vec::new();
        run_scan(
            &gallery,
            &root.join("cache"),
            &state,
            0,
            1,
            &mut |e| events.push(e),
            &[],
        )?;
        assert_eq!(progress_of(&events).last(), Some(&(1, 1)));
        events.clear();
        run_older(&state, 0, 2, &mut |e| events.push(e), window, &[]);
        let photos: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                PlatformEvent::GalleryBatch(batch) if batch.kind == BatchKind::Backlog => {
                    Some(&batch.photos)
                }
                _ => None,
            })
            .flatten()
            .collect();
        // broken.png has no readable header, so it is no gallery photo at all.
        // Newest first: c.png (id 4) before a.png (id 1).
        assert_eq!(photos.iter().map(|p| p.id).collect::<Vec<_>>(), [4, 1]);
        assert!(
            photos
                .iter()
                .all(|p| p.colors.is_some() && p.thumbnail.is_none())
        );
        assert_eq!(progress_of(&events).last(), Some(&(2, 2)));
        assert_eq!(
            events.last(),
            Some(&PlatformEvent::GalleryScanDone {
                token: 2,
                complete: true
            })
        );
        Ok(fs::remove_dir_all(root)?)
    }

    #[test]
    fn desktop_extra_batches_start_with_the_newest_photo() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = temp_dir("gallery-newest");
        for (name, time) in [("a.png", 1), ("b.png", 3), ("c.png", 2)] {
            let path = root.join(name);
            image::RgbImage::new(48, 32).save(&path)?;
            fs::File::open(path)?
                .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(time))?;
        }
        let state = state_without_recognition();
        let mut events = Vec::new();
        run_scan(
            &root,
            &root.join("cache"),
            &state,
            0,
            1,
            &mut |event| events.push(event),
            &[],
        )?;
        let extras: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                PlatformEvent::GalleryBatch(batch) if batch.kind == BatchKind::Extra => {
                    Some(&batch.photos)
                }
                _ => None,
            })
            .flatten()
            .map(|photo| photo.id)
            .collect();
        assert_eq!(extras, [2, 3, 1]);
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn desktop_rescan_skips_known_photos() -> Result<(), Box<dyn std::error::Error>> {
        let root = temp_dir("gallery-rescan");
        let gallery = root.join("gallery");
        fs::create_dir(&gallery)?;
        let first = gallery.join("a.png");
        let second = gallery.join("b.png");
        image::RgbImage::new(48, 32).save(&first)?;
        image::RgbImage::new(48, 32).save(&second)?;
        let cache = root.join("cache");
        let state = state_without_recognition();
        let mut events = Vec::new();
        run_scan(
            &gallery,
            &cache,
            &state,
            0,
            1,
            &mut |event| events.push(event),
            &[],
        )?;
        let known: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                PlatformEvent::GalleryBatch(batch) if batch.kind == BatchKind::Base => {
                    Some(&batch.photos)
                }
                _ => None,
            })
            .flatten()
            .filter_map(|p| p.change_stamp.map(|stamp| KnownPhoto { id: p.id, stamp }))
            .collect();
        assert_eq!(known.len(), 2);
        events.clear();
        image::RgbImage::new(64, 32).save(&second)?;
        run_scan(
            &gallery,
            &cache,
            &state,
            0,
            2,
            &mut |event| events.push(event),
            &known,
        )?;
        let extra: usize = events
            .iter()
            .filter_map(|event| match event {
                PlatformEvent::GalleryBatch(batch) if batch.kind == BatchKind::Extra => {
                    Some(batch.photos.len())
                }
                _ => None,
            })
            .sum();
        assert_eq!(extra, 1);
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn run_scan_checks_cancellation_after_base_batches() -> Result<(), Box<dyn std::error::Error>> {
        let root = temp_dir("gallery-cancel");
        image::RgbImage::new(48, 32).save(root.join("a.png"))?;
        let cache = root.join("cache");
        let state = state_without_recognition();
        let mut events = Vec::new();
        run_scan(
            &root,
            &cache,
            &state,
            0,
            7,
            &mut |event| {
                if matches!(event, PlatformEvent::GalleryBatch(_)) {
                    state.lock().unwrap_or_else(|e| e.into_inner()).generation += 1;
                }
                events.push(event);
            },
            &[],
        )?;
        assert!(matches!(
            events.as_slice(),
            [
                PlatformEvent::GalleryBatch(_),
                PlatformEvent::GalleryScanDone {
                    token: 7,
                    complete: false
                }
            ]
        ));
        assert!(!cache.exists());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn access_is_granted_only_with_a_gallery() {
        assert!(access_facts_for(Some(Path::new("gallery"))).images);
        assert_eq!(access_facts_for(None), AccessFacts::default());
    }

    #[test]
    fn open_photos_maps_ids_in_the_order_requested() {
        let files = BTreeMap::from([(1, PathBuf::from("a.jpg")), (2, PathBuf::from("b.jpg"))]);
        assert_eq!(
            open_photos_event(&files, &[2, 7, 1]),
            PlatformEvent::ImagesPicked {
                paths: vec![PathBuf::from("b.jpg"), PathBuf::from("a.jpg")],
                failed: 0,
            }
        );
        assert!(matches!(
            open_photos_event(&files, &[7]),
            PlatformEvent::PickFailed(_)
        ));
    }

    #[test]
    fn rescan_does_not_reassign_ids_of_removed_files() {
        let mut state = GalleryState::default();
        state.update_files(vec![PathBuf::from("b.jpg"), PathBuf::from("c.jpg")]);
        state.update_files(vec![PathBuf::from("a.jpg"), PathBuf::from("c.jpg")]);
        assert_eq!(
            state.files,
            BTreeMap::from([(2, PathBuf::from("c.jpg")), (3, PathBuf::from("a.jpg"))])
        );
    }

    #[test]
    fn prepares_only_the_requested_thumbnail() -> Result<(), Box<dyn std::error::Error>> {
        let root = temp_dir("gallery-priority");
        let source = root.join("original.png");
        image::RgbImage::new(320, 480).save(&source)?;
        let cache = root.join("thumbs");
        let state = state_without_recognition();
        let record = thumbnail_record(3, &source, &cache, &state, 0).ok_or("missing thumbnail")?;
        assert_eq!(record.thumbnail, Some(cache.join("t-3.jpg")));
        assert_eq!(fs::read_dir(&cache)?.count(), 1);
        assert_eq!(image::image_dimensions(cache.join("t-3.jpg"))?, (171, 256));
        assert!(source.is_file());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn cache_cleanup_leaves_siblings_and_non_temp_paths_alone() -> io::Result<()> {
        let name = format!("dimuli-suggest-{}", std::process::id());
        let owned = std::env::temp_dir().join(&name);
        let sibling = temp_dir("gallery-cache-sibling");
        let nested = sibling.join(name);
        fs::create_dir(&owned)?;
        fs::create_dir(&nested)?;
        fs::write(owned.join("t-1.jpg"), b"thumbnail")?;
        assert!(remove_thumbnail_dir(&nested).is_err());
        remove_thumbnail_dir(&owned)?;
        assert!(!owned.exists());
        assert!(nested.is_dir());
        fs::remove_dir_all(sibling)
    }
    #[test]
    fn saving_uses_timestamp_name_and_never_overwrites() {
        let dir = temp_dir("save");
        let first = write_unique(&dir, 42, b"one").unwrap();
        let second = write_unique(&dir, 42, b"two").unwrap();
        let third = write_unique(&dir, 42, b"three").unwrap();
        assert_eq!(first.file_name().unwrap(), "dimuli-42.jpg");
        assert_eq!(second.file_name().unwrap(), "dimuli-42-1.jpg");
        assert_eq!(third.file_name().unwrap(), "dimuli-42-2.jpg");
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A writer that accepts a few bytes and then fails, like a full disk.
    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("disk full"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn failed_write_removes_the_partial_file() {
        let dir = temp_dir("partial");
        let path = dir.join("partial.jpg");
        std::fs::write(&path, b"par").unwrap();
        assert!(write_or_remove(FailingWriter, &path, b"data").is_err());
        assert!(!path.exists());
        // Removing a file that is already gone only logs.
        assert!(write_or_remove(FailingWriter, &path, b"data").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_into_a_missing_directory_fails() {
        let dir = temp_dir("missing").join("nope");
        assert!(write_unique(&dir, 1, b"x").is_err());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn pick_returns_all_given_paths() {
        assert_eq!(
            pick_event(&paths(2)),
            PlatformEvent::ImagesPicked {
                paths: paths(2),
                failed: 0
            }
        );
        // More than allowed: cutting and telling the user is the controller's job.
        assert_eq!(
            pick_event(&paths(12)),
            PlatformEvent::ImagesPicked {
                paths: paths(12),
                failed: 0
            }
        );
    }

    #[test]
    fn config_dir_prefers_xdg_then_home_and_ignores_relative_paths() {
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            config_dir(os("/x/cfg"), os("/home/u")),
            Some(PathBuf::from("/x/cfg/dimuli"))
        );
        assert_eq!(
            config_dir(None, os("/home/u")),
            Some(PathBuf::from("/home/u/.config/dimuli"))
        );
        assert_eq!(
            config_dir(os(""), os("/home/u")),
            Some(PathBuf::from("/home/u/.config/dimuli"))
        );
        assert_eq!(
            config_dir(os("rel"), os("/home/u")),
            Some(PathBuf::from("/home/u/.config/dimuli"))
        );
        assert_eq!(config_dir(None, None), None);
        assert_eq!(config_dir(None, os("home")), None);
    }

    #[test]
    fn pick_without_arguments_explains_what_to_do() {
        assert!(matches!(
            pick_event(&[]),
            PlatformEvent::PickFailed(message) if message.contains("cargo run")
        ));
    }
}
