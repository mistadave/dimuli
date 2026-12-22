//! Trips and mountain days, built from photo locations independently of events.

use std::collections::BTreeSet;
use std::fmt;
use std::ops::Range;

use super::geo::{haversine_m, valid_point};
use super::home::Places;
use super::time::date_range;
use super::{Criterion, Date, Group, PhotoInfo, SuggestParams, SuggestionTitle};

/// Counts describing why trips and mountain photos were or were not found.
///
/// Holds no locations, dates or identifiers, so it may be logged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlaceDiagnostics {
    /// Whether a home area was found.
    pub home_known: bool,
    /// Photos with a valid location, after collapsing bursts.
    pub gps: usize,
    /// Those located away from home and from routine places.
    pub far: usize,
    /// Trips large enough to be suggested.
    pub trips: usize,
    /// Located photos with an altitude.
    pub altitude: usize,
    /// Those at least at the scenic mountain altitude.
    pub above_scenic: usize,
    /// Those above the mountain altitude.
    pub above_high: usize,
    /// Groups of mountain photos large enough to be suggested.
    pub mountains: usize,
    /// Runs away from home with too few photos.
    pub dropped_few: usize,
    /// Runs away from home longer than a trip.
    pub dropped_long: usize,
    /// Runs that only led to routine places.
    pub dropped_routine: usize,
}

impl fmt::Display for PlaceDiagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "home={} gps={} far={} trips={} altitude={} above1000={} above1500={} mountains={} \
             dropped_few={} dropped_long={} dropped_routine={}",
            if self.home_known { "known" } else { "unknown" },
            self.gps,
            self.far,
            self.trips,
            self.altitude,
            self.above_scenic,
            self.above_high,
            self.mountains,
            self.dropped_few,
            self.dropped_long,
            self.dropped_routine,
        )
    }
}

/// Photos of one absence from home.
struct Run {
    /// Index range into the time-ordered photos, from the first to the last located far photo.
    range: Range<usize>,
    /// Located far photos in the range.
    far: usize,
}

/// Runs of photos away from home. Photos without a location in between belong to the run.
///
/// A located photo near home ends a run, as do more than `trip_max_gap_days` without a far one.
/// Such a pause is also not bridged when more than one of its days has photos without a location:
/// those were likely taken back home. Days without any photo do not matter.
fn runs(
    photos: &[&PhotoInfo],
    is_far: impl Fn(&PhotoInfo) -> Option<bool>,
    params: &SuggestParams,
) -> Vec<Run> {
    let mut runs = Vec::new();
    // The open run and the local day of its last far photo.
    let mut open: Option<(Run, i64)> = None;
    // Days of photos without a location since that photo.
    let mut unlocated = BTreeSet::new();
    for (index, photo) in photos.iter().enumerate() {
        let day = photo.local_day();
        match is_far(photo) {
            None => {
                unlocated.insert(day);
            }
            Some(false) => runs.extend(open.take().map(|(run, _)| run)),
            Some(true) => {
                if let Some((_, last)) = open
                    && (day.saturating_sub(last) > params.trip_max_gap_days
                        || unlocated
                            .iter()
                            .filter(|&&other| other > last && other < day)
                            .count()
                            > 1)
                {
                    runs.extend(open.take().map(|(run, _)| run));
                }
                let (first, far) = open
                    .take()
                    .map_or((index, 0), |(run, _)| (run.range.start, run.far));
                let run = Run {
                    range: first..index.saturating_add(1),
                    far: far + 1,
                };
                open = Some((run, day));
                unlocated.clear();
            }
        }
    }
    runs.extend(open.map(|(run, _)| run));
    runs
}

/// Why a run is not worth suggesting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dropped {
    TooFew,
    TooLong,
}

/// First local day and length in days of a run that is worth suggesting.
///
/// A run over several days needs fewer photos than a day out, but either needs a few located ones.
/// Longer than `trip_max_days` it is a move or a commute rather than a trip.
fn trip_span(
    photos: &[&PhotoInfo],
    run: &Run,
    params: &SuggestParams,
) -> Result<(i64, i64), Dropped> {
    let photos = photos.get(run.range.clone()).ok_or(Dropped::TooFew)?;
    let (first, last) = date_range(photos).ok_or(Dropped::TooFew)?;
    let days = last.saturating_sub(first).saturating_add(1);
    if days > params.trip_max_days {
        return Err(Dropped::TooLong);
    }
    let min = if days > 1 {
        params.trip_multi_day_min
    } else {
        params.trip_min
    };
    if photos.len() < min || run.far < params.trip_min_located {
        return Err(Dropped::TooFew);
    }
    Ok((first, days))
}

