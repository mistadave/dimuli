//! Maps results reported by the Kotlin side to [`PlatformEvent`]s.
//!
//! Pure functions, so the mapping is covered by host tests; the JNI glue in `android.rs` stays thin.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use collage_core::front_camera;
use collage_core::suggest::{ColorStats, FaceInfo, GeoPoint, HUE_BINS, SceneInfo, color_stats};
use image::RgbImage;

use super::{AccessFacts, BatchKind, GalleryBatch, PhotoRecord, PlatformEvent};
use crate::recognition::{Analysis, MAX_ANALYSIS_EDGE, Recognizer};

/// Builds the event for the paths Kotlin copied into the cache. An empty list means the user
/// cancelled when no copies failed; empty strings count as failed copies.
pub(super) fn images_picked_event(paths: Vec<String>, failed: i32) -> PlatformEvent {
    let failed =
        usize::try_from(failed).unwrap_or(0) + paths.iter().filter(|path| path.is_empty()).count();
    let paths: Vec<PathBuf> = paths
        .into_iter()
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect();
    if paths.is_empty() && failed > 0 {
        PlatformEvent::PickFailed(crate::texts::NO_IMAGES_LOADED.to_owned())
    } else {
        PlatformEvent::ImagesPicked { paths, failed }
    }
}

/// Builds the event for a photo picker that could not be started.
pub(super) fn pick_failed_event() -> PlatformEvent {
    PlatformEvent::PickFailed(crate::texts::PICK_FAILED.to_owned())
}

/// Builds the event for the result of a MediaStore save reported by Kotlin.
pub(super) fn saved_event(ok: bool) -> PlatformEvent {
    PlatformEvent::Saved(if ok {
        Ok(())
    } else {
        Err(crate::texts::SAVE_FAILED.to_owned())
    })
}

/// Builds the event for the result of opening the share sheet reported by Kotlin.
pub(super) fn shared_event(ok: bool) -> PlatformEvent {
    PlatformEvent::Shared(if ok {
        Ok(())
    } else {
        Err(crate::texts::SHARE_FAILED.to_owned())
    })
}

/// Decodes the gallery permission flags produced by the Kotlin activity.
pub(super) fn access_facts(bits: i32) -> AccessFacts {
    let bits = u32::try_from(bits).unwrap_or_default();
    AccessFacts {
        images: bits & 1 != 0,
        selected: bits & 2 != 0,
        rationale: bits & 4 != 0,
        location: bits & 8 != 0,
    }
}

/// What `native_front_camera` returns for the first `length` bytes of a file: 0 unknown, 1 back camera,
/// 2 front camera. Unknown is 0 because that is what a failed native call yields.
pub(super) fn front_camera_code(head: &[u8], length: i32) -> i32 {
    let head = usize::try_from(length)
        .ok()
        .and_then(|length| head.get(..length));
    match head.and_then(front_camera) {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }
}

/// Builds the progress event of a scan pass; negative numbers are invalid.
pub(super) fn gallery_progress_event(token: i64, done: i32, total: i32) -> Option<PlatformEvent> {
    Some(PlatformEvent::GalleryProgress {
        token: u64::try_from(token).ok()?,
        done: u32::try_from(done).ok()?,
        total: u32::try_from(total).ok()?,
    })
}

/// Number of longs per row in GalleryScanner.kt's layout table.
pub(super) const STRIDE: usize = 26;

/// Words of a backlog row: a row of [`STRIDE`] followed by the words of [`color_words`].
pub(super) const BACKLOG_STRIDE: usize = STRIDE + COLOR_WORDS;
/// Words `native_colors` returns: mean saturation, saturated share and the hue shares.
pub(super) const COLOR_WORDS: usize = 2 + HUE_BINS;

/// Row offsets of GalleryScanner.kt's layout table.
mod field {
    pub(super) const ID: usize = 0;
    pub(super) const DATE_TAKEN: usize = 1;
    pub(super) const DATE_MODIFIED: usize = 2;
    pub(super) const DATE_ADDED: usize = 3;
    pub(super) const UTC_OFFSET: usize = 4;
    pub(super) const WIDTH: usize = 5;
    pub(super) const HEIGHT: usize = 6;
    pub(super) const ORIENTATION: usize = 7;
    pub(super) const FLAGS: usize = 8;
    pub(super) const BUCKET: usize = 9;
    pub(super) const FRONT_CAMERA: usize = 10;
    pub(super) const LATITUDE: usize = 11;
    pub(super) const LONGITUDE: usize = 12;
    pub(super) const ALTITUDE: usize = 13;
    pub(super) const FACES: usize = 14;
    pub(super) const FACE_AREA: usize = 15;
    pub(super) const CHANGE_STAMP: usize = 16;
    /// First of the [`SceneInfo::COUNT`](super::SceneInfo::COUNT) scene words, in the order of
    /// `SceneInfo::scores`: nature (17), mountain (18), beach, city, water, forest, animal, food,
    /// sunset (25).
    pub(super) const NATURE: usize = 17;
}
/// Words `native_analyse` returns: face count, face area and the scene scores.
pub(super) const ANALYSIS_WORDS: usize = 2 + SceneInfo::COUNT;
/// Fixed-point scale of the face area and scene scores in a row.
const MILLIONTHS: i64 = 1_000_000;
/// Marks an unknown count, area or scene score.
const UNKNOWN: i64 = -1;
/// Limits input copied from the Java arrays.
const MAX_BATCH_ROWS: usize = 1000;
const MAX_BATCH_STRINGS: usize = 512;
const KIND_BASE: i32 = 0;
const KIND_EXTRA: i32 = 1;
const KIND_LOCATIONS: i32 = 2;
const KIND_BACKLOG: i32 = 3;
const FAVORITE: i64 = 1;
const THUMBNAIL: i64 = 2;
const EXIF_OFFSET: i64 = 4;
const ANALYSED: i64 = 8;
const LOCATION_READ: i64 = 16;
const UNREADABLE: i64 = 32;
const COLORS_DEFERRED: i64 = 64;
const MIN_EDGE: u32 = 200;

/// The kind of a batch and the longs per row it has; `None` for an unknown kind.
fn batch_layout(kind: i32) -> Option<(BatchKind, usize)> {
    match kind {
        KIND_BASE => Some((BatchKind::Base, STRIDE)),
        KIND_EXTRA => Some((BatchKind::Extra, STRIDE)),
        KIND_LOCATIONS => Some((BatchKind::Locations, STRIDE)),
        KIND_BACKLOG => Some((BatchKind::Backlog, BACKLOG_STRIDE)),
        _ => None,
    }
}

/// Whether a batch of `kind` may hold `values` longs and `strings` dictionary entries. Needs only the
/// lengths, so it can be checked before anything is copied across JNI.
pub(super) fn batch_shape_is_valid(kind: i32, values: usize, strings: usize) -> bool {
    batch_layout(kind).is_some_and(|(_, stride)| {
        values.is_multiple_of(stride)
            && values / stride <= MAX_BATCH_ROWS
            && strings <= MAX_BATCH_STRINGS
    })
}

