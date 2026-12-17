//! Suggestions derived from image analysis: selfies, colour themes, group photos and landscapes.
//!
//! These heuristics only use face counts, one face area share and colour statistics. They are
//! weak by nature, so every threshold lives in `SuggestParams` and the criteria can be hidden.

use std::collections::BTreeMap;

use super::select::{Orientation, orientation};
use super::{Criterion, Group, PhotoInfo, SuggestParams, SuggestionTitle};

pub(crate) fn groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    let mut groups = colour_groups(photos, params);
    groups.extend(selfie_groups(photos, params));
    groups.extend(people_groups(photos, params));
    groups
}

fn group(criterion: Criterion, title: SuggestionTitle, photos: Vec<&PhotoInfo>) -> Group<'_> {
    Group {
        criterion,
        title,
        photos,
        long: false,
        bonus: false,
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
            if share > params.theme_share && best.is_none_or(|(_, top)| share > top) {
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

/// K14: front-camera photos or photos with exactly one large face.
fn selfie_groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    let selfies: Vec<_> = photos
        .iter()
        .copied()
        .filter(|photo| {
            photo.front_camera == Some(true)
                || photo
                    .faces
                    .is_some_and(|f| f.count == 1 && f.largest_area > params.selfie_face_area)
        })
        .collect();
    if selfies.len() >= params.selfie_min {
        vec![group(Criterion::Selfies, SuggestionTitle::Selfies, selfies)]
    } else {
        Vec::new()
    }
}

/// K17: group photos and landscapes per local calendar month.
fn people_groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    let mut crowds = BTreeMap::<(i32, u8), Vec<&'a PhotoInfo>>::new();
    let mut landscapes = BTreeMap::<(i32, u8), Vec<&'a PhotoInfo>>::new();
    for &photo in photos {
        let date = super::Date::from_days(photo.local_day());
        let key = (date.year, date.month);
        if photo.faces.is_some_and(|f| f.count >= params.group_faces) {
            crowds.entry(key).or_default().push(photo);
        }
        // Unknown faces (`None`) never count as "no faces".
        let no_faces = photo.faces.is_some_and(|f| f.count == 0);
        let colourful = photo
            .colors
            .is_some_and(|c| c.mean_saturation > params.landscape_saturation);
        if no_faces
            && colourful
            && orientation(photo, params.square_tolerance) == Orientation::Landscape
        {
            landscapes.entry(key).or_default().push(photo);
        }
    }
    let mut groups = Vec::new();
    for ((year, month), photos) in crowds {
        if photos.len() >= params.people_min {
            groups.push(group(
                Criterion::GroupsAndLandscapes,
                SuggestionTitle::GroupPhotos { year, month },
                photos,
            ));
        }
    }
    for ((year, month), photos) in landscapes {
        if photos.len() >= params.people_min {
            groups.push(group(
                Criterion::GroupsAndLandscapes,
                SuggestionTitle::Landscapes { year, month },
                photos,
            ));
        }
    }
    groups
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
            saturated_share: 0.5,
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
                // One photo per day so that no same-day suggestion dedupes the one under test.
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
                saturated_share: 0.5,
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

    #[test]
    fn selfies_from_the_front_camera() {
        let photos = photos_with(4, 11, |b| b.front_camera(true));
        assert_eq!(
            titles(&photos, Criterion::Selfies),
            [SuggestionTitle::Selfies]
        );
    }

    #[test]
    fn selfies_from_one_large_face() {
        let large = photos_with(4, 11, |b| b.faces(1, 0.12));
        assert_eq!(
            titles(&large, Criterion::Selfies),
            [SuggestionTitle::Selfies]
        );
        let small = photos_with(4, 11, |b| b.faces(1, 0.05));
        assert!(titles(&small, Criterion::Selfies).is_empty());
        let two = photos_with(4, 11, |b| b.faces(2, 0.12));
        assert!(titles(&two, Criterion::Selfies).is_empty());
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
    fn group_photos_per_month() {
        let photos = photos_with(4, 7, |b| b.faces(3, 0.02));
        assert_eq!(
            titles(&photos, Criterion::GroupsAndLandscapes),
            [SuggestionTitle::GroupPhotos {
                year: 2026,
                month: 7
            }]
        );
        let two = photos_with(4, 7, |b| b.faces(2, 0.02));
        assert!(titles(&two, Criterion::GroupsAndLandscapes).is_empty());
    }

    #[test]
    fn landscapes_need_zero_faces_landscape_and_saturation() {
        let good = photos_with(4, 7, |b| b.faces(0, 0.0).colors(stats(0.3, None)));
        assert_eq!(
            titles(&good, Criterion::GroupsAndLandscapes),
            [SuggestionTitle::Landscapes {
                year: 2026,
                month: 7
            }]
        );
        let portrait = photos_with(4, 7, |b| {
            b.faces(0, 0.0).colors(stats(0.3, None)).size(600, 800)
        });
        assert!(titles(&portrait, Criterion::GroupsAndLandscapes).is_empty());
        let unknown = photos_with(4, 7, |b| b.colors(stats(0.3, None)));
        assert!(titles(&unknown, Criterion::GroupsAndLandscapes).is_empty());
        let dull = photos_with(4, 7, |b| b.faces(0, 0.0).colors(stats(0.1, None)));
        assert!(titles(&dull, Criterion::GroupsAndLandscapes).is_empty());
    }

    #[test]
    fn landscapes_need_four_per_month() {
        let mut photos = photos_with(3, 6, |b| b.faces(0, 0.0).colors(stats(0.3, None)));
        photos.extend(
            photos_with(3, 7, |b| b.faces(0, 0.0).colors(stats(0.3, None)))
                .into_iter()
                .map(|mut p| {
                    p.id += 10;
                    p
                }),
        );
        assert!(titles(&photos, Criterion::GroupsAndLandscapes).is_empty());
    }

    #[test]
    fn analysis_groups_of_an_empty_gallery_are_empty() {
        assert!(groups(&[], &SuggestParams::default()).is_empty());
    }
}
