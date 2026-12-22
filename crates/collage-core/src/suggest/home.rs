//! Where the owner of a gallery lives, judged only by the locations of the photos.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use super::geo::{cluster_places, haversine_m, spherical_centroid, valid_point};
use super::{Date, GeoPoint, PhotoInfo, SuggestParams};

const HOME_LOOKBACK_DAYS: i64 = 730;
/// Only the busiest places can be the centre of a home area; this bounds the pairwise comparison.
const HOME_SEEDS: usize = 50;

/// The home area of a gallery.
pub(crate) struct Home {
    /// Centre of the busiest place in the home area.
    pub(crate) point: GeoPoint,
    /// Index of that place in [`Places::clusters`].
    pub(crate) cluster: usize,
    /// Median altitude of its photos, when known.
    pub(crate) altitude_m: Option<f32>,
}

/// Places of a gallery with the ones that belong to everyday life.
pub(crate) struct Places<'a> {
    /// Photos with a valid location, grouped by place.
    pub(crate) clusters: Vec<Vec<&'a PhotoInfo>>,
    pub(crate) home: Option<Home>,
    /// Far places visited so often that being there is no trip, such as a workplace.
    routine: Vec<GeoPoint>,
}

/// What one place looked like during the lookback window.
struct Visited {
    days: BTreeSet<i64>,
    centre: Option<GeoPoint>,
}

impl<'a> Places<'a> {
    pub(crate) fn find(photos: &[&'a PhotoInfo], today: Date, params: &SuggestParams) -> Self {
        let clusters = place_clusters(photos, params.place_radius_m);
        let last = today.days();
        let window = last.saturating_sub(HOME_LOOKBACK_DAYS)..=last;
        let visited: Vec<_> = clusters
            .iter()
            .map(|cluster| {
                let recent = || {
                    cluster
                        .iter()
                        .filter(|photo| window.contains(&photo.local_day()))
                };
                Visited {
                    days: recent().map(|photo| photo.local_day()).collect(),
                    centre: spherical_centroid(recent().filter_map(|photo| photo.gps)),
                }
            })
            .collect();
        let home = home_cluster(&visited, params).and_then(|cluster| {
            let point = visited.get(cluster)?.centre?;
            let mut altitudes: Vec<_> = clusters
                .get(cluster)?
                .iter()
                .filter(|photo| window.contains(&photo.local_day()))
                .filter_map(|photo| photo.altitude_m)
                .filter(|altitude| altitude.is_finite())
                .collect();
            altitudes.sort_unstable_by(f32::total_cmp);
            Some(Home {
                point,
                cluster,
                altitude_m: altitudes.get(altitudes.len() / 2).copied(),
            })
        });
        let routine = visited
            .iter()
            .filter(|place| place.days.len() >= params.trip_routine_days)
            .filter_map(|place| place.centre)
            .collect();
        Self {
            clusters,
            home,
            routine,
        }
    }

    /// Whether a location counts as away from everyday life. `None` without a home or location.
    pub(crate) fn is_far(&self, photo: &PhotoInfo, params: &SuggestParams) -> Option<bool> {
        let home = self.home.as_ref()?;
        let gps = photo.gps.filter(|point| valid_point(*point))?;
        Some(
            haversine_m(home.point, gps) > params.trip_home_distance_m
                && !self
                    .routine
                    .iter()
                    .any(|&place| haversine_m(place, gps) <= params.home_radius_m),
        )
    }
}

fn place_clusters<'a>(photos: &[&'a PhotoInfo], radius: f64) -> Vec<Vec<&'a PhotoInfo>> {
    let (with_gps, points): (Vec<_>, Vec<_>) = photos
        .iter()
        .copied()
        .filter_map(|photo| photo.gps.map(|point| (photo, point)))
        .unzip();
    cluster_places(&points, radius)
        .into_iter()
        .map(|indices| {
            indices
                .into_iter()
                .filter_map(|i| with_gps.get(i).copied())
                .collect()
        })
        .collect()
}

/// The busiest place of the busiest area that qualifies as a home.
///
/// Places within `home_radius_m` count together, so that a flat and a workplace nearby do not split
/// the days between them. Only days with a location count, as many photos have none. A single stay
/// elsewhere is ruled out by the minimum time span.
fn home_cluster(visited: &[Visited], params: &SuggestParams) -> Option<usize> {
    let total = visited
        .iter()
        .flat_map(|place| place.days.iter())
        .collect::<BTreeSet<_>>()
        .len();
    if total == 0 || !params.home_day_share.is_finite() {
        return None;
    }
    let share = params.home_day_share.clamp(0.0, 1.0);
    let mut seeds: Vec<_> = visited
        .iter()
        .enumerate()
        .filter(|(_, place)| !place.days.is_empty())
        .collect();
    seeds.sort_by_key(|(index, place)| (Reverse(place.days.len()), *index));
    seeds
        .into_iter()
        .take(HOME_SEEDS)
        .filter_map(|(index, seed)| {
            let centre = seed.centre?;
            let area: BTreeSet<i64> = visited
                .iter()
                .filter(|place| {
                    place
                        .centre
                        .is_some_and(|other| haversine_m(centre, other) <= params.home_radius_m)
                })
                .flat_map(|place| place.days.iter().copied())
                .collect();
            let span = area
                .last()?
                .saturating_sub(*area.first()?)
                .saturating_add(1);
            (area.len() >= params.home_min_days
                && span >= params.home_min_span_days
                && area.len() as f32 / total as f32 >= share)
                .then_some((area.len(), seed.days.len(), Reverse(index)))
        })
        .max()
        .map(|(_, _, Reverse(index))| index)
}
