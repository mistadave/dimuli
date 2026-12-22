use std::time::{Duration, Instant};

use collage_core::suggest::{Criterion, Suggestion};

use super::super::tests::{
    analyze_photo, give_thumbnails, loaded_at, paths, preview_ok, readable_gallery,
    retained_editor, suggestion, suggestion_state,
};
use super::super::{AppState, BackOutcome, Busy, Screen};
use super::PreviewOrigin;
use crate::gallery::GalleryCommand;
use crate::large_preview::{LargeCommand, run_large};
use crate::platform::{AccessFacts, LargePixels};
use crate::settings::CONSENT_TEXT_VERSION;

fn cards() -> Vec<Suggestion> {
    vec![
        suggestion(Criterion::Event, &[1, 2], 30),
        suggestion(Criterion::Event, &[3, 4], 20),
        suggestion(Criterion::Event, &[5, 6], 10),
    ]
}

fn key(state: &AppState, ids: &[u64]) -> i32 {
    state.gallery.card_keys.key(ids).unwrap()
}

fn current(state: &AppState) -> Vec<u64> {
    state
        .viewer
        .as_ref()
        .and_then(|viewer| viewer.current())
        .map(|item| item.photos.clone())
        .unwrap_or_default()
}

/// The criterion screen with the preview open on the middle card.
fn viewing() -> AppState {
    let mut state = suggestion_state(cards(), vec![0, 1, 2]);
    state.screen = Screen::CatalogCriterion(Criterion::Event);
    let middle = key(&state, &[3, 4]);
    assert!(state.view_suggestion(middle));
    state.gallery.scanning = false;
    state
}

fn finish_open(state: &mut AppState, count: usize) {
    let request = state.begin_loading(paths(count)).unwrap();
    let results = (0..count)
        .map(|i| Ok(loaded_at(&format!("img-{i}"), 10, 10)))
        .collect();
    state.finish_loading(request, results, 0);
}

fn pixels() -> LargePixels {
    LargePixels {
        width: 4,
        height: 4,
        rgba: vec![9; 64],
    }
}

fn load_of(commands: &[LargeCommand]) -> Option<(u64, Vec<u64>)> {
    commands.iter().find_map(|command| match command {
        LargeCommand::Load { token, ids, .. } => Some((*token, ids.clone())),
        LargeCommand::Cancel => None,
    })
}

/// Answers the load with every photo and composes it.
fn complete(state: &mut AppState, commands: &[LargeCommand]) -> Vec<u64> {
    let (token, ids) = load_of(commands).unwrap();
    let mut job = None;
    for id in &ids {
        job = state.large_image(token, *id, Some(pixels()));
    }
    state.finish_large(run_large(job.unwrap()));
    ids
}

#[test]
fn card_tap_opens_the_preview_with_the_list_of_its_screen() {
    let state = viewing();
    assert_eq!(state.screen, Screen::Preview);
    let viewer = state.viewer.as_ref().unwrap();
    assert_eq!(viewer.origin, PreviewOrigin::Criterion(Criterion::Event));
    assert_eq!((viewer.index, viewer.items.len()), (1, 3));
    assert!(state.busy.is_none() && !state.confirm_new_collage);

    let mut state = suggestion_state(cards(), vec![2, 0]);
    let first = key(&state, &[1, 2]);
    assert!(state.view_suggestion(first));
    let viewer = state.viewer.as_ref().unwrap();
    assert_eq!(viewer.origin, PreviewOrigin::Start);
    assert_eq!((viewer.index, viewer.items.len()), (1, 2));
}

#[test]
fn preview_is_refused_elsewhere_while_busy_and_for_unknown_cards() {
    let mut state = suggestion_state(cards(), vec![0]);
    assert!(!state.view_suggestion(-1));
    let first = key(&state, &[1, 2]);
    state.busy = Some(Busy::Picking);
    assert!(!state.view_suggestion(first));
    state.busy = None;
    state.screen = Screen::Settings;
    assert!(!state.view_suggestion(first));
    state.screen = Screen::Start;
    state.gallery.photos.remove(&2);
    assert!(!state.view_suggestion(first));
    assert!(state.viewer.is_none());
}

