//! The sharp images of the suggestion preview: which to load, one load at a time, and how to render them.
//! Pure state and jobs; the transitions are in `state/preview.rs`.

use std::collections::{BTreeMap, BTreeSet};

use collage_core::{
    AspectRatio, CoreError, ImageId, ImageMeta, MAX_IMAGES, Style, render_preview_from,
};
use image::{DynamicImage, RgbaImage};
use slint::{Rgb8Pixel, SharedPixelBuffer};

use crate::gallery::preview_collage;
use crate::platform::LargePixels;

/// Long edge of the rendered large preview.
pub(crate) const LARGE_LONG_EDGE: u32 = 1280;
/// Largest and smallest long edge of the photos requested for it.
pub(crate) const MAX_SOURCE_EDGE: u32 = 1024;
const MIN_SOURCE_EDGE: u32 = 384;

/// Long edge of the photos for a collage of `count` images: a cell shrinks with the number of columns, and a
/// photo that covers it needs about 1.4 times the cell's edge.
pub(crate) fn source_edge(count: usize) -> u32 {
    let mut columns: usize = 1;
    while columns < MAX_IMAGES && columns.saturating_mul(columns) < count {
        columns += 1;
    }
    let columns = u32::try_from(columns).unwrap_or(1).max(1);
    (LARGE_LONG_EDGE * 7 / 5 / columns).clamp(MIN_SOURCE_EDGE, MAX_SOURCE_EDGE)
}

/// What the platform has to do for the large preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LargeCommand {
    /// Replaces any earlier load.
    Load {
        token: u64,
        ids: Vec<u64>,
        edge: u32,
    },
    Cancel,
}

/// What a delivered photo means for the running load.
pub(crate) enum LargeStep {
    /// More photos are to come, or the answer belongs to no running load.
    Wait,
    /// All photos are there.
    Compose(LargeJob),
    /// A photo cannot be read: the platform is to stop the rest of the load.
    Abort,
}

/// The load the platform is working on.
#[derive(Debug)]
pub(crate) struct LargeLoad {
    pub(crate) token: u64,
    pub(crate) ids: Vec<u64>,
    pub(crate) images: BTreeMap<u64, LargePixels>,
}

/// A complete set of photos, ready to be composed off the UI thread.
pub(crate) struct LargeJob {
    pub(crate) ids: Vec<u64>,
    pub(crate) images: BTreeMap<u64, LargePixels>,
    pub(crate) aspect: AspectRatio,
    pub(crate) style: Style,
}

pub(crate) struct LargeResult {
    pub(crate) ids: Vec<u64>,
    pub(crate) stamp: (AspectRatio, Style),
    pub(crate) pixels: Result<SharedPixelBuffer<Rgb8Pixel>, CoreError>,
}

/// The large images of the open preview: at most the shown suggestion and its two neighbours.
#[derive(Default)]
pub(crate) struct LargeCache {
    pub(crate) done: Vec<(Vec<u64>, slint::Image)>,
    /// Suggestions whose photos could not be loaded; not retried while the preview is open.
    pub(crate) failed: BTreeSet<Vec<u64>>,
    pub(crate) load: Option<LargeLoad>,
    /// A compose thread is running; at most one at a time.
    pub(crate) composing: bool,
    pub(crate) stamp: Option<(AspectRatio, Style)>,
    pub(crate) last_token: u64,
}

impl LargeCache {
    pub(crate) fn image(&self, ids: &[u64]) -> Option<&slint::Image> {
        self.done
            .iter()
            .find(|(other, _)| other == ids)
            .map(|(_, image)| image)
    }

    pub(crate) fn has_or_failed(&self, ids: &[u64]) -> bool {
        self.image(ids).is_some() || self.failed.contains(ids)
    }

    /// Forgets the images and the load; `true` if the platform was loading.
    pub(crate) fn release(&mut self) -> bool {
        self.done.clear();
        self.failed.clear();
        self.load.take().is_some()
    }
}

fn compose(job: &mut LargeJob) -> Result<SharedPixelBuffer<Rgb8Pixel>, CoreError> {
    let mut metas = Vec::with_capacity(job.ids.len());
    let mut pixels = BTreeMap::new();
    for (index, photo) in job.ids.iter().enumerate() {
        let id = ImageId(u32::try_from(index).map_err(|_| CoreError::TooManyImages(index))?);
        let image = job
            .images
            .remove(photo)
            .ok_or(CoreError::MissingSource(id))?;
        metas.push(ImageMeta::new(id, image.width, image.height)?);
        pixels.insert(id, image);
    }
    let collage = preview_collage(&metas, job.aspect, job.style)?;
    let rendered = render_preview_from(&collage, LARGE_LONG_EDGE, |id| {
        pixels
            .remove(&id)
            .and_then(|image| RgbaImage::from_raw(image.width, image.height, image.rgba))
            .map(DynamicImage::ImageRgba8)
            .ok_or(CoreError::MissingSource(id))
    })?;
    let (width, height) = rendered.dimensions();
    Ok(SharedPixelBuffer::clone_from_slice(
        rendered.as_raw(),
        width,
        height,
    ))
}

/// Composes one large preview. A panic becomes an error, so the in-flight flag always ends.
pub(crate) fn run_large(mut job: LargeJob) -> LargeResult {
    let stamp = (job.aspect, job.style);
    let ids = job.ids.clone();
    let pixels = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compose(&mut job)))
        .unwrap_or_else(|_| Err(CoreError::Encode("large preview panicked".to_owned())));
    LargeResult { ids, stamp, pixels }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixels(width: u32, height: u32) -> LargePixels {
        LargePixels {
            width,
            height,
            rgba: vec![200; (width * height * 4) as usize],
        }
    }

    fn job(ids: &[u64], have: &[u64]) -> LargeJob {
        LargeJob {
            ids: ids.to_vec(),
            images: have.iter().map(|id| (*id, pixels(8, 6))).collect(),
            aspect: AspectRatio::Square,
            style: Style::default(),
        }
    }

    #[test]
    fn source_edge_shrinks_with_more_images_and_stays_bounded() {
        assert_eq!(source_edge(1), MAX_SOURCE_EDGE);
        assert_eq!(source_edge(0), MAX_SOURCE_EDGE);
        assert!(source_edge(9) < source_edge(4));
        assert_eq!(source_edge(MAX_IMAGES), MIN_SOURCE_EDGE);
        assert!(source_edge(usize::MAX) >= MIN_SOURCE_EDGE);
    }

    #[test]
    fn run_large_composes_at_the_long_edge() {
        let result = run_large(job(&[5, 9], &[5, 9]));
        let size = result.pixels.map(|p| (p.width(), p.height()));
        assert_eq!(size.ok(), Some((LARGE_LONG_EDGE, LARGE_LONG_EDGE)));
    }

    #[test]
    fn run_large_fails_for_a_missing_or_broken_photo() {
        assert!(run_large(job(&[5, 9], &[5])).pixels.is_err());
        assert!(run_large(job(&[], &[])).pixels.is_err());
        let mut broken = job(&[5], &[5]);
        broken.images.insert(
            5,
            LargePixels {
                width: 8,
                height: 6,
                rgba: vec![0; 3],
            },
        );
        assert!(run_large(broken).pixels.is_err());
    }
}
