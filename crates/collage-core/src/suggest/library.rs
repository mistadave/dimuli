//! Suggestions derived from favourites and album metadata.

use std::{collections::BTreeMap, sync::Arc};

use super::{Criterion, Group, PhotoInfo, SuggestParams, SuggestionTitle};

pub(crate) fn groups<'a>(photos: &[&'a PhotoInfo], params: &SuggestParams) -> Vec<Group<'a>> {
    let mut groups = Vec::new();
    let mut favourites: Vec<_> = photos
        .iter()
        .rev()
        .copied()
        .filter(|photo| photo.favorite)
        .take(params.max_select)
        .collect();
    if favourites.len() >= params.favorites_min {
        favourites.reverse();
        groups.push(Group {
            criterion: Criterion::Favorites,
            title: SuggestionTitle::Favorites,
            photos: favourites,
            bonus: false,
            whole: false,
        });
    }

    let mut albums = BTreeMap::<Arc<str>, Vec<_>>::new();
    for &photo in photos.iter().rev() {
        let Some(name) = photo.bucket.as_ref().filter(|name| allowed_album(name)) else {
            continue;
        };
        let album = albums.entry(name.clone()).or_default();
        if album.len() < params.max_select {
            album.push(photo);
        }
    }
    for (name, mut photos) in albums {
        if photos.len() >= params.album_min {
            photos.reverse();
            groups.push(Group {
                criterion: Criterion::Album,
                title: SuggestionTitle::Album { name },
                photos,
                bonus: false,
                whole: false,
            });
        }
    }
    groups
}

fn allowed_album(name: &str) -> bool {
    !name.trim().is_empty()
        && !["Camera", "DCIM", "Screenshots", "Screenshot"]
            .iter()
            .any(|excluded| name.trim().eq_ignore_ascii_case(excluded))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suggest::fixtures::{PhotoBuilder, fixed_today};
    use crate::suggest::{Suggestion, suggest};

    fn only(photos: &[PhotoInfo], criterion: Criterion) -> Vec<Suggestion> {
        let params = SuggestParams {
            hidden: Criterion::ALL
                .into_iter()
                .filter(|c| *c != criterion)
                .collect(),
            ..SuggestParams::default()
        };
        suggest(photos, fixed_today(), &params)
    }

    #[test]
    fn favorites_takes_the_newest() {
        let photos: Vec<_> = (0..12)
            .map(|i| {
                PhotoBuilder::new(u64::from(i))
                    .local_time(2026, 12, 10, 12, i, 0)
                    .favorite()
                    .build()
            })
            .collect();
        let suggestions = only(&photos, Criterion::Favorites);
        // Only the nine newest are candidates; the endpoints are always kept, the size varies.
        let selected = suggestions
            .first()
            .map(|s| s.photos.clone())
            .unwrap_or_default();
        assert!((3..=9).contains(&selected.len()));
        assert_eq!(selected.first(), Some(&3));
        assert_eq!(selected.last(), Some(&11));
    }

    #[test]
    fn favorites_needs_four() {
        let photos: Vec<_> = (0..12)
            .map(|i| {
                let builder = PhotoBuilder::new(u64::from(i)).local_time(2026, 12, 10, 12, i, 0);
                if i < 3 {
                    builder.favorite().build()
                } else {
                    builder.build()
                }
            })
            .collect();
        assert!(only(&photos, Criterion::Favorites).is_empty());
        assert!(only(&[], Criterion::Favorites).is_empty());
    }

    #[test]
    fn album_per_bucket_except_camera() {
        let photos: Vec<_> = (0..30)
            .map(|i| {
                let builder = PhotoBuilder::new(u64::from(i)).local_time(2026, 12, 10, 12, i, 0);
                match i / 5 {
                    0 => builder.bucket("WhatsApp Images").build(),
                    1 => builder.bucket("Other").build(),
                    2 => builder.bucket("dcim").build(),
                    3 => builder.bucket("Camera").build(),
                    4 => builder.bucket("Screenshot").build(),
                    _ => builder.build(),
                }
            })
            .collect();
        let result = only(&photos, Criterion::Album);
        assert_eq!(result.len(), 2);
        assert!(result.iter().any(|s| matches!(&s.title, SuggestionTitle::Album { name } if name.as_ref() == "WhatsApp Images")));
        assert!(result.iter().any(
            |s| matches!(&s.title, SuggestionTitle::Album { name } if name.as_ref() == "Other")
        ));
    }

    #[test]
    fn album_needs_four() {
        let photos: Vec<_> = (0..3)
            .map(|i| {
                PhotoBuilder::new(u64::from(i))
                    .local_time(2026, 12, 10, 12, i, 0)
                    .bucket("Other")
                    .build()
            })
            .collect();
        assert!(only(&photos, Criterion::Album).is_empty());
    }
}
