use super::{Date, Group, PhotoInfo, SuggestParams, Suggestion};

pub(crate) fn finish(group: &Group<'_>, today: Date, params: &SuggestParams) -> Option<Suggestion> {
    let first = group.photos.first()?;
    let newest = group.photos.last()?;
    let max = if group.long {
        params.max_select_long
    } else {
        params.max_select
    };
    let count = group.photos.len().min(max).min(crate::MAX_IMAGES);
    if count == 0 {
        return None;
    }
    let photos = if count == group.photos.len() {
        group.photos.iter().map(|photo| photo.id).collect()
    } else {
        spread(&group.photos, first, newest, count)
    };

    let age_days = today.days().saturating_sub(newest.local_day()).max(0);
    let half_life = params.recency_half_life_days;
    let score = if half_life.is_finite() && half_life > 0.0 {
        0.5_f32.powf(age_days as f32 / half_life)
    } else {
        f32::from(age_days == 0)
    };
    Some(Suggestion {
        criterion: group.criterion,
        title: group.title.clone(),
        photos,
        group_size: group.photos.len(),
        score,
        newest_utc_ms: newest.taken_utc_ms,
    })
}

fn spread(photos: &[&PhotoInfo], first: &PhotoInfo, newest: &PhotoInfo, count: usize) -> Vec<u64> {
    let start = i128::from(first.taken_utc_ms);
    let end = i128::from(newest.taken_utc_ms);
    let range = end - start;
    let mut selected = Vec::with_capacity(count);

    // Keep the endpoints when there is room, then pick the nearest unused photo
    // to each interior section's centre. The integer fractions preserve timestamp ties.
    if count > 1 {
        selected.push(0);
        selected.push(photos.len().saturating_sub(1));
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
    selected.sort_unstable();
    selected
        .into_iter()
        .filter_map(|index| photos.get(index).map(|photo| photo.id))
        .collect()
}
