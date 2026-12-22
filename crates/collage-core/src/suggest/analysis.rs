//! Suggestions derived from image analysis: selfies, colour themes, group photos and landscapes.
//!
//! Thresholds for face area, colour statistics and scene scores live in `SuggestParams`.

use std::collections::BTreeMap;

use super::select::target_size;
use super::{Criterion, Date, Group, PhotoInfo, SuggestParams, SuggestionTitle};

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
        && photo.faces.is_some_and(|f| {
            (0.0..=1.0).contains(&f.largest_area)
                && (f.count == 0 || f.largest_area <= params.landscape_max_face_area)
        })
}

/// K17: group photos per month.
fn group_photo_groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    let mut months = BTreeMap::<(i32, u8), Vec<&'a PhotoInfo>>::new();
    for &photo in photos.iter().filter(|photo| is_group_photo(photo, params)) {
        let date = Date::from_days(photo.local_day());
        months
            .entry((date.year, date.month))
            .or_default()
            .push(photo);
    }
    months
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
    let mut months = BTreeMap::<(i32, u8), Vec<&'a PhotoInfo>>::new();
    for &photo in photos.iter().filter(|photo| is_landscape(photo, params)) {
        let date = Date::from_days(photo.local_day());
        months
            .entry((date.year, date.month))
            .or_default()
            .push(photo);
    }
    months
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

    #[test]
    fn analysis_groups_of_an_empty_gallery_are_empty() {
        assert!(groups(&[], &SuggestParams::default()).is_empty());
    }
}
