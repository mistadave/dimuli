use std::collections::BTreeSet;

use super::{Criterion, Date, Group, PhotoInfo, SuggestParams, Suggestion};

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

/// A finished suggestion plus the largest selection of its group, which only duplicate detection uses.
pub(crate) struct Finished {
    pub(crate) suggestion: Suggestion,
    /// Ids of the full-size selection (`max_select`), so that varied suggestion sizes do not
    /// hide that two suggestions show the same photos.
    pub(crate) full: Vec<u64>,
}

/// Smallest majority orientation that is worth restricting a selection to, whatever the size.
const MIN_UNIFORM_ORIENTATION: usize = 4;

pub(crate) fn finish(group: &Group<'_>, today: Date, params: &SuggestParams) -> Option<Finished> {
    let newest = group.photos.last()?;
    let max = params.max_select.min(crate::MAX_IMAGES);
    // Anniversary suggestions have their own, lower minimum.
    let min = match group.criterion {
        super::Criterion::OnThisDay => params.min_select.min(params.on_this_day_min),
        _ => params.min_select,
    }
    .max(1);
    if group.photos.len().min(max) < min || (group.whole && group.photos.len() > max) {
        return None;
    }

    let (selected, full) = if group.whole {
        // The group already is the selection (a chunk of selfies): nothing is trimmed or reordered.
        (group.photos.clone(), group.photos.clone())
    } else {
        let target = target_size(group.criterion, newest.id, min.min(max), max);
        (
            select(&group.photos, target, params),
            select(&group.photos, max, params),
        )
    };

    Some(Finished {
        suggestion: Suggestion {
            criterion: group.criterion,
            title: group.title.clone(),
            photos: selected.into_iter().map(|photo| photo.id).collect(),
            group_size: group.photos.len(),
            score: score(group, newest, today, params),
            newest_utc_ms: newest.taken_utc_ms,
        },
        full: full.into_iter().map(|photo| photo.id).collect(),
    })
}

