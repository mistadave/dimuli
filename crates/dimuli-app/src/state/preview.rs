//! The large preview of a gallery suggestion (D-30): the paged list, the way into the editor and back, and
//! the planning of its sharp images.

use std::time::Instant;

use collage_core::suggest::{Criterion, SuggestionTitle};

use super::{AppState, Busy, Screen};
use crate::gallery::{GalleryAccess, GalleryCommand};
use crate::large_preview::{
    LargeCommand, LargeJob, LargeLoad, LargeResult, LargeStep, source_edge,
};
use crate::platform::LargePixels;
use crate::view;

/// A slow drag pages once it has moved this share of the picture's width.
const SWIPE_SHARE: f32 = 0.35;
/// A quick flick pages from this movement in pixels on, if it is at least this fast (pixels per millisecond).
const FLICK_MIN_PX: f32 = 24.0;
const FLICK_SPEED: f32 = 0.4;

/// While a scan runs, suggestions with more photos than this get no sharp version: the scan's memory peak
/// leaves little room. The engine makes at most this many today.
const SCAN_MAX_SHARP_PHOTOS: usize = 9;

/// The list the preview was opened from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewOrigin {
    Start,
    Criterion(Criterion),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PreviewItem {
    pub(crate) photos: Vec<u64>,
    /// `None` only for a card that left every list while it was being tapped.
    pub(crate) title: Option<SuggestionTitle>,
}

/// The open preview. Its list is copied when it opens, so a running scan cannot reorder it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Viewer {
    pub(crate) origin: PreviewOrigin,
    pub(crate) items: Vec<PreviewItem>,
    pub(crate) index: usize,
    /// Counts the paged steps (+1 next, -1 previous), so the UI can tell paging from other index changes.
    pub(crate) turns: i32,
}

impl Viewer {
    pub(crate) fn current(&self) -> Option<&PreviewItem> {
        self.items.get(self.index)
    }

    /// The shown suggestion first, then the next and the previous one.
    pub(crate) fn around(&self) -> Vec<&[u64]> {
        [
            Some(self.index),
            self.index.checked_add(1),
            self.index.checked_sub(1),
        ]
        .into_iter()
        .flatten()
        .filter_map(|index| self.items.get(index))
        .map(|item| item.photos.as_slice())
        .collect()
    }
}

impl AppState {
    fn suggestions_usable(&self) -> bool {
        self.settings.gallery.suggestions && self.gallery.access.readable()
    }

    fn photos_known(&self, ids: &[u64]) -> bool {
        !ids.is_empty() && ids.iter().all(|id| self.gallery.photos.contains_key(id))
    }

    /// The tapped card `key` opens large, with the other suggestions of its list to page through. `false`
    /// (nothing changed) behind a dialog, while busy, outside the start and criterion screens or for an
    /// unknown key.
    pub(crate) fn view_suggestion(&mut self, key: i32) -> bool {
        let origin = match self.screen {
            Screen::Start => PreviewOrigin::Start,
            Screen::CatalogCriterion(criterion) => PreviewOrigin::Criterion(criterion),
            _ => return false,
        };
        if !self.gallery_can_navigate() || !self.suggestions_usable() {
            return false;
        }
        let Some(ids) = self
            .gallery
            .card_keys
            .photos(key)
            .filter(|ids| self.photos_known(ids))
            .map(<[u64]>::to_vec)
        else {
            return false;
        };
        let mut items = self.preview_list(origin);
        let index = match items.iter().position(|item| item.photos == ids) {
            Some(index) => index,
            None => {
                let title = self
                    .gallery
                    .suggestions
                    .iter()
                    .chain(&self.gallery.start_cards)
                    .find(|item| item.photos == ids)
                    .map(|item| item.title.clone());
                items = vec![PreviewItem { photos: ids, title }];
                0
            }
        };
        self.viewer = Some(Viewer {
            origin,
            items,
            index,
            turns: 0,
        });
        self.screen = Screen::Preview;
        self.message = None;
        true
    }

    fn preview_list(&self, origin: PreviewOrigin) -> Vec<PreviewItem> {
        let gallery = &self.gallery;
        let shown: Vec<_> = match origin {
            PreviewOrigin::Start => gallery.start_cards.iter().collect(),
            PreviewOrigin::Criterion(criterion) => view::criterion_rows(gallery, criterion)
                .into_iter()
                .filter_map(|index| gallery.suggestions.get(index))
                .collect(),
        };
        shown
            .into_iter()
            .filter(|item| self.photos_known(&item.photos))
            .map(|item| PreviewItem {
                photos: item.photos.clone(),
                title: Some(item.title.clone()),
            })
            .collect()
    }