fn is_mountain(photo: &PhotoInfo, places: &Places<'_>, params: &SuggestParams) -> bool {
    let Some(gps) = photo.gps.filter(|point| valid_point(*point)) else {
        return false;
    };
    let Some(altitude) = photo.altitude_m.filter(|altitude| altitude.is_finite()) else {
        return false;
    };
    // Living or working high up makes the surroundings ordinary.
    let everyday = places
        .home
        .iter()
        .map(|home| (home.point, home.altitude_m))
        .chain(
            places
                .routine
                .iter()
                .map(|place| (place.point, place.altitude_m)),
        )
        .any(|(point, height)| {
            height.is_some_and(|m| m >= params.mountain_scenic_altitude_m)
                && haversine_m(point, gps) <= params.home_radius_m
        });
    // Lower down only clear nature counts: unknown faces or a portrait are not enough.
    let scenic = altitude >= params.mountain_scenic_altitude_m
        && photo
            .scene
            .is_some_and(|scene| scene.nature >= params.landscape_nature)
        && photo
            .faces
            .is_some_and(|faces| faces.count == 0 || faces.largest_area <= params.selfie_face_area);
    !everyday && (altitude > params.mountain_altitude_m || scenic)
}

/// Mountain photos of one trip or of consecutive days, only groups of `mountain_min` or more.
fn mountain_runs<'a>(
    photos: &[&'a PhotoInfo],
    runs: &[Run],
    places: &Places<'_>,
    params: &SuggestParams,
) -> Vec<Vec<&'a PhotoInfo>> {
    let mut trip_of = vec![None; photos.len()];
    for (trip, run) in runs.iter().enumerate() {
        if let Some(slots) = trip_of.get_mut(run.range.clone()) {
            slots.fill(Some(trip));
        }
    }
    let high: Vec<_> = photos
        .iter()
        .copied()
        .zip(trip_of)
        .filter(|(photo, _)| is_mountain(photo, places, params))
        .collect();
    high.chunk_by(|(a, trip_a), (b, trip_b)| {
        (trip_a.is_some() && trip_a == trip_b) || b.local_day().saturating_sub(a.local_day()) <= 1
    })
    .filter(|run| run.len() >= params.mountain_min)
    .map(|run| run.iter().map(|(photo, _)| *photo).collect())
    .collect()
}

pub(crate) fn groups<'a>(
    photos: &[&'a PhotoInfo],
    places: &Places<'_>,
    params: &SuggestParams,
) -> Vec<Group<'a>> {
    let runs = runs(photos, |photo| places.is_far(photo, params), params);
    let trips = runs.iter().filter_map(|run| {
        let (first, days) = trip_span(photos, run, params).ok()?;
        let run = photos.get(run.range.clone())?;
        Some(group(
            Criterion::Trip,
            SuggestionTitle::Trip {
                days: u16::try_from(days).unwrap_or(u16::MAX),
                first: Date::from_days(first),
            },
            run.to_vec(),
        ))
    });
    let mountains = mountain_runs(photos, &runs, places, params)
        .into_iter()
        .filter_map(|run| {
            let top = run
                .iter()
                .filter_map(|photo| photo.altitude_m)
                .max_by(f32::total_cmp)?;
            let altitude_m = ((top / 10.0).round() * 10.0).clamp(0.0, f32::from(u16::MAX)) as u16;
            Some(group(
                Criterion::Mountains,
                SuggestionTitle::Mountains { altitude_m },
                run,
            ))
        });
    trips.chain(mountains).collect()
}

fn group(criterion: Criterion, title: SuggestionTitle, photos: Vec<&PhotoInfo>) -> Group<'_> {
    Group {
        criterion,
        title,
        photos,
        bonus: false,
        whole: false,
    }
}