#[test]
fn a_card_that_left_every_list_still_opens_alone() {
    let mut state = suggestion_state(cards(), vec![0, 1]);
    let first = key(&state, &[1, 2]);
    state.gallery.start_cards.remove(0);
    assert!(state.view_suggestion(first));
    assert_eq!(current(&state), [1, 2]);
    assert_eq!(state.viewer.as_ref().unwrap().items.len(), 1);
}

#[test]
fn paging_stops_at_both_ends() {
    let mut state = viewing();
    state.preview_step(1);
    assert_eq!(current(&state), [5, 6]);
    state.preview_step(1);
    assert_eq!(current(&state), [5, 6]);
    state.preview_step(i32::MIN);
    assert_eq!(current(&state), [1, 2]);
    state.preview_step(-1);
    assert_eq!(current(&state), [1, 2]);
    state.preview_step(i32::MAX);
    assert_eq!(current(&state), [5, 6]);
}

/// A finger that moved by `(dx, dy)` within `ms` over a 400 px picture.
fn swipe(state: &mut AppState, dx: f32, dy: f32, ms: u64) {
    let start = Instant::now();
    state.preview_pressed(start);
    state.preview_released(dx, dy, 400.0, start + Duration::from_millis(ms));
}

fn turns(state: &AppState) -> i32 {
    state.viewer.as_ref().map_or(0, |viewer| viewer.turns)
}

#[test]
fn only_a_far_or_quick_horizontal_swipe_pages() {
    let mut state = viewing();
    for (dx, dy, ms) in [
        (0.0, 0.0, 10),
        // A tap-sized flick, a slow short drag, a diagonal and a vertical movement.
        (-20.0, 0.0, 10),
        (-100.0, 0.0, 1000),
        (-200.0, 150.0, 100),
        (0.0, -200.0, 100),
        (f32::NAN, 0.0, 100),
        (f32::INFINITY, 0.0, 100),
    ] {
        swipe(&mut state, dx, dy, ms);
        assert_eq!(current(&state), [3, 4], "{dx} {dy} {ms}");
    }
    assert_eq!(turns(&state), 0);
    // Quick.
    swipe(&mut state, -60.0, 10.0, 100);
    assert_eq!((current(&state), turns(&state)), (vec![5, 6], 1));
    // Slow but far.
    swipe(&mut state, 150.0, -10.0, 2000);
    assert_eq!((current(&state), turns(&state)), (vec![3, 4], 0));
}

#[test]
fn a_release_without_a_press_or_at_an_end_pages_nothing() {
    let mut state = viewing();
    state.preview_released(-300.0, 0.0, 400.0, Instant::now());
    assert_eq!(current(&state), [3, 4]);
    swipe(&mut state, -300.0, 0.0, 100);
    swipe(&mut state, -300.0, 0.0, 100);
    assert_eq!((current(&state), turns(&state)), (vec![5, 6], 1));
}

#[test]
fn the_order_stays_while_a_scan_delivers_new_suggestions() {
    let mut state = viewing();
    let newer = suggestion(Criterion::Event, &[7, 8], 99);
    state.gallery.photos.insert(7, analyze_photo(7));
    state.gallery.photos.insert(8, analyze_photo(8));
    state.gallery.suggestions = vec![newer];
    state.gallery.refresh_card_keys();
    state.validate_viewer();
    assert_eq!(state.viewer.as_ref().unwrap().items.len(), 3);
    assert_eq!(current(&state), [3, 4]);
}

#[test]
fn back_returns_to_the_origin_and_remembers_the_last_viewed() {
    let mut state = viewing();
    state.preview_step(1);
    assert_eq!(state.request_back(), BackOutcome::Handled);
    assert_eq!(state.screen, Screen::CatalogCriterion(Criterion::Event));
    assert!(state.viewer.is_none());
    assert_eq!(state.last_viewed, Some(vec![5, 6]));

    let mut state = suggestion_state(cards(), vec![0]);
    let first = key(&state, &[1, 2]);
    assert!(state.view_suggestion(first));
    assert_eq!(state.request_back(), BackOutcome::Handled);
    assert_eq!(state.screen, Screen::Start);
}