    /// Pages by `delta` suggestions; the ends do not wrap around.
    pub(crate) fn preview_step(&mut self, delta: i32) {
        if self.screen != Screen::Preview || !self.gallery_can_navigate() {
            return;
        }
        let Some(viewer) = &mut self.viewer else {
            return;
        };
        let last = viewer.items.len().saturating_sub(1);
        let step = usize::try_from(delta.unsigned_abs()).unwrap_or(usize::MAX);
        let index = if delta < 0 {
            viewer.index.saturating_sub(step)
        } else {
            viewer.index.saturating_add(step).min(last)
        };
        if index != viewer.index {
            viewer.turns = viewer
                .turns
                .wrapping_add(if index > viewer.index { 1 } else { -1 });
            viewer.index = index;
            self.message = None;
        }
    }

    /// A finger touched the collage.
    pub(crate) fn preview_pressed(&mut self, now: Instant) {
        self.swipe_started = Some(now);
    }

    /// The finger left after moving by `(dx, dy)` pixels over a picture `width` pixels wide. A clearly
    /// horizontal movement that is far or quick enough pages (to the left shows the next one).
    pub(crate) fn preview_released(&mut self, dx: f32, dy: f32, width: f32, now: Instant) {
        let Some(started) = self.swipe_started.take() else {
            return;
        };
        if !(dx.is_finite() && dy.is_finite() && width.is_finite()) || dx.abs() <= 1.5 * dy.abs() {
            return;
        }
        let milliseconds = now.saturating_duration_since(started).as_secs_f32() * 1000.0;
        let far = width > 0.0 && dx.abs() >= SWIPE_SHARE * width;
        let quick = dx.abs() >= FLICK_MIN_PX && dx.abs() >= FLICK_SPEED * milliseconds;
        if far || quick {
            self.preview_step(if dx < 0.0 { 1 } else { -1 });
        }
    }

    /// "Als Collage bearbeiten". The collage already made from this suggestion continues as it is; another
    /// retained collage is only discarded after the "new collage?" confirmation.
    pub(crate) fn edit_preview(&mut self) -> Vec<GalleryCommand> {
        if self.screen != Screen::Preview
            || !self.gallery_can_navigate()
            || !self.suggestions_usable()
        {
            return Vec::new();
        }
        let Some(ids) = self
            .viewer
            .as_ref()
            .and_then(Viewer::current)
            .map(|item| item.photos.clone())
        else {
            return Vec::new();
        };
        // Continuing needs no gallery photo, so it also works while a scan has not listed them yet.
        if self.collage.is_some() && self.collage_source.as_ref() == Some(&ids) {
            self.screen = Screen::Editor;
            self.message = None;
            return Vec::new();
        }
        if !self.photos_known(&ids) {
            return Vec::new();
        }
        if self.collage.is_some() {
            self.pending_open = Some(ids);
            self.confirm_new_collage = true;
            return Vec::new();
        }
        self.start_open(ids)
    }

    /// Back to the list the preview was opened from.
    pub(crate) fn close_viewer(&mut self) {
        let Some(viewer) = self.viewer.take() else {
            return;
        };
        self.last_viewed = viewer.current().map(|item| item.photos.clone());
        if self.screen == Screen::Preview {
            self.screen = match viewer.origin {
                PreviewOrigin::Start => Screen::Start,
                PreviewOrigin::Criterion(criterion) => Screen::CatalogCriterion(criterion),
            };
            if self.pending_open.is_some() {
                self.cancel_new_collage();
            }
        }
    }

    /// Drops suggestions whose photos are gone from the fixed list; if the shown one is among them, or
    /// suggestions are off or unreadable, the preview closes. Waits while a photo open is running, so its
    /// answer finds the preview, and while a new scan of a partial selection has not finished: it starts from
    /// an empty list on every return to the app.
    pub(crate) fn validate_viewer(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let Some(viewer) = &self.viewer else {
            return;
        };
        let current_valid = viewer
            .current()
            .is_some_and(|item| self.photos_known(&item.photos));
        if self.suggestions_usable()
            && self.gallery.access == GalleryAccess::Partial
            && !self.gallery.scan_complete
        {
            return;
        }
        if !self.suggestions_usable() || !current_valid {
            self.close_viewer();
            return;
        }
        let keep: Vec<bool> = viewer
            .items
            .iter()
            .map(|item| self.photos_known(&item.photos))
            .collect();
        if keep.iter().all(|keep| *keep) {
            return;
        }
        let photos = &self.gallery.photos;
        self.large
            .done
            .retain(|(ids, _)| ids.iter().all(|id| photos.contains_key(id)));
        if let Some(viewer) = &mut self.viewer {
            viewer.index = keep.iter().take(viewer.index).filter(|keep| **keep).count();
            let mut flags = keep.into_iter();
            viewer.items.retain(|_| flags.next().unwrap_or(false));
        }
    }