/// Counts for the time-ordered, burst-collapsed `photos`.
pub(crate) fn diagnostics(
    photos: &[&PhotoInfo],
    today: Date,
    params: &SuggestParams,
) -> PlaceDiagnostics {
    let places = Places::find(photos, today, params);
    let found = runs(photos, |photo| places.is_far(photo, params), params);
    let spans: Vec<_> = found
        .iter()
        .map(|run| trip_span(photos, run, params))
        .collect();
    // Runs that exist only because routine places count as away from home.
    let dropped_routine = runs(photos, |photo| places.is_distant(photo, params), params)
        .iter()
        .filter(|run| {
            photos.get(run.range.clone()).is_some_and(|photos| {
                photos
                    .iter()
                    .all(|photo| places.is_far(photo, params) != Some(true))
            })
        })
        .count();
    let located = || {
        photos
            .iter()
            .filter(|photo| photo.gps.is_some_and(valid_point))
    };
    let altitudes = || {
        located()
            .filter_map(|photo| photo.altitude_m)
            .filter(|altitude| altitude.is_finite())
    };
    PlaceDiagnostics {
        home_known: places.home.is_some(),
        gps: located().count(),
        far: located()
            .filter(|photo| places.is_far(photo, params) == Some(true))
            .count(),
        trips: spans.iter().filter(|span| span.is_ok()).count(),
        altitude: altitudes().count(),
        above_scenic: altitudes()
            .filter(|&m| m >= params.mountain_scenic_altitude_m)
            .count(),
        above_high: altitudes()
            .filter(|&m| m > params.mountain_altitude_m)
            .count(),
        mountains: mountain_runs(photos, &found, &places, params).len(),
        dropped_few: spans.iter().filter(|s| **s == Err(Dropped::TooFew)).count(),
        dropped_long: spans
            .iter()
            .filter(|s| **s == Err(Dropped::TooLong))
            .count(),
        dropped_routine,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suggest::fixtures::{PhotoBuilder, fixed_today};
    use crate::suggest::{GeoPoint, Suggestion, place_diagnostics, suggest};

    const HOME: GeoPoint = GeoPoint {
        lat: 47.3769,
        lon: 8.5417,
    };
    /// About 150 km from home.
    const AWAY: GeoPoint = GeoPoint {
        lat: 48.7,
        lon: 8.7,
    };
    /// About 20 km from home.
    const WORK: GeoPoint = GeoPoint {
        lat: 47.5,
        lon: 8.72,
    };

    /// Builds galleries photo by photo; `day` counts from two years before today, in order.
    #[derive(Default)]
    struct Gallery(Vec<PhotoInfo>);

    impl Gallery {
        fn add(&mut self, day: i64, hour: i64, builder: impl FnOnce(PhotoBuilder) -> PhotoBuilder) {
            let id = u64::try_from(self.0.len()).unwrap_or_default();
            let mut photo = builder(PhotoBuilder::new(id)).build();
            photo.taken_utc_ms = (fixed_today().days() - 700 + day) * 86_400_000 + hour * 3_600_000;
            self.0.push(photo);
        }

        fn at(&mut self, day: i64, hour: i64, place: Option<GeoPoint>) {
            self.add(day, hour, |b| match place {
                Some(p) => b.gps(p.lat, p.lon),
                None => b,
            });
        }

        /// A photo at home every fifth day from `first` to `last`, and as many without location.
        fn everyday(&mut self, first: i64, last: i64, home: GeoPoint) {
            for day in (first..=last).step_by(5) {
                self.at(day, 9, Some(home));
                self.at(day + 2, 9, None);
            }
        }

        fn at_home(first: i64, last: i64) -> Self {
            let mut gallery = Self::default();
            gallery.everyday(first, last, HOME);
            gallery
        }

        /// Three photos a day away, on `days` days.
        fn stay(&mut self, first: i64, days: i64, place: GeoPoint) {
            for day in first..first + days {
                for hour in [9, 13, 18] {
                    self.at(day, hour, Some(place));
                }
            }
        }

        fn only(&self, criterion: Criterion) -> Vec<Suggestion> {
            let params = SuggestParams {
                hidden: Criterion::ALL
                    .into_iter()
                    .filter(|c| *c != criterion)
                    .collect(),
                ..SuggestParams::default()
            };
            suggest(&self.0, fixed_today(), &params)
        }

        /// `(days, size of the group)` of every trip, oldest first.
        fn trips(&self) -> Vec<(u16, usize)> {
            let mut trips = self.only(Criterion::Trip);
            trips.sort_by_key(|s| s.newest_utc_ms);
            trips
                .into_iter()
                .filter_map(|s| match s.title {
                    SuggestionTitle::Trip { days, .. } => Some((days, s.group_size)),
                    _ => None,
                })
                .collect()
        }

        fn diagnostics(&self) -> PlaceDiagnostics {
            place_diagnostics(&self.0, fixed_today(), &SuggestParams::default())
        }
    }

    #[test]
    fn a_trip_of_five_days_is_one_trip_over_the_nights() {
        let mut gallery = Gallery::at_home(0, 300);
        gallery.stay(400, 5, AWAY);
        gallery.everyday(420, 500, HOME);
        assert_eq!(gallery.trips(), [(5, 15)]);
    }

    #[test]
    fn a_trip_survives_days_without_photos_but_not_long_gaps() {
        let mut gallery = Gallery::at_home(0, 300);
        for day in [400, 403, 406] {
            gallery.stay(day, 1, AWAY);
        }
        assert_eq!(gallery.trips(), [(7, 9)]);
        gallery.stay(410, 2, AWAY);
        assert_eq!(gallery.trips(), [(7, 9), (2, 6)]);
    }

    #[test]
    fn two_trips_with_a_return_home_stay_apart() {
        let mut gallery = Gallery::at_home(0, 300);
        gallery.stay(400, 3, AWAY);
        gallery.at(403, 9, Some(HOME));
        gallery.stay(404, 3, AWAY);
        assert_eq!(gallery.trips(), [(3, 9), (3, 9)]);
    }

    #[test]
    fn photos_without_location_belong_to_a_trip_only_between_its_located_photos() {
        let mut gallery = Gallery::at_home(0, 300);
        gallery.at(400, 7, None);
        gallery.at(400, 9, Some(AWAY));
        for hour in 10..14 {
            gallery.at(400, hour, None);
        }
        gallery.at(402, 9, Some(AWAY));
        gallery.at(402, 10, Some(AWAY));
        gallery.at(402, 11, None);
        assert_eq!(gallery.trips(), [(3, 7)]);
    }

    #[test]
    fn a_weekend_away_needs_fewer_photos_than_a_day_out() {
        let mut weekend = Gallery::at_home(0, 300);
        weekend.stay(400, 2, AWAY);
        assert_eq!(weekend.trips(), [(2, 6)]);
        let mut day_out = Gallery::at_home(0, 300);
        day_out.stay(400, 1, AWAY);
        assert!(day_out.trips().is_empty());
        for hour in 19..24 {
            day_out.at(400, hour, Some(AWAY));
        }
        assert_eq!(day_out.trips(), [(1, 8)]);
    }

    #[test]
    fn commuting_within_the_trip_distance_is_no_trip() {
        let mut gallery = Gallery::default();
        for day in 0..200 {
            gallery.at(day, 8, Some(WORK));
            gallery.at(day, 12, Some(WORK));
            gallery.at(day, 20, Some(HOME));
        }
        assert!(gallery.trips().is_empty());
    }

    #[test]
    fn a_far_workplace_is_no_trip_destination() {
        let mut gallery = Gallery::at_home(0, 600);
        for week in 0..20 {
            for day in 0..5 {
                gallery.at(7 * week + day, 12, Some(AWAY));
                gallery.at(7 * week + day, 13, Some(AWAY));
            }
        }
        gallery.0.sort_by_key(|photo| photo.taken_utc_ms);
        assert!(gallery.trips().is_empty());
    }

    #[test]
    fn an_absence_of_months_is_no_trip() {
        let params = SuggestParams::default();
        let mut gallery = Gallery::at_home(0, 500);
        for day in (510..=510 + params.trip_max_days).step_by(3) {
            gallery.stay(day, 1, AWAY);
        }
        assert!(gallery.trips().is_empty());
    }

    #[test]
    fn a_trip_across_the_date_line_counts_local_days() {
        let fiji = GeoPoint {
            lat: -17.7,
            lon: 178.0,
        };
        let samoa = GeoPoint {
            lat: -13.8,
            lon: -171.8,
        };
        let mut gallery = Gallery::at_home(0, 300);
        for (day, hour, place, offset) in [(400, 13, fiji, 720), (401, 1, samoa, -660)] {
            for minute in 0..3 {
                gallery.add(day, hour + minute, |b| {
                    b.local_time(2000, 1, 1, 0, 0, offset)
                        .gps(place.lat, place.lon)
                });
            }
        }
        // The second day is earlier by local date than the first.
        assert_eq!(gallery.trips(), [(2, 6)]);
    }

    #[test]
    fn a_gallery_without_location_has_neither_trips_nor_mountains() {
        let mut gallery = Gallery::default();
        for day in 0..200 {
            gallery.add(day, 12, |b| b.altitude(2000.0));
        }
        assert!(gallery.trips().is_empty());
        assert!(gallery.only(Criterion::Mountains).is_empty());
        assert_eq!(gallery.diagnostics(), PlaceDiagnostics::default());
    }

    #[test]
    fn trips_and_mountains_stand_next_to_day_suggestions_of_the_same_photos() {
        let mut gallery = Gallery::at_home(0, 600);
        for hour in 9..18 {
            gallery.add(650, hour, |b| b.gps(AWAY.lat, AWAY.lon).altitude(2000.0));
        }
        let all = suggest(&gallery.0, fixed_today(), &SuggestParams::default());
        for criterion in [Criterion::SameDay, Criterion::Trip, Criterion::Mountains] {
            assert!(
                all.iter().any(|s| s.criterion == criterion),
                "{criterion:?}"
            );
        }
    }

    fn mountain(gallery: &mut Gallery, day: i64, altitude: f32, nature: f32, face: f32) {
        gallery.add(day, 12, |b| {
            b.gps(AWAY.lat, AWAY.lon)
                .altitude(altitude)
                .scene(nature)
                .faces(u8::from(face > 0.0), face)
        });
    }

    #[test]
    fn mountain_photos_of_consecutive_days_count_together() {
        let mut gallery = Gallery::at_home(0, 300);
        for day in 400..404 {
            mountain(&mut gallery, day, 2000.0, 0.0, 0.0);
        }
        let got = gallery.only(Criterion::Mountains);
        assert!(got.first().is_some_and(|s| s.group_size == 4));
    }

    #[test]
    fn mountain_photos_days_apart_count_together_only_within_one_trip() {
        let mut gallery = Gallery::at_home(0, 300);
        for day in [400, 403, 406, 409] {
            mountain(&mut gallery, day, 2000.0, 0.0, 0.0);
        }
        assert_eq!(gallery.only(Criterion::Mountains).len(), 1);
        let mut apart = Gallery::at_home(0, 300);
        for day in [400, 401, 420, 421] {
            mountain(&mut apart, day, 2000.0, 0.0, 0.0);
        }
        assert!(apart.only(Criterion::Mountains).is_empty());
    }

    #[test]
    fn mountains_below_the_high_threshold_need_nature_without_a_large_face() {
        let found = |altitude, nature, face| {
            let mut gallery = Gallery::at_home(0, 300);
            for hour in 0..4 {
                mountain(&mut gallery, 400 + hour, altitude, nature, face);
            }
            !gallery.only(Criterion::Mountains).is_empty()
        };
        assert!(found(1000.0, 0.6, 0.0));
        assert!(found(1200.0, 0.9, 0.05));
        assert!(!found(999.0, 0.9, 0.0));
        assert!(!found(1200.0, 0.59, 0.0));
        assert!(!found(1200.0, 0.9, 0.3));
        assert!(!found(f32::NAN, 0.9, 0.0));
        assert!(found(1600.0, 0.0, 0.3));
        // Unknown faces are not enough below the high threshold.
        let mut gallery = Gallery::at_home(0, 300);
        for day in 400..404 {
            gallery.add(day, 12, |b| {
                b.gps(AWAY.lat, AWAY.lon).altitude(1200.0).scene(0.9)
            });
        }
        assert!(gallery.only(Criterion::Mountains).is_empty());
    }

    #[test]
    fn a_home_in_the_mountains_is_not_a_mountain_suggestion() {
        let mut gallery = Gallery::default();
        for day in (0..300).step_by(3) {
            gallery.add(day, 12, |b| {
                b.gps(HOME.lat, HOME.lon)
                    .altitude(1800.0)
                    .scene(0.9)
                    .faces(0, 0.0)
            });
        }
        assert!(gallery.only(Criterion::Mountains).is_empty());
        for day in 400..404 {
            mountain(&mut gallery, day, 2500.0, 0.0, 0.0);
        }
        let got = gallery.only(Criterion::Mountains);
        assert!(got.first().is_some_and(|s| s.group_size == 4));
    }

    #[test]
    fn diagnostics_count_a_gallery_with_half_the_locations_missing() {
        let mut gallery = Gallery::at_home(0, 300);
        for day in 400..405 {
            for hour in [9, 13, 18] {
                gallery.add(day, hour, |b| b.gps(AWAY.lat, AWAY.lon).altitude(1600.0));
                gallery.at(day, hour + 1, None);
            }
        }
        let got = gallery.diagnostics();
        assert_eq!(
            got.to_string(),
            "home=known gps=76 far=15 trips=1 altitude=15 above1000=15 above1500=15 mountains=1 \
             dropped_few=0 dropped_long=0 dropped_routine=0"
        );
    }

    #[test]
    fn single_far_photos_do_not_join_everyday_photos_into_a_trip() {
        let mut gallery = Gallery::at_home(0, 300);
        gallery.at(401, 12, Some(AWAY));
        for day in [402, 403] {
            for hour in 9..13 {
                gallery.at(day, hour, None);
            }
        }
        gallery.at(404, 12, Some(AWAY));
        assert!(gallery.trips().is_empty());
        assert_eq!(gallery.diagnostics().dropped_few, 2);
    }

    #[test]
    fn a_trip_needs_three_located_photos() {
        let mut gallery = Gallery::at_home(0, 300);
        gallery.at(400, 9, Some(AWAY));
        for hour in 10..17 {
            gallery.at(400, hour, None);
        }
        gallery.at(400, 18, Some(AWAY));
        assert!(gallery.trips().is_empty());
        gallery.at(400, 19, Some(AWAY));
        assert_eq!(gallery.trips(), [(1, 10)]);
    }

    #[test]
    fn a_trip_with_a_day_without_location_stays_one_trip() {
        let mut gallery = Gallery::at_home(0, 300);
        gallery.stay(400, 1, AWAY);
        for hour in [9, 13, 18] {
            gallery.at(401, hour, None);
        }
        gallery.stay(402, 1, AWAY);
        assert_eq!(gallery.trips(), [(3, 9)]);
    }

    #[test]
    fn a_stay_of_five_weeks_is_a_trip_and_no_routine() {
        let mut gallery = Gallery::at_home(0, 300);
        gallery.stay(400, 35, AWAY);
        assert_eq!(gallery.trips(), [(35, 105)]);
    }

    #[test]
    fn an_old_workplace_is_no_trip_destination() {
        let mut gallery = Gallery::default();
        // Before the two years that decide about home; day 0 is 700 days ago.
        for week in 0..10 {
            for day in 0..4 {
                gallery.at(-400 + 7 * week + day, 12, Some(AWAY));
            }
        }
        gallery.everyday(0, 300, HOME);
        gallery.stay(400, 3, AWAY);
        assert!(gallery.trips().is_empty());
        let got = gallery.diagnostics();
        assert!(got.home_known);
        assert!(got.dropped_routine > 0);
    }

    #[test]
    fn a_high_workplace_is_no_mountain_suggestion() {
        let mut gallery = Gallery::at_home(0, 600);
        for week in 0..10 {
            for day in 0..4 {
                gallery.add(7 * week + day, 12, |b| {
                    b.gps(AWAY.lat, AWAY.lon).altitude(1700.0)
                });
            }
        }
        gallery.0.sort_by_key(|photo| photo.taken_utc_ms);
        assert!(gallery.only(Criterion::Mountains).is_empty());
    }

    #[test]
    fn diagnostics_count_absences_that_are_too_long() {
        let mut gallery = Gallery::at_home(0, 500);
        for day in (510..=573).step_by(3) {
            gallery.stay(day, 1, AWAY);
        }
        assert_eq!(gallery.diagnostics().dropped_long, 1);
    }
}