#[test]
fn vanished_photos_drop_their_entries_and_close_the_shown_one() {
    let mut state = viewing();
    state.gallery.photos.remove(&1);
    state.validate_viewer();
    let viewer = state.viewer.as_ref().unwrap();
    assert_eq!((viewer.index, viewer.items.len()), (0, 2));
    assert_eq!(current(&state), [3, 4]);

    state.gallery.photos.remove(&4);
    state.validate_viewer();
    assert!(state.viewer.is_none());
    assert_eq!(state.screen, Screen::CatalogCriterion(Criterion::Event));
}

#[test]
fn lost_access_or_suggestions_off_close_the_preview_and_its_question() {
    for disable in [true, false] {
        let mut state = viewing();
        if disable {
            state.set_suggestions_enabled(false);
        } else {
            state.gallery_access_changed(AccessFacts::default());
        }
        state.validate_viewer();
        assert!(state.viewer.is_none() && !state.confirm_new_collage);
        assert_ne!(state.screen, Screen::Preview);
    }
}

#[test]
fn editing_opens_the_photos_and_the_preview_stays_until_they_are_loaded() {
    let mut state = viewing();
    assert_eq!(
        state.edit_preview(),
        [GalleryCommand::OpenPhotos { ids: vec![3, 4] }]
    );
    assert_eq!(state.screen, Screen::Preview);
    assert_eq!(state.busy, Some(Busy::Picking));
    // Neither a second tap, paging nor back gets in while the photos open.
    assert!(state.edit_preview().is_empty());
    state.preview_step(1);
    assert_eq!(current(&state), [3, 4]);
    assert_eq!(state.request_back(), BackOutcome::Handled);
    assert_eq!(state.screen, Screen::Preview);
    state.pick_copying();
    finish_open(&mut state, 2);
    assert_eq!(state.screen, Screen::Editor);
}

#[test]
fn a_failed_open_keeps_the_preview_with_a_message() {
    let mut state = viewing();
    state.edit_preview();
    state.pick_failed("nope");
    assert_eq!(state.screen, Screen::Preview);
    assert!(state.busy.is_none() && state.message.is_some());

    state.edit_preview();
    let request = state.begin_loading(paths(1)).unwrap();
    state.finish_loading(request, vec![Err(collage_core::CoreError::NoImages)], 0);
    assert_eq!(state.screen, Screen::Preview);
    assert!(state.collage.is_none() && state.message.is_some() && state.busy.is_none());
}

#[test]
fn back_from_the_editor_leads_to_the_preview_and_then_to_the_list() {
    let mut state = viewing();
    state.edit_preview();
    finish_open(&mut state, 2);
    assert_eq!(state.request_back(), BackOutcome::Handled);
    assert_eq!(state.screen, Screen::Preview);
    assert!(state.collage.is_some());
    // The same suggestion continues without asking.
    assert!(state.edit_preview().is_empty());
    assert_eq!(state.screen, Screen::Editor);
    assert!(!state.confirm_new_collage);
    state.request_back();
    state.request_back();
    assert_eq!(state.screen, Screen::CatalogCriterion(Criterion::Event));
    // Still the same after a visit to the list.
    let same = key(&state, &[3, 4]);
    assert!(state.view_suggestion(same));
    assert!(state.edit_preview().is_empty());
    assert_eq!(state.screen, Screen::Editor);
}

#[test]
fn another_suggestion_asks_before_discarding_and_cancel_stays() {
    let mut state = viewing();
    state.edit_preview();
    finish_open(&mut state, 2);
    state.request_back();
    state.preview_step(1);
    assert!(state.edit_preview().is_empty());
    assert!(state.confirm_new_collage);
    assert_eq!(state.request_back(), BackOutcome::Handled);
    assert_eq!(state.screen, Screen::Preview);
    assert!(!state.confirm_new_collage && state.collage.is_some());

    state.edit_preview();
    assert_eq!(
        state.confirm_new_collage(),
        [GalleryCommand::OpenPhotos { ids: vec![5, 6] }]
    );
    assert_eq!(state.screen, Screen::Preview);
    assert!(state.collage.is_none());
}

