//! Swiss holiday windows in the photo's local time.

use std::collections::BTreeMap;

use super::{
    Criterion, Date, Group, Holiday, PhotoInfo, SuggestParams, SuggestionTitle, easter_sunday,
    local_minute_of_day,
};

const MINUTES_PER_DAY: i64 = 1440;
const NEW_YEAR_START: i64 = 6 * 60;
const NEW_YEARS_EVE_START: i64 = 18 * 60;
const HOLIDAY_BONUS_DAYS: i64 = 7;
const EASTER_RANGE: (i64, i64) = (-2, 2);
const ASCENSION_RANGE: (i64, i64) = (39, 43);
const PENTECOST_RANGE: (i64, i64) = (48, 51);

/// Half-open local-minute windows, keyed by the calendar year of the holiday's start.
pub(crate) fn windows(year: i32) -> Vec<(Holiday, i64, i64)> {
    let (Some(january), Some(august), Some(christmas), Some(silvester)) = (
        Date::new(year, 1, 1),
        Date::new(year, 8, 1),
        Date::new(year, 12, 24),
        Date::new(year, 12, 31),
    ) else {
        return Vec::new();
    };
    let minute = |date: Date| date.days() * MINUTES_PER_DAY;
    let january = minute(january);
    let august = minute(august);
    let christmas = minute(christmas);
    let silvester = minute(silvester);
    let mut windows = vec![
        (
            Holiday::NewYear,
            january + NEW_YEAR_START,
            january + 2 * MINUTES_PER_DAY,
        ),
        (Holiday::NationalDay, august, august + MINUTES_PER_DAY),
        (
            Holiday::Christmas,
            christmas,
            christmas + 3 * MINUTES_PER_DAY,
        ),
        (
            Holiday::NewYearsEve,
            silvester + NEW_YEARS_EVE_START,
            silvester + MINUTES_PER_DAY + NEW_YEAR_START,
        ),
    ];
    let easter = easter_sunday(year);
    if easter.year == year {
        for (name, (from, until)) in [
            (Holiday::Easter, EASTER_RANGE),
            (Holiday::Ascension, ASCENSION_RANGE),
            (Holiday::Pentecost, PENTECOST_RANGE),
        ] {
            windows.push((
                name,
                minute(easter) + from * MINUTES_PER_DAY,
                minute(easter) + until * MINUTES_PER_DAY,
            ));
        }
    }
    windows
}

