//! Place and light suggestions, using only photo metadata; trips and mountains are in `trip`.

use std::collections::BTreeSet;

use super::geo::sun_elevation_deg;
use super::home::Places;
use super::time::date_range;
use super::{Criterion, Date, Group, PhotoInfo, SuggestParams, SuggestionTitle};

pub(crate) fn groups<'a>(
    photos: &[&'a PhotoInfo],
    places: Places<'a>,
    params: &SuggestParams,
) -> Vec<Group<'a>> {
    let home = places.home.map(|home| home.cluster);
    let mut groups = Vec::new();
    for (index, photos) in places.clusters.into_iter().enumerate() {
        if home == Some(index) {
            continue;
        }
        let Some((first, last)) = date_range(&photos) else {
            continue;
        };
        match (
            photos.len() >= params.place_min,
            revisit_count(&photos, params),
        ) {
            (true, Some(visits)) => {
                groups.push(group(
                    Criterion::SamePlace,
                    place_title(first, last),
                    photos.clone(),
                ));
                groups.push(group(
                    Criterion::Revisits,
                    SuggestionTitle::Revisits { visits },
                    photos,
                ));
            }
            (true, None) => groups.push(group(
                Criterion::SamePlace,
                place_title(first, last),
                photos,
            )),
            (false, Some(visits)) => groups.push(group(
                Criterion::Revisits,
                SuggestionTitle::Revisits { visits },
                photos,
            )),
            (false, None) => {}
        }
    }
    let golden: Vec<_> = photos
        .iter()
        .copied()
        .filter(|photo| {
            photo.gps.is_some_and(|gps| {
                (params.golden_min_deg..=params.golden_max_deg)
                    .contains(&sun_elevation_deg(photo.taken_utc_ms, gps))
            })
        })
        .collect();
    if golden.len() >= params.golden_min {
        groups.push(group(
            Criterion::GoldenHour,
            SuggestionTitle::GoldenHour,
            golden,
        ));
    }
    groups
}

fn revisit_count(photos: &[&PhotoInfo], params: &SuggestParams) -> Option<u16> {
    let days = photos
        .iter()
        .map(|photo| photo.local_day())
        .collect::<BTreeSet<_>>();
    if days.len() < params.revisit_min_days {
        return None;
    }
    let visits = 1 + days
        .iter()
        .zip(days.iter().skip(1))
        .filter(|(a, b)| b.saturating_sub(**a) >= params.revisit_gap_days.max(1))
        .count();
    (visits >= 2).then(|| u16::try_from(visits).unwrap_or(u16::MAX))
}

