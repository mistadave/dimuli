use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use super::geo::haversine_m;
use super::select::{Orientation, orientation};

use super::{
    Criterion, Date, Group, PhotoInfo, Season, SuggestParams, SuggestionTitle, local_minute_of_day,
    previous_month,
};

pub(crate) fn groups<'a>(
    photos: &[&'a PhotoInfo],
    events: &[Vec<&'a PhotoInfo>],
    today: Date,
    params: &SuggestParams,
) -> Vec<Group<'a>> {
    let mut groups = same_day_groups(photos, params);
    groups.extend(event_groups(events, params));
    let variants: Vec<_> = groups
        .iter()
        .flat_map(|group| orientation_variants(group, params))
        .collect();
    groups.extend(variants);
    groups.extend(anniversary_groups(photos, today, params));
    groups.extend(weekend_groups(photos, params));
    groups.extend(review_groups(photos, today, params));
    groups
}

fn same_day_groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    let mut days = BTreeMap::<i64, Vec<_>>::new();
    for &photo in photos {
        days.entry(photo.local_day()).or_default().push(photo);
    }
    days.into_iter()
        .filter(|(_, photos)| photos.len() >= params.day_min)
        .map(|(day, photos)| Group {
            criterion: Criterion::SameDay,
            title: SuggestionTitle::Day(Date::from_days(day)),
            photos,
            long: false,
            bonus: false,
        })
        .collect()
}

/// Groups time-ordered photos by adjacent time and location, with no minimum size.
pub(crate) fn events<'a>(
    photos: &[&'a PhotoInfo],
    params: &SuggestParams,
) -> Vec<Vec<&'a PhotoInfo>> {
    let mut events = Vec::new();
    for consecutive in photos.chunk_by(|a, b| {
        let moved = a.gps.zip(b.gps).is_some_and(|(from, to)| {
            let distance = haversine_m(from, to);
            distance.is_finite() && distance > params.event_jump_m
        });
        !moved && b.taken_utc_ms.saturating_sub(a.taken_utc_ms) <= params.event_gap_ms
    }) {
        let mut pending = vec![consecutive];
        while let Some(part) = pending.pop() {
            let Some((first, last)) = date_range(part) else {
                continue;
            };
            if last.saturating_sub(first) <= params.event_max_days.max(0) {
                events.push(part.to_vec());
                continue;
            }
            let split = part
                .windows(2)
                .enumerate()
                .filter_map(|(i, pair)| {
                    let [a, b] = pair else { return None };
                    Some((
                        b.taken_utc_ms.saturating_sub(a.taken_utc_ms),
                        Reverse(i + 1),
                    ))
                })
                .max();
            if let Some((_, Reverse(index))) = split
                && let Some((older, newer)) = part.split_at_checked(index)
            {
                pending.push(newer);
                pending.push(older);
            }
        }
    }
    events
}

pub(crate) fn date_range(photos: &[&PhotoInfo]) -> Option<(i64, i64)> {
    let first = photos.first()?.local_day();
    Some(
        photos
            .iter()
            .skip(1)
            .fold((first, first), |(start, end), photo| {
                let day = photo.local_day();
                (start.min(day), end.max(day))
            }),
    )
}

fn event_groups<'a>(events: &[Vec<&'a PhotoInfo>], params: &SuggestParams) -> Vec<Group<'a>> {
    events
        .iter()
        .filter(|photos| photos.len() >= params.event_min)
        .filter_map(|photos| {
            let (first, last) = date_range(photos)?;
            Some(Group {
                criterion: Criterion::Event,
                title: SuggestionTitle::Range {
                    first: Date::from_days(first),
                    last: Date::from_days(last),
                },
                photos: photos.clone(),
                long: false,
                bonus: false,
            })
        })
        .collect()
}