/// Decodes the fixed-width batches described in GalleryScanner.kt's KDoc.
/// Malformed batch shapes are rejected. Malformed rows are skipped independently.
pub(super) fn gallery_batch_event(
    kind: i32,
    data: &[i64],
    strings: &[String],
    dir: &str,
) -> Option<PlatformEvent> {
    if !batch_shape_is_valid(kind, data.len(), strings.len()) {
        return None;
    }
    let (kind, stride) = batch_layout(kind)?;
    let dictionary: Vec<Arc<str>> = strings
        .iter()
        .map(|value| Arc::from(value.as_str()))
        .collect();
    let dir = Path::new(dir);
    let photos = data
        .chunks_exact(stride)
        .filter_map(|row| {
            let (row, colors) = row.split_first_chunk::<STRIDE>()?;
            let mut record = gallery_record(kind, row, &dictionary, dir)?;
            if kind == BatchKind::Backlog {
                record.colors = color_stats_of(colors);
            }
            Some(record)
        })
        .collect();
    Some(PlatformEvent::GalleryBatch(GalleryBatch { kind, photos }))
}

fn gallery_record(
    kind: BatchKind,
    row: &[i64; STRIDE],
    dictionary: &[Arc<str>],
    dir: &Path,
) -> Option<PhotoRecord> {
    let id = row[field::ID];
    let taken = row[field::DATE_TAKEN];
    let modified = row[field::DATE_MODIFIED];
    let added = row[field::DATE_ADDED];
    let offset = row[field::UTC_OFFSET];
    let width = row[field::WIDTH];
    let height = row[field::HEIGHT];
    let orientation = row[field::ORIENTATION];
    let flags = row[field::FLAGS];
    let bucket = row[field::BUCKET];
    let front_camera = row[field::FRONT_CAMERA];
    let latitude = row[field::LATITUDE];
    let longitude = row[field::LONGITUDE];
    let altitude = row[field::ALTITUDE];
    let face_count = row[field::FACES];
    let face_area = row[field::FACE_AREA];
    let change_stamp = row[field::CHANGE_STAMP];
    let scene = row.get(field::NATURE..field::NATURE + SceneInfo::COUNT)?;

    let id = u64::try_from(id).ok().filter(|id| *id > 0)?;
    let lookup = |index| {
        usize::try_from(index)
            .ok()
            .and_then(|index| dictionary.get(index))
    };
    let offset = i16::try_from(offset)
        .ok()
        .filter(|value| (-1080..=1080).contains(value));
    let mut photo = PhotoRecord {
        id,
        change_stamp: (change_stamp != i64::MIN).then_some(change_stamp),
        location_read: kind != BatchKind::Base && flags & LOCATION_READ != 0,
        ..PhotoRecord::default()
    };
    if kind == BatchKind::Base {
        let width = u32::try_from(width).ok().filter(|w| *w >= MIN_EDGE)?;
        let height = u32::try_from(height).ok().filter(|h| *h >= MIN_EDGE)?;
        let fallback = |seconds: i64| (seconds > 0).then(|| seconds.checked_mul(1000)).flatten();
        let timestamp = (taken > 0)
            .then_some(taken)
            .or_else(|| fallback(modified))
            .or_else(|| fallback(added))?;
        photo.taken_utc_ms = Some(timestamp);
        photo.date_exact = taken > 0;
        photo.utc_offset_min = offset;
        photo.size = Some(if matches!(orientation, 90 | 270) {
            (height, width)
        } else {
            (width, height)
        });
        photo.favorite = Some(flags & FAVORITE != 0);
        photo.bucket = lookup(bucket).cloned();
        return Some(photo);
    }

    photo.gps = coordinates(latitude, longitude);
    if photo.gps.is_some() {
        photo.altitude_m = i32::try_from(altitude)
            .ok()
            .filter(|value| (-5000..=90_000).contains(value))
            .map(|value| scaled_f32(f64::from(value) / 10.0));
    }
    if matches!(kind, BatchKind::Extra | BatchKind::Backlog) {
        photo.unreadable = flags & UNREADABLE != 0;
        photo.colors_deferred = flags & COLORS_DEFERRED != 0;
        if flags & EXIF_OFFSET != 0 {
            photo.utc_offset_min = offset;
        }
        photo.front_camera = match front_camera {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        };
        photo.faces = face_info(face_count, face_area);
        photo.scene = scene_info(scene);
        photo.analysed = flags & ANALYSED != 0 && photo.faces.is_some() && photo.scene.is_some();
        if flags & THUMBNAIL != 0 && dir.is_absolute() {
            photo.thumbnail = Some(dir.join(format!("t-{id}.jpg")));
        }
    }
    Some(photo)
}

fn coordinates(lat: i64, lon: i64) -> Option<GeoPoint> {
    let lat = i32::try_from(lat)
        .ok()
        .filter(|value| (-900_000_000..=900_000_000).contains(value))?;
    let lon = i32::try_from(lon)
        .ok()
        .filter(|value| (-1_800_000_000..=1_800_000_000).contains(value))?;
    (lat != 0 || lon != 0).then(|| GeoPoint {
        lat: f64::from(lat) / 10_000_000.0,
        lon: f64::from(lon) / 10_000_000.0,
    })
}

// The caller supplies bounded finite values, and this clamp also bounds any future caller.
fn scaled_f32(value: f64) -> f32 {
    value.clamp(-f64::from(f32::MAX), f64::from(f32::MAX)) as f32
}

/// Reads the two face words of a row; anything outside their ranges stays unknown.
fn face_info(count: i64, area: i64) -> Option<FaceInfo> {
    let count = u8::try_from(count).ok()?;
    if !(UNKNOWN..=MILLIONTHS).contains(&area) {
        return None;
    }
    Some(FaceInfo {
        count,
        largest_area: scaled_f32(area.max(0) as f64 / MILLIONTHS as f64),
    })
}

/// Reads the scene words of a row; unless all of them are from 0 to one million, the whole scene
/// stays unknown.
fn scene_info(words: &[i64]) -> Option<SceneInfo> {
    let words: &[i64; SceneInfo::COUNT] = words.try_into().ok()?;
    if !words.iter().all(|word| (0..=MILLIONTHS).contains(word)) {
        return None;
    }
    SceneInfo::from_scores(words.map(|word| scaled_f32(word as f64 / MILLIONTHS as f64)))
}

/// Reads the colour words of a backlog row; unless all of them are shares, the colours stay unknown.
fn color_stats_of(words: &[i64]) -> Option<ColorStats> {
    let words: &[i64; COLOR_WORDS] = words.try_into().ok()?;
    if !words.iter().all(|word| (0..=MILLIONTHS).contains(word)) {
        return None;
    }
    let [mean_saturation, saturated_share, hues @ ..] =
        words.map(|word| scaled_f32(word as f64 / MILLIONTHS as f64));
    Some(ColorStats {
        mean_saturation,
        saturated_share,
        hue_share: hues,
    })
}

