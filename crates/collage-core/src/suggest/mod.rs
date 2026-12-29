//! Deterministic gallery suggestions from photo metadata, without platform I/O or a clock.

use std::sync::Arc;

mod analysis;
mod color;
mod date;
#[cfg(test)]
mod fixtures;
pub mod geo;
mod holiday;
mod home;
mod library;
mod place;
mod select;
mod time;
mod trip;

pub use analysis::{is_group_photo, is_landscape, is_selfie};
pub use color::{HUE_BINS, SATURATION_FOR_HUE, color_stats};
pub use date::{
    Date, days_in_month, easter_sunday, is_leap_year, local_day, local_minute_of_day,
    previous_month,
};
pub use select::{fill_start, pick_for_start};
pub use trip::PlaceDiagnostics;

/// A position in geographic degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoPoint {
    /// Latitude, positive north.
    pub lat: f64,
    /// Longitude, positive east.
    pub lon: f64,
}

/// Face detection results for an image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaceInfo {
    /// Number of detected faces.
    pub count: u8,
    /// Share of the image area occupied by the largest face.
    pub largest_area: f32,
}

/// Scene recognition results for an image. Every score runs from 0 (measured, not visible) to 1
/// (clearly visible); a photo without measurements has no `SceneInfo` at all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneInfo {
    /// Nature in general; the only score behind the landscape rule.
    pub nature: f32,
    /// Mountains.
    pub mountain: f32,
    /// Beach and sea.
    pub beach: f32,
    /// City and architecture.
    pub city: f32,
    /// Lakes and rivers.
    pub water: f32,
    /// Forest.
    pub forest: f32,
    /// Animals.
    pub animal: f32,
    /// Food and drinks.
    pub food: f32,
    /// Sunset.
    pub sunset: f32,
}

impl SceneInfo {
    /// Number of scores.
    pub const COUNT: usize = 9;

    /// The scores in their fixed order: nature, mountain, beach, city, water, forest, animal, food,
    /// sunset. Transport and storage rely on this order.
    pub fn scores(self) -> [f32; Self::COUNT] {
        [
            self.nature,
            self.mountain,
            self.beach,
            self.city,
            self.water,
            self.forest,
            self.animal,
            self.food,
            self.sunset,
        ]
    }

    /// Builds the result from scores in the order of [`SceneInfo::scores`]; `None` if any of them
    /// is not a number from 0 to 1.
    pub fn from_scores(scores: [f32; Self::COUNT]) -> Option<Self> {
        if !scores.iter().all(|score| (0.0..=1.0).contains(score)) {
            return None;
        }
        let [
            nature,
            mountain,
            beach,
            city,
            water,
            forest,
            animal,
            food,
            sunset,
        ] = scores;
        Some(Self {
            nature,
            mountain,
            beach,
            city,
            water,
            forest,
            animal,
            food,
            sunset,
        })
    }
}

/// Saturation and hue of a preview.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorStats {
    /// Mean pixel saturation.
    pub mean_saturation: f32,
    /// Share of pixels classified as saturated.
    pub saturated_share: f32,
    /// Shares of saturated pixels in bins centred at 0, 30, …, 330 degrees.
    pub hue_share: [f32; HUE_BINS],
}

/// Metadata about one available gallery photo.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoInfo {
    /// Stable gallery identifier.
    pub id: u64,
    /// Capture time in milliseconds since the Unix epoch.
    pub taken_utc_ms: i64,
    /// Offset from UTC at capture time, in minutes.
    pub utc_offset_min: i16,
    /// Whether the timestamp represents capture time rather than a fallback.
    pub date_exact: bool,
    /// Width and height after applying orientation, in pixels.
    pub size: (u32, u32),
    /// Location, when available and allowed by the user.
    pub gps: Option<GeoPoint>,
    /// Altitude above sea level in metres, when available.
    pub altitude_m: Option<f32>,
    /// Whether this photo is marked as a favourite.
    pub favorite: bool,
    /// Album or folder name, when known.
    pub bucket: Option<Arc<str>>,
    /// Whether the front camera took this photo, when known.
    pub front_camera: Option<bool>,
    /// Face detection results, when available.
    pub faces: Option<FaceInfo>,
    /// Scene recognition results, when available.
    pub scene: Option<SceneInfo>,
    /// Colour analysis results, when available.
    pub colors: Option<ColorStats>,
}

impl PhotoInfo {
    /// Returns the local capture day as days since 1970-01-01.
    pub fn local_day(&self) -> i64 {
        local_day(self.taken_utc_ms, self.utc_offset_min)
    }
}

