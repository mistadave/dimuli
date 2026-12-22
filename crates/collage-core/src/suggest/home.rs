//! Where the owner of a gallery lives, judged only by the locations of the photos.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::ops::Bound;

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

/// A far place visited so often and over so long that being there is no trip, such as a workplace.
pub(crate) struct Routine {
    pub(crate) point: GeoPoint,
    /// Median altitude of its photos, when known.
    pub(crate) altitude_m: Option<f32>,
}

/// Places of a gallery with the ones that belong to everyday life.
pub(crate) struct Places<'a> {
    /// Photos with a valid location, grouped by place.
    pub(crate) clusters: Vec<Vec<&'a PhotoInfo>>,
    pub(crate) home: Option<Home>,
    pub(crate) routine: Vec<Routine>,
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
        let recent: Vec<Vec<&PhotoInfo>> = clusters
            .iter()
            .map(|cluster| {
                cluster
                    .iter()
                    .copied()
                    .filter(|photo| window.contains(&photo.local_day()))
                    .collect()
            })
            .collect();
        let visited: Vec<_> = recent
            .iter()
            .map(|photos| Visited {
                days: photos.iter().map(|photo| photo.local_day()).collect(),
                centre: centre(photos),
            })
            .collect();
        let home = home_cluster(&visited, params).and_then(|cluster| {
            Some(Home {
                point: visited.get(cluster)?.centre?,
                cluster,
                altitude_m: median_altitude(recent.get(cluster)?),
            })
        });
        // Old workplaces and homes stay routine, so this looks at all photos.
        let routine = clusters
            .iter()
            .filter(|photos| is_routine(photos, params))
            .filter_map(|photos| {
                Some(Routine {
                    point: centre(photos)?,
                    altitude_m: median_altitude(photos),
                })
            })
            .collect();
        Self {
            clusters,
            home,
            routine,
        }
    }

    /// Whether a location is farther from home than the trip distance. `None` without a home or
    /// location.
    pub(crate) fn is_distant(&self, photo: &PhotoInfo, params: &SuggestParams) -> Option<bool> {
        let home = self.home.as_ref()?;
        let gps = photo.gps.filter(|point| valid_point(*point))?;
        Some(haversine_m(home.point, gps) > params.trip_home_distance_m)
    }

    /// Like [`Self::is_distant`], but routine places do not count as away.
    pub(crate) fn is_far(&self, photo: &PhotoInfo, params: &SuggestParams) -> Option<bool> {
        let distant = self.is_distant(photo, params)?;
        let gps = photo.gps?;
        Some(
            distant
                && !self
                    .routine
                    .iter()
                    .any(|place| haversine_m(place.point, gps) <= params.home_radius_m),
        )
    }
}

fn centre(photos: &[&PhotoInfo]) -> Option<GeoPoint> {
    spherical_centroid(photos.iter().filter_map(|photo| photo.gps))
}

fn median_altitude(photos: &[&PhotoInfo]) -> Option<f32> {
    let mut altitudes: Vec<_> = photos
        .iter()
        .filter_map(|photo| photo.altitude_m)
        .filter(|altitude| altitude.is_finite())
        .collect();
    altitudes.sort_unstable_by(f32::total_cmp);
    altitudes.get(altitudes.len() / 2).copied()
}

/// Local days from the first to the last of `days`, both included.
fn span(days: &BTreeSet<i64>) -> i64 {
    days.first().zip(days.last()).map_or(0, |(first, last)| {
        last.saturating_sub(*first).saturating_add(1)
    })
}

/// Many days over a longer time than any trip lasts.
fn is_routine(photos: &[&PhotoInfo], params: &SuggestParams) -> bool {
    let days: BTreeSet<i64> = photos.iter().map(|photo| photo.local_day()).collect();
    days.len() >= params.trip_routine_days && span(&days) > params.trip_max_days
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

/// Separate visits among `days`: a new one starts after a longer pause, or after a day with a
/// located photo somewhere else.
fn visits(days: &BTreeSet<i64>, located: &BTreeSet<i64>, params: &SuggestParams) -> usize {
    let breaks = days
        .iter()
        .zip(days.iter().skip(1))
        .filter(|&(&before, &after)| {
            after.saturating_sub(before) > params.trip_max_gap_days
                || located
                    .range((Bound::Excluded(before), Bound::Excluded(after)))
                    .next()
                    .is_some()
        })
        .count();
    breaks + usize::from(!days.is_empty())
}

/// Whether an area was lived in rather than stayed at once: longer than any trip, or at least
/// `home_min_span_days` with several separate visits.
fn is_lived_in(area: &BTreeSet<i64>, located: &BTreeSet<i64>, params: &SuggestParams) -> bool {
    let span = span(area);
    span > params.trip_max_days
        || (span >= params.home_min_span_days
            && visits(area, located, params) >= params.home_min_visits)
}

/// The busiest place of the busiest area that qualifies as a home.
///
/// Places within `home_radius_m` count together, so that a flat and a workplace nearby do not split
/// the days between them. Only days with a location count, as many photos have none.
fn home_cluster(visited: &[Visited], params: &SuggestParams) -> Option<usize> {
    let located: BTreeSet<i64> = visited
        .iter()
        .flat_map(|place| place.days.iter().copied())
        .collect();
    if located.is_empty() || !params.home_day_share.is_finite() {
        return None;
    }
    let share = params.home_day_share.clamp(0.0, 1.0);
    let near = |centre: GeoPoint| {
        visited.iter().enumerate().filter(move |(_, place)| {
            !place.days.is_empty()
                && place
                    .centre
                    .is_some_and(|other| haversine_m(centre, other) <= params.home_radius_m)
        })
    };
    let mut seeds: Vec<_> = visited
        .iter()
        .enumerate()
        .filter(|(_, place)| !place.days.is_empty())
        .collect();
    seeds.sort_by_key(|(index, place)| (Reverse(place.days.len()), *index));
    let (_, _, _, centre) = seeds
        .into_iter()
        .take(HOME_SEEDS)
        .filter_map(|(index, seed)| {
            let centre = seed.centre?;
            let area: BTreeSet<i64> = near(centre)
                .flat_map(|(_, place)| place.days.iter().copied())
                .collect();
            (area.len() >= params.home_min_days
                && area.len() as f32 / located.len() as f32 >= share
                && is_lived_in(&area, &located, params))
            .then_some((area.len(), seed.days.len(), Reverse(index), centre))
        })
        .max_by_key(|&(area, own, index, _)| (area, own, index))?;
    // The seed may be a rarely visited spot between two busy places; home is the busiest of them.
    near(centre)
        .max_by_key(|&(index, place)| (place.days.len(), Reverse(index)))
        .map(|(index, _)| index)
}