/// The numbers `native_colors` returns for an RGBA preview, in millionths; all -1 if the buffer does
/// not match the size or there are no pixels. Measured like the colours of a stored thumbnail.
pub(super) fn color_words(rgba: &[u8], width: u32, height: u32) -> [i64; COLOR_WORDS] {
    let mut words = [UNKNOWN; COLOR_WORDS];
    // An empty image would measure as zeros, which reads as a picture without any colour.
    let bytes = (u64::from(width) * u64::from(height)).checked_mul(4);
    if rgba.is_empty() || bytes != Some(rgba.len() as u64) {
        return words;
    }
    let rgb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[red, green, blue, _]| [red, green, blue])
        .collect();
    let Some(image) = RgbImage::from_raw(width, height, rgb) else {
        return words;
    };
    let stats = color_stats(&image);
    let shares = [stats.mean_saturation, stats.saturated_share]
        .into_iter()
        .chain(stats.hue_share);
    for (word, share) in words.iter_mut().zip(shares) {
        *word = millionths(share);
    }
    words
}

fn millionths(share: f32) -> i64 {
    (f64::from(share).clamp(0.0, 1.0) * MILLIONTHS as f64).round() as i64
}

/// The numbers `native_analyse` returns: face count, largest face area and the scene scores in the
/// order of [`SceneInfo::scores`], area and scores in millionths. Faces and scene are unknown (-1)
/// independently of each other; an invalid score makes the whole scene unknown.
pub(super) fn analysis_words(analysis: Analysis) -> [i64; ANALYSIS_WORDS] {
    let [count, area] = match analysis.faces {
        Some(faces) if faces.largest_area.is_finite() => {
            [i64::from(faces.count), millionths(faces.largest_area)]
        }
        _ => [UNKNOWN; 2],
    };
    let mut words = [UNKNOWN; ANALYSIS_WORDS];
    let [count_word, area_word, scene_words @ ..] = &mut words;
    *count_word = count;
    *area_word = area;
    // The fields of `SceneInfo` are public, so its values are checked again here.
    if let Some(scene) = analysis
        .scene
        .and_then(|scene| SceneInfo::from_scores(scene.scores()))
    {
        *scene_words = scene.scores().map(millionths);
    }
    words
}

/// Analyses a preview into the numbers of [`analysis_words`]; unknown without a recogniser.
pub(super) fn recognise_words(
    recognizer: Option<&Recognizer>,
    rgba: &[u8],
    width: u32,
    height: u32,
) -> [i64; ANALYSIS_WORDS] {
    analysis_words(recognizer.map_or_else(Analysis::default, |model| {
        model.analyse(rgba, width, height)
    }))
}

/// Checks the size and RGBA buffer length of a preview before it is copied across JNI.
pub(super) fn analyse_input_is_valid(width: i32, height: i32, length: usize) -> bool {
    let edge = |value| {
        u32::try_from(value)
            .ok()
            .filter(|value| (1..=MAX_ANALYSIS_EDGE).contains(value))
    };
    match (edge(width), edge(height)) {
        (Some(width), Some(height)) => u64::from(width) * u64::from(height) * 4 == length as u64,
        _ => false,
    }
}