/// A gallery suggestion criterion, in K1–K24 order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Criterion {
    /// Same local calendar day.
    SameDay = 1,
    /// Event or period of related photos.
    Event,
    /// Same place.
    SamePlace,
    /// This day in earlier years.
    OnThisDay,
    /// Trip away from home.
    Trip,
    /// Repeat visits to a place.
    Revisits,
    /// Weekend.
    Weekend,
    /// Month, season, or year review.
    Period,
    /// Swiss holiday.
    Holiday,
    /// Mountain photos.
    Mountains,
    /// Golden or blue hour.
    GoldenHour,
    /// Favourite photos.
    Favorites,
    /// Gallery album or folder.
    Album,
    /// Selfies.
    Selfies,
    /// Colour theme or black and white.
    Colors,
    /// Shared image orientation.
    Orientation,
    /// Group photos.
    GroupPhotos,
    /// Nature landscapes.
    Landscapes,
    /// Photos of a beach.
    Beach,
    /// Photos of a city or architecture.
    City,
    /// Photos of lakes and rivers.
    Water,
    /// Photos of forest and nature.
    Forest,
    /// Photos of animals.
    Animals,
    /// Photos of food and drinks.
    Food,
}

impl Criterion {
    /// All supported criteria in K1–K24 order.
    pub const ALL: [Self; 24] = [
        Self::SameDay,
        Self::Event,
        Self::SamePlace,
        Self::OnThisDay,
        Self::Trip,
        Self::Revisits,
        Self::Weekend,
        Self::Period,
        Self::Holiday,
        Self::Mountains,
        Self::GoldenHour,
        Self::Favorites,
        Self::Album,
        Self::Selfies,
        Self::Colors,
        Self::Orientation,
        Self::GroupPhotos,
        Self::Landscapes,
        Self::Beach,
        Self::City,
        Self::Water,
        Self::Forest,
        Self::Animals,
        Self::Food,
    ];

    /// Returns the criterion number from 1 to 24.
    pub const fn number(self) -> u8 {
        self as u8
    }

    /// Whether this criterion finds nothing without location or altitude metadata.
    pub const fn needs_location(self) -> bool {
        matches!(self, Self::SamePlace | Self::Trip | Self::Revisits)
    }

    /// Whether this criterion picks photos by the motif they show, with or without a location.
    pub const fn is_motif(self) -> bool {
        matches!(
            self,
            Self::Mountains
                | Self::GoldenHour
                | Self::Beach
                | Self::City
                | Self::Water
                | Self::Forest
                | Self::Animals
                | Self::Food
        )
    }

    /// Whether location metadata can shape the suggestions of this criterion, so that they become
    /// invalid when the location consent is withdrawn. Beyond the criteria that need it: motif
    /// groups take outings and an altitude in the title from it, events (and their orientation
    /// variants) are split where the place jumps, and a season is mirrored south of the equator.
    pub const fn uses_location(self) -> bool {
        self.needs_location()
            || self.is_motif()
            || matches!(self, Self::Event | Self::Period | Self::Orientation)
    }
}

/// A meteorological season.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Season {
    /// Winter.
    Winter,
    /// Spring.
    Spring,
    /// Summer.
    Summer,
    /// Autumn.
    Autumn,
}

/// A holiday used to group photos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Holiday {
    /// New Year's Day.
    NewYear,
    /// Easter.
    Easter,
    /// Ascension.
    Ascension,
    /// Pentecost.
    Pentecost,
    /// Swiss National Day.
    NationalDay,
    /// Christmas.
    Christmas,
    /// New Year's Eve.
    NewYearsEve,
}