/// Picks the suggestion size in `min..=max` from stable group data only (no clock, no randomness),
/// so that the same gallery always yields the same sizes, evenly spread over the range.
pub(crate) fn target_size(
    criterion: super::Criterion,
    newest_id: u64,
    min: usize,
    max: usize,
) -> usize {
    // SplitMix64 finaliser: a small integer mix with good avalanche behaviour.
    let mut mix =
        newest_id.wrapping_add(u64::from(criterion.number()).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    mix = (mix ^ (mix >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mix = (mix ^ (mix >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    mix ^= mix >> 31;
    let span = (max.saturating_sub(min) as u64).saturating_add(1);
    min.saturating_add((mix % span) as usize).min(max)
}

/// Selects up to `count` photos: favourites first, the rest spread over time, preferring one orientation.
fn select<'a>(
    photos: &[&'a PhotoInfo],
    count: usize,
    params: &SuggestParams,
) -> Vec<&'a PhotoInfo> {
    let count = count.min(photos.len());
    // A one-orientation selection must be able to fill `count`, so the preference never shrinks it.
    let uniform_min = count.max(MIN_UNIFORM_ORIENTATION);
    let candidates = orientation_candidates(photos, params.square_tolerance, uniform_min);
    let (favourites, remaining): (Vec<_>, Vec<_>) =
        candidates.iter().copied().partition(|photo| photo.favorite);
    let mut selected = spread(&favourites, count);
    selected.extend(spread(&remaining, count.saturating_sub(selected.len())));
    selected.sort_unstable_by_key(|photo| (photo.taken_utc_ms, photo.id));
    selected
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
    // Most pairs compared are disjoint, above all the many groups of one criterion; skip the sets.
    if !a.iter().any(|id| b.contains(id)) {
        return 0.0;
    }
    let a: BTreeSet<_> = a.iter().collect();
    let b: BTreeSet<_> = b.iter().collect();
    let intersection = a.intersection(&b).count();
    let union = a.len() + b.len() - intersection;
    intersection as f32 / union.max(1) as f32
}

/// Criteria that pick photos by what they show or where they were taken. Their groups would otherwise
/// vanish behind the day or event suggestion that happens to contain the same photos.
fn is_content(criterion: Criterion) -> bool {
    criterion.is_motif()
        || matches!(
            criterion,
            Criterion::Selfies | Criterion::GroupPhotos | Criterion::Landscapes | Criterion::Trip
        )
}

/// Drops lower-ranked suggestions whose full-size selection overlaps a kept one by more than
/// `max_overlap`. Compares the full selections, not the varied-size `photos`. A suggestion of a
/// content criterion only competes with its own criterion.
pub(crate) fn dedupe(sorted: Vec<Finished>, max_overlap: f32) -> Vec<Suggestion> {
    let mut kept: Vec<Finished> = Vec::with_capacity(sorted.len());
    for item in sorted {
        let criterion = item.suggestion.criterion;
        if kept.iter().all(|prior| {
            let other = prior.suggestion.criterion;
            let comparable = criterion == other || !(is_content(criterion) || is_content(other));
            !comparable
                || !jaccard(&item.full, &prior.full)
                    .total_cmp(&max_overlap)
                    .is_gt()
        }) {
            kept.push(item);
        }
    }
    kept.into_iter().map(|item| item.suggestion).collect()
}

/// Whether two start cards would show largely the same photos.
///
/// [`dedupe`] leaves content criteria overlapping others, and the shown sizes vary, so a small card
/// can lie entirely inside a large one at a low jaccard index. Such pairs are therefore measured
/// against the smaller card.
fn crowds(a: &Suggestion, b: &Suggestion, params: &SuggestParams) -> bool {
    let mut overlap = jaccard(&a.photos, &b.photos);
    if is_content(a.criterion) || is_content(b.criterion) {
        let shared = a.photos.iter().filter(|id| b.photos.contains(id)).count();
        let smaller = a.photos.len().min(b.photos.len()).max(1);
        overlap = shared as f32 / smaller as f32;
    }
    overlap.total_cmp(&params.dedupe_jaccard).is_gt()
}

/// Returns indices of the highest-ranked start-screen suggestions, at most one per criterion and
/// none showing largely the photos of a better one.
/// Pass the best-first list from [`super::suggest`].
pub fn pick_for_start(suggestions: &[Suggestion], params: &SuggestParams) -> Vec<usize> {
    let limit = params.start_count.min(3);
    let mut picks: Vec<(usize, &Suggestion)> = Vec::with_capacity(limit);
    for (index, item) in suggestions.iter().enumerate() {
        if picks.len() >= limit {
            break;
        }
        if fits_start(item, picks.iter().map(|(_, card)| *card), params) {
            picks.push((index, item));
        }
    }
    picks.into_iter().map(|(index, _)| index).collect()
}

/// Whether `item` is good enough for the start screen and may stand next to `cards`.
fn fits_start<'a>(
    item: &Suggestion,
    mut cards: impl Iterator<Item = &'a Suggestion>,
    params: &SuggestParams,
) -> bool {
    item.score.is_finite()
        && !item.score.total_cmp(&params.start_min_score).is_lt()
        && cards.all(|card| card.criterion != item.criterion && !crowds(card, item, params))
}

/// Keeps the shown cards in order and fills free start slots from best-first candidates without
/// duplicating criteria or overlapping the photos of a card already shown.
pub fn fill_start(
    shown: &[Suggestion],
    candidates: &[Suggestion],
    params: &SuggestParams,
) -> Vec<Suggestion> {
    let limit = params.start_count.min(3);
    let mut cards: Vec<_> = shown.iter().take(limit).cloned().collect();
    for item in candidates {
        if cards.len() >= limit {
            break;
        }
        if fits_start(item, cards.iter(), params) {
            cards.push(item.clone());
        }
    }
    cards
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::super::fixtures::{PhotoBuilder, fixed_today};
    use super::super::{Criterion, SuggestionTitle};
    use super::Finished;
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
            bonus: false,
            whole: false,
        }
    }

    fn finish_suggestion(group: &Group<'_>, params: &SuggestParams) -> Option<Suggestion> {
        finish(group, fixed_today(), params).map(|finished| finished.suggestion)
    }

    #[test]
    fn finish_selects_between_three_and_nine_photos() {
        let params = SuggestParams::default();
        for count in [3, 4, 5, 9, 10, 30, 100] {
            let photos = burst(count);
            let size = finish_suggestion(&group(&photos), &params).map(|s| s.photos.len());
            let allowed = 3..=usize::try_from(count).map_or(9, |c| c.min(9));
            assert!(
                size.is_some_and(|size| allowed.contains(&size)),
                "{count} photos gave {size:?}"
            );
        }
        assert!(finish_suggestion(&group(&burst(2)), &params).is_none());
        assert!(finish_suggestion(&group(&[]), &params).is_none());
    }

    #[test]
    fn finish_never_selects_more_than_the_group_has() {
        let photos = burst(3);
        let size =
            finish_suggestion(&group(&photos), &SuggestParams::default()).map(|s| s.photos.len());
        assert_eq!(size, Some(3));
    }

    #[test]
    fn finish_is_deterministic_and_ignores_today() {
        let photos = burst(30);
        let params = SuggestParams::default();
        let first = finish_suggestion(&group(&photos), &params).map(|s| s.photos);
        assert!(first.is_some());
        let later = Date::from_days(fixed_today().days() + 400);
        let again = finish(&group(&photos), later, &params).map(|f| f.suggestion.photos);
        assert_eq!(first, again);
    }

    #[test]
    fn target_size_reaches_every_size_roughly_evenly() {
        let mut counts = [0_usize; 7];
        for id in 0..7000_u64 {
            let size = target_size(Criterion::SameDay, id, 3, 9);
            assert!((3..=9).contains(&size));
            if let Some(slot) = counts.get_mut(size - 3) {
                *slot += 1;
            }
        }
        // 1000 per size expected; allow a wide margin so the test does not depend on the mix.
        assert!(
            counts.iter().all(|&n| (700..=1300).contains(&n)),
            "{counts:?}"
        );
        for criterion in Criterion::ALL {
            assert_eq!(
                target_size(criterion, 42, 3, 9),
                target_size(criterion, 42, 3, 9)
            );
        }
    }

    #[test]
    fn target_size_handles_degenerate_ranges() {
        assert_eq!(target_size(Criterion::SameDay, 7, 5, 5), 5);
        assert_eq!(target_size(Criterion::SameDay, u64::MAX, 3, 3), 3);
        // An inverted range collapses to its upper bound instead of exceeding it.
        assert_eq!(target_size(Criterion::SameDay, 7, 9, 3), 3);
        assert_eq!(target_size(Criterion::SameDay, 7, 0, 0), 0);
    }

    #[test]
    fn orientation_preference_never_shrinks_the_selection() {
        // 13 photos, 5 landscape and 8 square-ish portrait: whatever the target size, the
        // selection has exactly that many photos instead of collapsing to the majority.
        let mut photos = burst(13);
        for photo in photos.iter_mut().take(5) {
            photo.size = (800, 600);
        }
        for photo in photos.iter_mut().skip(5) {
            photo.size = (600, 800);
        }
        let params = SuggestParams::default();
        for max_select in 3..=9 {
            let params = SuggestParams {
                min_select: max_select,
                max_select,
                ..params.clone()
            };
            let size = finish_suggestion(&group(&photos), &params).map(|s| s.photos.len());
            assert_eq!(size, Some(max_select));
        }
    }

    #[test]
    fn selection_spreads_favourites_when_they_fill_all_slots() {
        let mut photos = burst(20);
        for photo in photos.iter_mut().filter(|photo| photo.id % 2 == 0) {
            photo.favorite = true;
        }
        // Fixed size: this test is about favourites, not about the varied size.
        let params = SuggestParams {
            min_select: 9,
            ..SuggestParams::default()
        };
        let result = finish_suggestion(&group(&photos), &params);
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
            min_select: 4,
            max_select: 4,
            score_today_bonus: f32::MAX,
            score_favorite_weight: f32::MAX,
            score_size_cap: 0,
            recency_half_life_days: f32::NAN,
            ..SuggestParams::default()
        };
        let mut group = group(&photos);
        group.bonus = true;
        assert!(finish_suggestion(&group, &params).is_some_and(|s| {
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
        let score = |group| finish_suggestion(group, &params).map(|s| s.score);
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

    fn suggestion(criterion: Criterion, photos: Vec<u64>, score: f32) -> Suggestion {
        Suggestion {
            criterion,
            title: SuggestionTitle::Day(fixed_today()),
            group_size: photos.len(),
            photos,
            score,
            newest_utc_ms: 0,
        }
    }

    fn candidate(
        criterion: Criterion,
        ids: impl IntoIterator<Item = u64>,
        score: f32,
    ) -> Suggestion {
        suggestion(criterion, ids.into_iter().collect(), score)
    }

    #[test]
    fn fill_start_preserves_order_and_fills_the_gap() {
        let shown = [
            candidate(Criterion::SameDay, [1, 2, 3], 1.0),
            candidate(Criterion::Event, [4, 5, 6], 1.0),
        ];
        let better = candidate(Criterion::Selfies, [7, 8, 9], 2.0);
        let cards = fill_start(
            &shown,
            std::slice::from_ref(&better),
            &SuggestParams::default(),
        );
        assert_eq!(
            cards,
            [
                shown.first().cloned().unwrap(),
                shown.last().cloned().unwrap(),
                better
            ]
        );
    }

    #[test]
    fn fill_start_never_duplicates_criteria() {
        let shown = [candidate(Criterion::SameDay, [1, 2, 3], 1.0)];
        let duplicate = candidate(Criterion::SameDay, [4, 5, 6], 2.0);
        assert_eq!(
            fill_start(&shown, &[duplicate], &SuggestParams::default()),
            shown
        );
    }

    #[test]
    fn fill_start_rejects_overlap_and_low_score() {
        let shown = [candidate(Criterion::SameDay, [1, 2, 3], 1.0)];
        let overlap = candidate(Criterion::Event, [1, 2, 3], 2.0);
        let low = candidate(Criterion::Selfies, [4, 5, 6], -1.0);
        assert_eq!(
            fill_start(&shown, &[overlap, low], &SuggestParams::default()),
            shown
        );
    }

    /// Wraps suggestions whose shown photos are also their full selection.
    fn finished(items: impl IntoIterator<Item = Suggestion>) -> Vec<Finished> {
        items
            .into_iter()
            .map(|suggestion| Finished {
                full: suggestion.photos.clone(),
                suggestion,
            })
            .collect()
    }

    #[test]
    fn dedupe_drops_the_lower_score_above_sixty_percent() {
        let best = candidate(Criterion::SameDay, 0..9, 1.0);
        let duplicate = candidate(Criterion::Event, 2..11, 0.5);
        assert_eq!(dedupe(finished([best.clone(), duplicate]), 0.6), [best]);
    }

    #[test]
    fn dedupe_compares_full_selections_not_the_varied_sizes() {
        // Shown photos are disjoint (3 vs 4 of 9), yet both come from the same nine photos.
        let best = Finished {
            suggestion: suggestion(Criterion::SameDay, vec![0, 4, 8], 1.0),
            full: (0..9).collect(),
        };
        let same_photos = Finished {
            suggestion: suggestion(Criterion::Event, vec![1, 3, 5, 7], 0.5),
            full: (0..9).collect(),
        };
        let other = Finished {
            suggestion: suggestion(Criterion::Weekend, vec![20, 24, 28], 0.4),
            full: (20..29).collect(),
        };
        let kept = dedupe(vec![best, same_photos, other], 0.6);
        let criteria: Vec<_> = kept.iter().map(|s| s.criterion).collect();
        assert_eq!(criteria, [Criterion::SameDay, Criterion::Weekend]);
    }

    #[test]
    fn dedupe_keeps_both_at_or_below_sixty_percent() {
        let best = candidate(Criterion::SameDay, 0..9, 1.0);
        let different = candidate(Criterion::Event, 3..12, 0.5);
        assert_eq!(
            dedupe(finished([best.clone(), different.clone()]), 0.6),
            [best, different]
        );
        let best = candidate(Criterion::SameDay, [1, 2, 3, 4], 1.0);
        let boundary = candidate(Criterion::Event, [2, 2, 3, 4, 5], 0.5);
        assert_eq!(
            jaccard(&best.photos, &boundary.photos).total_cmp(&0.6),
            Ordering::Equal
        );
        assert_eq!(
            dedupe(finished([best.clone(), boundary.clone()]), 0.6),
            [best, boundary]
        );
        assert_eq!(jaccard(&[], &[]).total_cmp(&0.0), Ordering::Equal);
    }

    const CONTENT: [Criterion; 12] = [
        Criterion::Selfies,
        Criterion::GroupPhotos,
        Criterion::Landscapes,
        Criterion::Trip,
        Criterion::Mountains,
        Criterion::GoldenHour,
        Criterion::Beach,
        Criterion::City,
        Criterion::Water,
        Criterion::Forest,
        Criterion::Animals,
        Criterion::Food,
    ];

    #[test]
    fn dedupe_never_compares_content_criteria_with_other_criteria() {
        for content in CONTENT {
            for (first, second) in [(Criterion::SameDay, content), (content, Criterion::Event)] {
                let items = [candidate(first, 0..9, 1.0), candidate(second, 0..9, 0.5)];
                assert_eq!(dedupe(finished(items.clone()), 0.6), items);
            }
        }
        let group_selfie = [
            candidate(Criterion::Selfies, 0..9, 1.0),
            candidate(Criterion::GroupPhotos, 0..9, 0.5),
        ];
        assert_eq!(dedupe(finished(group_selfie.clone()), 0.6), group_selfie);
    }

    #[test]
    fn dedupe_still_drops_duplicates_within_a_content_criterion() {
        for content in CONTENT {
            let best = candidate(content, 0..9, 1.0);
            // A suggestion of another criterion in between must not reset the comparison.
            let day = candidate(Criterion::SameDay, 0..9, 0.7);
            let duplicate = candidate(content, 1..10, 0.5);
            assert_eq!(
                dedupe(finished([best.clone(), day.clone(), duplicate]), 0.6),
                [best, day]
            );
        }
    }

    #[test]
    fn pick_for_start_skips_overlapping_cards_and_moves_the_next_one_up() {
        let suggestions = [
            candidate(Criterion::SameDay, [1, 2, 3, 4], 1.0),
            candidate(Criterion::Selfies, [1, 2, 3, 4], 0.9),
            candidate(Criterion::Selfies, [5, 6, 7], 0.8),
            candidate(Criterion::Event, [1, 2, 3, 4], 0.7),
            candidate(Criterion::Weekend, [8, 9, 10], 0.6),
        ];
        assert_eq!(
            pick_for_start(&suggestions, &SuggestParams::default()),
            [0, 2, 4]
        );
    }

    #[test]
    fn start_cards_never_show_a_content_card_mostly_inside_another() {
        // The sizes vary: a jaccard of 1/3 hides that the smaller card adds nothing new.
        let small = candidate(Criterion::SameDay, [1, 5, 9], 1.0);
        let large = candidate(Criterion::Selfies, 1..10, 0.9);
        let params = SuggestParams::default();
        for pair in [
            [small.clone(), large.clone()],
            [large.clone(), small.clone()],
        ] {
            assert_eq!(pick_for_start(&pair, &params), [0]);
            let (shown, next) = pair.split_at(1);
            assert_eq!(fill_start(shown, next, &params), shown);
        }
        // Between other criteria the rule stays the jaccard one.
        let other = candidate(Criterion::Event, 1..10, 0.9);
        assert_eq!(pick_for_start(&[small, other], &params), [0, 1]);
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
