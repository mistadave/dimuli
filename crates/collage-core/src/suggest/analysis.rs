//! Suggestions derived from image analysis: selfies, colour themes, group photos, landscapes and
//! motifs.
//!
//! Thresholds for face area, colour statistics and scene scores live in `SuggestParams`.

use std::collections::{BTreeMap, BTreeSet};

use super::place::is_golden_light;
use super::select::target_size;
use super::time::date_range;
use super::{Criterion, Date, Group, PhotoInfo, SuggestParams, SuggestionTitle, days_in_month};

pub(crate) fn groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    let mut groups = colour_groups(photos, params);
    groups.extend(selfie_groups(photos, params));
    groups.extend(group_photo_groups(photos, params));
    groups.extend(landscape_groups(photos, params));
    groups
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

/// K15: black-and-white photos, and one colour-theme group per dominant hue bin.
fn colour_groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    let mut grey = Vec::new();
    let mut bins = BTreeMap::<u8, Vec<&'a PhotoInfo>>::new();
    for &photo in photos {
        let Some(colors) = photo.colors else {
            continue;
        };
        if colors.mean_saturation < params.bw_saturation {
            grey.push(photo);
            continue;
        }
        // Ties go to the lower bin because only a strictly larger share replaces the best.
        let mut best: Option<(u8, f32)> = None;
        for (bin, &share) in (0_u8..).zip(colors.hue_share.iter()) {
            // The hue must also cover enough of the whole image, otherwise a white drawing
            // with a few blue lines would count as a blue photo.
            let covers_image = share * colors.saturated_share >= params.theme_image_share;
            if share > params.theme_share && covers_image && best.is_none_or(|(_, top)| share > top)
            {
                best = Some((bin, share));
            }
        }
        if let Some((bin, _)) = best {
            bins.entry(bin).or_default().push(photo);
        }
    }
    let mut groups = Vec::new();
    if grey.len() >= params.color_min {
        groups.push(group(Criterion::Colors, SuggestionTitle::BlackWhite, grey));
    }
    for (bin, photos) in bins {
        if photos.len() >= params.color_min {
            groups.push(group(
                Criterion::Colors,
                SuggestionTitle::HueTheme { bin },
                photos,
            ));
        }
    }
    groups
}

/// K14: selfies as defined by [`is_selfie`], split into several suggestions.
fn selfie_groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    let selfies: Vec<_> = photos
        .iter()
        .copied()
        .filter(|photo| is_selfie(photo, params))
        .collect();
    if selfies.len() < params.selfie_min {
        return Vec::new();
    }
    selfie_chunks(&selfies, params)
        .into_iter()
        .filter_map(|chunk| {
            let (first, last) = (chunk.first()?, chunk.last()?);
            let title = SuggestionTitle::Selfies {
                first: Date::from_days(first.local_day()),
                last: Date::from_days(last.local_day()),
            };
            let mut group = group(Criterion::Selfies, title, chunk.to_vec());
            group.whole = true;
            Some(group)
        })
        .collect()
}

/// Splits time-ordered selfies into disjoint consecutive chunks of `min_select..=max_select` photos.
///
/// Chunks are anchored at the oldest selfie and sized from that chunk's first photo id, so a new selfie
/// only changes the newest chunk (and the one before it when the rule below shifts a boundary). If
/// splitting off the next chunk would leave fewer than `min_select` photos, this chunk shrinks so the
/// rest is exactly `min_select`; a rest that fits in `max_select` is taken whole.
fn selfie_chunks<'a, 'b>(
    selfies: &'b [&'a PhotoInfo],
    params: &SuggestParams,
) -> Vec<&'b [&'a PhotoInfo]> {
    let max = params.max_select.clamp(1, crate::MAX_IMAGES);
    let min = params.min_select.clamp(1, max);
    let mut chunks = Vec::new();
    let mut start = 0;
    while let Some(first) = selfies.get(start) {
        let rest = selfies.len() - start;
        let mut size = target_size(Criterion::Selfies, first.id, min, max);
        if rest <= max {
            size = rest;
        } else if rest - size < min {
            size = rest - min;
        }
        let Some(chunk) = selfies.get(start..start + size) else {
            break;
        };
        chunks.push(chunk);
        start += size;
    }
    chunks
}

/// Whether the photo counts as a selfie.
///
/// A known camera decides alone: front camera yes, any other camera no, whatever the faces show. Only if
/// the camera is unknown does exactly one large face make a selfie.
pub fn is_selfie(photo: &PhotoInfo, params: &SuggestParams) -> bool {
    photo.front_camera.unwrap_or_else(|| {
        photo.faces.is_some_and(|f| {
            f.count == 1 && f.largest_area > params.selfie_face_area && f.largest_area <= 1.0
        })
    })
}

/// Whether the photo has at least the configured number of detected faces.
pub fn is_group_photo(photo: &PhotoInfo, params: &SuggestParams) -> bool {
    photo
        .faces
        .is_some_and(|f| f.count >= params.group_faces && (0.0..=1.0).contains(&f.largest_area))
}

/// Whether known scene and face measurements qualify as a nature landscape.
pub fn is_landscape(photo: &PhotoInfo, params: &SuggestParams) -> bool {
    photo
        .scene
        .is_some_and(|s| (0.0..=1.0).contains(&s.nature) && s.nature >= params.landscape_nature)
        && shows_no_portrait(photo, params)
}

/// Whether faces are known and at most small figures, such as a hiker in a panorama.
fn shows_no_portrait(photo: &PhotoInfo, params: &SuggestParams) -> bool {
    photo.faces.is_some_and(|f| {
        (0.0..=1.0).contains(&f.largest_area)
            && (f.count == 0 || f.largest_area <= params.landscape_max_face_area)
    })
}

/// Whether the measured score of the criterion's motif reaches its threshold; `false` for a
/// criterion without a motif and for unknown or invalid scores.
fn shows_motif(photo: &PhotoInfo, criterion: Criterion, params: &SuggestParams) -> bool {
    let Some(scene) = photo.scene else {
        return false;
    };
    let [mountain, beach, city, water, forest, animal, food, sunset] = params.motif_thresholds;
    let (score, threshold) = match criterion {
        Criterion::Mountains => (scene.mountain, mountain),
        Criterion::Beach => (scene.beach, beach),
        Criterion::City => (scene.city, city),
        Criterion::Water => (scene.water, water),
        Criterion::Forest => (scene.forest, forest),
        Criterion::Animals => (scene.animal, animal),
        Criterion::Food => (scene.food, food),
        Criterion::GoldenHour => (scene.sunset, sunset),
        _ => return false,
    };
    (0.0..=1.0).contains(&score) && score >= threshold
}