/// Structured title information for the app to localize.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SuggestionTitle {
    /// A location label for a place-based suggestion, keeping its usual date or duration.
    NamedPlace {
        /// The locally resolved settlement name.
        name: Arc<str>,
        /// The original title information.
        original: Box<SuggestionTitle>,
    },
    /// A single local date.
    Day(Date),
    /// A span of days.
    Range {
        /// First day.
        first: Date,
        /// Last day.
        last: Date,
    },
    /// A place during a span of days.
    Place {
        /// First visit day.
        first: Date,
        /// Last visit day.
        last: Date,
    },
    /// The corresponding day in an earlier year.
    YearsAgo {
        /// Years before today.
        years: u16,
        /// Date in the earlier year.
        day: Date,
    },
    /// A trip away from home.
    Trip {
        /// Duration in days.
        days: u16,
        /// First trip day.
        first: Date,
    },
    /// Repeat visits to a place.
    Revisits {
        /// Number of visits.
        visits: u16,
    },
    /// A weekend identified by its Saturday.
    Weekend {
        /// Saturday of the weekend.
        saturday: Date,
    },
    /// A calendar month.
    Month {
        /// Calendar year.
        year: i32,
        /// Calendar month from 1 to 12.
        month: u8,
    },
    /// A meteorological season.
    Season {
        /// Season being reviewed.
        season: Season,
        /// Year associated with the season.
        year: i32,
    },
    /// A calendar year review.
    YearReview {
        /// Year being reviewed.
        year: i32,
    },
    /// A holiday in a given year.
    Holiday {
        /// Holiday being celebrated.
        holiday: Holiday,
        /// Calendar year.
        year: i32,
    },
    /// Mountain photos whose highest known altitude is worth naming.
    Mountains {
        /// Representative altitude in metres.
        altitude_m: u16,
        /// First local day; the first of the month for a monthly group.
        first: Date,
        /// Last local day; the end of the month for a monthly group.
        last: Date,
    },
    /// Photos showing one motif, of one outing or one calendar month.
    Motif {
        /// The motif criterion.
        criterion: Criterion,
        /// First local day; the first of the month for a monthly group.
        first: Date,
        /// Last local day; the end of the month for a monthly group.
        last: Date,
    },
    /// Favourite photos.
    Favorites,
    /// A gallery album.
    Album {
        /// Album display name.
        name: Arc<str>,
    },
    /// Selfies of one time span.
    Selfies {
        /// Local day of the oldest selfie in the suggestion.
        first: Date,
        /// Local day of the newest selfie in the suggestion.
        last: Date,
    },
    /// Photos sharing a hue.
    HueTheme {
        /// Hue bin from 0 to 11.
        bin: u8,
    },
    /// Photos with very low saturation.
    BlackWhite,
    /// Photos with matching orientation.
    Orientation {
        /// True for portrait orientation.
        portrait: bool,
        /// First day.
        first: Date,
        /// Last day.
        last: Date,
    },
    /// Group photos in a calendar month.
    GroupPhotos {
        /// Calendar year.
        year: i32,
        /// Calendar month from 1 to 12.
        month: u8,
    },
    /// Nature landscapes in a calendar month.
    Landscapes {
        /// Calendar year.
        year: i32,
        /// Calendar month from 1 to 12.
        month: u8,
    },
}

/// A set of gallery photos offered as one collage suggestion.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    /// Criterion that led to the suggestion.
    pub criterion: Criterion,
    /// Data used by the app to format the title.
    pub title: SuggestionTitle,
    /// Selected gallery IDs in capture order, `min_select..=max_select` of them.
    pub photos: Vec<u64>,
    /// Number of photos in the group before selection.
    pub group_size: usize,
    /// Score used to order suggestions.
    pub score: f32,
    /// Newest capture time in the group, in UTC milliseconds.
    pub newest_utc_ms: i64,
}

