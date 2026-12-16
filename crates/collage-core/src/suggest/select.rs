use std::collections::BTreeSet;

use super::{Date, Group, PhotoInfo, SuggestParams, Suggestion};

pub(crate) fn collapse_bursts<'a>(photos: &[&'a PhotoInfo], gap_ms: i64) -> Vec<&'a PhotoInfo> {
    photos
        .chunk_by(|older, newer| {
            i128::from(newer.taken_utc_ms) - i128::from(older.taken_utc_ms) < i128::from(gap_ms)
        })
        .filter_map(|burst| {
            burst
                .iter()
                .find(|photo| photo.favorite)
                .or_else(|| burst.get(burst.len().saturating_sub(1) / 2))
                .copied()
        })
        .collect()
}

pub(crate) fn finish(group: &Group<'_>, today: Date, params: &SuggestParams) -> Option<Suggestion> {
    let newest = group.photos.last()?;
    let max = if group.long {
        params.max_select_long
    } else {
        params.max_select
    };
    let max = max.min(crate::MAX_IMAGES);
    // Anniversary suggestions have their own, lower minimum.
    let min = match group.criterion {
        super::Criterion::OnThisDay => params.min_select.min(params.on_this_day_min),
        _ => params.min_select,
    }
    .max(1);
    if group.photos.len().min(max) < min {
        return None;
    }

    let candidates = orientation_candidates(&group.photos, params.square_tolerance, min);
    let (favourites, remaining): (Vec<_>, Vec<_>) =
        candidates.iter().copied().partition(|photo| photo.favorite);
    let mut selected = spread(&favourites, max);
    selected.extend(spread(&remaining, max - selected.len()));
    selected.sort_unstable_by_key(|photo| (photo.taken_utc_ms, photo.id));

    Some(Suggestion {
        criterion: group.criterion,
        title: group.title.clone(),
        photos: selected.into_iter().map(|photo| photo.id).collect(),
        group_size: group.photos.len(),
        score: score(group, newest, today, params),
        newest_utc_ms: newest.taken_utc_ms,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Orientation {
    Landscape,
    Portrait,
    Square,
}

pub(crate) fn orientation(photo: &PhotoInfo, tolerance: f32) -> Orientation {
    let tolerance = 1.0 + finite(tolerance).max(0.0);
    let (width, height) = photo.size;
    if width == 0 || height == 0 {
        return Orientation::Square;
    }
    if f64::from(width)
        .total_cmp(&(f64::from(height) * tolerance))
        .is_gt()
    {
        Orientation::Landscape
    } else if f64::from(height)
        .total_cmp(&(f64::from(width) * tolerance))
        .is_gt()
    {
        Orientation::Portrait
    } else {
        Orientation::Square
    }
}

fn orientation_candidates<'a>(
    photos: &[&'a PhotoInfo],
    square_tolerance: f32,
    min: usize,
) -> Vec<&'a PhotoInfo> {
    let mut landscape = 0;
    let mut portrait = 0;
    for photo in photos {
        match orientation(photo, square_tolerance) {
            Orientation::Landscape => landscape += 1,
            Orientation::Portrait => portrait += 1,
            Orientation::Square => {}
        }
    }
    let excluded = if portrait > landscape {
        Orientation::Landscape
    } else {
        Orientation::Portrait
    };
    let matching: Vec<_> = photos
        .iter()
        .copied()
        .filter(|photo| orientation(photo, square_tolerance) != excluded)
        .collect();
    if matching.len() >= min {
        matching
    } else {
        photos.to_vec()
    }
}

fn finite(value: f32) -> f64 {
    if value.is_finite() {
        f64::from(value)
    } else {
        0.0
    }
}

fn score(group: &Group<'_>, newest: &PhotoInfo, today: Date, params: &SuggestParams) -> f32 {
    let age_days = today.days().saturating_sub(newest.local_day()).max(0);
    let half_life = finite(params.recency_half_life_days);
    let recency = if half_life.total_cmp(&0.0).is_gt() {
        0.5_f64.powf(age_days as f64 / half_life)
    } else {
        f64::from(age_days == 0)
    };
    let bonus = f64::from(group.bonus) * finite(params.score_today_bonus);
    let favourite_share = group.photos.iter().filter(|photo| photo.favorite).count() as f64
        / group.photos.len() as f64;
    let cap = params.score_size_cap;
    let size_share = group.photos.len().min(cap) as f64 / cap.max(1) as f64;
    let score = recency
        + bonus
        + finite(params.score_favorite_weight) * favourite_share
        + finite(params.score_size_weight) * size_share;
    score.clamp(-f64::from(f32::MAX), f64::from(f32::MAX)) as f32
}

fn spread<'a>(photos: &[&'a PhotoInfo], count: usize) -> Vec<&'a PhotoInfo> {
    if count == 0 {
        return Vec::new();
    }
    if photos.len() <= count {
        return photos.to_vec();
    }
    let (Some(first), Some(newest)) = (photos.first(), photos.last()) else {
        return Vec::new();
    };
    let start = i128::from(first.taken_utc_ms);
    let range = i128::from(newest.taken_utc_ms) - start;
    let mut selected = Vec::with_capacity(count);

    // Preserve the endpoints when there is room. Fill interior slots from the
    // nearest unused photos to the centres of equal time sections.
    if count > 1 {
        selected.push(0);
        selected.push(photos.len() - 1);
    }
    let slots = if count > 1 { 1..count - 1 } else { 0..1 };
    let scale = 2 * count as i128;
    for slot in slots {
        let target = start * scale + (2 * slot as i128 + 1) * range;
        let candidate = photos
            .iter()
            .enumerate()
            .filter(|(index, _)| !selected.contains(index))
            .min_by_key(|(_, photo)| {
                let time = i128::from(photo.taken_utc_ms) * scale;
                ((time - target).abs(), photo.taken_utc_ms, photo.id)
            });
        if let Some((index, _)) = candidate {
            selected.push(index);
        }
    }
    selected
        .into_iter()
        .filter_map(|index| photos.get(index).copied())
        .collect()
}

