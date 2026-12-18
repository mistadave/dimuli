//! Location-based gallery suggestions, using only photo metadata.

use std::{cmp::Reverse, collections::BTreeSet};

use super::geo::{cluster_places, haversine_m, spherical_centroid, sun_elevation_deg, valid_point};
use super::time::date_range;
use super::{Criterion, Date, GeoPoint, Group, PhotoInfo, SuggestParams, SuggestionTitle};

const HOME_LOOKBACK_DAYS: i64 = 730;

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

fn home(
    photos: &[&PhotoInfo],
    clusters: &[Vec<&PhotoInfo>],
    today: Date,
    min_share: f32,
) -> Option<(GeoPoint, usize)> {
    let last = today.days();
    let window = (last - HOME_LOOKBACK_DAYS)..=last;
    let in_window = |photo: &&PhotoInfo| window.contains(&photo.local_day());
    let total = photos
        .iter()
        .copied()
        .filter(in_window)
        .map(PhotoInfo::local_day)
        .collect::<BTreeSet<_>>()
        .len();
    if total == 0 {
        return None;
    }
    let (days, Reverse(index)) = clusters
        .iter()
        .enumerate()
        .map(|(index, cluster)| {
            let days = cluster
                .iter()
                .copied()
                .filter(in_window)
                .map(PhotoInfo::local_day)
                .collect::<BTreeSet<_>>()
                .len();
            (days, Reverse(index))
        })
        .max()?;
    if days == 0
        || !min_share.is_finite()
        || (days as f32 / total as f32) < min_share.clamp(0.0, 1.0)
    {
        return None;
    }
    let centroid = spherical_centroid(
        clusters
            .get(index)?
            .iter()
            .copied()
            .filter(in_window)
            .filter_map(|photo| photo.gps),
    )?;
    Some((centroid, index))
}

pub(crate) fn groups<'a>(
    photos: &[&'a PhotoInfo],
    events: &[Vec<&'a PhotoInfo>],
    today: Date,
    params: &SuggestParams,
) -> Vec<Group<'a>> {
    let clusters = place_clusters(photos, params.place_radius_m);
    if clusters.is_empty() {
        return Vec::new();
    }
    let home = home(photos, &clusters, today, params.home_day_share);
    let mut groups = Vec::new();
    for (index, photos) in clusters.into_iter().enumerate() {
        if home.is_some_and(|(_, home_index)| index == home_index) {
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
    for event in events {
        if let Some((home_point, _)) = home
            && event.len() >= params.trip_min
            && let Some(centroid) = spherical_centroid(event.iter().filter_map(|photo| photo.gps))
            && haversine_m(home_point, centroid) > params.trip_home_distance_m
            && let Some((first, last)) = date_range(event)
        {
            let days =
                u16::try_from(last.saturating_sub(first).saturating_add(1)).unwrap_or(u16::MAX);
            groups.push(group(
                Criterion::Trip,
                SuggestionTitle::Trip {
                    days,
                    first: Date::from_days(first),
                },
                event.clone(),
            ));
        }
        let mountains: Vec<_> = event
            .iter()
            .copied()
            .filter(|photo| {
                photo.gps.is_some_and(valid_point)
                    && photo
                        .altitude_m
                        .is_some_and(|m| m.is_finite() && m > params.mountain_altitude_m)
            })
            .collect();
        if mountains.len() >= params.mountain_min
            && let Some(top) = mountains
                .iter()
                .filter_map(|photo| photo.altitude_m)
                .max_by(f32::total_cmp)
        {
            let altitude_m = ((top / 10.0).round() * 10.0).clamp(0.0, f32::from(u16::MAX)) as u16;
            groups.push(group(
                Criterion::Mountains,
                SuggestionTitle::Mountains { altitude_m },
                mountains,
            ));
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
    use crate::suggest::{Suggestion, SuggestionTitle, suggest};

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
                    when(100 - i64::try_from(id).unwrap_or_default()),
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

    fn find_home(photos: &[PhotoInfo]) -> Option<(GeoPoint, usize)> {
        let refs: Vec<_> = photos.iter().collect();
        home(&refs, &place_clusters(&refs, 1000.0), fixed_today(), 0.2)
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
        assert!(find_home(&photos).is_some_and(|(point, _)| haversine_m(point, HOME) < 1.0));
    }

    #[test]
    fn home_requires_twenty_percent_of_photo_days() {
        assert!(find_home(&daily(10, 60)).is_none());
        assert!(find_home(&daily(12, 60)).is_some());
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