/// Thresholds and weights for gallery suggestions.
#[derive(Debug, Clone, PartialEq)]
pub struct SuggestParams {
    /// Maximum gap in milliseconds for photos from one burst.
    pub burst_gap_ms: i64,
    /// Smallest number of photos a suggestion may select.
    pub min_select: usize,
    /// Largest number of photos a suggestion may select.
    pub max_select: usize,
    /// Overlap above which two suggestions are duplicates. Trips, motifs, selfies, group photos
    /// and landscapes are only compared within their criterion, except for the start screen.
    pub dedupe_jaccard: f32,
    /// Age in days at which the recency score is halved.
    pub recency_half_life_days: f32,
    /// Bonus for photos from today.
    pub score_today_bonus: f32,
    /// Weight of the favourite share.
    pub score_favorite_weight: f32,
    /// Weight of the group size.
    pub score_size_weight: f32,
    /// Group size at which the size contribution stops increasing.
    pub score_size_cap: usize,
    /// Maximum suggestions on the start screen.
    pub start_count: usize,
    /// Minimum score for the start screen.
    pub start_min_score: f32,
    /// Minimum photos on the same local day.
    pub day_min: usize,
    /// Maximum gap in milliseconds within an event.
    pub event_gap_ms: i64,
    /// Maximum distance in metres within an event.
    pub event_jump_m: f64,
    /// Maximum event length in local days.
    pub event_max_days: i64,
    /// Minimum photos in an event.
    pub event_min: usize,
    /// Radius in metres of a place cluster.
    pub place_radius_m: f64,
    /// Minimum photos at the same place.
    pub place_min: usize,
    /// Minimum share of the days with a location that the home area needs, from 0 to 1.
    pub home_day_share: f32,
    /// Radius in metres of the home area: places this close count together, such as flat and work.
    pub home_radius_m: f64,
    /// Minimum days with photos in the home area.
    pub home_min_days: usize,
    /// Minimum local days from the first to the last visit of the home area. An area spanning no
    /// more than `trip_max_days` also needs `home_min_visits`.
    pub home_min_span_days: i64,
    /// Separate visits such an area needs, so that a single long stay elsewhere is not home.
    pub home_min_visits: usize,
    /// Allowed distance in days from a past anniversary.
    pub on_this_day_tolerance_days: i64,
    /// Minimum photos in an anniversary suggestion.
    pub on_this_day_min: usize,
    /// Minimum distance in metres from home for a trip.
    pub trip_home_distance_m: f64,
    /// Minimum photos on a trip within one day.
    pub trip_min: usize,
    /// Minimum photos on a trip over several days.
    pub trip_multi_day_min: usize,
    /// Minimum located photos away from home on a trip.
    pub trip_min_located: usize,
    /// Largest difference in local days between two photos away from home within one trip, also
    /// used as the pause that separates two visits of home.
    pub trip_max_gap_days: i64,
    /// Longest trip in local days; a longer absence is a move or a commute.
    pub trip_max_days: i64,
    /// Days with photos from which a far place is routine, such as work, and no trip destination,
    /// when they also span more than `trip_max_days`.
    pub trip_routine_days: usize,
    /// Minimum distinct days represented at a revisited place.
    pub revisit_min_days: usize,
    /// Minimum interval in days between visits.
    pub revisit_gap_days: i64,
    /// Minimum photos during a weekend.
    pub weekend_min: usize,
    /// Minimum distinct days in a weekend suggestion.
    pub weekend_min_days: usize,
    /// Local minute on Friday when the weekend starts.
    pub weekend_friday_from_min: u32,
    /// Minimum photos in a month review.
    pub month_min: usize,
    /// Minimum photos in a season review.
    pub season_min: usize,
    /// Minimum photos in a year review.
    pub year_review_min: usize,
    /// Minimum photos on a holiday.
    pub holiday_min: usize,
    /// Lowest score with which a photo shows a motif, in the order of [`SceneInfo::scores`] after
    /// `nature`: mountain, beach, city, water, forest, animal, food, sunset. Chosen by the owner, not measured
    /// on labelled photos: animal and food from checks on public sample images, the others by looking
    /// at the suggestions.
    pub motif_thresholds: [f32; SceneInfo::COUNT - 1],
    /// Minimum photos in a motif group.
    pub motif_min: usize,
    /// Altitude in metres from which a mountain suggestion names it in the title.
    pub mountain_title_altitude_m: f32,
    /// Lowest solar elevation for golden or blue hour.
    pub golden_min_deg: f32,
    /// Highest solar elevation for golden or blue hour.
    pub golden_max_deg: f32,
    /// Minimum favourite photos.
    pub favorites_min: usize,
    /// Minimum photos in an album.
    pub album_min: usize,
    /// Face area share threshold for selfies.
    pub selfie_face_area: f32,
    /// Minimum selfies.
    pub selfie_min: usize,
    /// Mean saturation threshold for black and white.
    pub bw_saturation: f32,
    /// Minimum share of saturated pixels in a hue bin.
    pub theme_share: f32,
    /// Minimum share of the whole image covered by the dominant hue bin.
    pub theme_image_share: f32,
    /// Minimum photos in a colour or black and white suggestion.
    pub color_min: usize,
    /// Minimum group size to consider orientation variants.
    pub orientation_group_min: usize,
    /// Minimum photos with the same orientation.
    pub orientation_min: usize,
    /// Aspect ratio tolerance for square photos.
    pub square_tolerance: f32,
    /// Minimum faces in a group photo.
    pub group_faces: u8,
    /// Minimum nature score for landscape photos.
    pub landscape_nature: f32,
    /// Maximum image area share of any detected face in a landscape.
    pub landscape_max_face_area: f32,
    /// Minimum photos in a group or landscape suggestion.
    pub people_min: usize,
    /// Criteria disabled for this invocation.
    pub hidden: Vec<Criterion>,
}

