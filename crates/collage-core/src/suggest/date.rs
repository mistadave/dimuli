const MS_PER_MINUTE: i64 = 60_000;
const MS_PER_DAY: i64 = 1440 * MS_PER_MINUTE;
const MIN_DAYS: i64 = -719_162;
const MAX_DAYS: i64 = 2_932_896;

/// A date in the proleptic Gregorian calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    /// Calendar year.
    pub year: i32,
    /// Month numbered from 1 to 12.
    pub month: u8,
    /// Day of the month, starting at 1.
    pub day: u8,
}

impl Date {
    /// Constructs a valid date in years 1 through 9999.
    pub fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        ((1..=9999).contains(&year) && (1..=days_in_month(year, month)).contains(&day))
            .then_some(Self { year, month, day })
    }

    /// Converts a Unix day number, clamping to years 1 through 9999.
    pub fn from_days(days: i64) -> Self {
        civil_from_days(days.clamp(MIN_DAYS, MAX_DAYS))
    }

    /// Returns the number of days since 1970-01-01.
    pub fn days(self) -> i64 {
        let year = self.year.clamp(1, 9999);
        let month = self.month.clamp(1, 12);
        let day = self.day.clamp(1, days_in_month(year, month));
        days_from_civil(i64::from(year), i64::from(month), i64::from(day))
    }

    /// Returns the weekday, using 0 for Monday through 6 for Sunday.
    pub fn weekday(self) -> u8 {
        u8::try_from((self.days() + 3).rem_euclid(7)).unwrap_or_default()
    }

    /// Moves by a number of days, clamping at the supported date bounds.
    pub fn add_days(self, days: i64) -> Self {
        Self::from_days(self.days().saturating_add(days))
    }
}

/// Returns the number of days in a Gregorian month, or zero for an invalid month.
pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Reports whether a Gregorian year contains 29 February.
pub fn is_leap_year(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Returns the year and month preceding the given month.
pub fn previous_month(year: i32, month: u8) -> (i32, u8) {
    match month.clamp(1, 12) {
        1 => (year.saturating_sub(1), 12),
        month => (year, month - 1),
    }
}

fn local_millis(taken_utc_ms: i64, utc_offset_min: i16) -> i64 {
    taken_utc_ms.saturating_add(i64::from(utc_offset_min) * MS_PER_MINUTE)
}

/// Returns the local Unix day number at a UTC timestamp and offset in minutes.
pub fn local_day(taken_utc_ms: i64, utc_offset_min: i16) -> i64 {
    local_millis(taken_utc_ms, utc_offset_min).div_euclid(MS_PER_DAY)
}

/// Returns the local minute since midnight, from 0 to 1439.
pub fn local_minute_of_day(taken_utc_ms: i64, utc_offset_min: i16) -> u32 {
    let minute = local_millis(taken_utc_ms, utc_offset_min).rem_euclid(MS_PER_DAY) / MS_PER_MINUTE;
    u32::try_from(minute).unwrap_or_default()
}

/// Calculates Gregorian Easter Sunday for a year clamped to 1583–9999.
pub fn easter_sunday(year: i32) -> Date {
    // Meeus–Jones–Butcher Gregorian computus.
    let year = year.clamp(1583, 9999);
    let golden = year.rem_euclid(19);
    let century = year.div_euclid(100);
    let year_of_century = year.rem_euclid(100);
    let leap_centuries = century.div_euclid(4);
    let century_remainder = century.rem_euclid(4);
    let solar_correction = (century + 8).div_euclid(25);
    let lunar_correction = (century - solar_correction + 1).div_euclid(3);
    let epact = (19 * golden + century - leap_centuries - lunar_correction + 15).rem_euclid(30);
    let leap_years = year_of_century.div_euclid(4);
    let year_remainder = year_of_century.rem_euclid(4);
    let weekday =
        (32 + 2 * century_remainder + 2 * leap_years - epact - year_remainder).rem_euclid(7);
    let correction = (golden + 11 * epact + 22 * weekday).div_euclid(451);
    let date = epact + weekday - 7 * correction + 114;
    Date {
        year,
        month: u8::try_from(date.div_euclid(31)).unwrap_or(3),
        day: u8::try_from(date.rem_euclid(31) + 1).unwrap_or(1),
    }
}

// Howard Hinnant's civil calendar conversion, with March as the first month.
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let march_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * march_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

pub(crate) fn civil_from_days(days: i64) -> Date {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    Date {
        year: i32::try_from(year).unwrap_or(1),
        month: u8::try_from(month).unwrap_or(1),
        day: u8::try_from(day).unwrap_or(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_round_trips_every_day_from_1970_to_2100() {
        let mut previous = Date::from_days(-1);
        for day in 0..=Date::new(2100, 12, 31)
            .unwrap_or_else(|| unreachable!())
            .days()
        {
            let date = Date::from_days(day);
            assert_eq!(date.days(), day);
            assert!(date > previous);
            previous = date;
        }
    }

    #[test]
    fn date_1970_01_01_is_a_thursday() {
        assert_eq!(Date::from_days(0).weekday(), 3);
    }

    #[test]
    fn date_new_rejects_invalid_days() {
        assert!(Date::new(2026, 2, 29).is_none());
        assert!(Date::new(2028, 2, 29).is_some());
        assert!(Date::new(2028, 13, 1).is_none());
        assert!(Date::new(2028, 1, 0).is_none());
    }

    #[test]
    fn local_day_handles_midnight_and_negative_offsets() {
        let dec_11 = Date {
            year: 2026,
            month: 12,
            day: 11,
        }
        .days();
        let late = dec_11 * MS_PER_DAY + (23 * 60 + 30) * MS_PER_MINUTE;
        let early = (dec_11 + 1) * MS_PER_DAY + 30 * MS_PER_MINUTE;
        assert_eq!(local_day(late, 120), dec_11 + 1);
        assert_eq!(local_minute_of_day(late, 120), 90);
        assert_eq!(local_day(early, -60), dec_11);
        assert_eq!(local_day(-1, 0), -1);
    }

    #[test]
    fn easter_sunday_matches_known_dates() {
        for (year, month, day) in [
            (1999, 4, 4),
            (2000, 4, 23),
            (2024, 3, 31),
            (2025, 4, 20),
            (2026, 4, 5),
            (2027, 3, 28),
            (2038, 4, 25),
        ] {
            assert_eq!(easter_sunday(year), Date { year, month, day });
        }
    }

    #[test]
    fn date_helpers_clamp_extreme_inputs() {
        assert_eq!(
            Date::from_days(i64::MIN),
            Date {
                year: 1,
                month: 1,
                day: 1
            }
        );
        assert_eq!(
            Date::from_days(i64::MAX),
            Date {
                year: 9999,
                month: 12,
                day: 31
            }
        );
        assert_eq!(
            local_day(i64::MIN, i16::MIN),
            i64::MIN.div_euclid(MS_PER_DAY)
        );
        assert_eq!(
            local_day(i64::MAX, i16::MAX),
            i64::MAX.div_euclid(MS_PER_DAY)
        );
    }

    #[test]
    fn add_days_and_month_helpers_cross_year_boundaries() {
        assert_eq!(
            Date {
                year: 2026,
                month: 12,
                day: 31
            }
            .add_days(1),
            Date {
                year: 2027,
                month: 1,
                day: 1
            }
        );
        assert_eq!(days_in_month(2028, 2), 29);
        assert_eq!(previous_month(2027, 1), (2026, 12));
    }
}
