//! Pure gallery access and batch state for the suggestion engine.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use collage_core::suggest::{
    ColorStats, Date, PhotoInfo, SuggestParams, Suggestion, color_stats, fill_start, local_day,
    pick_for_start, suggest_with_place_names,
};
use collage_core::{
    AspectRatio, Collage, CoreError, ImageId, ImageMeta, ImageSource, Style, decode_image,
    render_preview, templates_for,
};
use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::analysis_cache::AnalysisCache;
use crate::place_data::Lookup;
use crate::platform::{AccessFacts, BatchKind, GalleryBatch, ScanWindow};

pub(crate) const ANALYSIS_DAYS: i64 = 730;
pub(crate) const ANALYSIS_MAX_PHOTOS: u32 = 3000;
pub(crate) const SUGGEST_DEBOUNCE_MS: u64 = 300;
pub(crate) const PREVIEW_LONG_EDGE: u32 = 360;
pub(crate) const MAX_PREVIEWS: usize = 60;
pub(crate) const MAX_GALLERY_PHOTOS: usize = 100_000;
pub(crate) const ANALYZE_BATCH: usize = 64;
const MAX_CARD_KEYS: usize = 4096;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GalleryAccess {
    #[default]
    Unknown,
    Granted,
    Partial,
    Denied,
    DeniedPermanently,
}

impl GalleryAccess {
    pub(crate) fn readable(self) -> bool {
        matches!(self, Self::Granted | Self::Partial)
    }
}

/// The grant is always derived from live platform facts. Only the prior request is persisted.
pub(crate) fn classify_access(facts: AccessFacts, asked_before: bool) -> GalleryAccess {
    if facts.images {
        GalleryAccess::Granted
    } else if facts.selected {
        GalleryAccess::Partial
    } else if facts.rationale {
        GalleryAccess::Denied
    } else if asked_before {
        GalleryAccess::DeniedPermanently
    } else {
        GalleryAccess::Unknown
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GalleryCommand {
    RequestPhotos,
    RequestLocation,
    OpenAppSettings,
    Scan {
        token: u64,
        with_location: bool,
    },
    ReadLocations {
        token: u64,
    },
    /// Reads the places of all photos that have no stored answer, after the analysis window.
    ReadOlderLocations {
        token: u64,
    },
    PrepareThumbnails {
        ids: Vec<u64>,
    },
    OpenPhotos {
        ids: Vec<u64>,
    },
    CancelScan,
    /// Analyses the photos outside the window in the background, after everything else.
    AnalyseOlder {
        token: u64,
        with_location: bool,
    },
    /// Store the changed results, as far as [`StoredRights`] allow it when the command runs.
    SaveStored {
        analysis: bool,
        locations: bool,
    },
    /// Remove the stored results that are not allowed to exist; at least one flag is set.
    DeleteStored {
        analysis: bool,
        locations: bool,
    },
}

/// What may be stored on the device right now. Deleting, and later loading and saving, follow this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StoredRights {
    pub(crate) analysis: bool,
    /// Never set without `analysis`.
    pub(crate) locations: bool,
}

pub(crate) fn analysis_window(now_ms: i64) -> ScanWindow {
    ScanWindow {
        since_utc_ms: now_ms.saturating_sub(ANALYSIS_DAYS * 86_400_000),
        max_photos: ANALYSIS_MAX_PHOTOS,
    }
}

pub(crate) fn today_from(now_ms: i64, offset_min: i16) -> Date {
    Date::from_days(local_day(now_ms, offset_min))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Permission {
    Photos,
    Location,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanKind {
    Scan {
        with_location: bool,
    },
    Locations,
    /// The background pass over the places outside the window: no progress line and no held cards.
    OlderLocations,
    /// The background analysis of the photos outside the window.
    Backlog {
        with_location: bool,
    },
}

pub(crate) struct SuggestJob {
    pub(crate) seq: u64,
    pub(crate) photos: Arc<[PhotoInfo]>,
    pub(crate) today: Date,
    pub(crate) params: SuggestParams,
    pub(crate) place_packs: Option<PathBuf>,
}

pub(crate) struct SuggestResult {
    pub(crate) seq: u64,
    pub(crate) suggestions: Vec<Suggestion>,
    pub(crate) start: Vec<usize>,
}

/// Computes the suggestions. A panic becomes an empty result with the same seq, so the in-flight flag always
/// ends; the data is not marked dirty again, so the panic cannot cause a reschedule loop.
pub(crate) fn run_suggest(job: SuggestJob) -> SuggestResult {
    let seq = job.seq;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compute_suggestions(&job)))
        .unwrap_or_else(|_| {
            log::error!("gallery suggestions panicked");
            SuggestResult {
                seq,
                suggestions: Vec::new(),
                start: Vec::new(),
            }
        })
}

fn compute_suggestions(job: &SuggestJob) -> SuggestResult {
    let mut lookup = Lookup::new(job.place_packs.as_deref());
    let suggestions = suggest_with_place_names(&job.photos, job.today, &job.params, |groups| {
        lookup.names_of(groups)
    });
    let start = pick_for_start(&suggestions, &job.params);
    SuggestResult {
        seq: job.seq,
        suggestions,
        start,
    }
}

pub(crate) struct AnalyzeJob {
    pub(crate) seq: u64,
    pub(crate) items: Vec<(u64, PathBuf)>,
}

pub(crate) struct AnalyzeResult {
    pub(crate) seq: u64,
    pub(crate) colors: Vec<(u64, ColorStats)>,
    pub(crate) failed: Vec<u64>,
}

/// Measures the colours of the thumbnails; decoding keeps the limits of `decode_image`. A panic marks all
/// thumbnails of the job as failed (never retried), so the in-flight flag always ends.
pub(crate) fn run_analyze(job: AnalyzeJob) -> AnalyzeResult {
    let seq = job.seq;
    let ids: Vec<u64> = job.items.iter().map(|(id, _)| *id).collect();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| measure_colors(job))).unwrap_or_else(
        |_| {
            log::error!("gallery analysis panicked");
            AnalyzeResult {
                seq,
                colors: Vec::new(),
                failed: ids,
            }
        },
    )
}