fn anniversary_groups<'a>(
    photos: &[&'a PhotoInfo],
    today: Date,
    params: &SuggestParams,
) -> Vec<Group<'a>> {
    let mut matches = BTreeMap::<Date, Vec<_>>::new();
    let tolerance = params.on_this_day_tolerance_days.max(0);
    let today_day = today.days();
    // Limit work to the calendar years whose anniversary window can contain the photo.
    for &photo in photos
        .iter()
        .filter(|photo| photo.date_exact && photo.local_day() < today_day)
    {
        let day = photo.local_day();
        let earliest = Date::from_days(day.saturating_sub(tolerance)).year;
        let latest = Date::from_days(day.saturating_add(tolerance))
            .year
            .min(today.year.saturating_sub(1));
        for year in earliest..=latest {
            let centre = Date::new(year, today.month, today.day).or_else(|| {
                (today.month == 2 && today.day == 29)
                    .then(|| Date::new(year, 2, 28))
                    .flatten()
            });
            if let Some(centre) = centre
                && day.abs_diff(centre.days()) <= tolerance as u64
            {
                matches.entry(centre).or_default().push(photo);
            }
        }
    }
    matches
        .into_iter()
        .filter(|(_, photos)| photos.len() >= params.on_this_day_min)
        .filter_map(|(day, photos)| {
            let years = u16::try_from(today.year.saturating_sub(day.year)).ok()?;
            Some(Group {
                criterion: Criterion::OnThisDay,
                title: SuggestionTitle::YearsAgo { years, day },
                photos,
                long: false,
                bonus: true,
            })
        })
        .collect()
}

fn weekend_groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    let mut weekends = BTreeMap::<Date, Vec<_>>::new();
    for &photo in photos {
        let date = Date::from_days(photo.local_day());
        let minute = local_minute_of_day(photo.taken_utc_ms, photo.utc_offset_min);
        let saturday = match date.weekday() {
            4 if minute >= params.weekend_friday_from_min => date.add_days(1),
            5 => date,
            6 => date.add_days(-1),
            _ => continue,
        };
        weekends.entry(saturday).or_default().push(photo);
    }
    weekends
        .into_iter()
        .filter(|(_, photos)| {
            photos.len() >= params.weekend_min
                && photos
                    .iter()
                    .map(|photo| photo.local_day())
                    .collect::<BTreeSet<_>>()
                    .len()
                    >= params.weekend_min_days
        })
        .map(|(saturday, photos)| Group {
            criterion: Criterion::Weekend,
            title: SuggestionTitle::Weekend { saturday },
            photos,
            long: false,
            bonus: false,
        })
        .collect()
}

fn review_groups<'a>(
    photos: &[&'a PhotoInfo],
    today: Date,
    params: &SuggestParams,
) -> Vec<Group<'a>> {
    let (year, month) = previous_month(today.year, today.month);
    let (season_year, season_month, season) = match today.month {
        1 | 2 => (today.year.saturating_sub(1), 9, Season::Autumn),
        3..=5 => (today.year.saturating_sub(1), 12, Season::Winter),
        6..=8 => (today.year, 3, Season::Spring),
        9..=11 => (today.year, 6, Season::Summer),
        _ => (today.year, 9, Season::Autumn),
    };
    let year_review = match today.month {
        1 => Some(today.year.saturating_sub(1)),
        12 => Some(today.year),
        _ => None,
    };
    let season_start = Date::new(season_year, season_month, 1);
    let mut month_photos = Vec::new();
    let mut season_photos = Vec::new();
    let mut year_photos = Vec::new();
    for &photo in photos {
        let date = Date::from_days(photo.local_day());
        if (date.year, date.month) == (year, month) {
            month_photos.push(photo);
        }
        if let Some(start) = season_start {
            let offset =
                (date.year - start.year) * 12 + i32::from(date.month) - i32::from(start.month);
            if (0..3).contains(&offset) {
                season_photos.push(photo);
            }
        }
        if Some(date.year) == year_review && date <= today {
            year_photos.push(photo);
        }
    }
    let mut reviews = Vec::new();
    if month_photos.len() >= params.month_min {
        reviews.push(review(
            SuggestionTitle::Month { year, month },
            month_photos,
            true,
        ));
    }
    if season_photos.len() >= params.season_min {
        // Only the sign of the mean matters, so a sum is enough.
        let latitude: f64 = season_photos
            .iter()
            .filter_map(|photo| photo.gps)
            .filter(|gps| (-90.0..=90.0).contains(&gps.lat))
            .map(|gps| gps.lat)
            .sum();
        let season = if latitude < 0.0 {
            match season {
                Season::Winter => Season::Summer,
                Season::Spring => Season::Autumn,
                Season::Summer => Season::Winter,
                Season::Autumn => Season::Spring,
            }
        } else {
            season
        };
        let year = season_year + i32::from(season_month == 12);
        reviews.push(review(
            SuggestionTitle::Season { season, year },
            season_photos,
            false,
        ));
    }
    if let Some(year) = year_review
        && year_photos.len() >= params.year_review_min
    {
        reviews.push(review(
            SuggestionTitle::YearReview { year },
            year_photos,
            true,
        ));
    }
    reviews
}