pub(crate) fn jaccard(a: &[u64], b: &[u64]) -> f32 {
    let a: BTreeSet<_> = a.iter().collect();
    let b: BTreeSet<_> = b.iter().collect();
    let intersection = a.intersection(&b).count();
    let union = a.len() + b.len() - intersection;
    intersection as f32 / union.max(1) as f32
}

pub(crate) fn dedupe(sorted: Vec<Suggestion>, max_overlap: f32) -> Vec<Suggestion> {
    let mut kept: Vec<Suggestion> = Vec::with_capacity(sorted.len());
    for item in sorted {
        if kept.iter().all(|prior| {
            !jaccard(&item.photos, &prior.photos)
                .total_cmp(&max_overlap)
                .is_gt()
        }) {
            kept.push(item);
        }
    }
    kept
}

/// Returns indices of the highest-ranked start-screen suggestions, at most one per criterion.
/// Pass the best-first list from [`super::suggest`].
pub fn pick_for_start(suggestions: &[Suggestion], params: &SuggestParams) -> Vec<usize> {
    let mut criteria = BTreeSet::new();
    suggestions
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            item.score.is_finite()
                && !item.score.total_cmp(&params.start_min_score).is_lt()
                && criteria.insert(item.criterion)
        })
        .take(params.start_count.min(3))
        .map(|(index, _)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::super::fixtures::{PhotoBuilder, fixed_today};
    use super::super::{Criterion, SuggestionTitle};
    use super::*;

    fn burst(count: u64) -> Vec<PhotoInfo> {
        (0..count)
            .map(|id| {
                let mut photo = PhotoBuilder::new(id).build();
                photo.taken_utc_ms = id as i64 * 1000;
                photo
            })
            .collect()
    }

    fn collapsed(photos: &[PhotoInfo]) -> Vec<u64> {
        collapse_bursts(&photos.iter().collect::<Vec<_>>(), 3000)
            .into_iter()
            .map(|photo| photo.id)
            .collect()
    }

    #[test]
    fn burst_collapse_keeps_the_favourite() {
        let mut photos = burst(5);
        for photo in photos.iter_mut().filter(|photo| photo.id >= 3) {
            photo.favorite = true;
        }
        assert_eq!(collapsed(&photos), [3]);
    }

    #[test]
    fn burst_collapse_keeps_the_middle_photo() {
        assert_eq!(collapsed(&burst(5)), [2]);
        assert_eq!(collapsed(&burst(4)), [1]);
        assert!(collapsed(&[]).is_empty());
    }

    #[test]
    fn burst_collapse_splits_at_three_seconds() {
        let mut photos = burst(3);
        for (photo, time) in photos.iter_mut().zip([0, 2999, 5999]) {
            photo.taken_utc_ms = time;
        }
        assert_eq!(collapsed(&photos), [0, 2]);
    }

    fn group(photos: &[PhotoInfo]) -> Group<'_> {
        Group {
            criterion: Criterion::SameDay,
            title: SuggestionTitle::Day(fixed_today()),
            photos: photos.iter().collect(),
            long: false,
            bonus: false,
        }
    }

    #[test]
    fn finish_selects_twelve_for_long_groups() {
        let photos = burst(30);
        let mut group = group(&photos);
        let params = SuggestParams::default();
        assert_eq!(
            finish(&group, fixed_today(), &params).map(|s| s.photos.len()),
            Some(9)
        );
        group.long = true;
        assert_eq!(
            finish(&group, fixed_today(), &params).map(|s| s.photos.len()),
            Some(12)
        );
    }

    #[test]
    fn selection_spreads_favourites_when_they_fill_all_slots() {
        let mut photos = burst(20);
        for photo in photos.iter_mut().filter(|photo| photo.id % 2 == 0) {
            photo.favorite = true;
        }
        let result = finish(&group(&photos), fixed_today(), &SuggestParams::default());
        assert!(result.is_some_and(|s| {
            s.photos.len() == 9
                && s.photos.first() == Some(&0)
                && s.photos.last() == Some(&18)
                && s.photos.iter().all(|id| id % 2 == 0)
        }));
    }

    #[test]
    fn selection_handles_extreme_times_and_zero_size() {
        let mut photos = burst(6);
        for (photo, time) in photos
            .iter_mut()
            .zip([i64::MIN, -3000, 0, 3000, 6000, i64::MAX])
        {
            photo.taken_utc_ms = time;
            photo.size = (0, u32::MAX);
            photo.favorite = true;
        }
        assert_eq!(collapsed(&photos), [0, 1, 2, 3, 4, 5]);
        let params = SuggestParams {
            max_select: 4,
            score_today_bonus: f32::MAX,
            score_favorite_weight: f32::MAX,
            score_size_cap: 0,
            recency_half_life_days: f32::NAN,
            ..SuggestParams::default()
        };
        let mut group = group(&photos);
        group.bonus = true;
        assert!(finish(&group, fixed_today(), &params).is_some_and(|s| {
            s.score.is_finite()
                && s.photos.len() == 4
                && s.photos.first() == Some(&0)
                && s.photos.last() == Some(&5)
        }));
    }

    #[test]
    fn score_rewards_bonus_favourites_and_size() {
        let plain = burst(8);
        let mut favourites = plain.clone();
        for photo in favourites.iter_mut().filter(|photo| photo.id < 3) {
            photo.favorite = true;
        }
        let larger = burst(12);
        let smaller = burst(4);
        let params = SuggestParams {
            score_size_cap: 8,
            ..SuggestParams::default()
        };
        let score = |group| finish(group, fixed_today(), &params).map(|s| s.score);
        let mut bonus = group(&plain);
        bonus.bonus = true;
        let (Some(base), Some(with_bonus), Some(with_favourites), Some(at_cap), Some(below_cap)) = (
            score(&group(&plain)),
            score(&bonus),
            score(&group(&favourites)),
            score(&group(&larger)),
            score(&group(&smaller)),
        ) else {
            unreachable!();
        };
        assert!(
            [base, with_bonus, with_favourites, at_cap, below_cap]
                .into_iter()
                .all(f32::is_finite)
        );
        assert_eq!(with_bonus.total_cmp(&base), Ordering::Greater);
        assert_eq!(with_favourites.total_cmp(&base), Ordering::Greater);
        assert_eq!(at_cap.total_cmp(&base), Ordering::Equal);
        assert_eq!(base.total_cmp(&below_cap), Ordering::Greater);
    }

    fn candidate(
        criterion: Criterion,
        ids: impl IntoIterator<Item = u64>,
        score: f32,
    ) -> Suggestion {
        let photos: Vec<_> = ids.into_iter().collect();
        Suggestion {
            criterion,
            title: SuggestionTitle::Day(fixed_today()),
            group_size: photos.len(),
            photos,
            score,
            newest_utc_ms: 0,
        }
    }

    #[test]
    fn dedupe_drops_the_lower_score_above_sixty_percent() {
        let best = candidate(Criterion::SameDay, 0..9, 1.0);
        let duplicate = candidate(Criterion::Event, 2..11, 0.5);
        assert_eq!(dedupe(vec![best.clone(), duplicate], 0.6), [best]);
    }

    #[test]
    fn dedupe_keeps_both_at_or_below_sixty_percent() {
        let best = candidate(Criterion::SameDay, 0..9, 1.0);
        let different = candidate(Criterion::Event, 3..12, 0.5);
        assert_eq!(
            dedupe(vec![best.clone(), different.clone()], 0.6),
            [best, different]
        );
        let best = candidate(Criterion::SameDay, [1, 2, 3, 4], 1.0);
        let boundary = candidate(Criterion::Event, [2, 2, 3, 4, 5], 0.5);
        assert_eq!(
            jaccard(&best.photos, &boundary.photos).total_cmp(&0.6),
            Ordering::Equal
        );
        assert_eq!(
            dedupe(vec![best.clone(), boundary.clone()], 0.6),
            [best, boundary]
        );
        assert_eq!(jaccard(&[], &[]).total_cmp(&0.0), Ordering::Equal);
    }

    #[test]
    fn pick_for_start_takes_the_best_three_one_per_criterion() {
        let suggestions = [
            candidate(Criterion::SameDay, [1], 1.0),
            candidate(Criterion::SameDay, [2], 0.9),
            candidate(Criterion::Event, [3], 0.8),
            candidate(Criterion::Weekend, [4], 0.7),
            candidate(Criterion::Period, [5], 0.6),
        ];
        assert_eq!(
            pick_for_start(&suggestions, &SuggestParams::default()),
            [0, 2, 3]
        );
    }

    #[test]
    fn pick_for_start_returns_fewer_without_good_suggestions() {
        let suggestions = [
            candidate(Criterion::SameDay, [1], 0.25),
            candidate(Criterion::Event, [2], 0.24),
        ];
        let params = SuggestParams::default();
        assert_eq!(pick_for_start(&suggestions, &params), [0]);
        assert!(
            pick_for_start(
                &suggestions,
                &SuggestParams {
                    start_min_score: 0.5,
                    ..params.clone()
                }
            )
            .is_empty()
        );
        assert!(
            pick_for_start(
                &suggestions,
                &SuggestParams {
                    start_count: 0,
                    ..params
                }
            )
            .is_empty()
        );
    }
}