pub(crate) fn groups<'a>(
    photos: &[&'a PhotoInfo],
    today: Date,
    params: &SuggestParams,
) -> Vec<Group<'a>> {
    let mut calendar = BTreeMap::new();
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for &photo in photos {
        let day = photo.local_day();
        let date = Date::from_days(day);
        let minute = i64::from(local_minute_of_day(
            photo.taken_utc_ms,
            photo.utc_offset_min,
        ));
        let at = day * MINUTES_PER_DAY + minute;
        let year = if date.month == 1 && date.day == 1 && minute < NEW_YEAR_START {
            date.year - 1
        } else {
            date.year
        };
        for &(holiday, start, until) in calendar.entry(year).or_insert_with(|| windows(year)).iter()
        {
            if (start..until).contains(&at) {
                groups
                    .entry((holiday, year, until))
                    .or_default()
                    .push(photo);
                break;
            }
        }
    }
    groups
        .into_iter()
        .filter(|(_, photos)| photos.len() >= params.holiday_min)
        .map(|((holiday, year, until), photos)| {
            let last_day = (until - 1).div_euclid(MINUTES_PER_DAY);
            Group {
                criterion: Criterion::Holiday,
                title: SuggestionTitle::Holiday { holiday, year },
                photos,
                bonus: (0..=HOLIDAY_BONUS_DAYS).contains(&(today.days() - last_day)),
                whole: false,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suggest::fixtures::PhotoBuilder;

    fn date(year: i32, month: u8, day: u8) -> Date {
        Date { year, month, day }
    }

    fn in_window(year: i32, holiday: Holiday, date: Date, hour: i64, minute: i64) -> bool {
        let at = date.days() * 1440 + hour * 60 + minute;
        windows(year)
            .iter()
            .any(|&(name, start, end)| name == holiday && (start..end).contains(&at))
    }

    fn christmas(count: u8) -> Vec<PhotoInfo> {
        (0..count)
            .map(|i| {
                PhotoBuilder::new(u64::from(i))
                    .local_time(2025, 12, 24 + i / 2, 12, i, 60)
                    .build()
            })
            .collect()
    }

    #[test]
    fn christmas_groups_photos_from_december_24_to_26() {
        let photos = christmas(4);
        let params = SuggestParams {
            hidden: Criterion::ALL
                .into_iter()
                .filter(|c| *c != Criterion::Holiday)
                .collect(),
            ..SuggestParams::default()
        };
        let got = crate::suggest::suggest(&photos, date(2025, 12, 27), &params);
        assert!(got.first().is_some_and(|s| s.photos.len() == 4
            && matches!(
                s.title,
                SuggestionTitle::Holiday {
                    holiday: Holiday::Christmas,
                    year: 2025
                }
            )));
        assert!(in_window(
            2025,
            Holiday::Christmas,
            date(2025, 12, 26),
            23,
            59
        ));
        assert!(!in_window(
            2025,
            Holiday::Christmas,
            date(2025, 12, 27),
            0,
            0
        ));
    }

    #[test]
    fn easter_uses_good_friday_through_easter_monday() {
        for day in 3..=6 {
            assert!(in_window(2026, Holiday::Easter, date(2026, 4, day), 12, 0));
        }
        assert!(!in_window(2026, Holiday::Easter, date(2026, 4, 7), 0, 0));
    }

    #[test]
    fn new_years_eve_ends_when_new_year_begins() {
        assert!(!in_window(
            2025,
            Holiday::NewYearsEve,
            date(2025, 12, 31),
            17,
            59
        ));
        assert!(in_window(
            2025,
            Holiday::NewYearsEve,
            date(2025, 12, 31),
            18,
            0
        ));
        assert!(in_window(
            2025,
            Holiday::NewYearsEve,
            date(2026, 1, 1),
            5,
            59
        ));
        assert!(!in_window(
            2025,
            Holiday::NewYearsEve,
            date(2026, 1, 1),
            6,
            0
        ));
        assert!(in_window(2026, Holiday::NewYear, date(2026, 1, 1), 6, 0));
        assert!(in_window(2026, Holiday::NewYear, date(2026, 1, 2), 23, 59));
        assert!(!in_window(2026, Holiday::NewYear, date(2026, 1, 3), 0, 0));
        let photos: Vec<_> = (0..4)
            .map(|i| {
                PhotoBuilder::new(u64::from(i))
                    .local_time(2026, 1, 1, 5, 30 + i, 0)
                    .build()
            })
            .collect();
        let got = groups(
            &photos.iter().collect::<Vec<_>>(),
            date(2026, 1, 1),
            &SuggestParams::default(),
        );
        assert!(got.first().is_some_and(|g| matches!(
            g.title,
            SuggestionTitle::Holiday {
                holiday: Holiday::NewYearsEve,
                year: 2025
            }
        )));
    }

    #[test]
    fn ascension_and_pentecost_include_the_approved_weekends() {
        assert!(in_window(2026, Holiday::Ascension, date(2026, 5, 14), 0, 0));
        assert!(in_window(
            2026,
            Holiday::Ascension,
            date(2026, 5, 17),
            23,
            59
        ));
        assert!(!in_window(
            2026,
            Holiday::Ascension,
            date(2026, 5, 18),
            0,
            0
        ));
        assert!(in_window(2026, Holiday::Pentecost, date(2026, 5, 23), 0, 0));
        assert!(in_window(
            2026,
            Holiday::Pentecost,
            date(2026, 5, 25),
            23,
            59
        ));
        assert!(!in_window(
            2026,
            Holiday::Pentecost,
            date(2026, 5, 26),
            0,
            0
        ));
    }

    #[test]
    fn national_day_is_only_the_first_of_august() {
        assert!(in_window(
            2026,
            Holiday::NationalDay,
            date(2026, 8, 1),
            0,
            0
        ));
        assert!(!in_window(
            2026,
            Holiday::NationalDay,
            date(2026, 7, 31),
            23,
            59
        ));
        assert!(!in_window(
            2026,
            Holiday::NationalDay,
            date(2026, 8, 2),
            0,
            0
        ));
    }

    #[test]
    fn holiday_needs_four_photos() {
        let photos = christmas(3);
        assert!(
            groups(
                &photos.iter().collect::<Vec<_>>(),
                date(2025, 12, 27),
                &SuggestParams::default()
            )
            .is_empty()
        );
        assert!(groups(&[], date(2025, 12, 27), &SuggestParams::default()).is_empty());
    }

    #[test]
    fn only_recently_ended_holidays_receive_the_bonus() {
        let photos = christmas(4);
        let refs = photos.iter().collect::<Vec<_>>();
        let end = date(2025, 12, 26);
        let params = SuggestParams::default();
        for (days, expected) in [(-1, false), (0, true), (3, true), (7, true), (8, false)] {
            assert_eq!(
                groups(&refs, end.add_days(days), &params)
                    .first()
                    .map(|g| g.bonus),
                Some(expected)
            );
        }
    }
}
