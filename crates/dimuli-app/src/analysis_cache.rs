//! In-memory recognition results keyed by photo identity and modification stamp.

use std::collections::{BTreeMap, BTreeSet};

use collage_core::suggest::{ColorStats, FaceInfo, GeoPoint, PhotoInfo, SceneInfo};

use crate::platform::{KnownPhoto, PhotoRecord};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AnalysisEntry {
    pub(crate) stamp: i64,
    pub(crate) size: (u32, u32),
    pub(crate) faces: Option<FaceInfo>,
    pub(crate) scene: Option<SceneInfo>,
    pub(crate) colors: Option<ColorStats>,
    pub(crate) colors_failed: bool,
    pub(crate) front_camera: Option<bool>,
    pub(crate) exif_offset_min: Option<i16>,
    pub(crate) analysed: bool,
    /// The picture could not be decoded at this stamp; it counts as finished.
    pub(crate) unreadable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LocationEntry {
    pub(crate) stamp: i64,
    pub(crate) size: (u32, u32),
    pub(crate) gps: Option<GeoPoint>,
    pub(crate) altitude_m: Option<f32>,
}

#[derive(Debug, Default)]
pub(crate) struct AnalysisCache {
    pub(crate) entries: BTreeMap<u64, AnalysisEntry>,
    pub(crate) locations: BTreeMap<u64, LocationEntry>,
    pub(crate) gallery_version: Option<String>,
    /// The analyses changed since they were last handed to the storage.
    pub(crate) analysis_changed: bool,
    /// The same for the places; each has its own file.
    pub(crate) locations_changed: bool,
}

impl AnalysisCache {
    pub(crate) fn changed(&self) -> bool {
        self.analysis_changed || self.locations_changed
    }

    /// Both files have to be written again, e.g. after a new storage consent.
    pub(crate) fn mark_changed(&mut self) {
        self.analysis_changed = true;
        self.locations_changed = true;
    }

    /// Takes over stored results; what this run already measured wins.
    pub(crate) fn install(
        &mut self,
        analysis: BTreeMap<u64, AnalysisEntry>,
        locations: BTreeMap<u64, LocationEntry>,
    ) {
        for (id, mut entry) in analysis {
            // The stored flag alone is not trusted: the next scan has to retry a record without
            // both results.
            entry.analysed &= entry.faces.is_some() && entry.scene.is_some();
            self.entries.entry(id).or_insert(entry);
        }
        for (id, location) in locations {
            self.locations.entry(id).or_insert(location);
        }
    }

    /// The analyses worth storing: those with both faces and scene, and unreadable photos. A copy made
    /// in the UI thread, so only for a file that changed.
    pub(crate) fn complete_analyses(&self) -> BTreeMap<u64, AnalysisEntry> {
        self.entries
            .iter()
            .filter(|(_, entry)| {
                entry.unreadable
                    || (entry.analysed && entry.faces.is_some() && entry.scene.is_some())
            })
            .map(|(&id, entry)| (id, entry.clone()))
            .collect()
    }

    /// The places worth storing: every location that no analysis contradicts. A location must not depend
    /// on a complete analysis: a model or format change drops all analyses, and places outside the
    /// analysis window would not be read again.
    pub(crate) fn complete_locations(&self) -> BTreeMap<u64, LocationEntry> {
        self.locations
            .iter()
            .filter(|(id, location)| {
                self.entries.get(id).is_none_or(|entry| {
                    entry.stamp == location.stamp && entry.size == location.size
                })
            })
            .map(|(&id, location)| (id, location.clone()))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn complete_results(
        &self,
    ) -> (BTreeMap<u64, AnalysisEntry>, BTreeMap<u64, LocationEntry>) {
        (self.complete_analyses(), self.complete_locations())
    }

    pub(crate) fn apply_to(
        &self,
        photo: &mut PhotoInfo,
        stamp: i64,
        location_allowed: bool,
    ) -> bool {
        let mut colors_failed = false;
        if let Some(entry) = self.entries.get(&photo.id)
            && entry.stamp == stamp
            && entry.size == photo.size
        {
            photo.faces = entry.faces;
            photo.scene = entry.scene;
            photo.colors = entry.colors;
            photo.front_camera = entry.front_camera;
            if let Some(offset) = entry.exif_offset_min {
                photo.utc_offset_min = offset;
            }
            colors_failed = entry.colors_failed;
        }
        if location_allowed
            && let Some(location) = self.locations.get(&photo.id)
            && location.stamp == stamp
            && location.size == photo.size
        {
            photo.gps = location.gps;
            photo.altitude_m = location.altitude_m;
        }
        colors_failed
    }

    pub(crate) fn store_extra(&mut self, photo: &PhotoInfo, stamp: i64, record: &PhotoRecord) {
        let previous = self.entries.get(&photo.id).cloned();
        let entry = self.entries.entry(photo.id).or_insert(AnalysisEntry {
            stamp,
            size: photo.size,
            faces: None,
            scene: None,
            colors: None,
            colors_failed: false,
            front_camera: None,
            exif_offset_min: None,
            analysed: false,
            unreadable: false,
        });
        entry.size = photo.size;
        entry.faces = photo.faces;
        entry.scene = photo.scene;
        entry.front_camera = photo.front_camera;
        if record.utc_offset_min.is_some() {
            entry.exif_offset_min = record.utc_offset_min;
        }
        entry.analysed |= record.analysed;
        if record.colors.is_some() {
            entry.colors = record.colors;
            entry.colors_failed = false;
        }
        entry.unreadable = !entry.analysed && (entry.unreadable || record.unreadable);
        self.analysis_changed |= previous.as_ref() != Some(entry);
    }

    pub(crate) fn store_colors(&mut self, id: u64, colors: Option<ColorStats>) {
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.colors = colors;
            entry.colors_failed = colors.is_none();
            self.analysis_changed = true;
        }
    }

    pub(crate) fn store_location(&mut self, photo: &PhotoInfo, stamp: i64) {
        let entry = LocationEntry {
            stamp,
            size: photo.size,
            gps: photo.gps,
            altitude_m: photo.altitude_m,
        };
        if self.locations.get(&photo.id) != Some(&entry) {
            self.locations.insert(photo.id, entry);
            self.locations_changed = true;
        }
    }

    pub(crate) fn known(&self, with_location: bool, limit: usize) -> Vec<KnownPhoto> {
        let mut known: Vec<_> = self
            .entries
            .iter()
            .filter(|(id, entry)| {
                entry.unreadable
                    || (entry.analysed
                        && (entry.colors.is_some() || entry.colors_failed)
                        && (!with_location
                            || self.locations.get(id).is_some_and(|location| {
                                location.stamp == entry.stamp && location.size == entry.size
                            })))
            })
            .map(|(&id, entry)| KnownPhoto {
                id,
                stamp: entry.stamp,
            })
            .collect();
        known.sort_unstable_by_key(|photo| std::cmp::Reverse((photo.stamp, photo.id)));
        known.truncate(limit);
        known
    }

    /// Photos with a stored location answer, also "no GPS". Separate from [`Self::known`]: a place says
    /// nothing about whether the photo was analysed.
    pub(crate) fn known_locations(&self, limit: usize) -> Vec<KnownPhoto> {
        self.locations
            .iter()
            .take(limit)
            .map(|(&id, location)| KnownPhoto {
                id,
                stamp: location.stamp,
            })
            .collect()
    }

    pub(crate) fn remove(&mut self, id: u64) {
        let entry = self.entries.remove(&id);
        let location = self.locations.remove(&id);
        self.analysis_changed |= entry.is_some();
        self.locations_changed |= location.is_some();
    }

    pub(crate) fn retain(&mut self, seen: &BTreeSet<u64>) {
        let before = (self.entries.len(), self.locations.len());
        self.entries.retain(|id, _| seen.contains(id));
        self.locations.retain(|id, _| seen.contains(id));
        self.analysis_changed |= before.0 != self.entries.len();
        self.locations_changed |= before.1 != self.locations.len();
    }

    pub(crate) fn clear_locations(&mut self) {
        self.locations.clear();
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.clear_locations();
    }

    pub(crate) fn sync_version(&mut self, version: Option<String>) -> bool {
        let changed = version.is_none() || self.gallery_version != version;
        if changed {
            self.clear();
        }
        self.gallery_version = version;
        changed
    }
}

pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo() -> PhotoInfo {
        PhotoInfo {
            id: 7,
            taken_utc_ms: 0,
            utc_offset_min: 0,
            date_exact: false,
            size: (640, 480),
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

    fn complete_cache() -> AnalysisCache {
        let mut cache = AnalysisCache::default();
        let mut photo = photo();
        photo.faces = Some(FaceInfo {
            count: 2,
            largest_area: 0.1,
        });
        photo.scene = SceneInfo::from_scores([0.8; SceneInfo::COUNT]);
        photo.front_camera = Some(true);
        photo.gps = Some(GeoPoint {
            lat: 46.0,
            lon: 8.0,
        });
        cache.store_extra(
            &photo,
            100,
            &PhotoRecord {
                analysed: true,
                utc_offset_min: Some(60),
                ..PhotoRecord::default()
            },
        );
        cache.store_colors(
            photo.id,
            Some(ColorStats {
                mean_saturation: 0.5,
                saturated_share: 0.5,
                hue_share: [0.0; 12],
            }),
        );
        cache.store_location(&photo, 100);
        cache
    }

    #[test]
    fn cache_applies_a_matching_entry() {
        let cache = complete_cache();
        let mut photo = photo();
        cache.apply_to(&mut photo, 100, true);
        assert_eq!(photo.faces.map(|f| f.count), Some(2));
        assert!(photo.scene.is_some() && photo.colors.is_some() && photo.gps.is_some());
        assert_eq!(photo.utc_offset_min, 60);
        assert_eq!(photo.front_camera, Some(true));
    }

    #[test]
    fn cache_ignores_other_stamps_or_sizes() {
        let cache = complete_cache();
        let mut other = photo();
        cache.apply_to(&mut other, 99, true);
        assert!(other.faces.is_none() && other.gps.is_none());
        other.size = (100, 200);
        cache.apply_to(&mut other, 100, true);
        assert!(other.faces.is_none() && other.gps.is_none());
    }

    #[test]
    fn a_location_is_stored_unless_its_analysis_contradicts_it() {
        let stored = |cache: &AnalysisCache| cache.complete_results().1.contains_key(&7);
        let mut cache = complete_cache();
        cache.entries.get_mut(&7).unwrap().analysed = false;
        assert!(stored(&cache), "an unfinished analysis keeps the place");
        cache.entries.get_mut(&7).unwrap().stamp = 101;
        assert!(!stored(&cache), "outdated stamp");
        let entry = cache.entries.get_mut(&7).unwrap();
        (entry.stamp, entry.size) = (100, (480, 640));
        assert!(!stored(&cache), "outdated size");
        cache.entries.clear();
        assert!(stored(&cache), "no analysis at all");
        assert!(cache.known(true, 10).is_empty(), "still to be analysed");
    }

    #[test]
    fn known_photos_need_a_finished_analysis() {
        let mut cache = complete_cache();
        assert_eq!(cache.known(true, 10), [KnownPhoto { id: 7, stamp: 100 }]);
        cache.clear_locations();
        assert!(cache.known(true, 10).is_empty());
        assert_eq!(cache.known(false, 10).len(), 1);
        let entry = cache.entries.get_mut(&7).unwrap();
        entry.colors = None;
        assert!(cache.known(false, 10).is_empty());
        cache.store_colors(7, None);
        assert_eq!(cache.known(false, 10).len(), 1);
        cache.entries.get_mut(&7).unwrap().analysed = false;
        assert!(cache.known(false, 10).is_empty());
    }

    #[test]
    fn an_unreadable_photo_is_stored_and_known_until_it_is_analysed() {
        let mut cache = AnalysisCache::default();
        let mut photo = photo();
        let unreadable = PhotoRecord {
            unreadable: true,
            ..PhotoRecord::default()
        };
        cache.store_extra(&photo, 100, &unreadable);
        assert_eq!(cache.known(true, 10), [KnownPhoto { id: 7, stamp: 100 }]);
        assert!(cache.complete_results().0.contains_key(&7));

        photo.faces = Some(FaceInfo {
            count: 0,
            largest_area: 0.0,
        });
        photo.scene = SceneInfo::from_scores([0.1; SceneInfo::COUNT]);
        let analysed = PhotoRecord {
            analysed: true,
            ..PhotoRecord::default()
        };
        cache.store_extra(&photo, 100, &analysed);
        assert!(!cache.entries[&7].unreadable);
    }

    #[test]
    fn storing_the_same_results_again_is_no_change() {
        let mut cache = complete_cache();
        let mut photo = photo();
        cache.apply_to(&mut photo, 100, true);
        cache.analysis_changed = false;
        cache.locations_changed = false;
        let record = PhotoRecord::default();
        cache.store_extra(&photo, 100, &record);
        assert!(!cache.changed());
        photo.scene = SceneInfo::from_scores([0.1; SceneInfo::COUNT]);
        cache.store_extra(&photo, 100, &record);
        assert!(cache.analysis_changed && !cache.locations_changed);
    }

    #[test]
    fn fnv1a64_matches_the_published_vectors() {
        assert_eq!(fnv1a64(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a64(b"a"), 0xaf63dc4c8601ec8c);
    }

    #[test]
    fn cache_version_changes_clear_both_maps() {
        let mut cache = complete_cache();
        cache.gallery_version = Some("first".into());
        assert!(!cache.sync_version(Some("first".into())));
        assert!(cache.sync_version(Some("second".into())));
        assert!(cache.entries.is_empty() && cache.locations.is_empty());
        assert!(cache.sync_version(None));
    }
}
