//! Photo metadata fixtures shared by the criterion tests.

use std::sync::Arc;

use super::{ColorStats, Criterion, Date, FaceInfo, GeoPoint, PhotoInfo, SceneInfo};

/// Returns the date used as "today" in gallery suggestion tests.
pub(crate) const fn fixed_today() -> Date {
    Date {
        year: 2026,
        month: 12,
        day: 15,
    }
}

/// Converts a local date and time to UTC milliseconds.
pub(crate) fn local_ms(y: i32, m: u8, d: u8, h: u8, min: u8, offset_min: i16) -> i64 {
    let date = Date::new(y, m, d).unwrap_or_else(|| unreachable!("fixture uses an invalid date"));
    let local_minutes = date.days() * 1440 + i64::from(h) * 60 + i64::from(min);
    (local_minutes - i64::from(offset_min)) * 60_000
}

/// Builds test photos with metadata relevant to the criterion under test.
pub(crate) struct PhotoBuilder(PhotoInfo);

impl PhotoBuilder {
    /// Starts a photo with default size and no optional metadata.
    pub(crate) fn new(id: u64) -> Self {
        Self(PhotoInfo {
            id,
            taken_utc_ms: 0,
            utc_offset_min: 0,
            date_exact: true,
            size: (1600, 1200),
            gps: None,
            altitude_m: None,
            favorite: false,
            bucket: None,
            front_camera: None,
            faces: None,
            scene: None,
            colors: None,
        })
    }

    /// Sets the capture time using a local date, time and offset.
    pub(crate) fn local_time(
        mut self,
        y: i32,
        m: u8,
        d: u8,
        h: u8,
        min: u8,
        offset_min: i16,
    ) -> Self {
        self.0.taken_utc_ms = local_ms(y, m, d, h, min, offset_min);
        self.0.utc_offset_min = offset_min;
        self
    }

    /// Sets the capture location.
    pub(crate) fn gps(mut self, lat: f64, lon: f64) -> Self {
        self.0.gps = Some(GeoPoint { lat, lon });
        self
    }

    /// Sets the capture altitude in metres.
    pub(crate) fn altitude(mut self, altitude_m: f32) -> Self {
        self.0.altitude_m = Some(altitude_m);
        self
    }

    /// Marks the photo as a favourite.
    pub(crate) fn favorite(mut self) -> Self {
        self.0.favorite = true;
        self
    }

    /// Sets the album or folder name.
    pub(crate) fn bucket(mut self, bucket: &str) -> Self {
        self.0.bucket = Some(Arc::from(bucket));
        self
    }

    /// Sets the oriented size in pixels.
    pub(crate) fn size(mut self, width: u32, height: u32) -> Self {
        self.0.size = (width, height);
        self
    }

    /// Records whether the front camera took the photo.
    pub(crate) fn front_camera(mut self, front_camera: bool) -> Self {
        self.0.front_camera = Some(front_camera);
        self
    }

    /// Sets the available face analysis.
    pub(crate) fn faces(mut self, count: u8, largest_area: f32) -> Self {
        self.0.faces = Some(FaceInfo {
            count,
            largest_area,
        });
        self
    }

    /// Sets the available scene analysis; all motif scores are measured as absent.
    pub(crate) fn scene(mut self, nature: f32) -> Self {
        self.0.scene = Some(SceneInfo {
            nature,
            mountain: 0.0,
            beach: 0.0,
            city: 0.0,
            water: 0.0,
            forest: 0.0,
            animal: 0.0,
            food: 0.0,
            sunset: 0.0,
        });
        self
    }

    /// Sets the mountain score, on top of the scene analysis set before.
    pub(crate) fn mountain(mut self, score: f32) -> Self {
        if let Some(scene) = &mut self.0.scene {
            scene.mountain = score;
        }
        self
    }

    /// Sets the score behind a motif criterion, on top of the scene analysis set before.
    pub(crate) fn motif(mut self, criterion: Criterion, score: f32) -> Self {
        if let Some(scene) = &mut self.0.scene {
            let slot = match criterion {
                Criterion::Mountains => &mut scene.mountain,
                Criterion::Beach => &mut scene.beach,
                Criterion::City => &mut scene.city,
                Criterion::Water => &mut scene.water,
                Criterion::Forest => &mut scene.forest,
                Criterion::Animals => &mut scene.animal,
                Criterion::Food => &mut scene.food,
                Criterion::GoldenHour => &mut scene.sunset,
                _ => unreachable!("fixture: no motif score for this criterion"),
            };
            *slot = score;
        }
        self
    }

    /// Sets the available colour analysis.
    pub(crate) fn colors(mut self, colors: ColorStats) -> Self {
        self.0.colors = Some(colors);
        self
    }

    /// Marks the capture date as approximate.
    pub(crate) fn fallback_date(mut self) -> Self {
        self.0.date_exact = false;
        self
    }

    /// Returns the configured photo.
    pub(crate) fn build(self) -> PhotoInfo {
        self.0
    }
}

#[test]
fn fixture_supplies_optional_metadata() {
    let colors = ColorStats {
        mean_saturation: 0.0,
        saturated_share: 0.0,
        hue_share: [0.0; 12],
    };
    let photo = PhotoBuilder::new(1)
        .local_time(2026, 12, 12, 1, 30, 120)
        .gps(47.0, 8.5)
        .altitude(500.0)
        .favorite()
        .bucket("Album")
        .size(600, 800)
        .front_camera(true)
        .faces(1, 0.1)
        .colors(colors)
        .fallback_date()
        .build();
    assert_eq!(
        photo.gps,
        Some(GeoPoint {
            lat: 47.0,
            lon: 8.5
        })
    );
    assert!(
        photo
            .altitude_m
            .is_some_and(|altitude| (altitude - 500.0).abs() < f32::EPSILON)
    );
    assert!(photo.favorite);
    assert_eq!(photo.bucket.as_deref(), Some("Album"));
    assert_eq!(photo.size, (600, 800));
    assert_eq!(photo.front_camera, Some(true));
    assert!(photo.faces.is_some_and(|faces| faces.count == 1));
    assert_eq!(photo.colors, Some(colors));
    assert!(!photo.date_exact);
}