/// Whether mountains are clearly the main motif. Only the picture decides: neither the location nor
/// the altitude or the home area matter.
fn is_mountain(photo: &PhotoInfo, params: &SuggestParams) -> bool {
    shows_motif(photo, Criterion::Mountains, params) && shows_no_portrait(photo, params)
}

/// K11: a visible sunset, or a photo taken while the sun stood around the horizon. The latter needs
/// a location, so without one only the picture decides.
fn is_golden_hour(photo: &PhotoInfo, params: &SuggestParams) -> bool {
    shows_motif(photo, Criterion::GoldenHour, params) || is_golden_light(photo, params)
}

/// All motif criteria: mountains (K10), golden hour (K11) and K19–K24. Each criterion groups on its own, so a photo
/// can appear under several of them.
pub(crate) fn all_motif_groups<'a>(
    photos: &[&'a PhotoInfo],
    trips: &[Group<'a>],
    events: &[Vec<&'a PhotoInfo>],
    params: &SuggestParams,
) -> Vec<Group<'a>> {
    let mut groups = mountain_groups(photos, trips, events, params);
    groups.extend(motif_groups(
        Criterion::GoldenHour,
        photos,
        trips,
        events,
        |photo| is_golden_hour(photo, params),
        params,
    ));
    // Unlike mountains, these have no face rule: the classifier decides what the main motif is.
    for criterion in [
        Criterion::Beach,
        Criterion::City,
        Criterion::Water,
        Criterion::Forest,
        Criterion::Animals,
        Criterion::Food,
    ] {
        groups.extend(motif_groups(
            criterion,
            photos,
            trips,
            events,
            |photo| shows_motif(photo, criterion, params),
            params,
        ));
    }
    groups
}

/// K10: mountain photos per outing or month, named after the altitude where one is worth it.
pub(crate) fn mountain_groups<'a>(
    photos: &[&'a PhotoInfo],
    trips: &[Group<'a>],
    events: &[Vec<&'a PhotoInfo>],
    params: &SuggestParams,
) -> Vec<Group<'a>> {
    let mut groups = motif_groups(
        Criterion::Mountains,
        photos,
        trips,
        events,
        |photo| is_mountain(photo, params),
        params,
    );
    for group in &mut groups {
        let top = group
            .photos
            .iter()
            .filter_map(|photo| photo.altitude_m)
            .filter(|m| m.is_finite() && *m >= params.mountain_title_altitude_m)
            .max_by(f32::total_cmp);
        if let Some(top) = top
            && let SuggestionTitle::Motif { first, last, .. } = group.title
        {
            let altitude_m = ((top / 10.0).round() * 10.0).clamp(0.0, f32::from(u16::MAX)) as u16;
            group.title = SuggestionTitle::Mountains {
                altitude_m,
                first,
                last,
            };
        }
    }
    groups
}

/// Groups the matching photos of one motif: by trip, then by event, and the rest by month.
///
/// `photos` is the time-ordered, burst-collapsed timeline that `trips` and `events` were built from.
/// Every group needs `motif_min` matching photos and takes all of them, also those that are not
/// selected for the collage, so no photo appears twice within the criterion. The photos of an outing
/// with fewer matches stay free for later ones and for their month.
fn motif_groups<'a>(
    criterion: Criterion,
    photos: &[&'a PhotoInfo],
    trips: &[Group<'a>],
    events: &[Vec<&'a PhotoInfo>],
    matches: impl Fn(&PhotoInfo) -> bool,
    params: &SuggestParams,
) -> Vec<Group<'a>> {
    let min = params.motif_min.max(1);
    let title = |first, last| SuggestionTitle::Motif {
        criterion,
        first,
        last,
    };
    let mut consumed = BTreeSet::new();
    let mut groups = Vec::new();
    let outings = trips
        .iter()
        .map(|trip| trip.photos.as_slice())
        .chain(events.iter().map(Vec::as_slice));
    for outing in outings {
        let found: Vec<_> = outing
            .iter()
            .copied()
            .filter(|photo| !consumed.contains(&photo.id) && matches(photo))
            .collect();
        if found.len() < min {
            continue;
        }
        let Some((first, last)) = date_range(&found) else {
            continue;
        };
        consumed.extend(found.iter().map(|photo| photo.id));
        let title = title(Date::from_days(first), Date::from_days(last));
        groups.push(group(criterion, title, found));
    }
    let rest = photos
        .iter()
        .copied()
        .filter(|photo| !consumed.contains(&photo.id) && matches(photo));
    for ((year, month), found) in by_month(rest) {
        if found.len() < min {
            continue;
        }
        let day = |day| Date { year, month, day };
        let title = title(day(1), day(days_in_month(year, month)));
        groups.push(group(criterion, title, found));
    }
    groups
}

/// Photos by local calendar year and month, keeping their order.
fn by_month<'a>(
    photos: impl Iterator<Item = &'a PhotoInfo>,
) -> BTreeMap<(i32, u8), Vec<&'a PhotoInfo>> {
    let mut months = BTreeMap::<_, Vec<_>>::new();
    for photo in photos {
        let date = Date::from_days(photo.local_day());
        months
            .entry((date.year, date.month))
            .or_default()
            .push(photo);
    }
    months
}

/// K17: group photos per month.
fn group_photo_groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    by_month(
        photos
            .iter()
            .copied()
            .filter(|photo| is_group_photo(photo, params)),
    )
    .into_iter()
    .filter(|(_, photos)| photos.len() >= params.people_min)
    .map(|((year, month), photos)| {
        group(
            Criterion::GroupPhotos,
            SuggestionTitle::GroupPhotos { year, month },
            photos,
        )
    })
    .collect()
}

