//! The view model of the large preview.

use crate::state::{AppState, Screen};
use crate::texts;
use crate::ui::Backend;

/// What the preview screen shows; empty outside it.
#[derive(Debug, Default, PartialEq)]
pub(super) struct PreviewView {
    pub(super) title: String,
    pub(super) count: String,
    pub(super) position: String,
    /// The sharp image once it is rendered, else the mini preview of the card.
    pub(super) image: Option<slint::Image>,
    /// The neighbours, shown beside it while it is dragged.
    pub(super) previous_image: Option<slint::Image>,
    pub(super) next_image: Option<slint::Image>,
    pub(super) turns: i32,
    pub(super) has_previous: bool,
    pub(super) has_next: bool,
    /// Row-major index of the card shown last in the criterion grid, -1 for none.
    pub(super) focus: i32,
}

pub(super) fn preview_view(state: &AppState) -> PreviewView {
    let mut view = PreviewView {
        focus: focus(state),
        ..PreviewView::default()
    };
    let Some(viewer) = &state.viewer else {
        return view;
    };
    if state.screen != Screen::Preview {
        return view;
    }
    let Some(item) = viewer.current() else {
        return view;
    };
    let number = viewer.index.saturating_add(1);
    view.title = item
        .title
        .as_ref()
        .map(texts::suggestion_title)
        .unwrap_or_default();
    view.count = texts::photo_count(item.photos.len());
    view.position = texts::preview_position(number, viewer.items.len());
    view.image = picture(state, &item.photos);
    view.previous_image = viewer
        .index
        .checked_sub(1)
        .and_then(|index| viewer.items.get(index))
        .and_then(|item| picture(state, &item.photos));
    view.next_image = viewer
        .items
        .get(number)
        .and_then(|item| picture(state, &item.photos));
    view.turns = viewer.turns;
    view.has_previous = viewer.index > 0;
    view.has_next = number < viewer.items.len();
    view
}

/// The sharp image if it is rendered, else the mini preview.
fn picture(state: &AppState, ids: &[u64]) -> Option<slint::Image> {
    state.large.image(ids).cloned().or_else(|| {
        state
            .gallery
            .preview(ids)
            .map(|buffer| slint::Image::from_rgba8(buffer.clone()))
    })
}

fn focus(state: &AppState) -> i32 {
    let (Screen::CatalogCriterion(criterion), Some(ids)) = (state.screen, &state.last_viewed)
    else {
        return -1;
    };
    super::criterion_rows(&state.gallery, criterion)
        .into_iter()
        .filter_map(|index| state.gallery.suggestions.get(index))
        .position(|item| &item.photos == ids)
        .and_then(|index| i32::try_from(index).ok())
        .unwrap_or(-1)
}

pub(super) fn apply(backend: &Backend<'_>, view: PreviewView) {
    backend.set_preview_title(view.title.into());
    backend.set_preview_count(view.count.into());
    backend.set_preview_position(view.position.into());
    backend.set_preview_ready(view.image.is_some());
    backend.set_preview_image(view.image.unwrap_or_default());
    backend.set_preview_previous_image(view.previous_image.unwrap_or_default());
    backend.set_preview_next_image(view.next_image.unwrap_or_default());
    backend.set_preview_turns(view.turns);
    backend.set_preview_has_previous(view.has_previous);
    backend.set_preview_has_next(view.has_next);
    backend.set_criterion_focus(view.focus);
}

#[cfg(test)]
mod tests {
    use collage_core::suggest::Criterion;
    use slint::SharedPixelBuffer;

    use super::*;
    use crate::gallery::GalleryAccess;
    use crate::state::Viewer;

    fn state() -> AppState {
        let mut state = AppState::new();
        state.settings.gallery.suggestions = true;
        state.gallery.access = GalleryAccess::Granted;
        state.gallery.suggestions = [(&[1, 2][..], 20), (&[3, 4, 5][..], 10)]
            .into_iter()
            .map(|(photos, newest)| collage_core::suggest::Suggestion {
                criterion: Criterion::Event,
                title: collage_core::suggest::SuggestionTitle::Day(collage_core::suggest::Date {
                    year: 2026,
                    month: 12,
                    day: 15,
                }),
                photos: photos.to_vec(),
                group_size: photos.len(),
                score: 1.0,
                newest_utc_ms: newest,
            })
            .collect();
        state
    }

    fn viewing(index: usize) -> AppState {
        let mut state = state();
        let items = state
            .gallery
            .suggestions
            .iter()
            .map(|item| crate::state::PreviewItem {
                photos: item.photos.clone(),
                title: Some(item.title.clone()),
            })
            .collect();
        state.viewer = Some(Viewer {
            origin: crate::state::PreviewOrigin::Criterion(Criterion::Event),
            items,
            index,
            turns: 0,
        });
        state.screen = Screen::Preview;
        state
    }

    #[test]
    fn position_and_arrows_follow_the_list() {
        let view = preview_view(&viewing(0));
        assert_eq!(view.position, "1 von 2");
        assert_eq!(view.count, "2 Bilder");
        assert!(!view.title.is_empty());
        assert!(!view.has_previous && view.has_next);
        let view = preview_view(&viewing(1));
        assert_eq!(view.position, "2 von 2");
        assert!(view.has_previous && !view.has_next);
    }

    #[test]
    fn the_small_preview_stands_in_until_the_sharp_one_is_there() {
        let mut state = viewing(0);
        assert!(preview_view(&state).image.is_none());
        state
            .gallery
            .previews
            .insert(vec![1, 2], SharedPixelBuffer::new(2, 2));
        let small = preview_view(&state).image;
        assert_eq!(small.map(|image| image.size().width), Some(2));
        let sharp = slint::Image::from_rgb8(SharedPixelBuffer::new(8, 8));
        state.large.done.push((vec![1, 2], sharp.clone()));
        assert_eq!(preview_view(&state).image, Some(sharp));
    }

    #[test]
    fn the_neighbours_are_there_to_drag_in() {
        let mut state = viewing(0);
        state
            .gallery
            .previews
            .insert(vec![3, 4, 5], SharedPixelBuffer::new(4, 4));
        let view = preview_view(&state);
        assert!(view.previous_image.is_none());
        assert_eq!(view.next_image.map(|image| image.size().width), Some(4));
        state.preview_step(1);
        let view = preview_view(&state);
        assert_eq!(view.turns, 1);
        assert!(view.next_image.is_none() && view.previous_image.is_none());
        assert!(view.image.is_some());
    }

    #[test]
    fn the_grid_gets_the_index_of_the_last_viewed_card() {
        let mut state = state();
        state.screen = Screen::CatalogCriterion(Criterion::Event);
        assert_eq!(preview_view(&state).focus, -1);
        state.last_viewed = Some(vec![3, 4, 5]);
        assert_eq!(preview_view(&state).focus, 1);
        state.last_viewed = Some(vec![9]);
        assert_eq!(preview_view(&state).focus, -1);
    }
}