    /// What the platform has to do for the sharp images now: the shown suggestion first, then (not during a
    /// scan, to keep its memory peak) the neighbours, one at a time.
    pub(crate) fn plan_large(&mut self) -> Vec<LargeCommand> {
        let cancel = |was_loading: bool| {
            if was_loading {
                vec![LargeCommand::Cancel]
            } else {
                Vec::new()
            }
        };
        let viewer = match &self.viewer {
            Some(viewer) if self.screen == Screen::Preview && self.suggestions_usable() => viewer,
            _ => return cancel(self.large.release()),
        };
        let stamp = (self.settings.aspect, self.settings.style());
        let mut targets: Vec<Vec<u64>> = viewer.around().into_iter().map(<[u64]>::to_vec).collect();
        // While an open runs, only the shown image stays.
        if self.busy.is_some() || self.gallery.scanning {
            targets.truncate(1);
        }
        let mut was_loading = false;
        if self.large.stamp != Some(stamp) {
            was_loading = self.large.release();
            self.large.stamp = Some(stamp);
        }
        self.large.done.retain(|(ids, _)| targets.contains(ids));
        let current_missing = targets
            .first()
            .is_some_and(|ids| !self.large.has_or_failed(ids));
        if let Some(load) = &self.large.load {
            let wanted = targets.contains(&load.ids)
                && !(current_missing && targets.first() != Some(&load.ids));
            if wanted && self.busy.is_none() {
                return Vec::new();
            }
            self.large.load = None;
            was_loading = true;
        }
        if self.busy.is_none()
            && !self.large.composing
            && let Some(ids) = targets.into_iter().find(|ids| {
                !self.large.has_or_failed(ids)
                    && self.photos_known(ids)
                    && !(self.gallery.scanning && ids.len() > SCAN_MAX_SHARP_PHOTOS)
            })
        {
            self.large.last_token = self.large.last_token.wrapping_add(1);
            let token = self.large.last_token;
            let edge = source_edge(ids.len());
            self.large.load = Some(LargeLoad {
                token,
                ids: ids.clone(),
                images: Default::default(),
            });
            return vec![LargeCommand::Load { token, ids, edge }];
        }
        cancel(was_loading)
    }

    /// One photo of the running load arrived (`None`: it cannot be read). Returns the compose job once all
    /// are there; answers of replaced loads are dropped.
    pub(crate) fn large_image(
        &mut self,
        token: u64,
        id: u64,
        pixels: Option<LargePixels>,
    ) -> LargeStep {
        let Some(load) = self
            .large
            .load
            .as_mut()
            .filter(|load| load.token == token && load.ids.contains(&id))
        else {
            return LargeStep::Wait;
        };
        let Some(pixels) = pixels else {
            let ids = load.ids.clone();
            self.large.load = None;
            self.large.failed.insert(ids);
            return LargeStep::Abort;
        };
        load.images.insert(id, pixels);
        if !load.ids.iter().all(|id| load.images.contains_key(id)) {
            return LargeStep::Wait;
        }
        let (Some(load), Some((aspect, style))) = (self.large.load.take(), self.large.stamp) else {
            return LargeStep::Wait;
        };
        self.large.composing = true;
        LargeStep::Compose(LargeJob {
            ids: load.ids,
            images: load.images,
            aspect,
            style,
        })
    }

    /// Keeps the composed image if its suggestion is still next to the shown one.
    pub(crate) fn finish_large(&mut self, result: LargeResult) {
        self.large.composing = false;
        let wanted = self.screen == Screen::Preview
            && self.large.stamp == Some(result.stamp)
            && self
                .viewer
                .as_ref()
                .is_some_and(|viewer| viewer.around().contains(&result.ids.as_slice()));
        if !wanted {
            return;
        }
        match result.pixels {
            Ok(pixels) => self
                .large
                .done
                .push((result.ids, slint::Image::from_rgb8(pixels))),
            Err(_) => {
                log::error!("large preview failed");
                self.large.failed.insert(result.ids);
            }
        }
    }

    pub(crate) fn large_spawn_failed(&mut self) {
        self.large.composing = false;
    }

    /// The platform stops loading when the app leaves the foreground; forget the load so it is asked again.
    pub(super) fn restart_large(&mut self) {
        self.large.load = None;
        self.large.failed.clear();
    }

    /// Whether the preview shows while its photos are being opened.
    pub(super) fn opening_from_preview(&self) -> bool {
        self.screen == Screen::Preview
            && self.opening.is_some()
            && matches!(
                self.busy,
                Some(Busy::Picking | Busy::Copying | Busy::CopyingShown)
            )
    }

    /// A card tap followed by "Als Collage bearbeiten", for the tests of the way into the editor.
    #[cfg(test)]
    pub(crate) fn open_suggestion(&mut self, key: i32) -> Vec<GalleryCommand> {
        if !self.view_suggestion(key) {
            return Vec::new();
        }
        self.edit_preview()
    }
}

#[cfg(test)]
#[path = "preview_tests.rs"]
mod tests;