fn measure_colors(job: AnalyzeJob) -> AnalyzeResult {
    let mut colors = Vec::with_capacity(job.items.len());
    let mut failed = Vec::new();
    for (id, path) in job.items {
        match decode_image(&path) {
            Ok(image) => colors.push((id, color_stats(&image.to_rgb8()))),
            Err(_) => failed.push(id),
        }
    }
    AnalyzeResult {
        seq: job.seq,
        colors,
        failed,
    }
}

/// One mini preview to render: the suggestion's photos with their thumbnails and the editor's look.
pub(crate) struct PreviewJob {
    pub(crate) seq: u64,
    /// The suggestion's photo ids; also the key of the finished preview.
    pub(crate) ids: Vec<u64>,
    pub(crate) sources: Vec<(u64, PathBuf)>,
    pub(crate) aspect: AspectRatio,
    pub(crate) style: Style,
    pub(crate) long_edge: u32,
}

pub(crate) struct PreviewResult {
    pub(crate) seq: u64,
    pub(crate) ids: Vec<u64>,
    pub(crate) pixels: Result<SharedPixelBuffer<Rgba8Pixel>, CoreError>,
}

/// Builds the collage of a mini preview exactly like `finish_loading` builds the editor's first collage:
/// first template for the image count, then the user's aspect and style.
pub(crate) fn preview_collage(
    metas: &[ImageMeta],
    aspect: AspectRatio,
    style: Style,
) -> Result<Collage, CoreError> {
    let templates = templates_for(metas.len());
    let template = templates.first().ok_or(CoreError::NoImages)?;
    let mut collage = Collage::new(metas, template)?;
    collage.set_aspect(aspect);
    collage.set_style(style);
    Ok(collage)
}

fn render_preview_pixels(job: &PreviewJob) -> Result<SharedPixelBuffer<Rgba8Pixel>, CoreError> {
    let mut metas = Vec::with_capacity(job.sources.len());
    let mut sources = Vec::with_capacity(job.sources.len());
    for (index, (_, path)) in job.sources.iter().enumerate() {
        let (width, height) =
            image::image_dimensions(path).map_err(|error| CoreError::ImageDecode {
                path: path.clone(),
                reason: error.to_string(),
            })?;
        let id = ImageId(u32::try_from(index).map_err(|_| CoreError::TooManyImages(index))?);
        metas.push(ImageMeta::new(id, width, height)?);
        sources.push(ImageSource {
            id,
            path: path.clone(),
        });
    }
    let collage = preview_collage(&metas, job.aspect, job.style)?;
    let rendered = render_preview(&collage, &sources, job.long_edge)?;
    let (width, height) = rendered.dimensions();
    Ok(SharedPixelBuffer::clone_from_slice(
        rendered.as_raw(),
        width,
        height,
    ))
}

/// Renders one mini preview from the thumbnails with the export composition. A panic becomes an error, so
/// the in-flight flag always ends. The pixel buffer is `Send`; the `slint::Image` is made in the UI thread.
pub(crate) fn run_preview(job: PreviewJob) -> PreviewResult {
    let pixels =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render_preview_pixels(&job)))
            .unwrap_or_else(|_| Err(CoreError::Encode("preview panicked".to_owned())));
    PreviewResult {
        seq: job.seq,
        ids: job.ids,
        pixels,
    }
}

/// Keys survive suggestion-list replacement, so a touch already in progress opens the original photos.
/// Older inactive entries can be evicted, but a number is never reused.
#[derive(Debug, Default)]
pub(crate) struct CardKeys {
    last: i32,
    by_key: BTreeMap<i32, Vec<u64>>,
    by_photos: BTreeMap<Vec<u64>, i32>,
}

impl CardKeys {
    pub(crate) fn key(&self, ids: &[u64]) -> Option<i32> {
        self.by_photos.get(ids).copied()
    }

    pub(crate) fn photos(&self, key: i32) -> Option<&[u64]> {
        self.by_key.get(&key).map(Vec::as_slice)
    }

    fn remove(&mut self, key: i32) {
        if let Some(ids) = self.by_key.remove(&key) {
            self.by_photos.remove(&ids);
        }
    }

    fn refresh(&mut self, start: &[Suggestion], candidates: &[Suggestion]) {
        let active: BTreeSet<&[u64]> = start
            .iter()
            .chain(candidates)
            .map(|item| item.photos.as_slice())
            .collect();
        for item in start.iter().chain(candidates) {
            if self.by_photos.contains_key(&item.photos) {
                continue;
            }
            if self.by_key.len() >= MAX_CARD_KEYS {
                let Some(old) = self
                    .by_key
                    .iter()
                    .find(|(_, ids)| !active.contains(ids.as_slice()))
                    .map(|(key, _)| *key)
                else {
                    continue;
                };
                self.remove(old);
            }
            let Some(key) = self.last.checked_add(1) else {
                break;
            };
            self.last = key;
            self.by_key.insert(key, item.photos.clone());
            self.by_photos.insert(item.photos.clone(), key);
        }
    }