/// Reads at most `limit` bytes and fails for longer input, so a model file cannot exhaust memory.
pub(super) fn read_limited(reader: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{sync::mpsc, time::Duration};

    use crate::analysis_cache::AnalysisCache;
    use crate::analysis_store::{AnalysisSnapshot, StoreEvent, StoreHandle, model_key};
    use crate::gallery::{GalleryState, today_from};
    use crate::platform::KnownPhoto;
    use crate::view::{catalog_entries, criterion_rows};
    use collage_core::suggest::{Criterion, SuggestParams, suggest};

    fn row(fields: &[(usize, i64)]) -> [i64; STRIDE] {
        let mut row = [i64::MIN; STRIDE];
        for &(index, value) in fields {
            if let Some(slot) = row.get_mut(index) {
                *slot = value;
            }
        }
        row
    }

    fn base(fields: &[(usize, i64)]) -> [i64; STRIDE] {
        let mut all = vec![
            (0, 7),
            (1, 5555),
            (4, 60),
            (5, 4000),
            (6, 3000),
            (7, 0),
            (8, 1),
            (9, 0),
        ];
        all.extend_from_slice(fields);
        row(&all)
    }

    fn records(kind: i32, rows: &[i64], strings: &[String], dir: &str) -> Vec<PhotoRecord> {
        let Some(PlatformEvent::GalleryBatch(batch)) =
            gallery_batch_event(kind, rows, strings, dir)
        else {
            unreachable!()
        };
        batch.photos
    }

    #[test]
    fn backlog_rows_carry_colors_and_the_unreadable_flag() {
        let mut row = vec![-1; BACKLOG_STRIDE];
        row[field::ID] = 7;
        row[field::FLAGS] = UNREADABLE;
        let mut second = row.clone();
        second[field::ID] = 8;
        second[field::FLAGS] = COLORS_DEFERRED;
        // A plain red preview.
        let colors = color_words(&[255, 0, 0, 255].repeat(16), 4, 4);
        second[STRIDE..].copy_from_slice(&colors);
        let rows = [row, second].concat();
        let Some(PlatformEvent::GalleryBatch(batch)) =
            gallery_batch_event(KIND_BACKLOG, &rows, &[], "")
        else {
            panic!("no batch");
        };
        assert_eq!(batch.kind, BatchKind::Backlog);
        assert!(batch.photos[0].unreadable && batch.photos[0].colors.is_none());
        assert!(!batch.photos[0].colors_deferred && batch.photos[1].colors_deferred);
        let stats = batch.photos[1].colors.unwrap();
        assert!((stats.mean_saturation - 1.0).abs() < 1e-5);
        assert!((stats.hue_share[0] - 1.0).abs() < 1e-5);
        assert!(gallery_batch_event(KIND_BACKLOG, &rows[..STRIDE], &[], "").is_none());
    }

    #[test]
    fn colors_of_an_invalid_preview_are_unknown() {
        for (rgba, width, height) in [
            (&[][..], 0, 0),
            (&[][..], 0, 1),
            (&[][..], 1, 0),
            (&[0; 3][..], 1, 1),
            (&[0; 4][..], u32::MAX, u32::MAX),
        ] {
            assert_eq!(color_words(rgba, width, height), [-1; COLOR_WORDS]);
        }
    }

    #[test]
    fn gallery_batch_without_photos_is_reported() {
        // A thumbnail request in which every photo failed still answers, so that the next one follows.
        assert!(matches!(
            gallery_batch_event(KIND_EXTRA, &[], &[], ""),
            Some(PlatformEvent::GalleryBatch(batch)) if batch.photos.is_empty()
        ));
    }

    #[test]
    fn gallery_batch_reads_the_change_stamp() {
        assert_eq!(
            records(KIND_BASE, &base(&[(field::CHANGE_STAMP, 123)]), &[], "")
                .first()
                .and_then(|p| p.change_stamp),
            Some(123)
        );
        assert_eq!(
            records(KIND_BASE, &base(&[]), &[], "")
                .first()
                .and_then(|p| p.change_stamp),
            None
        );
    }

    #[test]
    fn gallery_batch_reads_analysed_and_location_flags() {
        for (flags, analysed, location_read) in
            [(ANALYSED, true, false), (LOCATION_READ, false, true)]
        {
            let mut fields = vec![
                (field::ID, 7),
                (field::FLAGS, flags),
                (field::FACES, 0),
                (field::FACE_AREA, 0),
            ];
            fields.extend(scene_fields([0; SceneInfo::COUNT]));
            let data = row(&fields);
            let photos = records(KIND_EXTRA, &data, &[], "");
            assert_eq!(
                photos.first().map(|p| (p.analysed, p.location_read)),
                Some((analysed, location_read))
            );
        }
    }

    #[test]
    fn gallery_batch_decodes_base_metadata() {
        let photos = records(0, &base(&[]), &["Camera".into()], "");
        assert_eq!(
            photos,
            [PhotoRecord {
                id: 7,
                taken_utc_ms: Some(5555),
                date_exact: true,
                utc_offset_min: Some(60),
                size: Some((4000, 3000)),
                favorite: Some(true),
                bucket: Some("Camera".into()),
                ..PhotoRecord::default()
            }]
        );
    }

    #[test]
    fn gallery_batch_rotates_raw_sizes() {
        for degrees in [90, 270] {
            assert_eq!(
                records(0, &base(&[(7, degrees)]), &[], "")
                    .first()
                    .and_then(|p| p.size),
                Some((3000, 4000))
            );
        }
    }

    #[test]
    fn gallery_batch_filters_small_or_missing_sizes() {
        for dimensions in [(199, 3000), (0, 0), (4000, i64::MIN)] {
            assert!(records(0, &base(&[(5, dimensions.0), (6, dimensions.1)]), &[], "").is_empty());
        }
        assert_eq!(records(0, &base(&[(5, 200), (6, 200)]), &[], "").len(), 1);
    }

    #[test]
    fn gallery_batch_checks_each_date_fallback() {
        for (taken, modified, added, date, exact) in [
            (5555, 12, 13, Some(5555), true),
            (i64::MIN, 12, 13, Some(12_000), false),
            (i64::MIN, i64::MAX, 13, Some(13_000), false),
            (0, 0, 0, None, false),
        ] {
            let photos = records(
                0,
                &base(&[(1, taken), (2, modified), (3, added), (4, 2000)]),
                &[],
                "",
            );
            assert_eq!(
                photos
                    .first()
                    .map(|p| (p.taken_utc_ms, p.date_exact, p.utc_offset_min)),
                date.map(|value| (Some(value), exact, None))
            );
        }
    }

    #[test]
    fn a_full_backlog_batch_is_accepted() {
        let mut rows = vec![-1; 64 * BACKLOG_STRIDE];
        for (id, row) in (1..).zip(rows.as_chunks_mut::<BACKLOG_STRIDE>().0) {
            row[field::ID] = id;
        }
        assert_eq!(rows.len(), 2560);
        assert!(batch_shape_is_valid(KIND_BACKLOG, rows.len(), 0));
        assert_eq!(records(KIND_BACKLOG, &rows, &[], "").len(), 64);
    }

    #[test]
    fn batch_shape_is_checked_against_the_stride_of_its_kind() {
        for (kind, stride) in [
            (KIND_BASE, STRIDE),
            (KIND_EXTRA, STRIDE),
            (KIND_LOCATIONS, STRIDE),
            (KIND_BACKLOG, BACKLOG_STRIDE),
        ] {
            let most = MAX_BATCH_ROWS * stride;
            for values in [0, stride, most] {
                assert!(batch_shape_is_valid(kind, values, MAX_BATCH_STRINGS));
            }
            for values in [1, stride - 1, stride + 1, most + stride, usize::MAX] {
                assert!(!batch_shape_is_valid(kind, values, 0), "{kind}: {values}");
            }
            assert!(!batch_shape_is_valid(kind, stride, MAX_BATCH_STRINGS + 1));
        }
        // One row of one layout is no batch of the other.
        assert!(!batch_shape_is_valid(KIND_BACKLOG, STRIDE, 0));
        assert!(!batch_shape_is_valid(KIND_EXTRA, BACKLOG_STRIDE, 0));
        for kind in [-1, 4, i32::MAX] {
            assert!(!batch_shape_is_valid(kind, 0, 0));
        }
    }

    #[test]
    fn gallery_batch_rejects_malformed_shapes() {
        for (kind, rows, strings) in [
            (9, vec![], vec![]),
            (0, vec![0; STRIDE - 1], vec![]),
            (0, vec![0; STRIDE * 1001], vec![]),
            (0, vec![], vec![String::new(); 513]),
        ] {
            assert!(gallery_batch_event(kind, &rows, &strings, "").is_none());
        }
    }

    #[test]
    fn gallery_batch_ignores_invalid_dictionary_ids() {
        for index in [5, -7] {
            let photos = records(0, &base(&[(9, index)]), &["A".into()], "");
            assert_eq!(photos.first().map(|p| p.bucket.clone()), Some(None));
        }
    }

    #[test]
    fn gallery_batch_drops_invalid_photo_ids() {
        for id in [-1, 0] {
            assert!(records(0, &base(&[(0, id)]), &[], "").is_empty());
        }
    }

    #[test]
    fn gallery_batch_decodes_extra_fields() {
        let dir = std::env::temp_dir();
        let data = row(&[
            (field::ID, 7),
            (field::UTC_OFFSET, 60),
            (field::FLAGS, 6),
            (field::FRONT_CAMERA, 1),
            (field::FACES, 2),
            (field::FACE_AREA, 125_000),
        ]);
        let photos = records(KIND_EXTRA, &data, &[], &dir.to_string_lossy());
        assert_eq!(
            photos,
            [PhotoRecord {
                id: 7,
                utc_offset_min: Some(60),
                front_camera: Some(true),
                faces: Some(FaceInfo {
                    count: 2,
                    largest_area: 0.125
                }),
                thumbnail: Some(dir.join("t-7.jpg")),
                ..PhotoRecord::default()
            }]
        );
        assert_eq!(
            records(1, &row(&[(0, 7), (4, 60), (8, 0)]), &[], "")
                .first()
                .and_then(|p| p.utc_offset_min),
            None
        );
    }

    fn faces_of(count: i64, area: i64) -> Option<FaceInfo> {
        let data = row(&[
            (field::ID, 7),
            (field::FLAGS, 0),
            (field::FACES, count),
            (field::FACE_AREA, area),
        ]);
        records(KIND_EXTRA, &data, &[], "")
            .first()
            .and_then(|photo| photo.faces)
    }

    #[test]
    fn gallery_batch_reads_face_area_in_millionths() {
        for (count, area, share) in [
            (2, 125_000, 0.125),
            (1, 1_000_000, 1.0),
            (1, 0, 0.0),
            (0, -1, 0.0),
        ] {
            let faces = faces_of(count, area);
            assert!(faces.is_some_and(|faces| i64::from(faces.count) == count
                && (faces.largest_area - share).abs() < 1e-6));
        }
    }

    #[test]
    fn gallery_batch_rejects_out_of_range_area() {
        for area in [1_000_001, -2, i64::MAX, i64::MIN] {
            assert_eq!(faces_of(1, area), None);
        }
    }

    #[test]
    fn gallery_batch_keeps_unknown_faces_unknown() {
        for count in [-1, 256, i64::MIN] {
            assert_eq!(faces_of(count, -1), None);
            assert_eq!(faces_of(count, 1000), None);
        }
    }

    fn scene_fields(words: [i64; SceneInfo::COUNT]) -> Vec<(usize, i64)> {
        (field::NATURE..).zip(words).collect()
    }

    fn scene_of(words: [i64; SceneInfo::COUNT]) -> Option<SceneInfo> {
        let mut fields = vec![(field::ID, 7), (field::FLAGS, 0)];
        fields.extend(scene_fields(words));
        let data = row(&fields);
        records(KIND_EXTRA, &data, &[], "")
            .first()
            .and_then(|photo| photo.scene)
    }

    #[test]
    fn gallery_batch_reads_scene_scores_in_millionths() {
        assert_eq!(field::NATURE + SceneInfo::COUNT, STRIDE);
        for (word, score) in [(800_000, 0.8), (0, 0.0), (1_000_000, 1.0), (1, 0.000_001)] {
            assert!(scene_of([word; SceneInfo::COUNT]).is_some_and(|scene| {
                scene
                    .scores()
                    .iter()
                    .all(|found| (found - score).abs() < 1e-6)
            }));
        }
        for index in 0..SceneInfo::COUNT {
            for invalid in [-1, -2, 1_000_001, i64::MAX, i64::MIN] {
                let mut words = [500_000; SceneInfo::COUNT];
                words[index] = invalid;
                assert_eq!(scene_of(words), None, "{index} {invalid}");
            }
        }
    }

    #[test]
    fn analyse_words_carry_faces_and_scene_independently() {
        let faces = FaceInfo {
            count: 3,
            largest_area: 0.123_456,
        };
        let scene = SceneInfo::from_scores([0.65, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.0, 1.0]);
        for faces in [None, Some(faces)] {
            for scene in [None, scene] {
                let [count, area, scene_words @ ..] = analysis_words(Analysis { faces, scene });
                let found = faces_of(count, area);
                assert_eq!(found.is_some(), faces.is_some());
                assert!(found.zip(faces).is_none_or(|(found, faces)| {
                    found.count == faces.count
                        && (found.largest_area - faces.largest_area).abs() < 1e-6
                }));
                let found = scene_of(scene_words);
                assert_eq!(found.is_some(), scene.is_some());
                assert!(found.zip(scene).is_none_or(|(found, scene)| {
                    found
                        .scores()
                        .iter()
                        .zip(scene.scores())
                        .all(|(a, b)| (a - b).abs() < 1e-6)
                }));
            }
        }
        for (count, largest_area) in [(0, 0.0), (1, 0.000_001), (u8::MAX, 1.0)] {
            let [word, area, ..] = analysis_words(Analysis {
                faces: Some(FaceInfo {
                    count,
                    largest_area,
                }),
                scene: None,
            });
            assert!(
                faces_of(word, area).is_some_and(|faces| faces.count == count
                    && (faces.largest_area - largest_area).abs() < 1e-6)
            );
        }
    }

    #[test]
    fn analysed_flag_needs_faces_and_scene() {
        for (faces, nature, expected) in [
            (0, 0, true),
            (2, 500_000, true),
            (-1, 500_000, false),
            (2, -1, false),
            (-1, -1, false),
        ] {
            let mut fields = vec![
                (field::ID, 7),
                (field::FLAGS, ANALYSED),
                (field::FACES, faces),
                (field::FACE_AREA, faces.min(0)),
            ];
            fields.extend(scene_fields([nature; SceneInfo::COUNT]));
            let data = row(&fields);
            let analysed = records(KIND_EXTRA, &data, &[], "")
                .first()
                .map(|photo| photo.analysed);
            assert_eq!(analysed, Some(expected), "{faces} {nature}");
        }
    }

    #[test]
    fn unknown_analysis_becomes_minus_one() {
        assert_eq!(analysis_words(Analysis::default()), [-1; ANALYSIS_WORDS]);
        let invalid = Analysis {
            faces: Some(FaceInfo {
                count: 1,
                largest_area: f32::NAN,
            }),
            scene: SceneInfo::from_scores([0.5; SceneInfo::COUNT]).map(|scene| SceneInfo {
                sunset: f32::NAN,
                ..scene
            }),
        };
        assert_eq!(analysis_words(invalid), [-1; ANALYSIS_WORDS]);
    }

    /// The results of the only load request, after all earlier writes have finished.
    fn load_stored(dir: &Path) -> AnalysisCache {
        let (sender, receiver) = mpsc::channel();
        let store = StoreHandle::spawn(dir.to_path_buf(), move |event| {
            let _ = sender.send(event);
        })
        .unwrap();
        assert!(store.load(model_key(), "gallery-1".into()));
        loop {
            if let StoreEvent::Loaded {
                analysis,
                locations,
                ..
            } = receiver.recv_timeout(Duration::from_secs(10)).unwrap()
            {
                let mut cache = AnalysisCache::default();
                cache.install(analysis, locations);
                return cache;
            }
        }
    }

    #[test]
    fn scene_scan_roundtrip_from_recognizer() {
        let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("models");
        let recognizer = Recognizer::load(&|name| std::fs::read(models.join(name))).unwrap();
        // The deterministic input of the reference files, as RGBA.
        let rgba: Vec<u8> = (0..512 * 384)
            .flat_map(|pixel: usize| {
                let value = |channel| ((pixel * 3 + channel) * 7919 % 256) as u8;
                [value(0), value(1), value(2), u8::MAX]
            })
            .collect();
        let words = recognise_words(Some(&recognizer), &rgba, 512, 384);
        assert_eq!(recognizer.large_runs(), 1);
        assert_eq!(recognizer.take_failure(), None);

        // Computed independently with ONNX Runtime; the small model rejects the pattern as nature.
        let mut expected: Vec<f32> =
            include_str!("../../../../tools/recognition-bench/reference/scenes.tsv")
                .lines()
                .find_map(|line| line.strip_prefix("tinyclip_scores\t"))
                .unwrap()
                .split('\t')
                .map(|value| value.parse().unwrap())
                .collect();
        expected[0] = 0.0;
        let [count, area, scores @ ..] = words;
        assert_eq!(expected.len(), scores.len());
        for (word, expected) in scores.iter().zip(&expected) {
            let score = *word as f32 / MILLIONTHS as f32;
            assert!((score - expected).abs() <= 0.01, "{score} {expected}");
        }

        // Photo 1 is complete, photo 2 lost its faces, photo 3 its scene.
        let analyses = [
            (1, [count, area], scores),
            (2, [UNKNOWN; 2], scores),
            (3, [count, area], [UNKNOWN; SceneInfo::COUNT]),
        ];
        let base_rows: Vec<i64> = (1..=3)
            .flat_map(|id| base(&[(field::ID, id), (field::CHANGE_STAMP, 100)]))
            .collect();
        let extra_rows: Vec<i64> = analyses
            .iter()
            .flat_map(|&(id, [count, area], scene)| {
                let mut fields = vec![
                    (field::ID, id),
                    (field::FLAGS, ANALYSED),
                    (field::FACES, count),
                    (field::FACE_AREA, area),
                ];
                fields.extend(scene_fields(scene));
                row(&fields)
            })
            .collect();
        let merge = |gallery: &mut GalleryState, kind, rows: &[i64]| {
            let Some(PlatformEvent::GalleryBatch(batch)) = gallery_batch_event(kind, rows, &[], "")
            else {
                unreachable!()
            };
            gallery.merge(batch, false);
        };
        let mut gallery = GalleryState::default();
        merge(&mut gallery, KIND_BASE, &base_rows);
        merge(&mut gallery, KIND_EXTRA, &extra_rows);
        let scanned = gallery.snapshot();
        let found: Vec<_> = scanned
            .iter()
            .map(|photo| (photo.faces.is_some(), photo.scene.map(analysis_scene)))
            .collect();
        let scene = Some(scores);
        assert_eq!(found, [(true, scene), (false, scene), (true, None)]);
        for id in 1..=3 {
            gallery.cache.store_colors(id, None);
        }

        let dir = std::env::temp_dir().join(format!("dimuli-roundtrip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = StoreHandle::spawn(dir.clone(), |_| {}).unwrap();
        store.save_analysis(AnalysisSnapshot {
            model_key: model_key(),
            gallery_version: "gallery-1".into(),
            entries: gallery.cache.complete_results().0,
        });
        // Dropping joins the writer.
        drop(store);
        let cache = load_stored(&dir);
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(
            cache.known(false, 10),
            [KnownPhoto { id: 1, stamp: 100 }],
            "only the complete photo is skipped by the next scan"
        );
        let mut restarted = GalleryState::default();
        restarted.cache.install(cache.entries, cache.locations);
        merge(&mut restarted, KIND_BASE, &base_rows);
        let restored = restarted.snapshot();
        assert_eq!(
            restored.first().and_then(|photo| photo.scene),
            scanned.first().and_then(|photo| photo.scene)
        );
        assert_eq!(
            restored
                .first()
                .and_then(|photo| photo.scene.map(analysis_scene)),
            scene
        );
    }

    /// The scene words of one result, to compare all nine scores exactly.
    fn analysis_scene(scene: SceneInfo) -> [i64; SceneInfo::COUNT] {
        let [_, _, words @ ..] = analysis_words(Analysis {
            faces: None,
            scene: Some(scene),
        });
        words
    }

    #[test]
    fn scene_wire_rejects_partial_scores() {
        // Also the rows of the former layout with one scene word are no longer read.
        for length in [18, STRIDE - 1, STRIDE + 1, 2 * STRIDE - 1] {
            assert_eq!(
                gallery_batch_event(KIND_EXTRA, &vec![0; length], &[], ""),
                None,
                "{length}"
            );
        }

        let extra = |scene| {
            let mut fields = vec![
                (field::ID, 1),
                (field::FLAGS, ANALYSED),
                (field::FACES, 1),
                (field::FACE_AREA, 1000),
            ];
            fields.extend(scene_fields(scene));
            row(&fields)
        };
        let merge = |gallery: &mut GalleryState, kind, row: &[i64]| {
            let Some(PlatformEvent::GalleryBatch(batch)) = gallery_batch_event(kind, row, &[], "")
            else {
                unreachable!()
            };
            gallery.merge(batch, false);
        };
        let complete = [500_000; SceneInfo::COUNT];
        for index in 0..SceneInfo::COUNT {
            for invalid in [UNKNOWN, 1_000_001] {
                let mut partial = complete;
                partial[index] = invalid;
                let mut gallery = GalleryState::default();
                merge(
                    &mut gallery,
                    KIND_BASE,
                    &base(&[(field::ID, 1), (field::CHANGE_STAMP, 100)]),
                );
                merge(&mut gallery, KIND_EXTRA, &extra(partial));
                gallery.cache.store_colors(1, None);
                let found = gallery.snapshot();
                assert!(
                    found
                        .first()
                        .is_some_and(|p| p.faces.is_some() && p.scene.is_none()),
                    "{index} {invalid}"
                );
                assert!(gallery.cache.known(false, 10).is_empty());
                assert!(gallery.cache.complete_results().0.is_empty());

                // The next scan delivers all scores, and only then is the photo done.
                merge(&mut gallery, KIND_EXTRA, &extra(complete));
                assert_eq!(gallery.cache.known(false, 10).len(), 1);
            }
        }

        // The sending side does not let a single bad value through either.
        let Some(scene) = SceneInfo::from_scores([0.5; SceneInfo::COUNT]) else {
            unreachable!()
        };
        for index in 0..SceneInfo::COUNT {
            for invalid in [f32::NAN, f32::INFINITY, -0.1, 1.1] {
                let mut scores = scene.scores();
                scores[index] = invalid;
                let [
                    nature,
                    mountain,
                    beach,
                    city,
                    water,
                    forest,
                    animal,
                    food,
                    sunset,
                ] = scores;
                let words = analysis_words(Analysis {
                    faces: Some(FaceInfo {
                        count: 2,
                        largest_area: 0.5,
                    }),
                    scene: Some(SceneInfo {
                        nature,
                        mountain,
                        beach,
                        city,
                        water,
                        forest,
                        animal,
                        food,
                        sunset,
                    }),
                });
                let [count, area, scene_words @ ..] = words;
                assert_eq!((count, area), (2, 500_000));
                assert_eq!(
                    scene_words,
                    [UNKNOWN; SceneInfo::COUNT],
                    "{index} {invalid}"
                );
            }
        }
    }

    #[test]
    fn a_failed_model_load_gives_unknown() {
        let loaded = Recognizer::load(&|_| Err(io::ErrorKind::NotFound.into())).ok();
        assert!(loaded.is_none());
        assert_eq!(
            recognise_words(loaded.as_ref(), &[0; 4], 1, 1),
            [-1; ANALYSIS_WORDS]
        );
    }

    #[test]
    fn gallery_progress_rejects_negative_numbers() {
        assert_eq!(
            gallery_progress_event(3, 320, 963),
            Some(PlatformEvent::GalleryProgress {
                token: 3,
                done: 320,
                total: 963
            })
        );
        for (token, done, total) in [(-1, 0, 1), (1, -1, 1), (1, 0, -1)] {
            assert_eq!(gallery_progress_event(token, done, total), None);
        }
    }

    #[test]
    fn analyse_input_is_checked() {
        assert!(analyse_input_is_valid(1, 1, 4));
        assert!(analyse_input_is_valid(512, 512, 512 * 512 * 4));
        for (width, height, length) in [
            (0, 1, 0),
            (1, 0, 0),
            (513, 1, 513 * 4),
            (1, 513, 513 * 4),
            (-1, -1, 4),
            (i32::MIN, i32::MAX, 0),
            (2, 2, 15),
            (2, 2, 17),
        ] {
            assert!(!analyse_input_is_valid(width, height, length));
        }
    }

    #[test]
    fn oversized_assets_are_rejected() {
        assert_eq!(read_limited(&[1, 2, 3][..], 3).ok(), Some(vec![1, 2, 3]));
        assert!(read_limited(&[1, 2, 3, 4][..], 3).is_err());
    }

    #[test]
    fn gallery_batch_validates_gps() {
        for (lat, lon) in [(950_000_000, 1), (1, 2_000_000_000), (0, 0), (i64::MIN, 1)] {
            assert!(
                records(
                    1,
                    &row(&[(0, 7), (11, lat), (12, lon), (13, 23500)]),
                    &[],
                    ""
                )
                .first()
                .is_some_and(|p| p.gps.is_none() && p.altitude_m.is_none())
            );
        }
        let gps = row(&[(0, 7), (11, 473_769_000), (12, 85_417_000), (13, 23500)]);
        let photos = records(1, &gps, &[], "");
        assert!(photos.first().is_some_and(|p| {
            p.gps
                .is_some_and(|g| (g.lat - 47.3769).abs() < 1e-8 && (g.lon - 8.5417).abs() < 1e-8)
                && p.altitude_m
                    .is_some_and(|a| (a - 2350.0).abs() < f32::EPSILON)
        }));
        let invalid_altitude = row(&[(0, 7), (11, 1), (12, 1), (13, 99999)]);
        assert!(
            records(1, &invalid_altitude, &[], "")
                .first()
                .is_some_and(|p| p.gps.is_some() && p.altitude_m.is_none())
        );
    }

    #[test]
    fn gallery_batch_location_rows_only_carry_gps() {
        let data = row(&[
            (0, 7),
            (8, 7),
            (4, 60),
            (14, 2),
            (15, 4000),
            (11, 10_000_000),
            (12, 20_000_000),
        ]);
        let dir = std::env::temp_dir();
        let photos = records(2, &data, &[], &dir.to_string_lossy());
        assert_eq!(
            photos,
            [PhotoRecord {
                id: 7,
                gps: Some(collage_core::suggest::GeoPoint { lat: 1.0, lon: 2.0 }),
                ..PhotoRecord::default()
            }]
        );
    }

    #[test]
    fn gallery_batch_ignores_relative_or_empty_thumbnail_dirs() {
        for dir in ["", "relative"] {
            assert!(
                records(1, &row(&[(0, 7), (8, 2)]), &[], dir)
                    .first()
                    .is_some_and(|p| p.thumbnail.is_none())
            );
        }
    }

    #[test]
    fn front_camera_word_distinguishes_unknown_from_the_back_camera() {
        for (word, expected) in [
            (1, Some(true)),
            (0, Some(false)),
            (-1, None),
            (2, None),
            (i64::MIN, None),
        ] {
            let data = row(&[(field::ID, 7), (field::FRONT_CAMERA, word)]);
            let photos = records(KIND_EXTRA, &data, &[], "");
            assert_eq!(
                photos.first().and_then(|photo| photo.front_camera),
                expected
            );
        }
    }

    #[test]
    fn lens_code_rejects_lengths_outside_the_buffer() {
        let head = b"II\x2a\0\x08\0\0\0\x01\0\x34\xa4\x02\0\x06\0\0\0\x1a\0\0\0\0\0\0\0front\0";
        let length = i32::try_from(head.len()).unwrap();
        assert_eq!(front_camera_code(head, length), 2);
        for length in [-1, 0, 10, length + 1, i32::MAX] {
            assert_eq!(front_camera_code(head, length), 0, "{length}");
        }
        let other = b"II\x2a\0\x08\0\0\0\x01\0\x34\xa4\x02\0\x05\0\0\0\x1a\0\0\0\0\0\0\0back\0";
        assert_eq!(
            front_camera_code(other, i32::try_from(other.len()).unwrap()),
            1
        );
    }

    #[test]
    fn access_facts_decodes_each_bit() {
        for (bits, expected) in [
            (1, (true, false, false, false)),
            (2, (false, true, false, false)),
            (4, (false, false, true, false)),
            (8, (false, false, false, true)),
            (15, (true, true, true, true)),
            (0, (false, false, false, false)),
            (-1, (false, false, false, false)),
            (16 | 4, (false, false, true, false)),
        ] {
            let facts = access_facts(bits);
            assert_eq!(
                (
                    facts.images,
                    facts.selected,
                    facts.rationale,
                    facts.location
                ),
                expected
            );
        }
    }

    #[test]
    fn picked_paths_carry_the_failed_copy_count() {
        assert_eq!(
            images_picked_event(vec!["/c/img-0".into()], 2),
            PlatformEvent::ImagesPicked {
                paths: vec![PathBuf::from("/c/img-0")],
                failed: 2
            }
        );
    }

    #[test]
    fn all_copies_failed_maps_to_no_images_loaded() {
        assert_eq!(
            images_picked_event(vec![], 3),
            PlatformEvent::PickFailed(crate::texts::NO_IMAGES_LOADED.to_owned())
        );
    }

    #[test]
    fn negative_failed_count_counts_as_zero() {
        assert_eq!(
            images_picked_event(vec!["/c/img-0".into()], -5),
            PlatformEvent::ImagesPicked {
                paths: vec![PathBuf::from("/c/img-0")],
                failed: 0
            }
        );
    }

    #[test]
    fn picked_paths_become_images_picked_event() {
        let event = images_picked_event(
            vec![
                "/c/picked/img-0".to_owned(),
                "/c/picked/img-1".to_owned(),
                "/c/picked/img-2".to_owned(),
            ],
            0,
        );
        assert_eq!(
            event,
            PlatformEvent::ImagesPicked {
                paths: vec![
                    PathBuf::from("/c/picked/img-0"),
                    PathBuf::from("/c/picked/img-1"),
                    PathBuf::from("/c/picked/img-2"),
                ],
                failed: 0
            }
        );
    }

    #[test]
    fn picked_empty_list_means_cancelled() {
        assert_eq!(
            images_picked_event(Vec::new(), 0),
            PlatformEvent::ImagesPicked {
                paths: Vec::new(),
                failed: 0
            }
        );
    }

    #[test]
    fn picked_empty_strings_are_dropped() {
        let event = images_picked_event(vec![String::new(), "/c/picked/img-0".to_owned()], 0);
        assert_eq!(
            event,
            PlatformEvent::ImagesPicked {
                paths: vec![PathBuf::from("/c/picked/img-0")],
                failed: 1
            }
        );
    }

    #[test]
    fn picked_failure_carries_pick_failed_text() {
        assert_eq!(
            pick_failed_event(),
            PlatformEvent::PickFailed(crate::texts::PICK_FAILED.to_owned())
        );
    }

    #[test]
    fn saved_ok_maps_to_saved_ok() {
        assert_eq!(saved_event(true), PlatformEvent::Saved(Ok(())));
    }

    #[test]
    fn saved_failure_carries_save_failed_text() {
        assert_eq!(
            saved_event(false),
            PlatformEvent::Saved(Err(crate::texts::SAVE_FAILED.to_owned()))
        );
    }

    #[test]
    fn shared_ok_maps_to_shared_ok() {
        assert_eq!(shared_event(true), PlatformEvent::Shared(Ok(())));
    }

    #[test]
    fn shared_failure_carries_share_failed_text() {
        assert_eq!(
            shared_event(false),
            PlatformEvent::Shared(Err(crate::texts::SHARE_FAILED.to_owned()))
        );
    }

    /// A free sample photo of the comparison program, scaled like a gallery thumbnail and analysed
    /// with the real models. The file name is its SHA-256, so the test cannot run on other pixels.
    fn sample_words(
        recognizer: &Recognizer,
        folder: &str,
        hash: &str,
    ) -> Result<[i64; ANALYSIS_WORDS], Box<dyn std::error::Error>> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/recognition-bench/sample")
            .join(folder)
            .join(format!("{hash}.jpg"));
        let sum = std::process::Command::new("sha256sum")
            .arg(&path)
            .output()?;
        assert!(
            sum.stdout.starts_with(hash.as_bytes()),
            "missing or changed sample {}; see tools/recognition-bench/README.md",
            path.display()
        );
        let preview = image::open(&path)?
            .thumbnail(MAX_ANALYSIS_EDGE, MAX_ANALYSIS_EDGE)
            .to_rgba8();
        Ok(recognise_words(
            Some(recognizer),
            preview.as_raw(),
            preview.width(),
            preview.height(),
        ))
    }

    /// Feeds analysed photos, ten minutes apart, through the batches of a gallery scan.
    fn scan(
        gallery: &mut GalleryState,
        words: &[[i64; ANALYSIS_WORDS]],
        location: &[(usize, i64)],
    ) {
        let allowed = !location.is_empty();
        let mut base_rows = Vec::new();
        let mut extra_rows = Vec::new();
        for (id, &[count, area, scores @ ..]) in (1_i64..).zip(words) {
            base_rows.extend(base(&[
                (field::ID, id),
                (field::DATE_TAKEN, 1_700_000_000_000 + id * 600_000),
                (field::CHANGE_STAMP, 100),
            ]));
            let mut fields = vec![
                (field::ID, id),
                (field::FLAGS, ANALYSED),
                (field::FACES, count),
                (field::FACE_AREA, area),
            ];
            fields.extend(scene_fields(scores));
            fields.extend_from_slice(location);
            extra_rows.extend(row(&fields));
        }
        for (kind, rows) in [(KIND_BASE, base_rows), (KIND_EXTRA, extra_rows)] {
            let Some(PlatformEvent::GalleryBatch(batch)) =
                gallery_batch_event(kind, &rows, &[], "")
            else {
                unreachable!()
            };
            gallery.merge(batch, allowed);
        }
    }

    #[test]
    #[ignore = "needs the public sample photos: tools/recognition-bench/scripts/fetch-models.sh --sample"]
    fn mountain_tracer_from_pixels_to_catalog() -> Result<(), Box<dyn std::error::Error>> {
        const MOUNTAINS: [&str; 3] = [
            // Denali behind a pond, a lake below a rock wall, a glacier valley.
            "1ca86929e1ed252c95d1558da355c0ccbc4092c07e0f5e313da8bbad828b7210",
            "93612e1607e7c25551542e8d45e287e00ab8624693b4a6aff0fcc088adc4e436",
            "fd77b814e1177a61ae790c9377607f3388ce1656141ae3345394660d094f5467",
        ];
        const NO_MOUNTAIN: &str =
            "9ffa37b9903dcae4395287baf548000b4abc0f88f993350c03b372ec14401a4e";
        // For this test only, independent of the release thresholds: between these three photos
        // (0.93 and more) and the highest of the other sample photos (0.85, seen from orbit).
        let mut params = SuggestParams::default();
        params.motif_thresholds[0] = 0.89;
        let today = today_from(1_700_100_000_000, 0);

        let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("models");
        let recognizer = Recognizer::load(&|name| std::fs::read(models.join(name)))?;
        let words = MOUNTAINS
            .iter()
            .map(|hash| sample_words(&recognizer, "landscape", hash))
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(recognizer.take_failure(), None);
        let mut gallery = GalleryState::default();
        scan(&mut gallery, &words, &[]);
        for id in 1..=3 {
            gallery.cache.store_colors(id, None);
        }

        let dir = std::env::temp_dir().join(format!("dimuli-tracer-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let store = StoreHandle::spawn(dir.clone(), |_| {})?;
        store.save_analysis(AnalysisSnapshot {
            model_key: model_key(),
            gallery_version: "gallery-1".into(),
            entries: gallery.cache.complete_results().0,
        });
        // Dropping joins the writer.
        drop(store);
        let cache = load_stored(&dir);
        std::fs::remove_dir_all(&dir)?;
        assert_eq!(cache.known(false, 10).len(), 3);

        let mut restarted = GalleryState::default();
        restarted.cache.install(cache.entries, cache.locations);
        for id in 1..=3 {
            let mut row = base(&[(field::ID, id), (field::CHANGE_STAMP, 100)]);
            row[field::DATE_TAKEN] = 1_700_000_000_000 + id * 600_000;
            let Some(PlatformEvent::GalleryBatch(batch)) =
                gallery_batch_event(KIND_BASE, &row, &[], "")
            else {
                unreachable!()
            };
            restarted.merge(batch, false);
        }
        let photos = restarted.snapshot();
        assert!(photos.iter().all(|photo| photo.gps.is_none()));
        for photo in photos.iter() {
            println!("photo {}: {:?} {:?}", photo.id, photo.faces, photo.scene);
        }
        restarted.suggestions = suggest(&photos, today, &params);
        let rows = criterion_rows(&restarted, Criterion::Mountains);
        assert_eq!(rows.len(), 1);
        let card = rows
            .first()
            .and_then(|&index| restarted.suggestions.get(index));
        assert_eq!(
            card.map(|card| card.photos.as_slice()),
            Some(&[1, 2, 3][..])
        );
        let entry = catalog_entries(&restarted, false, &params)
            .into_iter()
            .find(|entry| entry.criterion == Criterion::Mountains);
        assert!(entry.is_some_and(|entry| entry.count == 1
            && entry.reason.is_none()
            && !entry.location_button));

        // A high place without mountains in the picture is no mountain suggestion.
        let other = sample_words(&recognizer, "other", NO_MOUNTAIN)?;
        let mut high = GalleryState::default();
        scan(
            &mut high,
            &[other; 3],
            &[
                (field::LATITUDE, 465_000_000),
                (field::LONGITUDE, 80_000_000),
                (field::ALTITUDE, 35_000),
            ],
        );
        let photos = high.snapshot();
        assert_eq!(photos.len(), 3);
        assert!(photos.iter().all(|photo| photo.scene.is_some()
            && photo.altitude_m.is_some_and(|m| (m - 3500.0).abs() < 0.1)));
        high.suggestions = suggest(&photos, today, &params);
        assert!(criterion_rows(&high, Criterion::Mountains).is_empty());
        let entry = catalog_entries(&high, true, &params)
            .into_iter()
            .find(|entry| entry.criterion == Criterion::Mountains);
        assert!(entry.is_some_and(|entry| entry.count == 0 && entry.reason.is_some()));
        Ok(())
    }
}