fn place_title(first: i64, last: i64) -> SuggestionTitle {
    SuggestionTitle::Place {
        first: Date::from_days(first),
        last: Date::from_days(last),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suggest::fixtures::{PhotoBuilder, fixed_today};
    use crate::suggest::geo::haversine_m;
    use crate::suggest::{GeoPoint, Suggestion, SuggestionTitle, suggest};

    const DAY_MS: i64 = 86_400_000;
    const HOME: GeoPoint = GeoPoint {
        lat: 47.3769,
        lon: 8.5417,
    };
    const AWAY: GeoPoint = GeoPoint {
        lat: 48.7,
        lon: 8.7,
    };
    const SYDNEY: GeoPoint = GeoPoint {
        lat: -33.8688,
        lon: 151.2093,
    };

    fn photo(id: u64, utc_ms: i64, gps: Option<GeoPoint>) -> PhotoInfo {
        let mut p = PhotoBuilder::new(id).build();
        p.taken_utc_ms = utc_ms;
        p.gps = gps;
        p
    }

    fn when(days_ago: i64) -> i64 {
        (fixed_today().days() - days_ago) * DAY_MS + 600_000
    }

    fn same_place(count: u64) -> Vec<PhotoInfo> {
        (0..count)
            .map(|id| {
                photo(
                    id,
                    when(1) + i64::try_from(id).unwrap_or_default() * 60_000,
                    Some(GeoPoint {
                        lat: AWAY.lat + f64::from(u32::try_from(id).unwrap_or_default()) * 0.0001,
                        ..AWAY
                    }),
                )
            })
            .collect()
    }

    fn daily(count_at_home: u64, days: u64) -> Vec<PhotoInfo> {
        (0..days)
            .map(|id| {
                photo(
                    id,
                    // Every fourth day: separate visits for home.
                    when(400 - 4 * i64::try_from(id).unwrap_or_default()),
                    if id < count_at_home { Some(HOME) } else { None },
                )
            })
            .collect()
    }

    fn only(photos: &[PhotoInfo], criterion: Criterion) -> Vec<Suggestion> {
        let params = SuggestParams {
            hidden: Criterion::ALL
                .into_iter()
                .filter(|c| *c != criterion)
                .collect(),
            ..Default::default()
        };
        suggest(photos, fixed_today(), &params)
    }

    fn find_home(photos: &[PhotoInfo]) -> Option<GeoPoint> {
        let refs: Vec<_> = photos.iter().collect();
        let places = Places::find(&refs, fixed_today(), &SuggestParams::default());
        places.home.map(|home| home.point)
    }

    #[test]
    fn place_cluster_with_five_photos() {
        let mut photos = daily(20, 20);
        photos.extend(same_place(5).into_iter().map(|mut p| {
            p.id += 100;
            p
        }));
        let got = only(&photos, Criterion::SamePlace);
        assert_eq!(got.len(), 1);
        assert!(
            got.first()
                .is_some_and(|s| s.photos.len() == 5 && s.photos.iter().all(|id| *id >= 100))
        );
    }

    #[test]
    fn place_needs_five_photos() {
        assert!(only(&same_place(4), Criterion::SamePlace).is_empty());
    }

    #[test]
    fn place_excludes_home() {
        assert!(only(&daily(20, 20), Criterion::SamePlace).is_empty());
        assert!(only(&daily(20, 20), Criterion::Revisits).is_empty());
    }

    #[test]
    fn home_uses_the_most_distinct_days() {
        let mut photos = daily(30, 60);
        for p in photos.iter_mut().skip(30).take(18) {
            p.gps = Some(AWAY);
        }
        assert!(find_home(&photos).is_some_and(|point| haversine_m(point, HOME) < 1.0));
    }

    /// `count` photos every `step` days at `place`, starting `first_days_ago`.
    fn visits(
        first_id: u64,
        first_days_ago: i64,
        count: u64,
        step: i64,
        place: GeoPoint,
    ) -> Vec<PhotoInfo> {
        (0..count)
            .map(|i| {
                let days_ago = first_days_ago - step * i64::try_from(i).unwrap_or_default();
                photo(first_id + i, when(days_ago), Some(place))
            })
            .collect()
    }

    /// `count` far apart places with `days` visits each, one after the other.
    fn spread_places(count: u32, days: u64) -> Vec<PhotoInfo> {
        (0..count)
            .flat_map(|n| {
                let place = GeoPoint {
                    lat: 40.0 + f64::from(n),
                    ..HOME
                };
                visits(u64::from(n) * 100, 700 - i64::from(n) * 70, days, 4, place)
            })
            .collect()
    }

    #[test]
    fn home_requires_twenty_percent_of_located_days() {
        assert!(find_home(&spread_places(5, 16)).is_some());
        assert!(find_home(&spread_places(6, 16)).is_none());
    }

    #[test]
    fn days_without_location_do_not_count_against_home() {
        // Fifteen located days among ninety days with photos.
        assert!(find_home(&daily(15, 90)).is_some());
    }

    #[test]
    fn home_needs_days_spread_over_weeks() {
        let params = SuggestParams::default();
        // Fourteen holiday days are many days but one stay only.
        let holiday = visits(0, 40, 14, 1, AWAY);
        assert!(find_home(&holiday).is_none());
        // Few days spread over months win over the longer holiday.
        let mut photos = holiday;
        photos.extend(
            (0..u64::try_from(params.home_min_days).unwrap_or_default())
                .map(|i| photo(100 + i, when(400 - 60 * i as i64), Some(HOME))),
        );
        assert!(find_home(&photos).is_some_and(|point| haversine_m(point, HOME) < 1.0));
        photos.pop();
        assert!(find_home(&photos).is_none());
    }

    #[test]
    fn a_single_long_stay_is_not_home() {
        assert!(find_home(&visits(0, 100, 35, 1, AWAY)).is_none());
        // Longer than any trip it is home after all.
        assert!(find_home(&visits(0, 100, 61, 1, AWAY)).is_some());
    }

    #[test]
    fn a_month_of_separate_visits_makes_a_home() {
        let three = |days: [i64; 3]| {
            let photos: Vec<_> = days
                .into_iter()
                .flat_map(|first| visits(first as u64 * 100, first, 2, 1, HOME))
                .collect();
            find_home(&photos)
        };
        assert!(three([100, 85, 70]).is_some());
        // Too short a span, and only two visits.
        assert!(three([100, 90, 80]).is_none());
        let mut two = visits(0, 100, 3, 1, HOME);
        two.extend(visits(10, 60, 3, 1, HOME));
        assert!(find_home(&two).is_none());
    }

    #[test]
    fn a_day_elsewhere_separates_two_visits_of_home() {
        // Thirty days at home every other day are one visit until photos elsewhere lie between.
        let mut photos = visits(0, 100, 15, 2, HOME);
        assert!(find_home(&photos).is_none());
        photos.push(photo(100, when(91), Some(AWAY)));
        photos.push(photo(101, when(81), Some(AWAY)));
        photos.sort_by_key(|photo| photo.taken_utc_ms);
        assert!(find_home(&photos).is_some());
    }

    #[test]
    fn places_nearby_count_together_for_home() {
        // Flat and work, 3 km apart: together a quarter of the days, each alone too short a span.
        let work = GeoPoint {
            lat: HOME.lat + 0.027,
            ..HOME
        };
        let mut photos = spread_places(4, 10);
        photos.extend(visits(1000, 300, 7, 4, HOME));
        photos.extend(visits(1100, 200, 6, 4, work));
        assert!(find_home(&photos).is_some_and(|point| haversine_m(point, HOME) < 1.0));
    }

    #[test]
    fn a_spot_between_flat_and_work_is_not_home() {
        // Flat and work are 8 km apart; a cafe halfway is within reach of both.
        let north = |km: f64| GeoPoint {
            lat: HOME.lat + km / 111.2,
            ..HOME
        };
        let mut photos = visits(0, 700, 100, 4, HOME);
        photos.extend(visits(1000, 698, 60, 4, north(8.0)));
        photos.extend(visits(2000, 101, 2, 4, north(4.0)));
        assert!(find_home(&photos).is_some_and(|point| haversine_m(point, HOME) < 1.0));
    }

    #[test]
    fn without_location_none_of_the_five_criteria_are_present() {
        let photos = daily(0, 50);
        assert!(find_home(&photos).is_none());
        assert!(
            suggest(&photos, fixed_today(), &SuggestParams::default())
                .iter()
                .all(|s| !s.criterion.needs_location())
        );
    }

    fn trip_photos(count: u64, interval_ms: i64) -> Vec<PhotoInfo> {
        (0..count)
            .map(|id| {
                photo(
                    100 + id,
                    when(15) + i64::try_from(id).unwrap_or_default() * interval_ms,
                    Some(AWAY),
                )
            })
            .collect()
    }

    #[test]
    fn trip_far_from_home_spans_five_days() {
        let mut photos = daily(28, 28);
        photos.extend(trip_photos(49, 2 * 3_600_000));
        assert!(
            only(&photos, Criterion::Trip)
                .first()
                .is_some_and(|s| matches!(s.title, SuggestionTitle::Trip { days: 5, .. }))
        );
    }

    #[test]
    fn trip_needs_a_home() {
        let mut photos = daily(0, 50);
        photos.extend(trip_photos(10, 60_000));
        assert!(only(&photos, Criterion::Trip).is_empty());
    }

    #[test]
    fn trip_needs_eight_photos() {
        let mut photos = daily(28, 28);
        photos.extend(trip_photos(7, 60_000));
        assert!(only(&photos, Criterion::Trip).is_empty());
    }

    #[test]
    fn a_change_in_offset_does_not_split_a_trip() {
        let mut photos = daily(28, 28);
        photos.extend(
            trip_photos(8, 60_000)
                .into_iter()
                .enumerate()
                .map(|(i, mut p)| {
                    p.utc_offset_min = if i < 4 { 60 } else { 120 };
                    p
                }),
        );
        assert_eq!(only(&photos, Criterion::Trip).len(), 1);
    }

    #[test]
    fn revisits_need_three_days_and_two_visits() {
        let mut photos = daily(28, 28);
        photos.extend(
            [20, 19, 1, 1]
                .into_iter()
                .enumerate()
                .map(|(i, days)| photo(100 + i as u64, when(days) + i as i64 * 60_000, Some(AWAY))),
        );
        assert!(
            only(&photos, Criterion::Revisits)
                .first()
                .is_some_and(|s| matches!(s.title, SuggestionTitle::Revisits { visits: 2 }))
        );
        for (p, day) in photos.iter_mut().skip(28).zip([3, 2, 1, 1]) {
            p.taken_utc_ms = when(day) + i64::try_from(p.id).unwrap_or_default() * 60_000;
        }
        assert!(only(&photos, Criterion::Revisits).is_empty());
    }

    #[test]
    fn mountains_use_only_photos_above_the_altitude_threshold() {
        let mut photos = trip_photos(5, 60_000);
        for p in photos.iter_mut().take(4) {
            p.altitude_m = Some(2352.0);
        }
        assert!(
            only(&photos, Criterion::Mountains)
                .first()
                .is_some_and(|s| s.photos.len() == 4
                    && matches!(s.title, SuggestionTitle::Mountains { altitude_m: 2350 }))
        );
        for p in &mut photos {
            p.altitude_m = Some(1500.0);
        }
        assert!(only(&photos, Criterion::Mountains).is_empty());
        for p in &mut photos {
            p.altitude_m = Some(2352.0);
            p.gps = None;
        }
        assert!(only(&photos, Criterion::Mountains).is_empty());
    }

    fn sun_photos(month: u8, geo: GeoPoint, minutes: i64, count: u64) -> Vec<PhotoInfo> {
        let base = Date {
            year: 2026,
            month,
            day: 21,
        }
        .days()
            * DAY_MS
            + minutes * 60_000;
        (0..count)
            .map(|id| {
                photo(
                    id,
                    base + i64::try_from(id).unwrap_or_default() * 60_000,
                    Some(geo),
                )
            })
            .collect()
    }

    #[test]
    fn golden_hour_collects_zurich_at_sunset_only() {
        let mut photos = sun_photos(6, HOME, 19 * 60, 4);
        photos.extend(sun_photos(6, HOME, 12 * 60, 4).into_iter().map(|mut p| {
            p.id += 100;
            p
        }));
        assert_eq!(
            only(&photos, Criterion::GoldenHour)
                .first()
                .map(|s| s.photos.as_slice()),
            Some([0, 1, 2, 3].as_slice())
        );
        assert!(only(&sun_photos(6, HOME, 19 * 60, 3), Criterion::GoldenHour).is_empty());
    }

    #[test]
    fn golden_hour_also_works_in_the_south() {
        assert_eq!(
            only(&sun_photos(12, SYDNEY, 9 * 60, 4), Criterion::GoldenHour).len(),
            1
        );
    }
}
