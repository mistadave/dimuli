use std::collections::BTreeMap;

use super::{Criterion, Date, Group, PhotoInfo, SuggestParams, SuggestionTitle};

pub(crate) fn groups<'a>(
    photos: &[&'a PhotoInfo],
    _today: Date,
    params: &SuggestParams,
) -> Vec<Group<'a>> {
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