impl Default for SuggestParams {
    fn default() -> Self {
        Self {
            burst_gap_ms: 3000,
            min_select: 3,
            max_select: 9,
            dedupe_jaccard: 0.6,
            recency_half_life_days: 30.0,
            score_today_bonus: 0.5,
            score_favorite_weight: 0.3,
            score_size_weight: 0.3,
            score_size_cap: 30,
            start_count: 3,
            start_min_score: 0.25,
            day_min: 4,
            event_gap_ms: 3 * 60 * 60 * 1000,
            event_jump_m: 50_000.0,
            event_max_days: 14,
            event_min: 5,
            place_radius_m: 1000.0,
            place_min: 5,
            home_day_share: 0.20,
            home_radius_m: 5000.0,
            home_min_days: 5,
            home_min_span_days: 28,
            home_min_visits: 3,
            on_this_day_tolerance_days: 1,
            on_this_day_min: 3,
            trip_home_distance_m: 50_000.0,
            trip_min: 8,
            trip_multi_day_min: 5,
            trip_min_located: 3,
            trip_max_gap_days: 3,
            trip_max_days: 60,
            trip_routine_days: 30,
            revisit_min_days: 3,
            revisit_gap_days: 7,
            weekend_min: 6,
            weekend_min_days: 2,
            weekend_friday_from_min: 1020,
            month_min: 10,
            season_min: 10,
            year_review_min: 10,
            holiday_min: 4,
            motif_thresholds: [0.90, 0.90, 0.90, 0.90, 0.90, 0.80, 0.80, 0.90],
            motif_min: 3,
            mountain_title_altitude_m: 1000.0,
            golden_min_deg: -4.0,
            golden_max_deg: 6.0,
            favorites_min: 4,
            album_min: 4,
            selfie_face_area: 0.12,
            selfie_min: 4,
            bw_saturation: 0.05,
            theme_share: 0.40,
            theme_image_share: 0.30,
            color_min: 6,
            orientation_group_min: 8,
            orientation_min: 4,
            square_tolerance: 0.10,
            group_faces: 3,
            landscape_nature: 0.60,
            landscape_max_face_area: 0.02,
            people_min: 4,
            hidden: Vec::new(),
        }
    }
}

pub(crate) struct Group<'a> {
    criterion: Criterion,
    title: SuggestionTitle,
    photos: Vec<&'a PhotoInfo>,
    pub(crate) bonus: bool,
    /// The group is already the exact selection: `finish` keeps every photo and applies no size or
    /// orientation preference.
    pub(crate) whole: bool,
}

/// Photos in capture order with bursts collapsed to one.
fn timeline<'a>(photos: &'a [PhotoInfo], params: &SuggestParams) -> Vec<&'a PhotoInfo> {
    let mut sorted: Vec<_> = photos.iter().collect();
    sorted.sort_unstable_by_key(|photo| (photo.taken_utc_ms, photo.id));
    select::collapse_bursts(&sorted, params.burst_gap_ms)
}

/// Counts what trip and mountain detection sees in a gallery, for diagnostics without personal data.
pub fn place_diagnostics(
    photos: &[PhotoInfo],
    today_local: Date,
    params: &SuggestParams,
) -> PlaceDiagnostics {
    trip::diagnostics(&timeline(photos, params), today_local, params)
}

/// Finds suggestions using local dates and returns them in descending score order.
///
/// The caller supplies the date and all metadata. Hidden criteria produce no suggestions.
pub fn suggest(photos: &[PhotoInfo], today_local: Date, params: &SuggestParams) -> Vec<Suggestion> {
    suggest_with_place_names(photos, today_local, params, |_| Vec::new())
}

