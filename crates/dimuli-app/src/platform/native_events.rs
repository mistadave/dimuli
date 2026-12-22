//! Maps results reported by the Kotlin side to [`PlatformEvent`]s.
//!
//! Pure functions, so the mapping is covered by host tests; the JNI glue in `android.rs` stays thin.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use collage_core::front_camera;
use collage_core::suggest::{FaceInfo, GeoPoint, SceneInfo};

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

/// What `native_front_camera` returns for the first `length` bytes of a file: 0 unknown, 1 not the front
/// camera, 2 front camera. Unknown is 0 because that is what a failed native call yields.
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
pub(super) const STRIDE: usize = 18;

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
    pub(super) const NATURE: usize = 17;
}
/// Fixed-point scale of the face area and nature shares in a row.
const MILLIONTHS: i64 = 1_000_000;
/// Marks an unknown count, area or nature share.
const UNKNOWN: i64 = -1;
/// Limits input copied from the Java arrays.
pub(super) const MAX_BATCH_ROWS: usize = 1000;
pub(super) const MAX_BATCH_STRINGS: usize = 512;
const KIND_BASE: i32 = 0;
const KIND_EXTRA: i32 = 1;
const KIND_LOCATIONS: i32 = 2;
const FAVORITE: i64 = 1;
const THUMBNAIL: i64 = 2;
const EXIF_OFFSET: i64 = 4;
const ANALYSED: i64 = 8;
const LOCATION_READ: i64 = 16;
const MIN_EDGE: u32 = 200;

/// Decodes the fixed-width batches described in GalleryScanner.kt's KDoc.
/// Malformed batch shapes are rejected. Malformed rows are skipped independently.
pub(super) fn gallery_batch_event(
    kind: i32,
    data: &[i64],
    strings: &[String],
    dir: &str,
) -> Option<PlatformEvent> {
    let kind = match kind {
        KIND_BASE => BatchKind::Base,
        KIND_EXTRA => BatchKind::Extra,
        KIND_LOCATIONS => BatchKind::Locations,
        _ => return None,
    };
    let (rows, trailing) = data.as_chunks::<STRIDE>();
    if !trailing.is_empty() || rows.len() > MAX_BATCH_ROWS || strings.len() > MAX_BATCH_STRINGS {
        return None;
    }
    let dictionary: Vec<Arc<str>> = strings
        .iter()
        .map(|value| Arc::from(value.as_str()))
        .collect();
    let dir = Path::new(dir);
    let photos = rows
        .iter()
        .filter_map(|row| gallery_record(kind, row, &dictionary, dir))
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
    let nature = row[field::NATURE];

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
    if kind == BatchKind::Extra {
        if flags & EXIF_OFFSET != 0 {
            photo.utc_offset_min = offset;
        }
        photo.front_camera = match front_camera {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        };
        photo.faces = face_info(face_count, face_area);
        photo.scene = scene_info(nature);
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

/// Reads the nature word of a row; anything outside 0 to one million stays unknown.
fn scene_info(nature: i64) -> Option<SceneInfo> {
    (0..=MILLIONTHS).contains(&nature).then(|| SceneInfo {
        nature: scaled_f32(nature as f64 / MILLIONTHS as f64),
    })
}

fn millionths(share: f32) -> i64 {
    (f64::from(share).clamp(0.0, 1.0) * MILLIONTHS as f64).round() as i64
}

/// The three numbers `native_analyse` returns: face count, largest face area and nature share,
/// both shares in millionths. Faces and scene are unknown independently of each other.
pub(super) fn analysis_words(analysis: Analysis) -> [i64; 3] {
    let [count, area] = match analysis.faces {
        Some(faces) if faces.largest_area.is_finite() => {
            [i64::from(faces.count), millionths(faces.largest_area)]
        }
        _ => [UNKNOWN; 2],
    };
    let nature = match analysis.scene {
        Some(scene) if scene.nature.is_finite() => millionths(scene.nature),
        _ => UNKNOWN,
    };
    [count, area, nature]
}

/// Analyses a preview into the numbers of [`analysis_words`]; unknown without a recogniser.
pub(super) fn recognise_words(
    recognizer: Option<&Recognizer>,
    rgba: &[u8],
    width: u32,
    height: u32,
) -> [i64; 3] {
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
            let data = row(&[
                (field::ID, 7),
                (field::FLAGS, flags),
                (field::FACES, 0),
                (field::FACE_AREA, 0),
                (field::NATURE, 0),
            ]);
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

    fn scene_of(nature: i64) -> Option<SceneInfo> {
        let data = row(&[(field::ID, 7), (field::FLAGS, 0), (field::NATURE, nature)]);
        records(KIND_EXTRA, &data, &[], "")
            .first()
            .and_then(|photo| photo.scene)
    }

    #[test]
    fn gallery_batch_reads_nature_in_millionths() {
        for (word, nature) in [(800_000, 0.8), (0, 0.0), (1_000_000, 1.0), (1, 0.000_001)] {
            assert!(scene_of(word).is_some_and(|scene| (scene.nature - nature).abs() < 1e-6));
        }
        for word in [-1, -2, 1_000_001, i64::MAX, i64::MIN] {
            assert_eq!(scene_of(word), None, "{word}");
        }
    }

    #[test]
    fn analyse_words_carry_faces_and_scene_independently() {
        let faces = FaceInfo {
            count: 3,
            largest_area: 0.123_456,
        };
        let scene = SceneInfo { nature: 0.654_321 };
        for faces in [None, Some(faces)] {
            for scene in [None, Some(scene)] {
                let [count, area, nature] = analysis_words(Analysis { faces, scene });
                let found = faces_of(count, area);
                assert_eq!(found.is_some(), faces.is_some());
                assert!(found.zip(faces).is_none_or(|(found, faces)| {
                    found.count == faces.count
                        && (found.largest_area - faces.largest_area).abs() < 1e-6
                }));
                let found = scene_of(nature);
                assert_eq!(found.is_some(), scene.is_some());
                assert!(
                    found
                        .zip(scene)
                        .is_none_or(|(found, scene)| (found.nature - scene.nature).abs() < 1e-6)
                );
            }
        }
        for (count, largest_area) in [(0, 0.0), (1, 0.000_001), (u8::MAX, 1.0)] {
            let [word, area, _] = analysis_words(Analysis {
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
            let data = row(&[
                (field::ID, 7),
                (field::FLAGS, ANALYSED),
                (field::FACES, faces),
                (field::FACE_AREA, faces.min(0)),
                (field::NATURE, nature),
            ]);
            let analysed = records(KIND_EXTRA, &data, &[], "")
                .first()
                .map(|photo| photo.analysed);
            assert_eq!(analysed, Some(expected), "{faces} {nature}");
        }
    }

    #[test]
    fn unknown_analysis_becomes_minus_one() {
        assert_eq!(analysis_words(Analysis::default()), [-1, -1, -1]);
        let invalid = Analysis {
            faces: Some(FaceInfo {
                count: 1,
                largest_area: f32::NAN,
            }),
            scene: Some(SceneInfo { nature: f32::NAN }),
        };
        assert_eq!(analysis_words(invalid), [-1, -1, -1]);
    }

    #[test]
    fn a_failed_model_load_gives_unknown() {
        let loaded = Recognizer::load(&|_| Err(io::ErrorKind::NotFound.into())).ok();
        assert!(loaded.is_none());
        assert_eq!(
            recognise_words(loaded.as_ref(), &[0; 4], 1, 1),
            [-1, -1, -1]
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
    fn front_camera_word_distinguishes_unknown_from_another_camera() {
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
}