#[test]
fn a_changed_selection_is_no_longer_the_same_collage() {
    let mut state = viewing();
    state.edit_preview();
    finish_open(&mut state, 2);
    state.request_back();
    state.request_back();
    state.request_back();
    state.request_back();
    assert_eq!(state.screen, Screen::Start);
    state.remove_image(0);
    let card = key(&state, &[3, 4]);
    assert!(state.view_suggestion(card));
    assert!(state.edit_preview().is_empty());
    assert!(state.confirm_new_collage);
}

#[test]
fn a_picked_collage_goes_back_to_the_start_as_before() {
    let mut state = retained_editor();
    assert_eq!(state.request_back(), BackOutcome::Handled);
    assert_eq!(state.screen, Screen::Start);
}

#[test]
fn a_late_pick_result_does_not_replace_the_preview() {
    let mut state = viewing();
    assert!(state.begin_loading(paths(2)).is_none());
    assert_eq!(state.screen, Screen::Preview);
}

#[test]
fn the_shown_suggestion_is_rendered_first_and_then_its_neighbours() {
    let mut state = viewing();
    state.gallery.scanning = false;
    let mut order = Vec::new();
    loop {
        let commands = state.plan_large();
        if commands.is_empty() {
            break;
        }
        order.push(complete(&mut state, &commands));
    }
    assert_eq!(order, [vec![3, 4], vec![5, 6], vec![1, 2]]);
    assert_eq!(state.large.done.len(), 3);
    // Paging keeps at most the new neighbourhood.
    state.preview_step(1);
    state.plan_large();
    assert_eq!(state.large.done.len(), 2);
}

#[test]
fn a_running_scan_loads_only_the_shown_suggestion() {
    let mut state = viewing();
    state.gallery.scanning = true;
    let commands = state.plan_large();
    complete(&mut state, &commands);
    assert!(state.plan_large().is_empty());
    assert_eq!(state.large.done.len(), 1);
}

#[test]
fn paging_away_replaces_the_load_and_drops_its_late_answers() {
    let mut state = viewing();
    let (old, _) = load_of(&state.plan_large()).unwrap();
    state.preview_step(1);
    let (new, ids) = load_of(&state.plan_large()).unwrap();
    assert_eq!(ids, [5, 6]);
    assert_ne!(old, new);
    assert!(state.large_image(old, 3, Some(pixels())).is_none());
    assert!(state.large_image(new, 3, Some(pixels())).is_none());
}

#[test]
fn leaving_cancels_the_load_and_frees_the_images() {
    let mut state = viewing();
    let commands = state.plan_large();
    complete(&mut state, &commands);
    state.plan_large();
    state.request_back();
    assert_eq!(state.plan_large(), [LargeCommand::Cancel]);
    assert!(state.large.done.is_empty() && state.large.load.is_none());
    assert!(state.plan_large().is_empty());
}

#[test]
fn an_unreadable_photo_is_not_retried_and_the_next_one_follows() {
    let mut state = viewing();
    let (token, _) = load_of(&state.plan_large()).unwrap();
    assert!(state.large_image(token, 3, None).is_none());
    let (_, ids) = load_of(&state.plan_large()).unwrap();
    assert_eq!(ids, [5, 6]);
}

#[test]
fn coming_back_to_the_app_requests_the_load_again() {
    let mut state = viewing();
    state.settings.gallery.photos_consent_version = CONSENT_TEXT_VERSION;
    let (old, _) = load_of(&state.plan_large()).unwrap();
    state.gallery_access_changed(readable_gallery(false));
    let (new, ids) = load_of(&state.plan_large()).unwrap();
    assert_eq!(ids, [3, 4]);
    assert_ne!(old, new);
}

#[test]
fn small_previews_of_the_shown_neighbourhood_come_first() {
    let mut state = viewing();
    give_thumbnails(&mut state, 1..=6);
    state.preview_step(1);
    let job = state.begin_preview().0.unwrap();
    assert_eq!(job.ids, [5, 6]);
    state.finish_preview(preview_ok(&state, &[5, 6]));
    assert_eq!(state.begin_preview().0.map(|job| job.ids), Some(vec![3, 4]));
}