/// Finds suggestions and resolves local names from the original groups of the place-based
/// suggestions.
///
/// The callback is called once with all these groups, before collage photo selection, so that a
/// caller can load its place data once for all of them. It answers in the same order; a `None` or
/// a missing answer keeps the suggestion's usual title.
pub fn suggest_with_place_names(
    photos: &[PhotoInfo],
    today_local: Date,
    params: &SuggestParams,
    names_of: impl FnOnce(&[&[&PhotoInfo]]) -> Vec<Option<Arc<str>>>,
) -> Vec<Suggestion> {
    let collapsed = timeline(photos, params);
    let events = time::events(&collapsed, params);
    let mut groups = time::groups(&collapsed, &events, today_local, params);
    let places = home::Places::find(&collapsed, today_local, params);
    let trips = trip::groups(&collapsed, &places, params);
    groups.extend(analysis::all_motif_groups(
        &collapsed, &trips, &events, params,
    ));
    groups.extend(trips);
    groups.extend(place::groups(places, params));
    groups.extend(holiday::groups(&collapsed, today_local, params));
    groups.extend(library::groups(&collapsed, params));
    groups.extend(analysis::groups(&collapsed, params));
    let (mut finished, place_groups): (Vec<_>, Vec<_>) = groups
        .iter()
        .filter(|group| !params.hidden.contains(&group.criterion))
        .filter_map(|group| {
            let finished = select::finish(group, today_local, params)?;
            let named = matches!(
                group.criterion,
                Criterion::SamePlace | Criterion::Trip | Criterion::Revisits
            );
            Some((finished, named.then_some(group.photos.as_slice())))
        })
        .unzip();
    let wanted: Vec<_> = place_groups.iter().copied().flatten().collect();
    let named = finished
        .iter_mut()
        .zip(&place_groups)
        .filter(|(_, group)| group.is_some());
    for ((finished, _), name) in named.zip(names_of(&wanted)) {
        if let Some(name) = name {
            finished.suggestion.title = SuggestionTitle::NamedPlace {
                name,
                original: Box::new(finished.suggestion.title.clone()),
            };
        }
    }
    let mut suggestions: Vec<_> = finished;
    suggestions.sort_by(|a, b| {
        let (a, b) = (&a.suggestion, &b.suggestion);
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.criterion.number().cmp(&b.criterion.number()))
            .then_with(|| b.newest_utc_ms.cmp(&a.newest_utc_ms))
            .then_with(|| a.photos.cmp(&b.photos))
            .then_with(|| base_title(&a.title).cmp(base_title(&b.title)))
            .then_with(|| b.group_size.cmp(&a.group_size))
    });
    select::dedupe(suggestions, params.dedupe_jaccard)
}