fn review(title: SuggestionTitle, photos: Vec<&PhotoInfo>, long: bool) -> Group<'_> {
    Group {
        criterion: Criterion::Period,
        title,
        photos,
        long,
        bonus: false,
    }
}

fn orientation_variants<'a>(group: &Group<'a>, params: &SuggestParams) -> Vec<Group<'a>> {
    if group.photos.len() < params.orientation_group_min {
        return Vec::new();
    }
    let mut landscape = Vec::new();
    let mut portrait = Vec::new();
    for &photo in &group.photos {
        match orientation(photo, params.square_tolerance) {
            Orientation::Landscape => landscape.push(photo),
            Orientation::Portrait => portrait.push(photo),
            Orientation::Square => {}
        }
    }
    [(false, landscape), (true, portrait)]
        .into_iter()
        .filter(|(_, photos)| photos.len() >= params.orientation_min)
        .filter_map(|(portrait, photos)| {
            let (first, last) = date_range(&photos)?;
            Some(Group {
                criterion: Criterion::Orientation,
                title: SuggestionTitle::Orientation {
                    portrait,
                    first: Date::from_days(first),
                    last: Date::from_days(last),
                },
                photos,
                long: false,
                bonus: false,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{PhotoBuilder, fixed_today};
    use super::super::{Suggestion, suggest};
    use super::*;

    fn photo(id: u64, year: i32, month: u8, day: u8, hour: u8, minute: u8) -> PhotoInfo {
        PhotoBuilder::new(id)
            .local_time(year, month, day, hour, minute, 0)
            .build()
    }

    fn day(day: u8, count: u8) -> Vec<PhotoInfo> {
        (0..count)
            .map(|i| photo(u64::from(i), 2026, 12, day, 10, i))
            .collect()
    }

    fn only(photos: &[PhotoInfo], today: Date, criterion: Criterion) -> Vec<Suggestion> {
        let params = SuggestParams {
            hidden: Criterion::ALL
                .into_iter()
                .filter(|c| *c != criterion)
                .collect(),
            ..SuggestParams::default()
        };
        suggest(photos, today, &params)
    }

    fn pair() -> Vec<PhotoInfo> {
        (0..10)
            .map(|i| {
                photo(
                    u64::from(i),
                    2026,
                    12,
                    14,
                    if i < 5 { 9 } else { 13 },
                    i * 10 % 60,
                )
            })
            .collect()
    }

    fn orientation_day(landscape: u8, portrait: u8, square: u8) -> Vec<PhotoInfo> {
        (0..landscape + portrait + square)
            .map(|i| {
                let size = if i < landscape {
                    (800, 600)
                } else if i < landscape + portrait {
                    (600, 800)
                } else {
                    (600, 600)
                };
                PhotoBuilder::new(u64::from(i))
                    .local_time(2026, 12, 14, 10, i, 0)
                    .size(size.0, size.1)
                    .build()
            })
            .collect()
    }

    #[test]
    fn orientation_variants_for_a_large_day() {
        let groups = only(
            &orientation_day(5, 5, 0),
            fixed_today(),
            Criterion::Orientation,
        );
        assert_eq!(groups.len(), 2);
        for group in groups {
            let SuggestionTitle::Orientation { portrait, .. } = group.title else {
                unreachable!()
            };
            assert_eq!(group.photos.len(), 5);
            assert!(group.photos.iter().all(|id| (*id >= 5) == portrait));
        }
    }

    #[test]
    fn orientation_needs_eight_in_the_group() {
        assert!(
            only(
                &orientation_day(4, 3, 0),
                fixed_today(),
                Criterion::Orientation
            )
            .is_empty()
        );
    }

    #[test]
    fn orientation_ignores_square_photos() {
        assert!(
            only(
                &orientation_day(0, 3, 5),
                fixed_today(),
                Criterion::Orientation
            )
            .is_empty()
        );
    }

    #[test]
    fn event_spans_midnight() {
        let photos = [
            (14, 22, 0),
            (14, 22, 10),
            (14, 23, 50),
            (15, 0, 10),
            (15, 1, 0),
            (15, 1, 30),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (d, h, m))| photo(i as u64, 2026, 12, d, h, m))
        .collect::<Vec<_>>();
        let got = only(&photos, fixed_today(), Criterion::Event);
        let last = fixed_today();
        assert_eq!(
            got.first().map(|s| &s.title),
            Some(&SuggestionTitle::Range {
                first: last.add_days(-1),
                last
            })
        );
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn event_splits_above_three_hours() {
        let photos = pair();
        assert_eq!(only(&photos, fixed_today(), Criterion::Event).len(), 2);
    }

    fn near_in_time() -> Vec<PhotoInfo> {
        (0..10)
            .map(|i| photo(u64::from(i), 2026, 12, 14, 9 + i / 6, i * 10 % 60))
            .collect()
    }

    #[test]
    fn event_splits_on_location_jump() {
        let mut photos = near_in_time();
        for (i, photo) in photos.iter_mut().enumerate() {
            photo.gps = PhotoBuilder::new(0)
                .gps(0.0, if i < 5 { 0.0 } else { 0.55 })
                .build()
                .gps;
        }
        assert_eq!(only(&photos, fixed_today(), Criterion::Event).len(), 2);
    }

    #[test]
    fn event_without_gps_uses_time_only() {
        assert_eq!(
            only(&near_in_time(), fixed_today(), Criterion::Event).len(),
            1
        );
    }

    #[test]
    fn event_needs_five_photos() {
        assert!(only(&day(14, 4), fixed_today(), Criterion::Event).is_empty());
    }

    #[test]
    fn long_events_split_at_the_largest_internal_gap() {
        let mut photos = Vec::new();
        for i in 0..240 {
            let mut p = PhotoBuilder::new(i).build();
            p.taken_utc_ms = (i as i64 * 120 + if i >= 108 { 30 } else { 0 }) * 60_000;
            photos.push(p);
        }
        let chunks = events(
            &photos.iter().collect::<Vec<_>>(),
            &SuggestParams::default(),
        );
        let counts: Vec<_> = chunks.iter().map(Vec::len).collect();
        assert_eq!(counts, [108, 132]);
    }

    #[test]
    fn on_this_day_groups_an_earlier_year_at_three_photos() {
        let photos = [
            photo(0, 2024, 12, 14, 10, 0),
            photo(1, 2024, 12, 15, 10, 0),
            photo(2, 2024, 12, 16, 10, 0),
        ];
        let got = only(&photos, fixed_today(), Criterion::OnThisDay);
        assert!(got.first().is_some_and(|s| s.photos.len() == 3
            && s.score > 0.5
            && matches!(
                s.title,
                SuggestionTitle::YearsAgo {
                    years: 2,
                    day: Date {
                        year: 2024,
                        month: 12,
                        day: 15
                    }
                }
            )));
    }

    #[test]
    fn on_this_day_ignores_fallback_dates() {
        let photos = (0..3)
            .map(|i| {
                PhotoBuilder::new(u64::from(i))
                    .local_time(2024, 12, 15, 10, i, 0)
                    .fallback_date()
                    .build()
            })
            .collect::<Vec<_>>();
        assert!(only(&photos, fixed_today(), Criterion::OnThisDay).is_empty());
    }

    #[test]
    fn on_this_day_needs_three_photos() {
        let photos = [photo(0, 2024, 12, 15, 10, 0), photo(1, 2024, 12, 15, 10, 1)];
        assert!(only(&photos, fixed_today(), Criterion::OnThisDay).is_empty());
    }

    #[test]
    fn on_this_day_maps_leap_day_to_february_28() {
        let today = Date {
            year: 2028,
            month: 2,
            day: 29,
        };
        let photos = (0..3)
            .map(|i| photo(u64::from(i), 2027, 2, 28, 10, i))
            .collect::<Vec<_>>();
        let got = only(&photos, today, Criterion::OnThisDay);
        assert!(got.first().is_some_and(|s| matches!(
            s.title,
            SuggestionTitle::YearsAgo {
                years: 1,
                day: Date {
                    year: 2027,
                    month: 2,
                    day: 28
                }
            }
        )));
    }

    fn weekend(friday_hour: u8, friday_minute: u8) -> Vec<PhotoInfo> {
        [
            (11, friday_hour, friday_minute),
            (12, 10, 0),
            (12, 10, 10),
            (12, 10, 20),
            (13, 10, 0),
            (13, 23, 59),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (d, h, m))| photo(i as u64, 2026, 12, d, h, m))
        .collect()
    }

    #[test]
    fn weekend_includes_friday_evening_and_sunday_night() {
        let got = only(&weekend(17, 0), fixed_today(), Criterion::Weekend);
        assert_eq!(
            got.first().map(|s| &s.title),
            Some(&SuggestionTitle::Weekend {
                saturday: fixed_today().add_days(-3)
            })
        );
    }

    #[test]
    fn weekend_excludes_friday_afternoon() {
        assert!(only(&weekend(16, 59), fixed_today(), Criterion::Weekend).is_empty());
    }

    #[test]
    fn weekend_needs_two_days() {
        assert!(only(&day(12, 6), fixed_today(), Criterion::Weekend).is_empty());
    }

    fn review_photos(month: u8, count: u8) -> Vec<PhotoInfo> {
        (1..=count)
            .map(|i| photo(u64::from(i), 2026, month, i, 12, 0))
            .collect()
    }

    fn periods(photos: &[PhotoInfo], today: Date) -> Vec<Group<'_>> {
        review_groups(
            &photos.iter().collect::<Vec<_>>(),
            today,
            &SuggestParams::default(),
        )
    }

    #[test]
    fn month_review_selects_twelve() {
        let photos = review_photos(11, 14);
        let got = only(&photos, fixed_today(), Criterion::Period);
        assert!(got.iter().any(|s| matches!(
            s.title,
            SuggestionTitle::Month {
                year: 2026,
                month: 11
            }
        ) && s.photos.len() == 12));
    }

    #[test]
    fn month_review_needs_ten_photos() {
        assert!(periods(&review_photos(11, 9), fixed_today()).is_empty());
    }

    #[test]
    fn season_defaults_to_north_without_gps() {
        let photos = review_photos(9, 14);
        assert!(periods(&photos, fixed_today()).iter().any(|g| matches!(
            g.title,
            SuggestionTitle::Season {
                season: Season::Autumn,
                year: 2026
            }
        )));
    }

    #[test]
    fn season_is_mirrored_in_the_south() {
        let mut photos = review_photos(9, 14);
        for photo in &mut photos {
            photo.gps = PhotoBuilder::new(0).gps(-33.0, 0.0).build().gps;
        }
        assert!(periods(&photos, fixed_today()).iter().any(|g| matches!(
            g.title,
            SuggestionTitle::Season {
                season: Season::Spring,
                year: 2026
            }
        )));
    }

    #[test]
    fn year_review_only_in_december_and_january() {
        let photos = review_photos(3, 14);
        for (today, expected) in [
            (fixed_today(), true),
            (
                Date {
                    year: 2027,
                    month: 1,
                    day: 31,
                },
                true,
            ),
            (
                Date {
                    year: 2026,
                    month: 11,
                    day: 30,
                },
                false,
            ),
            (
                Date {
                    year: 2027,
                    month: 2,
                    day: 1,
                },
                false,
            ),
        ] {
            assert_eq!(
                periods(&photos, today)
                    .iter()
                    .any(|g| matches!(g.title, SuggestionTitle::YearReview { year: 2026 })),
                expected
            );
        }
    }

    #[test]
    fn all_time_criteria_need_photo_data() {
        assert!(suggest(&[], fixed_today(), &SuggestParams::default()).is_empty());
    }
}