    fn clear_retired(&mut self, start: &[Suggestion], candidates: &[Suggestion]) {
        let active: BTreeSet<&[u64]> = start
            .iter()
            .chain(candidates)
            .map(|item| item.photos.as_slice())
            .collect();
        let old: Vec<_> = self
            .by_key
            .iter()
            .filter(|(_, ids)| !active.contains(ids.as_slice()))
            .map(|(key, _)| *key)
            .collect();
        for key in old {
            self.remove(key);
        }
    }

    pub(crate) fn purge_missing(&mut self, photos: &BTreeMap<u64, PhotoInfo>) {
        let old: Vec<_> = self
            .by_key
            .iter()
            .filter(|(_, ids)| ids.iter().any(|id| !photos.contains_key(id)))
            .map(|(key, _)| *key)
            .collect();
        for key in old {
            self.remove(key);
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct GalleryState {
    pub(crate) access: GalleryAccess,
    pub(crate) facts: AccessFacts,
    pub(crate) photos: BTreeMap<u64, PhotoInfo>,
    pub(crate) cache: AnalysisCache,
    pub(crate) stamps: BTreeMap<u64, i64>,
    pub(crate) seen: BTreeSet<u64>,
    pub(crate) thumbnails: BTreeMap<u64, PathBuf>,
    pub(crate) scanning: bool,
    pub(crate) scan_complete: bool,
    pub(crate) locations_read: bool,
    /// The places of all photos were read since the last full scan started.
    pub(crate) older_read: bool,
    /// The running background pass brought coordinates the suggestions have not seen yet.
    pub(crate) older_found: bool,
    /// The photos outside the window were analysed since the last full scan started.
    pub(crate) backlog_read: bool,
    /// The background analysis brought results the suggestions have not seen yet.
    pub(crate) backlog_found: bool,
    pub(crate) pending: Option<ScanKind>,
    /// Token of the scan pass the app waits for; a done event with another token is stale.
    pub(crate) scan_token: u64,
    /// A readable access report arrived while the current scan ran (the platform may have cancelled it
    /// meanwhile). If that scan then ends incomplete it is started once more.
    pub(crate) resume_seen: bool,
    /// Finished and total photos of the running pass; `None` while the total is unknown.
    pub(crate) progress: Option<(u32, u32)>,
    pub(crate) awaiting_photo_answer: bool,
    pub(crate) suggestions: Vec<Suggestion>,
    pub(crate) start_cards: Vec<Suggestion>,
    pub(crate) card_keys: CardKeys,
    /// A started scan can still hold the cards while the final thumbnails are analysed.
    pub(crate) holding_start: bool,
    pub(crate) suggest_seq: u64,
    pub(crate) suggest_in_flight: bool,
    pub(crate) dirty: bool,
    pub(crate) analyze_in_flight: bool,
    pub(crate) analyze_seq: u64,
    pub(crate) colors_failed: BTreeSet<u64>,
    /// Finished mini previews, keyed by the suggestion's photo ids; at most [`MAX_PREVIEWS`].
    pub(crate) previews: BTreeMap<Vec<u64>, SharedPixelBuffer<Rgba8Pixel>>,
    pub(crate) preview_seq: u64,
    pub(crate) preview_in_flight: bool,
    /// Aspect and style the previews were rendered with; a change discards them.
    pub(crate) preview_stamp: Option<(AspectRatio, Style)>,
    /// Thumbnails already requested from the platform for a preview (asked once).
    pub(crate) requested_thumbs: BTreeSet<u64>,
    /// Previews that failed; never retried until the gallery or the look changes.
    pub(crate) preview_failed: BTreeSet<Vec<u64>>,
    location_allowed: bool,
}

impl GalleryState {
    pub(crate) fn reading_older_places(&self) -> bool {
        self.pending == Some(ScanKind::OlderLocations)
    }

    pub(crate) fn analysing_older(&self) -> bool {
        matches!(self.pending, Some(ScanKind::Backlog { .. }))
    }

    pub(crate) fn hold_start(&self) -> bool {
        self.scanning
            // Only after the free pick that follows the window scan; before, the rule below applies.
            || (!self.holding_start && self.analysing_older())
            || (self.holding_start
                && (self.analyze_in_flight
                    || self.dirty
                    || self.photos.values().any(|photo| {
                        photo.colors.is_none()
                            && self.thumbnails.contains_key(&photo.id)
                            && !self.colors_failed.contains(&photo.id)
                    })))
    }

    pub(crate) fn refresh_card_keys(&mut self) {
        self.card_keys.refresh(&self.start_cards, &self.suggestions);
    }

    pub(crate) fn merge(&mut self, batch: GalleryBatch, location_allowed: bool) {
        self.merge_capped(batch, location_allowed, MAX_GALLERY_PHOTOS);
    }

    fn merge_capped(&mut self, batch: GalleryBatch, location_allowed: bool, cap: usize) {
        if !location_allowed && self.location_allowed {
            self.drop_locations();
        }
        self.location_allowed = location_allowed;
        for record in batch.photos {
            let id = record.id;
            if batch.kind == BatchKind::Base {
                let (Some(taken_utc_ms), Some(size)) = (record.taken_utc_ms, record.size) else {
                    continue;
                };
                self.seen.insert(id);
                if self.photos.contains_key(&id) || self.photos.len() < cap {
                    let unchanged = record.change_stamp.is_some()
                        && self.stamps.get(&id).copied() == record.change_stamp
                        && self.photos.get(&id).is_some_and(|photo| photo.size == size);
                    if !unchanged {
                        if self.photos.contains_key(&id) {
                            self.invalidate_photo(id);
                        }
                        if self.cache.entries.get(&id).is_some_and(|entry| {
                            Some(entry.stamp) != record.change_stamp || entry.size != size
                        }) || self.cache.locations.get(&id).is_some_and(|entry| {
                            Some(entry.stamp) != record.change_stamp || entry.size != size
                        }) {
                            self.cache.remove(id);
                        }
                    }
                    let mut photo = PhotoInfo {
                        id,
                        taken_utc_ms,
                        date_exact: record.date_exact,
                        utc_offset_min: record.utc_offset_min.unwrap_or_default(),
                        size,
                        favorite: record.favorite.unwrap_or_default(),
                        bucket: record.bucket,
                        gps: None,
                        altitude_m: None,
                        front_camera: None,
                        faces: None,
                        scene: None,
                        colors: None,
                    };
                    if let Some(stamp) = record.change_stamp {
                        self.stamps.insert(id, stamp);
                        if self.cache.apply_to(&mut photo, stamp, location_allowed) {
                            self.colors_failed.insert(id);
                        }
                    } else {
                        self.stamps.remove(&id);
                    }
                    self.photos.insert(id, photo);
                }
                continue;
            }
            let Some(photo) = self.photos.get_mut(&id) else {
                continue;
            };
            if location_allowed && (record.location_read || record.gps.is_some()) {
                photo.gps = record.gps;
                photo.altitude_m = record.altitude_m;
                if record.location_read
                    && let Some(stamp) = self.stamps.get(&id)
                {
                    self.cache.store_location(photo, *stamp);
                }
            }
            let analysis = matches!(batch.kind, BatchKind::Extra | BatchKind::Backlog);
            if analysis {
                if let Some(offset) = record.utc_offset_min {
                    photo.utc_offset_min = offset;
                }
                if let Some(size) = record.size {
                    photo.size = size;
                }
                if let Some(front_camera) = record.front_camera {
                    photo.front_camera = Some(front_camera);
                }
                if let Some(faces) = record.faces {
                    photo.faces = Some(faces);
                }
                if let Some(scene) = record.scene {
                    photo.scene = Some(scene);
                }
                if let Some(colors) = record.colors {
                    photo.colors = Some(colors);
                }
                if let Some(stamp) = self.stamps.get(&id) {
                    self.cache.store_extra(photo, *stamp, &record);
                    // The background pass writes no thumbnail to measure colours from later.
                    // Deferred colours stay open, so that a later start reads the photo again.
                    if batch.kind == BatchKind::Backlog
                        && record.analysed
                        && !record.colors_deferred
                        && photo.colors.is_none()
                    {
                        self.colors_failed.insert(id);
                        self.cache.store_colors(id, None);
                    }
                }
                if let Some(thumbnail) = record.thumbnail {
                    self.thumbnails.insert(id, thumbnail);
                }
            }
        }
    }

    fn invalidate_photo(&mut self, id: u64) {
        self.thumbnails.remove(&id);
        self.requested_thumbs.remove(&id);
        self.colors_failed.remove(&id);
        self.previews.retain(|ids, _| !ids.contains(&id));
        self.preview_failed.retain(|ids| !ids.contains(&id));
        self.analyze_seq = self.analyze_seq.wrapping_add(1);
        self.preview_seq = self.preview_seq.wrapping_add(1);
        self.suggest_seq = self.suggest_seq.wrapping_add(1);
    }

    pub(crate) fn complete_scan(&mut self) {
        let deleted: Vec<_> = self
            .photos
            .keys()
            .filter(|id| !self.seen.contains(id))
            .copied()
            .collect();
        for id in deleted {
            self.invalidate_photo(id);
            self.photos.remove(&id);
            self.stamps.remove(&id);
        }
        // Also with partial access: results and places of deselected photos must not stay stored.
        self.cache.retain(&self.seen);
        self.card_keys.purge_missing(&self.photos);
        self.suggestions
            .retain(|s| s.photos.iter().all(|id| self.photos.contains_key(id)));
        self.start_cards
            .retain(|s| s.photos.iter().all(|id| self.photos.contains_key(id)));
    }

    pub(crate) fn clear_photos(&mut self) {
        let cache = std::mem::take(&mut self.cache);
        self.clear();
        self.cache = cache;
    }

    /// Whether any location data is held or on its way, so that suggestions may be shaped by it.
    pub(crate) fn holds_location_data(&self) -> bool {
        self.location_allowed
            || self.locations_read
            || !self.cache.locations.is_empty()
            // Such a card only ever comes from places.
            || self
                .suggestions
                .iter()
                .chain(&self.start_cards)
                .any(|item| item.criterion.needs_location())
            || self
                .photos
                .values()
                .any(|photo| photo.gps.is_some() || photo.altitude_m.is_some())
            || matches!(
                self.pending,
                Some(
                    ScanKind::Locations
                        | ScanKind::OlderLocations
                        | ScanKind::Backlog {
                            with_location: true
                        }
                        | ScanKind::Scan {
                            with_location: true
                        }
                )
            )
    }

    pub(crate) fn drop_locations(&mut self) {
        self.cache.clear_locations();
        for photo in self.photos.values_mut() {
            photo.gps = None;
            photo.altitude_m = None;
        }
        self.locations_read = false;
        self.older_read = false;
        self.older_found = false;
        self.location_allowed = false;
        self.clear_location_suggestions();
    }

    pub(crate) fn clear_location_suggestions(&mut self) {
        self.suggestions
            .retain(|item| !item.criterion.uses_location());
        self.start_cards
            .retain(|item| !item.criterion.uses_location());
        self.start_cards = fill_start(
            &self.start_cards,
            &self.suggestions,
            &SuggestParams::default(),
        );
        self.card_keys
            .clear_retired(&self.start_cards, &self.suggestions);
        self.refresh_card_keys();
        self.outdate_suggestions();
    }

    /// Asks for new suggestions and rejects the result of a running job.
    pub(crate) fn outdate_suggestions(&mut self) {
        self.suggest_seq = self.suggest_seq.wrapping_add(1);
        self.dirty = !self.photos.is_empty();
    }

    pub(crate) fn clear(&mut self) {
        *self = Self {
            access: self.access,
            facts: self.facts,
            suggest_seq: self.suggest_seq.wrapping_add(1),
            suggest_in_flight: self.suggest_in_flight,
            analyze_seq: self.analyze_seq.wrapping_add(1),
            analyze_in_flight: self.analyze_in_flight,
            // Never reused, so a late done event of the dropped scan stays stale (pending is None anyway).
            scan_token: self.scan_token,
            preview_seq: self.preview_seq.wrapping_add(1),
            preview_in_flight: self.preview_in_flight,
            card_keys: CardKeys {
                last: self.card_keys.last,
                ..CardKeys::default()
            },
            ..Self::default()
        };
    }

    pub(crate) fn snapshot(&self) -> Arc<[PhotoInfo]> {
        self.photos.values().cloned().collect()
    }

    /// The finished mini preview of the suggestion with these photo ids.
    pub(crate) fn preview(&self, ids: &[u64]) -> Option<&SharedPixelBuffer<Rgba8Pixel>> {
        self.previews.get(ids)
    }

    pub(crate) fn thumbnail(&self, id: u64) -> Option<&Path> {
        self.thumbnails.get(&id).map(PathBuf::as_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place_packages::tests::{Root, pack_line, swiss_root};
    use crate::platform::PhotoRecord;
    use collage_core::suggest::{Criterion, FaceInfo, GeoPoint, SuggestionTitle};
    use std::path::PathBuf;

    const UTC_DAY: i64 = 86_400_000;

    fn record(id: u64) -> PhotoRecord {
        PhotoRecord {
            id,
            taken_utc_ms: Some(1_700_000_000_000 + i64::try_from(id).unwrap_or_default() * 60_000),
            date_exact: true,
            change_stamp: Some(1),
            size: Some((640, 480)),
            ..PhotoRecord::default()
        }
    }

    fn batch(kind: BatchKind, photos: Vec<PhotoRecord>) -> GalleryBatch {
        GalleryBatch { kind, photos }
    }

    #[test]
    fn run_analyze_reports_unreadable_thumbnails_as_failed_with_the_same_seq() {
        let result = run_analyze(AnalyzeJob {
            seq: 9,
            items: vec![(1, PathBuf::from("/nonexistent/t-1.jpg"))],
        });
        assert_eq!(result.seq, 9);
        assert!(result.colors.is_empty());
        assert_eq!(result.failed, [1]);
    }

    #[test]
    fn run_suggest_keeps_the_seq_and_handles_no_photos() {
        let result = run_suggest(SuggestJob {
            seq: 4,
            photos: Arc::from(Vec::new()),
            today: today_from(1_700_000_000_000, 0),
            params: SuggestParams::default(),
            place_packs: None,
        });
        assert_eq!(result.seq, 4);
        assert!(result.suggestions.is_empty() && result.start.is_empty());
    }

    /// Six photos on six days, all in Grindelwald.
    fn grindelwald_gallery() -> GalleryState {
        let point = GeoPoint {
            lat: 46.62427,
            lon: 8.03675,
        };
        let mut gallery = GalleryState::default();
        let records = (1..=6)
            .map(|id| PhotoRecord {
                taken_utc_ms: Some(
                    1_700_000_000_000 + i64::try_from(id).unwrap_or_default() * UTC_DAY,
                ),
                ..record(id)
            })
            .collect();
        gallery.merge(batch(BatchKind::Base, records), true);
        let locations = (1..=6)
            .map(|id| PhotoRecord {
                id,
                gps: Some(point),
                ..PhotoRecord::default()
            })
            .collect();
        gallery.merge(batch(BatchKind::Locations, locations), true);
        gallery
    }

    fn suggest_places(gallery: &GalleryState, place_packs: PathBuf) -> SuggestResult {
        run_suggest(SuggestJob {
            seq: 0,
            photos: gallery.snapshot(),
            today: today_from(1_700_000_000_000 + 30 * UTC_DAY, 0),
            params: SuggestParams::default(),
            place_packs: Some(place_packs),
        })
    }

    #[test]
    fn swiss_photos_get_a_name_in_both_card_titles() -> std::io::Result<()> {
        let root = swiss_root("card-titles")?;
        let mut gallery = grindelwald_gallery();
        let result = suggest_places(&gallery, root.0.clone());
        let place = result
            .suggestions
            .iter()
            .find(|item| item.criterion == Criterion::SamePlace)
            .expect("a same-place suggestion");
        assert_eq!(
            crate::texts::suggestion_title(&place.title),
            "Grindelwald · November 2023"
        );
        assert_eq!(
            crate::texts::criterion_card_title(&place.title),
            "Grindelwald · November 2023"
        );
        gallery.suggestions = result.suggestions;
        gallery.drop_locations();
        assert!(
            gallery.suggestions.iter().all(|suggestion| {
                !matches!(suggestion.title, SuggestionTitle::NamedPlace { .. })
            })
        );
        Ok(())
    }

    #[test]
    fn without_an_installed_pack_places_stay_unnamed() -> std::io::Result<()> {
        let root = Root::new("no-places", &[pack_line("FR", 'a')])?;
        let result = suggest_places(&grindelwald_gallery(), root.0.clone());
        assert!(
            result
                .suggestions
                .iter()
                .any(|item| item.criterion == Criterion::SamePlace)
        );
        assert!(
            result
                .suggestions
                .iter()
                .all(|item| !matches!(item.title, SuggestionTitle::NamedPlace { .. }))
        );
        Ok(())
    }

    #[test]
    fn gallery_batch_to_suggestion_end_to_end() {
        let mut gallery = GalleryState::default();
        gallery.merge(batch(BatchKind::Base, (1..=5).map(record).collect()), false);
        let today = today_from(1_700_000_000_000 + UTC_DAY, 0);
        let result =
            collage_core::suggest::suggest(&gallery.snapshot(), today, &SuggestParams::default());
        assert_eq!(result.len(), 1);
        assert!(
            result
                .first()
                .is_some_and(|s| s.criterion == Criterion::SameDay && s.photos == [1, 2, 3, 4, 5])
        );
    }

    #[test]
    fn merge_base_keeps_analysis_only_for_an_unchanged_photo() {
        let mut gallery = GalleryState::default();
        let path = PathBuf::from("thumb.jpg");
        let faces = Some(FaceInfo {
            count: 1,
            largest_area: 0.18,
        });
        let scene = collage_core::suggest::SceneInfo::from_scores([0.8; 9]);
        gallery.merge(batch(BatchKind::Base, vec![record(1)]), true);
        gallery.merge(
            batch(
                BatchKind::Extra,
                vec![PhotoRecord {
                    id: 1,
                    faces,
                    scene,
                    front_camera: Some(true),
                    location_read: true,
                    gps: Some(GeoPoint {
                        lat: 46.0,
                        lon: 8.0,
                    }),
                    utc_offset_min: Some(60),
                    analysed: true,
                    thumbnail: Some(path.clone()),
                    ..PhotoRecord::default()
                }],
            ),
            true,
        );
        gallery.cache.store_colors(
            1,
            Some(ColorStats {
                mean_saturation: 0.5,
                saturated_share: 0.5,
                hue_share: [0.0; 12],
            }),
        );
        gallery
            .previews
            .insert(vec![1, 2], SharedPixelBuffer::new(2, 2));
        let update = PhotoRecord {
            taken_utc_ms: Some(9),
            ..record(1)
        };
        gallery.merge(batch(BatchKind::Base, vec![update]), true);
        assert!(gallery.photos.get(&1).is_some_and(|p| p.taken_utc_ms == 9
            && p.size == (640, 480)
            && p.faces == faces
            && p.scene == scene
            && p.colors.is_some()
            && p.gps.is_some()
            && p.front_camera == Some(true)
            && p.utc_offset_min == 60));
        assert_eq!(gallery.thumbnail(1), Some(path.as_path()));
        gallery.merge(
            batch(
                BatchKind::Base,
                vec![PhotoRecord {
                    change_stamp: Some(2),
                    ..record(1)
                }],
            ),
            true,
        );
        assert!(gallery.photos.get(&1).is_some_and(|p| p.faces.is_none()
            && p.scene.is_none()
            && p.colors.is_none()
            && p.gps.is_none()
            && p.front_camera.is_none()
            && p.utc_offset_min == 0));
        assert!(gallery.thumbnail(1).is_none());
        assert!(gallery.previews.is_empty());
    }

    #[test]
    fn merge_extra_updates_known_photos_only() {
        let mut gallery = GalleryState::default();
        gallery.merge(batch(BatchKind::Base, vec![record(1)]), false);
        let extra = PhotoRecord {
            id: 1,
            front_camera: Some(true),
            utc_offset_min: Some(90),
            size: Some((400, 600)),
            thumbnail: Some(PathBuf::from("first.jpg")),
            ..PhotoRecord::default()
        };
        gallery.merge(
            batch(
                BatchKind::Extra,
                vec![extra.clone(), PhotoRecord { id: 2, ..extra }],
            ),
            false,
        );
        assert!(
            gallery
                .photos
                .get(&1)
                .is_some_and(|p| p.front_camera == Some(true)
                    && p.utc_offset_min == 90
                    && p.size == (400, 600))
        );
        assert!(gallery.thumbnail(1).is_some());
        assert!(gallery.thumbnail(2).is_none() && !gallery.photos.contains_key(&2));
    }

    #[test]
    fn merge_drops_gps_without_location_consent() {
        let mut gallery = GalleryState::default();
        let gps = Some(GeoPoint {
            lat: 47.0,
            lon: 8.0,
        });
        let extra = PhotoRecord {
            id: 1,
            gps,
            altitude_m: Some(500.0),
            ..PhotoRecord::default()
        };
        gallery.merge(batch(BatchKind::Base, vec![record(1)]), false);
        for kind in [BatchKind::Extra, BatchKind::Locations] {
            gallery.merge(batch(kind, vec![extra.clone()]), false);
            assert!(
                gallery
                    .photos
                    .get(&1)
                    .is_some_and(|p| p.gps.is_none() && p.altitude_m.is_none())
            );
        }
        gallery.merge(batch(BatchKind::Locations, vec![extra]), true);
        assert!(
            gallery
                .photos
                .get(&1)
                .is_some_and(|p| p.gps == gps && p.altitude_m == Some(500.0))
        );
        gallery.merge(batch(BatchKind::Extra, Vec::new()), false);
        assert!(
            gallery
                .photos
                .get(&1)
                .is_some_and(|p| p.gps.is_none() && p.altitude_m.is_none())
        );
    }

    #[test]
    fn every_source_of_location_data_is_noticed() {
        assert!(!GalleryState::default().holds_location_data());
        let photo = || PhotoInfo {
            id: 1,
            taken_utc_ms: 0,
            utc_offset_min: 0,
            date_exact: true,
            size: (1, 1),
            gps: None,
            altitude_m: None,
            favorite: false,
            bucket: None,
            front_camera: None,
            faces: None,
            scene: None,
            colors: None,
        };
        let with_photo = |photo: PhotoInfo| GalleryState {
            photos: BTreeMap::from([(1, photo)]),
            ..GalleryState::default()
        };
        assert!(!with_photo(photo()).holds_location_data());
        let gps = Some(GeoPoint {
            lat: 46.0,
            lon: 8.0,
        });
        assert!(with_photo(PhotoInfo { gps, ..photo() }).holds_location_data());
        let altitude_m = Some(500.0);
        assert!(
            with_photo(PhotoInfo {
                altitude_m,
                ..photo()
            })
            .holds_location_data()
        );

        let mut cached = GalleryState::default();
        cached
            .cache
            .store_location(&PhotoInfo { gps, ..photo() }, 1);
        assert!(cached.holds_location_data());
        let card = |criterion| Suggestion {
            criterion,
            title: SuggestionTitle::Favorites,
            photos: vec![1],
            group_size: 1,
            score: 1.0,
            newest_utc_ms: 0,
        };
        for gallery in [
            GalleryState {
                suggestions: vec![card(Criterion::Trip)],
                ..GalleryState::default()
            },
            GalleryState {
                start_cards: vec![card(Criterion::SamePlace)],
                ..GalleryState::default()
            },
            GalleryState {
                locations_read: true,
                ..GalleryState::default()
            },
            GalleryState {
                location_allowed: true,
                ..GalleryState::default()
            },
            GalleryState {
                pending: Some(ScanKind::Locations),
                ..GalleryState::default()
            },
            GalleryState {
                pending: Some(ScanKind::Scan {
                    with_location: true,
                }),
                ..GalleryState::default()
            },
        ] {
            assert!(gallery.holds_location_data());
        }
        let visual = GalleryState {
            suggestions: vec![card(Criterion::Beach)],
            pending: Some(ScanKind::Scan {
                with_location: false,
            }),
            ..GalleryState::default()
        };
        assert!(!visual.holds_location_data());
    }

    #[test]
    fn drop_locations_removes_every_gps_value() {
        let mut gallery = GalleryState::default();
        gallery.merge(batch(BatchKind::Base, vec![record(1), record(2)]), true);
        let entry = PhotoRecord {
            id: 1,
            gps: Some(GeoPoint {
                lat: 47.0,
                lon: 8.0,
            }),
            altitude_m: Some(500.0),
            ..PhotoRecord::default()
        };
        gallery.merge(
            batch(
                BatchKind::Locations,
                vec![entry.clone(), PhotoRecord { id: 2, ..entry }],
            ),
            true,
        );
        gallery.locations_read = true;
        gallery.drop_locations();
        assert!(
            !gallery.locations_read
                && gallery
                    .photos
                    .values()
                    .all(|p| p.gps.is_none() && p.altitude_m.is_none())
        );
    }

    #[test]
    fn merge_caps_new_ids_but_refreshes_known_ones() {
        let mut gallery = GalleryState::default();
        gallery.merge_capped(
            batch(BatchKind::Base, vec![record(1), record(2), record(3)]),
            false,
            2,
        );
        let update = PhotoRecord {
            size: Some((900, 600)),
            ..record(2)
        };
        gallery.merge_capped(batch(BatchKind::Base, vec![record(4), update]), false, 2);
        assert_eq!(gallery.snapshot().len(), 2);
        assert_eq!(gallery.photos.get(&2).map(|p| p.size), Some((900, 600)));
        assert!(!gallery.photos.contains_key(&3) && !gallery.photos.contains_key(&4));
    }

    #[test]
    fn classify_access_follows_the_table() {
        for (images, selected, rationale, asked, expected) in [
            (true, true, true, true, GalleryAccess::Granted),
            (false, true, true, false, GalleryAccess::Partial),
            (false, false, true, true, GalleryAccess::Denied),
            (false, false, false, false, GalleryAccess::Unknown),
            (false, false, false, true, GalleryAccess::DeniedPermanently),
            (false, false, true, false, GalleryAccess::Denied),
        ] {
            assert_eq!(
                classify_access(
                    AccessFacts {
                        images,
                        selected,
                        rationale,
                        location: true
                    },
                    asked
                ),
                expected
            );
        }
    }

    #[test]
    fn access_is_readable_only_when_granted_or_partial() {
        assert!(GalleryAccess::Granted.readable() && GalleryAccess::Partial.readable());
        assert!(
            !GalleryAccess::Unknown.readable()
                && !GalleryAccess::Denied.readable()
                && !GalleryAccess::DeniedPermanently.readable()
        );
    }

    #[test]
    fn window_covers_730_days_and_the_photo_cap() {
        assert_eq!(
            analysis_window(0),
            ScanWindow {
                since_utc_ms: -730 * UTC_DAY,
                max_photos: 3000
            }
        );
        assert_eq!(analysis_window(i64::MIN).since_utc_ms, i64::MIN);
    }

    #[test]
    fn today_from_applies_the_offset() {
        let day = Date {
            year: 2026,
            month: 12,
            day: 15,
        };
        assert_eq!(today_from(day.days() * UTC_DAY - 1_800_000, 60), day);
    }

    #[test]
    fn clear_keeps_permission_facts() {
        let facts = AccessFacts {
            images: true,
            ..AccessFacts::default()
        };
        let mut gallery = GalleryState {
            access: GalleryAccess::Granted,
            facts,
            scanning: true,
            scan_complete: true,
            locations_read: true,
            ..GalleryState::default()
        };
        gallery.merge(batch(BatchKind::Base, vec![record(1)]), true);
        gallery.clear();
        assert!(
            gallery.snapshot().is_empty()
                && !gallery.scanning
                && !gallery.scan_complete
                && !gallery.locations_read
        );
        assert_eq!(gallery.access, GalleryAccess::Granted);
        assert_eq!(gallery.facts, facts);
    }

    #[test]
    fn gallery_preview_collage_mirrors_the_editor() {
        let metas: Vec<_> = (0..3)
            .filter_map(|i| ImageMeta::new(ImageId(i), 30 + i * 10, 20).ok())
            .collect();
        let style = Style {
            spacing: 0.02,
            ..Style::default()
        };
        let preview = preview_collage(&metas, AspectRatio::Landscape16x9, style);
        let expected = templates_for(3).first().and_then(|template| {
            let mut collage = Collage::new(&metas, template).ok()?;
            collage.set_aspect(AspectRatio::Landscape16x9);
            collage.set_style(style);
            Some(collage)
        });
        assert!(expected.is_some());
        assert_eq!(preview.ok(), expected);
        assert_eq!(
            preview_collage(&[], AspectRatio::Square, Style::default()),
            Err(CoreError::NoImages)
        );
    }

    #[test]
    fn gallery_run_preview_renders_from_thumbnails() {
        let dir = std::env::temp_dir().join(format!("dimuli-preview-{}", std::process::id()));
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let paths: Vec<_> = [[255, 0, 0], [0, 0, 255]]
            .iter()
            .enumerate()
            .map(|(i, color)| {
                let path = dir.join(format!("t{i}.png"));
                assert!(
                    image::RgbImage::from_pixel(32, 16, image::Rgb(*color))
                        .save(&path)
                        .is_ok()
                );
                path
            })
            .collect();
        let job = |sources: Vec<(u64, PathBuf)>| PreviewJob {
            seq: 3,
            ids: sources.iter().map(|(id, _)| *id).collect(),
            sources,
            aspect: AspectRatio::Landscape16x9,
            style: Style::default(),
            long_edge: 48,
        };
        let ok = run_preview(job(vec![(1, paths[0].clone()), (2, paths[1].clone())]));
        let missing = run_preview(job(vec![
            (1, paths[0].clone()),
            (2, dir.join("missing.png")),
        ]));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((ok.seq, ok.ids.as_slice()), (3, [1, 2].as_slice()));
        let buffer = ok.pixels.ok();
        assert_eq!(
            buffer.map(|b| b.width().max(b.height())),
            Some(48),
            "the longer side is the requested long edge"
        );
        assert!(missing.pixels.is_err());
    }

    #[test]
    fn gallery_run_analyze_computes_colors_from_the_thumbnail() {
        let dir = std::env::temp_dir().join(format!("dimuli-analyze-{}", std::process::id()));
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let path = dir.join("blue.png");
        let blue = image::RgbImage::from_pixel(16, 16, image::Rgb([0, 0, 255]));
        assert!(blue.save(&path).is_ok());
        let result = run_analyze(AnalyzeJob {
            seq: 7,
            items: vec![(1, path), (2, dir.join("missing.png"))],
        });
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(result.seq, 7);
        assert_eq!(result.failed, [2]);
        let stats = result.colors.first().map(|(id, stats)| (*id, *stats));
        assert!(stats.is_some_and(|(id, stats)| {
            id == 1
                && stats.hue_share.get(8).is_some_and(|share| *share > 0.99)
                && stats.saturated_share > 0.99
        }));
    }
}