/// K18: nature landscapes per month.
fn landscape_groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    by_month(
        photos
            .iter()
            .copied()
            .filter(|photo| is_landscape(photo, params)),
    )
    .into_iter()
    .filter(|(_, photos)| photos.len() >= params.people_min)
    .map(|((year, month), photos)| {
        group(
            Criterion::Landscapes,
            SuggestionTitle::Landscapes { year, month },
            photos,
        )
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suggest::fixtures::{PhotoBuilder, fixed_today};
    use crate::suggest::{ColorStats, HUE_BINS, suggest};

    fn stats(saturation: f32, bin: Option<(usize, f32)>) -> ColorStats {
        let mut hue_share = [0.0; HUE_BINS];
        if let Some((index, share)) = bin
            && let Some(slot) = hue_share.get_mut(index)
        {
            *slot = share;
        }
        ColorStats {
            mean_saturation: saturation,
            saturated_share: 0.9,
            hue_share,
        }
    }

    fn photos_with(
        count: u64,
        month: u8,
        build: impl Fn(PhotoBuilder) -> PhotoBuilder,
    ) -> Vec<PhotoInfo> {
        (0..count)
            .map(|i| {
                // One photo per day so that no same-day suggestion joins the one under test.
                let day = u8::try_from(i).map_or(1, |i| i + 1);
                build(PhotoBuilder::new(i).local_time(2026, month, day, 12, 0, 0)).build()
            })
            .collect()
    }

    fn run(photos: &[PhotoInfo]) -> Vec<crate::suggest::Suggestion> {
        suggest(photos, fixed_today(), &SuggestParams::default())
    }

    fn titles(photos: &[PhotoInfo], criterion: Criterion) -> Vec<SuggestionTitle> {
        run(photos)
            .into_iter()
            .filter(|s| s.criterion == criterion)
            .map(|s| s.title)
            .collect()
    }

    fn colored(count: u64, saturation: f32, bin: Option<(usize, f32)>) -> Vec<PhotoInfo> {
        photos_with(count, 11, |b| b.colors(stats(saturation, bin)))
    }

    #[test]
    fn color_theme_per_hue_bin() {
        let photos = colored(6, 0.5, Some((8, 0.7)));
        assert_eq!(
            titles(&photos, Criterion::Colors),
            [SuggestionTitle::HueTheme { bin: 8 }]
        );
    }

    #[test]
    fn color_theme_needs_more_than_forty_percent() {
        let photos = colored(6, 0.5, Some((8, 0.40)));
        assert!(titles(&photos, Criterion::Colors).is_empty());
    }

    fn drawing_like(saturated_share: f32, hue_share_value: f32) -> Vec<PhotoInfo> {
        let mut hue_share = [0.0; HUE_BINS];
        hue_share[8] = hue_share_value;
        photos_with(6, 11, |b| {
            b.colors(ColorStats {
                mean_saturation: 0.5,
                saturated_share,
                hue_share,
            })
        })
    }

    #[test]
    fn color_theme_ignores_a_drawing_with_a_few_coloured_lines() {
        // All saturated pixels are blue, but only 5 % of the image is saturated.
        assert!(titles(&drawing_like(0.05, 1.0), Criterion::Colors).is_empty());
    }

    #[test]
    fn color_theme_needs_thirty_percent_of_the_whole_image() {
        let at_limit = drawing_like(0.30, 1.0);
        assert_eq!(
            titles(&at_limit, Criterion::Colors),
            [SuggestionTitle::HueTheme { bin: 8 }]
        );
        let above = drawing_like(0.5, 0.8);
        assert_eq!(
            titles(&above, Criterion::Colors),
            [SuggestionTitle::HueTheme { bin: 8 }]
        );
        assert!(titles(&drawing_like(0.29, 1.0), Criterion::Colors).is_empty());
        // Enough of the whole image, but not of the saturated pixels.
        assert!(titles(&drawing_like(1.0, 0.39), Criterion::Colors).is_empty());
    }

    #[test]
    fn color_theme_needs_six_per_bin() {
        let photos = colored(5, 0.5, Some((8, 0.7)));
        assert!(titles(&photos, Criterion::Colors).is_empty());
    }

    #[test]
    fn color_theme_ties_go_to_the_lower_bin() {
        let mut hue_share = [0.0; HUE_BINS];
        hue_share[2] = 0.45;
        hue_share[5] = 0.45;
        let photos = photos_with(6, 11, |b| {
            b.colors(ColorStats {
                mean_saturation: 0.5,
                saturated_share: 0.9,
                hue_share,
            })
        });
        assert_eq!(
            titles(&photos, Criterion::Colors),
            [SuggestionTitle::HueTheme { bin: 2 }]
        );
    }

    #[test]
    fn black_and_white_needs_six() {
        let six = colored(6, 0.02, None);
        assert_eq!(
            titles(&six, Criterion::Colors),
            [SuggestionTitle::BlackWhite]
        );
        let five = colored(5, 0.02, None);
        assert!(titles(&five, Criterion::Colors).is_empty());
    }

    #[test]
    fn black_and_white_photos_are_no_colour_theme() {
        let photos = colored(6, 0.02, Some((8, 0.9)));
        assert_eq!(
            titles(&photos, Criterion::Colors),
            [SuggestionTitle::BlackWhite]
        );
    }

    #[test]
    fn colors_absent_give_nothing() {
        let photos = photos_with(8, 11, |b| b);
        assert!(titles(&photos, Criterion::Colors).is_empty());
    }

    #[test]
    fn hidden_criteria_skip_colour_suggestions() {
        let photos = colored(6, 0.5, Some((8, 0.7)));
        let params = SuggestParams {
            hidden: vec![Criterion::Colors],
            ..SuggestParams::default()
        };
        assert!(
            suggest(&photos, fixed_today(), &params)
                .iter()
                .all(|s| s.criterion != Criterion::Colors)
        );
    }

    fn november_selfies() -> SuggestionTitle {
        SuggestionTitle::Selfies {
            first: Date {
                year: 2026,
                month: 11,
                day: 1,
            },
            last: Date {
                year: 2026,
                month: 11,
                day: 4,
            },
        }
    }

    /// `count` front-camera selfies, one per day from 1 March 2026 (28 days per month), oldest first.
    fn selfie_run(count: u64) -> Vec<PhotoInfo> {
        (0..count)
            .map(|i| {
                let month = 3 + u8::try_from(i / 28).unwrap_or(0);
                let day = 1 + u8::try_from(i % 28).unwrap_or(0);
                PhotoBuilder::new(i)
                    .local_time(2026, month, day, 12, 0, 0)
                    .front_camera(true)
                    .build()
            })
            .collect()
    }

    fn selfie_ids(photos: &[PhotoInfo]) -> Vec<Vec<u64>> {
        let refs: Vec<_> = photos.iter().collect();
        selfie_groups(&refs, &SuggestParams::default())
            .into_iter()
            .map(|g| g.photos.iter().map(|p| p.id).collect())
            .collect()
    }

    #[test]
    fn selfies_split_into_disjoint_chunks_of_three_to_nine_covering_all() {
        for total in 4..=60_u64 {
            let chunks = selfie_ids(&selfie_run(total));
            let flat: Vec<u64> = chunks.iter().flatten().copied().collect();
            assert_eq!(flat, (0..total).collect::<Vec<_>>(), "total {total}");
            assert!(
                chunks.iter().all(|c| (3..=9).contains(&c.len())),
                "total {total}: {chunks:?}"
            );
            assert_eq!(chunks, selfie_ids(&selfie_run(total)), "deterministic");
        }
    }

    #[test]
    fn selfies_need_four_and_four_make_one_chunk() {
        assert!(selfie_ids(&selfie_run(3)).is_empty());
        assert_eq!(selfie_ids(&selfie_run(4)), [[0, 1, 2, 3]]);
        assert!(selfie_ids(&selfie_run(30)).len() >= 4);
    }

    #[test]
    fn a_new_selfie_only_changes_the_newest_chunks() {
        for total in 20..=50_u64 {
            let before = selfie_ids(&selfie_run(total));
            let after = selfie_ids(&selfie_run(total + 1));
            let stable = before.len().saturating_sub(2);
            assert_eq!(before.get(..stable), after.get(..stable), "total {total}");
        }
    }

    #[test]
    fn selfie_suggestions_keep_the_whole_chunk_despite_orientation_and_size() {
        let mut photos = selfie_run(7);
        for photo in photos.iter_mut().take(3) {
            photo.size = (600, 800);
        }
        let result = run(&photos);
        let ids: Vec<_> = result
            .iter()
            .filter(|s| s.criterion == Criterion::Selfies)
            .map(|s| s.photos.clone())
            .collect();
        assert_eq!(ids, [(0..7).collect::<Vec<u64>>()]);
    }

    #[test]
    fn several_selfie_suggestions_survive_dedupe_and_carry_their_span() {
        let result = run(&selfie_run(30));
        let chunks: Vec<_> = result
            .iter()
            .filter(|s| s.criterion == Criterion::Selfies)
            .collect();
        assert!(chunks.len() >= 4, "{}", chunks.len());
        let mut all: Vec<u64> = chunks.iter().flat_map(|s| s.photos.clone()).collect();
        all.sort_unstable();
        assert_eq!(all, (0..30).collect::<Vec<_>>());
        assert!(chunks.iter().all(|s| matches!(
            s.title,
            SuggestionTitle::Selfies { first, last } if first <= last
        )));
    }

    #[test]
    fn selfies_from_the_front_camera() {
        let photos = photos_with(4, 11, |b| b.front_camera(true));
        assert_eq!(titles(&photos, Criterion::Selfies), [november_selfies()]);
    }

    #[test]
    fn selfies_from_one_large_face() {
        let large = photos_with(4, 11, |b| b.faces(1, 0.13));
        assert_eq!(titles(&large, Criterion::Selfies), [november_selfies()]);
        let small = photos_with(4, 11, |b| b.faces(1, 0.05));
        assert!(titles(&small, Criterion::Selfies).is_empty());
        let at_limit = photos_with(4, 11, |b| b.faces(1, 0.12));
        assert!(titles(&at_limit, Criterion::Selfies).is_empty());
        let two = photos_with(4, 11, |b| b.faces(2, 0.13));
        assert!(titles(&two, Criterion::Selfies).is_empty());
    }

    #[test]
    fn front_camera_makes_a_selfie_whatever_the_faces_show() {
        let params = SuggestParams::default();
        for builder in [
            PhotoBuilder::new(1),
            PhotoBuilder::new(1).faces(0, 0.0),
            PhotoBuilder::new(1).faces(1, 0.05),
            PhotoBuilder::new(1).faces(3, 0.05),
        ] {
            assert!(is_selfie(&builder.front_camera(true).build(), &params));
        }
    }

    #[test]
    fn another_camera_is_no_selfie_even_with_one_large_face() {
        let params = SuggestParams::default();
        let photo = PhotoBuilder::new(1)
            .front_camera(false)
            .faces(1, 0.5)
            .build();
        assert!(!is_selfie(&photo, &params));
        let photos = photos_with(6, 11, |b| b.front_camera(false).faces(1, 0.5));
        assert!(titles(&photos, Criterion::Selfies).is_empty());
    }

    #[test]
    fn unknown_camera_falls_back_to_one_large_face() {
        let params = SuggestParams::default();
        let selfie =
            |count, area| is_selfie(&PhotoBuilder::new(1).faces(count, area).build(), &params);
        assert!(selfie(1, 0.13));
        assert!(selfie(1, 1.0));
        for (count, area) in [(0, 0.0), (1, 0.12), (2, 0.5), (1, 1.1), (1, f32::NAN)] {
            assert!(!selfie(count, area), "{count} {area}");
        }
        assert!(!is_selfie(&PhotoBuilder::new(1).build(), &params));
    }

    #[test]
    fn selfies_need_four_and_data() {
        let three = photos_with(3, 11, |b| b.front_camera(true));
        assert!(titles(&three, Criterion::Selfies).is_empty());
        let none = photos_with(6, 11, |b| b);
        assert!(titles(&none, Criterion::Selfies).is_empty());
        let back = photos_with(6, 11, |b| b.front_camera(false));
        assert!(titles(&back, Criterion::Selfies).is_empty());
    }

    #[test]
    fn group_photos_need_three_faces() {
        let photos = photos_with(4, 7, |b| b.faces(3, 0.02));
        assert_eq!(
            titles(&photos, Criterion::GroupPhotos),
            [SuggestionTitle::GroupPhotos {
                year: 2026,
                month: 7
            }]
        );
        assert!(
            titles(
                &photos_with(4, 7, |b| b.faces(2, 0.02)),
                Criterion::GroupPhotos
            )
            .is_empty()
        );
    }

    #[test]
    fn a_group_selfie_counts_for_both_criteria() {
        let photo = PhotoBuilder::new(1)
            .front_camera(true)
            .faces(3, 0.05)
            .build();
        let params = SuggestParams::default();
        assert!(is_selfie(&photo, &params));
        assert!(is_group_photo(&photo, &params));
    }

    #[test]
    fn landscapes_need_nature() {
        let good = photos_with(4, 7, |b| b.faces(0, 0.0).scene(0.8));
        assert_eq!(
            titles(&good, Criterion::Landscapes),
            [SuggestionTitle::Landscapes {
                year: 2026,
                month: 7
            }]
        );
        let low = photos_with(4, 7, |b| b.faces(0, 0.0).scene(0.59));
        assert!(titles(&low, Criterion::Landscapes).is_empty());
    }

    #[test]
    fn landscapes_accept_small_people_but_no_portraits() {
        let small = photos_with(4, 7, |b| b.faces(1, 0.02).scene(0.8));
        assert!(!titles(&small, Criterion::Landscapes).is_empty());
        let portrait = photos_with(4, 7, |b| b.faces(1, 0.021).scene(0.8));
        assert!(titles(&portrait, Criterion::Landscapes).is_empty());
    }

    #[test]
    fn landscapes_accept_portrait_format() {
        let photos = photos_with(4, 7, |b| b.faces(0, 0.0).scene(0.8).size(600, 800));
        assert!(!titles(&photos, Criterion::Landscapes).is_empty());
    }

    #[test]
    fn landscapes_never_count_unknown_values() {
        let params = SuggestParams::default();
        for photo in [
            PhotoBuilder::new(1).faces(0, 0.0).build(),
            PhotoBuilder::new(1).scene(0.8).build(),
            PhotoBuilder::new(1).faces(0, 0.0).scene(f32::NAN).build(),
            PhotoBuilder::new(1).faces(1, f32::NAN).scene(0.8).build(),
            PhotoBuilder::new(1).faces(0, 0.0).scene(1.1).build(),
            PhotoBuilder::new(1).faces(1, -0.1).scene(0.8).build(),
        ] {
            assert!(!is_landscape(&photo, &params));
        }
    }

    #[test]
    fn city_like_scene_is_no_landscape() {
        let photos = photos_with(6, 11, |b| {
            b.faces(0, 0.0)
                .scene(0.0)
                .colors(stats(0.8, Some((8, 0.9))))
        });
        assert!(titles(&photos, Criterion::Landscapes).is_empty());
        assert!(!titles(&photos, Criterion::Colors).is_empty());
    }

    #[test]
    fn landscapes_need_four_per_month() {
        let mut photos = photos_with(3, 6, |b| b.faces(0, 0.0).scene(0.8));
        photos.extend(
            photos_with(3, 7, |b| b.faces(0, 0.0).scene(0.8))
                .into_iter()
                .map(|mut p| {
                    p.id += 10;
                    p
                }),
        );
        assert!(titles(&photos, Criterion::Landscapes).is_empty());
    }

    #[test]
    fn group_photos_and_landscapes_can_share_the_start() {
        let mut photos = photos_with(4, 11, |b| b.faces(3, 0.1));
        photos.extend(
            photos_with(4, 12, |b| b.faces(0, 0.0).scene(0.8))
                .into_iter()
                .map(|mut p| {
                    p.id += 10;
                    p
                }),
        );
        let params = SuggestParams::default();
        let suggestions = run(&photos);
        let picks = crate::suggest::pick_for_start(&suggestions, &params);
        assert!(
            picks
                .iter()
                .any(|&i| suggestions[i].criterion == Criterion::GroupPhotos)
        );
        assert!(
            picks
                .iter()
                .any(|&i| suggestions[i].criterion == Criterion::Landscapes)
        );
    }

    /// Four photos of one day, so that a same-day suggestion draws on exactly the same photos.
    fn one_day(build: impl Fn(PhotoBuilder) -> PhotoBuilder) -> Vec<PhotoInfo> {
        (0..4_u8)
            .map(|i| {
                build(PhotoBuilder::new(u64::from(i)).local_time(2026, 12, 12, 10 + i, 0, 0))
                    .build()
            })
            .collect()
    }

    fn assert_kept_beside_the_day(photos: &[PhotoInfo], criterion: Criterion) {
        let result = run(photos);
        for expected in [Criterion::SameDay, criterion] {
            assert!(
                result
                    .iter()
                    .any(|s| s.criterion == expected && s.group_size == 4),
                "{expected:?} missing: {result:?}"
            );
        }
        // Both stay in the catalogue, but the start screen shows these photos only once.
        let picks = crate::suggest::pick_for_start(&result, &SuggestParams::default());
        assert_eq!(picks.len(), 1, "{result:?}");
    }

    #[test]
    fn a_selfie_group_survives_a_day_suggestion_of_the_same_photos() {
        assert_kept_beside_the_day(&one_day(|b| b.front_camera(true)), Criterion::Selfies);
    }

    #[test]
    fn group_photos_survive_a_day_suggestion_of_the_same_photos() {
        assert_kept_beside_the_day(&one_day(|b| b.faces(3, 0.02)), Criterion::GroupPhotos);
    }

    #[test]
    fn landscapes_survive_a_day_suggestion_of_the_same_photos() {
        assert_kept_beside_the_day(
            &one_day(|b| b.faces(0, 0.0).scene(0.8)),
            Criterion::Landscapes,
        );
    }

    /// A photo with clear mountains, no location and no face.
    fn summit(id: u64, month: u8, day: u8, hour: u8) -> PhotoBuilder {
        PhotoBuilder::new(id)
            .local_time(2026, month, day, hour, 0, 0)
            .scene(0.0)
            .mountain(0.9)
            .faces(0, 0.0)
    }

    /// Title and group size of every mountain suggestion, sorted by title.
    fn mountains(photos: &[PhotoInfo]) -> Vec<(SuggestionTitle, usize)> {
        let mut found: Vec<_> = run(photos)
            .into_iter()
            .filter(|s| s.criterion == Criterion::Mountains)
            .map(|s| (s.title, s.group_size))
            .collect();
        found.sort();
        found
    }

    fn span(month: u8, first: u8, last: u8) -> SuggestionTitle {
        let date = |day| Date {
            year: 2026,
            month,
            day,
        };
        SuggestionTitle::Motif {
            criterion: Criterion::Mountains,
            first: date(first),
            last: date(last),
        }
    }

    #[test]
    fn mountain_visual_rules() {
        let three = |build: &dyn Fn(PhotoBuilder) -> PhotoBuilder| {
            let photos: Vec<_> = (0..3_u8)
                .map(|i| build(summit(u64::from(i), 7, 4, 10 + i)).build())
                .collect();
            mountains(&photos)
        };
        let found = [(span(7, 4, 4), 3)];
        // Neither a location nor an altitude is needed, and a small hiker does not matter.
        assert_eq!(three(&|b| b), found);
        assert_eq!(three(&|b| b.faces(2, 0.02)), found);
        assert_eq!(three(&|b| b.mountain(1.0)), found);
        // The picture decides: not the altitude, not a portrait, not unknown values.
        for score in [0.0, 0.8999, 1.1, f32::NAN, f32::INFINITY] {
            let got = three(&|b| b.mountain(score).gps(46.5, 8.0).altitude(2350.0));
            assert!(got.is_empty(), "{score}");
        }
        for area in [0.021, 0.5, 1.1, -0.1, f32::NAN] {
            assert!(three(&|b| b.faces(1, area)).is_empty(), "{area}");
        }
        for unknown in [true, false] {
            let photos: Vec<_> = (0..3_u8)
                .map(|i| {
                    let mut photo = summit(u64::from(i), 7, 4, 10 + i).build();
                    if unknown {
                        photo.faces = None;
                    } else {
                        photo.scene = None;
                    }
                    photo
                })
                .collect();
            assert!(mountains(&photos).is_empty());
        }
    }

    #[test]
    fn mountains_near_home_are_suggested_without_suppression() {
        let photos: Vec<_> = (0..90_u8)
            .map(|i| {
                summit(u64::from(i), 1 + i / 28, 1 + i % 28, 12)
                    .gps(46.5, 8.0)
                    .altitude(1800.0)
                    .build()
            })
            .collect();
        let found = mountains(&photos);
        assert_eq!(found.iter().map(|(_, size)| size).sum::<usize>(), 90);
        let spans: BTreeSet<_> = found
            .iter()
            .map(|(title, _)| match title {
                SuggestionTitle::Mountains {
                    altitude_m: 1800,
                    first,
                    last,
                } => (*first, *last),
                other => panic!("{other:?}"),
            })
            .collect();
        // Every group keeps its own period, so that the cards can be told apart.
        assert_eq!(spans.len(), found.len());
    }

    #[test]
    fn mountain_title_names_only_a_high_altitude() {
        let title = |altitude: f32| {
            let photos: Vec<_> = (0..3_u8)
                .map(|i| {
                    summit(u64::from(i), 7, 4, 10 + i)
                        .altitude(altitude)
                        .build()
                })
                .collect();
            mountains(&photos)
                .into_iter()
                .map(|(title, _)| title)
                .next()
        };
        let day = Date {
            year: 2026,
            month: 7,
            day: 4,
        };
        let named = |altitude_m| {
            Some(SuggestionTitle::Mountains {
                altitude_m,
                first: day,
                last: day,
            })
        };
        assert_eq!(title(2352.0), named(2350));
        assert_eq!(title(1000.0), named(1000));
        assert_eq!(title(f32::MAX), named(u16::MAX));
        for altitude in [999.0, -400.0, f32::NAN, f32::INFINITY] {
            assert_eq!(title(altitude), Some(span(7, 4, 4)), "{altitude}");
        }
    }

    #[test]
    fn mountain_groups_need_three_photos_after_burst_collapse() {
        let mut photos: Vec<_> = (0..2_u8)
            .map(|i| summit(u64::from(i), 7, 4, 10 + i).build())
            .collect();
        assert!(mountains(&photos).is_empty());
        let mut burst = summit(2, 7, 4, 11).build();
        burst.taken_utc_ms += 1000;
        photos.push(burst);
        assert!(mountains(&photos).is_empty());
        photos.push(summit(3, 7, 4, 14).build());
        assert_eq!(mountains(&photos), [(span(7, 4, 4), 3)]);
    }

    #[test]
    fn mountain_outings_come_first_and_the_month_takes_the_rest() {
        // An outing of twelve, more than a collage holds, an outing of two and single days.
        let mut photos: Vec<_> = (0..12_u8)
            .map(|i| summit(u64::from(i), 7, 4, 8 + i).build())
            .collect();
        photos.extend([
            summit(20, 7, 10, 10).build(),
            summit(21, 7, 10, 11).build(),
            summit(22, 7, 20, 10).build(),
            summit(23, 8, 1, 10).build(),
            summit(24, 8, 2, 10).build(),
        ]);
        let month = span(7, 1, 31);
        assert_eq!(mountains(&photos), [(month, 3), (span(7, 4, 4), 12)]);
        let shown: Vec<u64> = run(&photos)
            .into_iter()
            .filter(|s| s.criterion == Criterion::Mountains)
            .flat_map(|s| s.photos)
            .collect();
        assert!(shown.iter().all(|id| !(23..=24).contains(id)));
        let mut reversed = photos.clone();
        reversed.reverse();
        assert_eq!(run(&reversed), run(&photos));
    }

    #[test]
    fn mountain_months_follow_the_local_date() {
        let photos: Vec<_> = (0..3_u8)
            .map(|i| {
                // Still 31 July in UTC.
                summit(u64::from(i), 8, 1, 0)
                    .local_time(2026, 8, 1, 0, 10 * i, 120)
                    .build()
            })
            .collect();
        // Spread over three days so that no outing forms.
        let mut apart = photos.clone();
        for (photo, day) in apart.iter_mut().zip([0, 5, 9]) {
            photo.taken_utc_ms += day * 86_400_000;
        }
        assert_eq!(mountains(&apart), [(span(8, 1, 31), 3)]);
        assert_eq!(mountains(&photos), [(span(8, 1, 1), 3)]);
    }

    #[test]
    fn a_mountain_trip_is_one_group_across_its_events_and_shares_photos() {
        let mut photos: Vec<_> = (0..120_u8)
            .step_by(3)
            .map(|i| {
                PhotoBuilder::new(u64::from(i))
                    .local_time(2026, 1 + i / 28, 1 + i % 28, 12, 0, 0)
                    .gps(47.3769, 8.5417)
                    .build()
            })
            .collect();
        // Three days away, one matching photo each, so no single event is large enough.
        for day in 0..3_u8 {
            for hour in [9, 13, 18] {
                let id = 200 + u64::from(day) * 24 + u64::from(hour);
                let builder = summit(id, 9, 10 + day, hour).gps(46.0, 7.7);
                let builder = if hour == 9 {
                    builder
                } else {
                    builder.mountain(0.0)
                };
                photos.push(builder.build());
            }
        }
        photos.sort_by_key(|photo| photo.taken_utc_ms);
        assert_eq!(mountains(&photos), [(span(9, 10, 12), 3)]);
        assert!(run(&photos).iter().any(|s| s.criterion == Criterion::Trip));
    }

    #[test]
    fn mountain_photos_also_count_as_landscapes() {
        let photos: Vec<_> = (0..4_u8)
            .map(|i| {
                summit(u64::from(i), 7, 4, 10 + i)
                    .scene(0.8)
                    .mountain(0.95)
                    .build()
            })
            .collect();
        for criterion in [Criterion::Landscapes, Criterion::Mountains] {
            assert!(
                run(&photos)
                    .iter()
                    .any(|s| s.criterion == criterion && s.group_size == 4),
                "{criterion:?}"
            );
        }
    }

    #[test]
    fn analysis_groups_of_an_empty_gallery_are_empty() {
        assert!(groups(&[], &SuggestParams::default()).is_empty());
    }

    const NEW_MOTIFS: [Criterion; 6] = [
        Criterion::Beach,
        Criterion::City,
        Criterion::Water,
        Criterion::Forest,
        Criterion::Animals,
        Criterion::Food,
    ];

    /// A photo that clearly shows `criterion`, without location and face data.
    fn showing(criterion: Criterion, id: u64, month: u8, day: u8, hour: u8) -> PhotoBuilder {
        PhotoBuilder::new(id)
            .local_time(2026, month, day, hour, 0, 0)
            .scene(0.0)
            .motif(criterion, 0.95)
    }

    /// Selected IDs and group size of every suggestion of one criterion, sorted by IDs.
    fn found(photos: &[PhotoInfo], criterion: Criterion) -> Vec<(Vec<u64>, usize)> {
        let mut found: Vec<_> = run(photos)
            .into_iter()
            .filter(|s| s.criterion == criterion)
            .map(|s| (s.photos, s.group_size))
            .collect();
        found.sort();
        found
    }

    fn motif_title(criterion: Criterion, month: u8, first: u8, last: u8) -> SuggestionTitle {
        let date = |day| Date {
            year: 2026,
            month,
            day,
        };
        SuggestionTitle::Motif {
            criterion,
            first: date(first),
            last: date(last),
        }
    }

    #[test]
    fn all_motifs_group_and_share_photos() {
        for (index, criterion) in NEW_MOTIFS.into_iter().enumerate() {
            let base = index as u64 * 100;
            let three = |build: &dyn Fn(PhotoBuilder) -> PhotoBuilder| -> Vec<PhotoInfo> {
                (0..3_u8)
                    .map(|i| build(showing(criterion, base + u64::from(i), 7, 4, 10 + i)).build())
                    .collect()
            };
            let ids = vec![(vec![base, base + 1, base + 2], 3)];
            // Neither location nor faces are needed, and a portrait does not disqualify.
            assert_eq!(found(&three(&|b| b), criterion), ids, "{criterion:?}");
            assert_eq!(found(&three(&|b| b.faces(1, 0.5)), criterion), ids);
            assert_eq!(found(&three(&|b| b.motif(criterion, 0.9)), criterion), ids);
            assert_eq!(
                titles(&three(&|b| b), criterion),
                [motif_title(criterion, 7, 4, 4)]
            );
            for other in NEW_MOTIFS.into_iter().filter(|other| *other != criterion) {
                assert!(found(&three(&|b| b), other).is_empty(), "{other:?}");
            }
            let below = SuggestParams::default()
                .motif_thresholds
                .get(index + 1)
                .map_or(0.0, |threshold| threshold - 0.0001);
            for score in [0.0, below, 1.1, -0.1, f32::NAN, f32::INFINITY] {
                let photos = three(&|b| b.motif(criterion, score));
                assert!(
                    found(&photos, criterion).is_empty(),
                    "{criterion:?} {score}"
                );
            }
            let mut unknown = three(&|b| b);
            for photo in &mut unknown {
                photo.scene = None;
            }
            // A missing score is not zero: it must not pass a threshold of zero either.
            let params = SuggestParams {
                motif_thresholds: [0.0; crate::suggest::SceneInfo::COUNT - 1],
                ..SuggestParams::default()
            };
            assert!(
                suggest(&unknown, fixed_today(), &params)
                    .iter()
                    .all(|s| !s.criterion.is_motif())
            );
            // Each criterion reads its own threshold, in the order of the scores.
            let mut params = SuggestParams::default();
            if let Some(threshold) = params.motif_thresholds.get_mut(index + 1) {
                *threshold = 0.96;
            }
            assert!(
                suggest(&three(&|b| b), fixed_today(), &params)
                    .iter()
                    .all(|s| s.criterion != criterion)
            );
        }
        assert_motifs_share_photos();
    }

    /// Photos of one trip that show every motif, with and without a location.
    fn assert_motifs_share_photos() {
        let mut photos: Vec<_> = (0..90_u8)
            .step_by(3)
            .map(|i| {
                PhotoBuilder::new(1000 + u64::from(i))
                    .local_time(2026, 1 + i / 28, 1 + i % 28, 12, 0, 0)
                    .gps(47.3769, 8.5417)
                    .build()
            })
            .collect();
        // Three days far away, some photos without a location.
        for i in 0..9_u8 {
            let mut builder = PhotoBuilder::new(u64::from(i))
                .local_time(2026, 9, 10 + i / 3, 9 + i % 3 * 4, 0, 0)
                .faces(0, 0.0)
                .scene(0.8);
            for criterion in NEW_MOTIFS {
                builder = builder.motif(criterion, 0.95);
            }
            if i % 2 == 0 {
                builder = builder.gps(46.0, 7.7);
            }
            photos.push(builder.build());
        }
        let result = run(&photos);
        for criterion in NEW_MOTIFS
            .into_iter()
            .chain([Criterion::Trip, Criterion::Landscapes])
        {
            assert!(
                result
                    .iter()
                    .any(|s| s.criterion == criterion && s.group_size == 9),
                "{criterion:?}: {result:?}"
            );
        }
        for criterion in NEW_MOTIFS {
            assert_eq!(
                titles(&photos, criterion),
                [motif_title(criterion, 9, 10, 12)]
            );
        }
    }

    #[test]
    fn motif_outings_consume_their_photos_and_months_take_the_rest() {
        let criterion = Criterion::Animals;
        // An outing of twelve, an outing of two and a single day in the same month.
        let mut photos: Vec<_> = (0..12_u8)
            .map(|i| showing(criterion, u64::from(i), 7, 4, 8 + i).build())
            .collect();
        photos.extend([
            showing(criterion, 20, 7, 10, 10).build(),
            showing(criterion, 21, 7, 10, 11).build(),
            showing(criterion, 22, 7, 20, 10).build(),
        ]);
        let all = found(&photos, criterion);
        let sizes: Vec<_> = all.iter().map(|(_, size)| *size).collect();
        assert_eq!(sizes, [12, 3]);
        assert_eq!(
            all.get(1).map(|(ids, _)| ids.as_slice()),
            Some(&[20, 21, 22][..])
        );
        let mut shuffled = photos.clone();
        shuffled.reverse();
        shuffled.rotate_left(4);
        assert_eq!(run(&shuffled), run(&photos));
    }

    #[test]
    fn motif_groups_need_three_photos_after_burst_collapse() {
        for criterion in NEW_MOTIFS {
            let mut photos: Vec<_> = (0..2_u8)
                .map(|i| showing(criterion, u64::from(i), 7, 4, 10 + i).build())
                .collect();
            let mut burst = showing(criterion, 2, 7, 4, 11).build();
            burst.taken_utc_ms += 1000;
            photos.push(burst);
            assert!(found(&photos, criterion).is_empty());
            photos.push(showing(criterion, 3, 7, 4, 14).build());
            assert_eq!(
                found(&photos, criterion)
                    .iter()
                    .map(|(_, n)| n)
                    .sum::<usize>(),
                3
            );
        }
    }

    #[test]
    fn motif_months_follow_the_local_date() {
        let photos: Vec<_> = [1, 5, 9]
            .into_iter()
            .map(|day| {
                // The first one is still 31 July in UTC.
                showing(Criterion::Beach, u64::from(day), 8, day, 0)
                    .local_time(2026, 8, day, 0, 30, 120)
                    .build()
            })
            .collect();
        assert_eq!(
            titles(&photos, Criterion::Beach),
            [motif_title(Criterion::Beach, 8, 1, 31)]
        );
    }

    const ZURICH: (f64, f64) = (47.3769, 8.5417);
    const SYDNEY: (f64, f64) = (-33.8688, 151.2093);

    /// A photo taken at this UTC time, without location; `sunset` is the measured score.
    fn evening(id: u64, month: u8, day: u8, hour: u8, sunset: f32) -> PhotoBuilder {
        PhotoBuilder::new(id)
            .local_time(
                2026,
                month,
                day,
                hour,
                u8::try_from(id % 60).unwrap_or(0),
                0,
            )
            .scene(0.0)
            .motif(Criterion::GoldenHour, sunset)
    }

    /// Group size of every golden hour suggestion, sorted.
    fn golden_sizes(photos: &[PhotoInfo]) -> Vec<usize> {
        let mut sizes: Vec<_> = found(photos, Criterion::GoldenHour)
            .into_iter()
            .map(|(_, size)| size)
            .collect();
        sizes.sort_unstable();
        sizes
    }

    #[test]
    fn golden_hour_merges_visual_and_solar_once() {
        let three = |build: &dyn Fn(u8) -> PhotoBuilder| -> Vec<PhotoInfo> {
            (0..3_u8).map(|i| build(i).build()).collect()
        };
        // A visible sunset needs neither a location nor the right time, nor face data.
        let visual = three(&|i| evening(u64::from(i), 6, 21, 12, 0.95));
        assert_eq!(found(&visual, Criterion::GoldenHour), [(vec![0, 1, 2], 3)]);
        assert_eq!(
            titles(&visual, Criterion::GoldenHour),
            [motif_title(Criterion::GoldenHour, 6, 21, 21)]
        );
        assert!(golden_sizes(&visual[..2]).is_empty());

        // The sun decides without any picture, north and south, at the right longitude only.
        let solar = |month, hour, (lat, lon): (f64, f64)| {
            three(&|i| {
                PhotoBuilder::new(u64::from(i))
                    .local_time(2026, month, 21, hour, i, 0)
                    .gps(lat, lon)
            })
        };
        assert_eq!(golden_sizes(&solar(6, 19, ZURICH)), [3]);
        assert_eq!(golden_sizes(&solar(12, 9, SYDNEY)), [3]);
        assert!(golden_sizes(&solar(6, 19, (ZURICH.0, 100.0))).is_empty());
        assert!(golden_sizes(&solar(6, 12, ZURICH)).is_empty());
        for gps in [(91.0, 8.5), (47.0, 181.0), (f64::NAN, 8.5)] {
            assert!(golden_sizes(&solar(6, 19, gps)).is_empty(), "{gps:?}");
        }

        // Unknown and invalid scores do not count, but leave the solar rule untouched.
        for score in [0.0, 0.8999, 1.1, f32::NAN, f32::INFINITY] {
            let photos = three(&|i| evening(u64::from(i), 6, 21, 12, score));
            assert!(golden_sizes(&photos).is_empty(), "{score}");
            let located =
                three(&|i| evening(u64::from(i), 6, 21, 19, score).gps(ZURICH.0, ZURICH.1));
            assert_eq!(golden_sizes(&located), [3], "{score}");
        }

        // Both reasons on the same photos give each photo once, mixed with single-reason ones.
        let both = three(&|i| evening(u64::from(i), 6, 21, 19, 0.95).gps(ZURICH.0, ZURICH.1));
        assert_eq!(found(&both, Criterion::GoldenHour), [(vec![0, 1, 2], 3)]);
        let mut mixed = both;
        mixed.push(evening(3, 6, 21, 19, 0.95).build());
        mixed.push(evening(4, 6, 21, 19, 0.0).gps(ZURICH.0, ZURICH.1).build());
        // Two more weeks of evenings without an outing fall into the month.
        mixed.extend([2, 9, 16].map(|day| evening(u64::from(day) + 10, 6, day, 12, 0.95).build()));
        mixed.sort_by_key(|photo| photo.taken_utc_ms);
        assert_eq!(golden_sizes(&mixed), [3, 5]);
        let shown: Vec<u64> = found(&mixed, Criterion::GoldenHour)
            .into_iter()
            .flat_map(|(ids, _)| ids)
            .collect();
        let unique: BTreeSet<_> = shown.iter().collect();
        assert_eq!(unique.len(), shown.len());
    }
}