fn base_title(title: &SuggestionTitle) -> &SuggestionTitle {
    match title {
        SuggestionTitle::NamedPlace { original, .. } => original,
        title => title,
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{PhotoBuilder, fixed_today};
    use super::{Criterion, Date, SceneInfo, SuggestParams, SuggestionTitle, suggest};

    #[test]
    fn motif_defaults_match_calibration() {
        // Copy of 10.3-THRESHOLDS.tsv. Not included from there: phase folders get archived, and
        // the code must not stop compiling when planning documents move.
        let calibrated = [
            0.90, // mountain
            0.90, // beach
            0.90, // city
            0.90, // water
            0.90, // forest
            0.80, // animal
            0.80, // food
            0.90, // sunset
        ];
        for (actual, expected) in SuggestParams::default()
            .motif_thresholds
            .iter()
            .zip(calibrated)
        {
            assert!(
                (actual - expected).abs() < f32::EPSILON,
                "{actual} {expected}"
            );
        }
    }

    fn day(when: u8, count: u64) -> Vec<super::PhotoInfo> {
        (0..count)
            .map(|i| {
                PhotoBuilder::new(i)
                    .local_time(2026, 12, when, u8::try_from(i).unwrap_or(0), 0, 0)
                    .build()
            })
            .collect()
    }

    #[test]
    fn suggest_turns_a_day_with_four_photos_into_one_same_day_suggestion() {
        let result = suggest(&day(12, 4), fixed_today(), &SuggestParams::default());
        assert_eq!(result.len(), 1);
        let Some(item) = result.first() else {
            unreachable!()
        };
        assert_eq!(item.criterion, Criterion::SameDay);
        assert_eq!(
            item.title,
            SuggestionTitle::Day(Date {
                year: 2026,
                month: 12,
                day: 12
            })
        );
        assert_eq!(item.photos, [0, 1, 2, 3]);
        assert_eq!(item.group_size, 4);
    }

    #[test]
    fn suggest_skips_a_day_with_three_photos() {
        assert!(suggest(&day(12, 3), fixed_today(), &SuggestParams::default()).is_empty());
    }

    #[test]
    fn suggest_uses_the_local_date_not_utc() {
        let photos: Vec<_> = (0..4_u8)
            .map(|i| {
                PhotoBuilder::new(u64::from(i))
                    .local_time(2026, 12, 12, 1, 30 + i, 120)
                    .build()
            })
            .collect();
        let result = suggest(&photos, fixed_today(), &SuggestParams::default());
        assert_eq!(
            result.first().map(|s| &s.title),
            Some(&SuggestionTitle::Day(Date {
                year: 2026,
                month: 12,
                day: 12
            }))
        );
    }

    #[test]
    fn suggest_asks_for_all_place_names_in_one_call_and_applies_them_in_order() {
        // Home, seen on many days, and two other places with enough photos each.
        let photos: Vec<_> = (0..42_u8)
            .map(|i| {
                let (month, day, lat) = match i {
                    0..6 => (5, 1 + i * 5, 46.0),
                    6..12 => (6, 1 + (i - 6) * 5, 47.0),
                    _ => (3, i - 11, 45.0),
                };
                PhotoBuilder::new(u64::from(i))
                    .local_time(2025, month, day, i % 24, 0, 0)
                    .gps(lat, 8.0)
                    .build()
            })
            .collect();
        let mut calls = 0;
        let named = super::suggest_with_place_names(
            &photos,
            fixed_today(),
            &SuggestParams::default(),
            |groups| {
                calls += 1;
                groups
                    .iter()
                    .map(|group| {
                        let lat = group.first().and_then(|photo| photo.gps)?.lat;
                        Some(format!("{lat}").into())
                    })
                    .collect()
            },
        );
        assert_eq!(calls, 1);
        let mut found = 0;
        for suggestion in &named {
            if let SuggestionTitle::NamedPlace { name, .. } = &suggestion.title {
                for id in &suggestion.photos {
                    let gps = photos
                        .iter()
                        .find(|photo| photo.id == *id)
                        .and_then(|p| p.gps);
                    assert_eq!(gps.map(|p| format!("{}", p.lat)).as_deref(), Some(&**name));
                }
                found += 1;
            }
        }
        assert!(found >= 2, "{named:?}");
    }

    #[test]
    fn suggest_without_photos_returns_nothing() {
        assert!(suggest(&[], fixed_today(), &SuggestParams::default()).is_empty());
    }

    #[test]
    fn suggest_is_deterministic_for_shuffled_input() {
        let mut photos = day(12, 20);
        photos.extend(day(13, 20).into_iter().map(|mut photo| {
            photo.id += 50;
            photo
        }));
        photos.extend(day(14, 20).into_iter().map(|mut photo| {
            photo.id += 100;
            photo
        }));
        let params = SuggestParams::default();
        let expected = suggest(&photos, fixed_today(), &params);
        photos.reverse();
        assert_eq!(suggest(&photos, fixed_today(), &params), expected);
        photos.rotate_left(7);
        assert_eq!(suggest(&photos, fixed_today(), &params), expected);
    }

    #[test]
    fn suggest_skips_hidden_criteria() {
        let params = SuggestParams {
            hidden: vec![Criterion::SameDay],
            ..SuggestParams::default()
        };
        assert!(suggest(&day(12, 4), fixed_today(), &params).is_empty());
    }

    #[test]
    fn suggest_selects_three_to_nine_photos_spread_over_the_day() {
        let result = suggest(&day(12, 20), fixed_today(), &SuggestParams::default());
        let Some(item) = result.first() else {
            unreachable!()
        };
        assert!((3..=9).contains(&item.photos.len()));
        assert_eq!(item.photos.first(), Some(&0));
        assert_eq!(item.photos.last(), Some(&19));
        assert!(
            item.photos
                .iter()
                .zip(item.photos.iter().skip(1))
                .all(|(a, b)| a < b)
        );
    }

    #[test]
    fn suggest_varies_the_size_between_galleries_but_not_between_runs() {
        let params = SuggestParams::default();
        let mut sizes = std::collections::BTreeSet::new();
        for offset in 0..40_u64 {
            let photos: Vec<_> = day(12, 20)
                .into_iter()
                .map(|mut photo| {
                    photo.id += offset * 100;
                    photo
                })
                .collect();
            let first = suggest(&photos, fixed_today(), &params);
            assert_eq!(first, suggest(&photos, fixed_today(), &params));
            sizes.extend(first.iter().map(|s| s.photos.len()));
        }
        assert_eq!(
            sizes.into_iter().collect::<Vec<_>>(),
            (3..=9).collect::<Vec<_>>()
        );
    }

    #[test]
    fn suggest_still_dedupes_groups_of_the_same_photos_at_varied_sizes() {
        // SameDay, Event, Weekend and orientation variants all see the same twenty photos.
        for offset in 0..40_u64 {
            let photos: Vec<_> = day(12, 20)
                .into_iter()
                .map(|mut photo| {
                    photo.id += offset * 100;
                    photo
                })
                .collect();
            let result = suggest(&photos, fixed_today(), &SuggestParams::default());
            assert_eq!(result.len(), 1, "offset {offset}: {result:?}");
        }
    }

    #[test]
    fn suggest_scores_newer_days_higher() {
        let mut photos = day(12, 4);
        photos.extend((0..4_u8).map(|i| {
            PhotoBuilder::new(u64::from(i) + 4)
                .local_time(2026, 10, 16, 12, i, 0)
                .build()
        }));
        let result = suggest(&photos, fixed_today(), &SuggestParams::default());
        let [newer, older] = result.as_slice() else {
            unreachable!()
        };
        assert_eq!(newer.photos, [0, 1, 2, 3]);
        assert!(newer.score > older.score);
    }

    #[test]
    fn suggest_counts_the_day_threshold_after_burst_collapse() {
        let mut photos = day(12, 4);
        let Some(start) = photos.first().map(|photo| photo.taken_utc_ms) else {
            unreachable!();
        };
        for (photo, offset) in photos.iter_mut().zip([0, 1000, 2000, 3000]) {
            photo.taken_utc_ms = start + offset;
        }
        assert!(suggest(&photos, fixed_today(), &SuggestParams::default()).is_empty());
    }

    #[test]
    fn selection_takes_favourites_first() {
        let mut photos = day(12, 20);
        for photo in photos.iter_mut().filter(|photo| matches!(photo.id, 2 | 3)) {
            photo.favorite = true;
        }
        // Fixed size: this test is about favourites, not about the varied size.
        let params = SuggestParams {
            min_select: 9,
            ..SuggestParams::default()
        };
        let result = suggest(&photos, fixed_today(), &params);
        assert!(result.first().is_some_and(|s| {
            s.photos.len() == 9
                && s.photos.contains(&2)
                && s.photos.contains(&3)
                && s.photos
                    .windows(2)
                    .all(|pair| matches!(pair, [a, b] if a < b))
        }));
    }

    #[test]
    fn selection_prefers_the_majority_orientation() {
        let mut photos = day(12, 13);
        for photo in photos.iter_mut().skip(10) {
            photo.size = (600, 800);
        }
        let params = SuggestParams {
            min_select: 9,
            ..SuggestParams::default()
        };
        let result = suggest(&photos, fixed_today(), &params);
        assert!(
            result
                .first()
                .is_some_and(|s| { s.photos.len() == 9 && s.photos.iter().all(|id| *id < 10) })
        );
    }

    #[test]
    fn selection_keeps_mixed_orientations_when_the_majority_is_too_small() {
        let mut photos = day(12, 6);
        for photo in photos.iter_mut().skip(3) {
            photo.size = (600, 800);
        }
        let params = SuggestParams {
            min_select: 6,
            ..SuggestParams::default()
        };
        let result = suggest(&photos, fixed_today(), &params);
        assert_eq!(
            result.first().map(|s| s.photos.as_slice()),
            Some([0, 1, 2, 3, 4, 5].as_slice())
        );
    }

    #[test]
    fn scene_scores_keep_their_order_and_accept_the_bounds() {
        let scores = [0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 1.0];
        let scene = SceneInfo::from_scores(scores);
        assert!(scene.is_some_and(|s| {
            s.scores()
                .iter()
                .zip(scores)
                .all(|(a, b)| (a - b).abs() < f32::EPSILON)
                && (s.mountain - 0.1).abs() < f32::EPSILON
                && (s.sunset - 1.0).abs() < f32::EPSILON
        }));
    }

    #[test]
    fn scene_scores_reject_any_invalid_value() {
        for index in 0..SceneInfo::COUNT {
            for invalid in [-0.1, 1.1, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let mut scores = [0.5; SceneInfo::COUNT];
                if let Some(score) = scores.get_mut(index) {
                    *score = invalid;
                }
                assert_eq!(SceneInfo::from_scores(scores), None, "{index} {invalid}");
            }
        }
    }

    #[test]
    fn criterion_all_lists_all_criteria_in_k_order() {
        assert_eq!(
            Criterion::ALL.map(Criterion::number),
            std::array::from_fn(|index| u8::try_from(index + 1).unwrap_or(0))
        );
        let location: Vec<_> = Criterion::ALL
            .into_iter()
            .filter(|criterion| criterion.needs_location())
            .map(Criterion::number)
            .collect();
        assert_eq!(location, [3, 5, 6]);
        let location: Vec<_> = Criterion::ALL
            .into_iter()
            .filter(|criterion| criterion.uses_location())
            .map(Criterion::number)
            .collect();
        assert_eq!(
            location,
            [2, 3, 5, 6, 8, 10, 11, 16, 19, 20, 21, 22, 23, 24]
        );
    }
}
