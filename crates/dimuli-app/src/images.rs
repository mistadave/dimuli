//! Image loading: decoding, EXIF orientation and preview generation.
//!
//! Everything here runs on a background thread. `slint::Image` is not `Send`, so previews travel as
//! [`SharedPixelBuffer`]s and become images in the UI thread (see [`ImageStore::insert`]).

use std::collections::HashMap;
use std::io;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};

use collage_core::Preset;
use collage_core::decode::decode_unoriented;
use collage_core::{
    Adjustments, Collage, CoreError, FilterLuts, ImageId, ImageMeta, ImageSource, apply_adjustments,
};
use image::DynamicImage;
use image::imageops::{self, FilterType};
use image::metadata::Orientation;
use image::{ImageBuffer, Rgba};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

/// Longest edge of a preview in pixels; limits memory used by the UI.
pub(crate) const PREVIEW_MAX_EDGE: u32 = 2048;

/// Image count up to which previews keep the full [`PREVIEW_MAX_EDGE`].
const FULL_PREVIEW_IMAGES: usize = 9;

/// Longest preview edge for a collage of `count` images.
///
/// Up to [`FULL_PREVIEW_IMAGES`] the full edge is used. Above, the edge shrinks with `sqrt(9 / count)`, so the
/// total preview pixels stay at the 9-image level (9 x 2048 squared). A cell's on-screen size shrinks about as
/// fast, so zoom headroom is unchanged.
pub(crate) fn preview_max_edge(count: usize) -> u32 {
    if count <= FULL_PREVIEW_IMAGES {
        return PREVIEW_MAX_EDGE;
    }
    let ratio = FULL_PREVIEW_IMAGES as f64 / count as f64;
    let edge = (f64::from(PREVIEW_MAX_EDGE) * ratio.sqrt()).floor();
    // `edge` is finite and in 0..=2048, so the cast cannot truncate.
    (edge as u32).max(1)
}

/// The images of `sizes` (id and preview size in pixels) whose longest preview edge is above `max_edge`:
/// the previews that no longer fit the budget of [`preview_max_edge`] after the image count grew.
/// Keeps the order of `sizes`.
pub(crate) fn previews_over_budget(sizes: &[(ImageId, (u32, u32))], max_edge: u32) -> Vec<ImageId> {
    sizes
        .iter()
        .filter(|(_, (width, height))| (*width).max(*height) > max_edge)
        .map(|&(id, _)| id)
        .collect()
}

/// A decoded image, ready to be handed to the UI thread.
#[derive(Debug)]
pub(crate) struct LoadedImage {
    pub(crate) path: PathBuf,
    /// Original width in pixels after applying the EXIF orientation.
    pub(crate) width: u32,
    /// Original height in pixels after applying the EXIF orientation.
    pub(crate) height: u32,
    /// Oriented preview, at most the `max_edge` given to [`load_image`] on its longest edge.
    pub(crate) preview: SharedPixelBuffer<Rgba8Pixel>,
}

/// `true` if the orientation transposes the image, i.e. swaps width and height.
fn swaps_axes(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// Decodes `path` (with the core's limits) and creates the oriented preview of at most `max_edge` pixels.
pub(crate) fn load_image(path: &Path, max_edge: u32) -> Result<LoadedImage, CoreError> {
    let (decoded, orientation) = decode_unoriented(path)?;
    let (width, height) = (decoded.width(), decoded.height());

    // Orient the small preview instead of the full image to save time and memory.
    let mut preview = downscale(decoded, max_edge);
    preview.apply_orientation(orientation);
    let buffer = preview_buffer(&preview)?;
    let (width, height) = if swaps_axes(orientation) {
        (height, width)
    } else {
        (width, height)
    };
    Ok(LoadedImage {
        path: path.to_path_buf(),
        width,
        height,
        preview: buffer,
    })
}

/// Copies `image` once into a Slint pixel buffer. RGB and RGBA sources are written directly; other
/// formats take a detour through `to_rgba8` (rare, so the extra copy is acceptable).
fn preview_buffer(image: &DynamicImage) -> Result<SharedPixelBuffer<Rgba8Pixel>, CoreError> {
    let (width, height) = (image.width(), image.height());
    let invalid = CoreError::InvalidImageSize { width, height };
    if width == 0 || height == 0 {
        return Err(invalid);
    }
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let target = buffer.make_mut_slice();
    match image {
        DynamicImage::ImageRgb8(rgb) => {
            let raw = rgb.as_raw();
            if raw.len() / 3 != target.len() {
                return Err(invalid);
            }
            for (&[r, g, b], dst) in raw.as_chunks::<3>().0.iter().zip(target.iter_mut()) {
                *dst = Rgba8Pixel { r, g, b, a: 255 };
            }
        }
        DynamicImage::ImageRgba8(rgba) => fill_rgba(rgba.as_raw(), target, invalid)?,
        other => fill_rgba(other.to_rgba8().as_raw(), target, invalid)?,
    }
    Ok(buffer)
}

/// Writes tightly packed RGBA bytes into `target`; fails if the lengths do not match.
fn fill_rgba(
    raw: &[u8],
    target: &mut [Rgba8Pixel],
    on_mismatch: CoreError,
) -> Result<(), CoreError> {
    if raw.len() / 4 != target.len() {
        return Err(on_mismatch);
    }
    for (&[r, g, b, a], dst) in raw.as_chunks::<4>().0.iter().zip(target.iter_mut()) {
        *dst = Rgba8Pixel { r, g, b, a };
    }
    Ok(())
}

/// Shrinks `image` to at most `max_edge` on its longest edge, keeping the aspect ratio.
/// Takes ownership so the full-size pixels are freed as soon as the preview exists.
fn downscale(image: DynamicImage, max_edge: u32) -> DynamicImage {
    if image.width().max(image.height()) <= max_edge {
        return image;
    }
    image.thumbnail(max_edge, max_edge)
}

/// Loads `paths` one after another on a new thread (one at a time keeps peak memory low) and calls `done`
/// with one result per path, in order. Previews get at most `max_edge` on their longest edge; the caller
/// chooses it (see [`preview_max_edge`]) because it depends on the total image count, which may include
/// images that are already loaded. Failures are logged here; `done` runs on the loader thread.
///
/// Fails only if the thread cannot be spawned; `done` is not called in that case.
pub(crate) fn load_in_background<F>(paths: Vec<PathBuf>, max_edge: u32, done: F) -> io::Result<()>
where
    F: FnOnce(Vec<Result<LoadedImage, CoreError>>) + Send + 'static,
{
    load_in_background_with(paths, move |path| load_image(path, max_edge), done)
}

/// Like [`load_in_background`] with an injectable `loader`. A panic inside `loader` is caught per image,
/// so `done` always runs and the UI never stays busy forever.
fn load_in_background_with<L, F>(paths: Vec<PathBuf>, loader: L, done: F) -> io::Result<()>
where
    L: Fn(&Path) -> Result<LoadedImage, CoreError> + Send + 'static,
    F: FnOnce(Vec<Result<LoadedImage, CoreError>>) + Send + 'static,
{
    std::thread::Builder::new()
        .name("image-loader".into())
        .spawn(move || {
            let results = paths
                .iter()
                .map(|path| {
                    std::panic::catch_unwind(AssertUnwindSafe(|| loader(path)))
                        .unwrap_or_else(|_| {
                            Err(CoreError::ImageDecode {
                                path: path.clone(),
                                reason: "decoder panicked".to_owned(),
                            })
                        })
                        .inspect_err(|e| log::error!("skipping {}: {e}", path.display()))
                })
                .collect();
            done(results);
        })
        .map(|_| ())
}

/// An image known to the app.
pub(crate) struct StoredImage {
    /// The original file, used by the export.
    pub(crate) path: PathBuf,
    /// The unfiltered preview (what compare shows).
    pub(crate) preview: Image,
    /// The same pixels as `preview` (shared allocation, no copy): the source of every re-filter.
    source: SharedPixelBuffer<Rgba8Pixel>,
    /// The filtered preview; present only while the filter is active.
    filtered: Option<Image>,
    /// Filter sequence number of the last finished job of this image, successful or failed.
    filtered_seq: Option<u64>,
    /// Size of `preview` in pixels (differs from `meta` when the original was downscaled).
    pub(crate) preview_size: (u32, u32),
}

impl StoredImage {
    /// The image a cell shows: the filtered preview if there is one, unless `comparing` asks for the original.
    pub(crate) fn shown(&self, comparing: bool) -> &Image {
        match &self.filtered {
            Some(filtered) if !comparing => filtered,
            _ => &self.preview,
        }
    }
}

/// Applies `adjustments` to a copy of `source`; the source itself stays untouched.
///
/// Runs on a worker thread. A preview shows the whole image, so its detail scale for the clarity radius is
/// its short edge, like the export's whole-image cell (D-09). Colour filtering after the resize is the same
/// code the export runs per cell ([`apply_adjustments`]).
pub(crate) fn filter_preview(
    source: &SharedPixelBuffer<Rgba8Pixel>,
    adjustments: Adjustments,
) -> Result<SharedPixelBuffer<Rgba8Pixel>, CoreError> {
    // The store still holds the source, so writing through `make_mut_bytes` copies the pixels first.
    let mut buffer = source.clone();
    let (width, height) = (buffer.width(), buffer.height());
    apply_adjustments(
        buffer.make_mut_bytes(),
        width,
        height,
        &FilterLuts::new(adjustments),
        width.min(height) as f32,
    )?;
    Ok(buffer)
}

/// Longest edge of a preset thumbnail in pixels: `Theme.preset-thumb` is 64 logical px, at about 2.6 device
/// pixels per logical pixel.
pub(crate) const PRESET_THUMB_PX: u32 = 168;

/// Renders every preset at full strength on the centred square of `source`, in the order of
/// [`Preset::ALL`]. The square is shrunk to at most [`PRESET_THUMB_PX`] first.
///
/// Worker thread only. Each preset is only slider values, so the pixels come from the same
/// [`apply_adjustments`] as preview and export (D-05). The detail scale is the thumbnail edge, so clarity
/// stays below its minimum sigma and is skipped at this size.
pub(crate) fn preset_thumbnails(
    source: &SharedPixelBuffer<Rgba8Pixel>,
) -> Result<Vec<SharedPixelBuffer<Rgba8Pixel>>, CoreError> {
    let (width, height) = (source.width(), source.height());
    let invalid = || CoreError::InvalidImageSize { width, height };
    let view = ImageBuffer::<Rgba<u8>, &[u8]>::from_raw(width, height, source.as_bytes())
        .ok_or_else(invalid)?;
    let side = width.min(height);
    if side == 0 {
        return Err(invalid());
    }
    let edge = side.min(PRESET_THUMB_PX);
    let square = imageops::crop_imm(&view, (width - side) / 2, (height - side) / 2, side, side);
    let base = imageops::resize(&*square, edge, edge, FilterType::Triangle);

    Preset::ALL
        .iter()
        .map(|preset| {
            let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(edge, edge);
            let bytes = buffer.make_mut_bytes();
            // Both sides are `edge * edge * 4` bytes; the guard keeps `copy_from_slice` from panicking.
            if bytes.len() != base.as_raw().len() {
                return Err(invalid());
            }
            bytes.copy_from_slice(base.as_raw());
            apply_adjustments(
                buffer.make_mut_bytes(),
                edge,
                edge,
                &FilterLuts::new(preset.adjustments()),
                edge as f32,
            )?;
            Ok(buffer)
        })
        .collect()
}

/// All images of the current session, by id.
#[derive(Default)]
pub(crate) struct ImageStore {
    images: HashMap<ImageId, StoredImage>,
    next_id: u32,
    /// Thumbnails of every preset, rendered from the image with this id.
    preset_thumbs: Option<(ImageId, Vec<Image>)>,
}

impl ImageStore {
    /// Adds a loaded image and returns its metadata for the core.
    /// `None` if the image has an invalid size.
    pub(crate) fn insert(&mut self, loaded: LoadedImage) -> Option<ImageMeta> {
        let id = ImageId(self.next_id);
        let meta = ImageMeta::new(id, loaded.width, loaded.height).ok()?;
        self.next_id = self.next_id.checked_add(1)?;
        let preview_size = (loaded.preview.width(), loaded.preview.height());
        log::debug!("loaded {} as {id:?}", loaded.path.display());
        let path = loaded.path;
        let source = loaded.preview.clone();
        self.images.insert(
            id,
            StoredImage {
                path,
                preview: Image::from_rgba8(loaded.preview),
                source,
                filtered: None,
                filtered_seq: None,
                preview_size,
            },
        );
        Some(meta)
    }

    pub(crate) fn get(&self, id: ImageId) -> Option<&StoredImage> {
        self.images.get(&id)
    }

    /// Replaces the preview of `id` by `loaded` (a decode at a smaller edge): id and path stay, preview,
    /// source and `preview_size` change and the filtered copy is dropped, so an active filter renders it
    /// again. `false` (nothing changed) for an unknown id.
    pub(crate) fn replace_preview(&mut self, id: ImageId, loaded: LoadedImage) -> bool {
        let Some(stored) = self.images.get_mut(&id) else {
            return false;
        };
        stored.preview_size = (loaded.preview.width(), loaded.preview.height());
        stored.source = loaded.preview.clone();
        stored.preview = Image::from_rgba8(loaded.preview);
        stored.filtered = None;
        stored.filtered_seq = None;
        // Thumbnails rendered from the old pixels stay valid: same picture, only fewer pixels.
        true
    }

    /// Id, preview size in pixels and path of the stored images used by `collage`, in cell order.
    pub(crate) fn preview_sizes(&self, collage: &Collage) -> Vec<(ImageId, (u32, u32), PathBuf)> {
        collage
            .cells()
            .iter()
            .filter_map(|cell| {
                let id = cell.image.id();
                let stored = self.images.get(&id)?;
                Some((id, stored.preview_size, stored.path.clone()))
            })
            .collect()
    }

    /// The export sources for the images used by `collage`. Images without a stored file are left out;
    /// the renderer reports them as missing.
    pub(crate) fn sources(&self, collage: &Collage) -> Vec<ImageSource> {
        collage
            .cells()
            .iter()
            .filter_map(|cell| {
                let id = cell.image.id();
                self.images.get(&id).map(|stored| ImageSource {
                    id,
                    path: stored.path.clone(),
                })
            })
            .collect()
    }

    /// The image of `order` that is stored, not yet filtered for `seq` and filtered longest ago (never filtered
    /// first; ties by cell order), with its unfiltered pixels. Round-robin, so a continuous drag refreshes
    /// every image instead of only the first.
    pub(crate) fn next_to_filter(
        &self,
        order: &[ImageId],
        seq: u64,
    ) -> Option<(ImageId, SharedPixelBuffer<Rgba8Pixel>)> {
        order
            .iter()
            .filter_map(|&id| {
                let stored = self.images.get(&id)?;
                (stored.filtered_seq != Some(seq)).then_some((id, stored))
            })
            // `min_by_key` keeps the first of equal keys; `None` sorts before `Some`.
            .min_by_key(|(_, stored)| stored.filtered_seq)
            .map(|(id, stored)| (id, stored.source.clone()))
    }

    /// Stores the result of a filter job (`None`: the job failed, the image stays unfiltered). Ignored, and
    /// `false`, for an unknown id or a `seq` that is not newer than the stored one.
    pub(crate) fn set_filtered(&mut self, id: ImageId, seq: u64, image: Option<Image>) -> bool {
        let Some(stored) = self.images.get_mut(&id) else {
            return false;
        };
        if stored
            .filtered_seq
            .is_some_and(|stored_seq| seq <= stored_seq)
        {
            return false;
        }
        stored.filtered = image;
        stored.filtered_seq = Some(seq);
        true
    }

    /// Drops every filtered preview (the filter became neutral).
    pub(crate) fn clear_filtered(&mut self) {
        for stored in self.images.values_mut() {
            stored.filtered = None;
            stored.filtered_seq = None;
        }
    }

    /// The first picked image (lowest id, stable under cell swaps) with its unfiltered pixels: the source of the
    /// preset thumbnails. The buffer shares its pixels with the store.
    pub(crate) fn thumbnail_source(&self) -> Option<(ImageId, SharedPixelBuffer<Rgba8Pixel>)> {
        self.images
            .iter()
            .min_by_key(|(id, _)| id.0)
            .map(|(&id, stored)| (id, stored.source.clone()))
    }

    /// Installs the preset thumbnails rendered from `source`. Only while `source` is still stored (ids are
    /// never reused, so a result of a discarded collage cannot match); returns whether it did.
    pub(crate) fn set_preset_thumbnails(
        &mut self,
        source: ImageId,
        thumbs: Vec<SharedPixelBuffer<Rgba8Pixel>>,
    ) -> bool {
        if !self.images.contains_key(&source) {
            return false;
        }
        let images = thumbs.into_iter().map(Image::from_rgba8).collect();
        self.preset_thumbs = Some((source, images));
        true
    }

    /// The preset thumbnails in the order of [`Preset::ALL`]; empty until they are installed.
    pub(crate) fn preset_thumbnails(&self) -> &[Image] {
        self.preset_thumbs
            .as_ref()
            .map_or(&[], |(_, thumbs)| thumbs.as_slice())
    }

    /// Removes the image with `id` and returns its path (`None` if unknown). Preset thumbnails rendered from
    /// it are dropped too, so the next thumbnail job uses another image.
    pub(crate) fn remove(&mut self, id: ImageId) -> Option<PathBuf> {
        let stored = self.images.remove(&id)?;
        if self
            .preset_thumbs
            .as_ref()
            .is_some_and(|(source, _)| *source == id)
        {
            self.preset_thumbs = None;
        }
        Some(stored.path)
    }

    /// Number of stored images.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.images.len()
    }

    /// Forgets all images (back to the start screen).
    pub(crate) fn clear(&mut self) {
        self.images.clear();
        self.preset_thumbs = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb, RgbImage};

    /// A temporary directory that is removed on drop, also when the test fails.
    struct TempDir(PathBuf);

    impl TempDir {
        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(name: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("dimuli-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn gradient(width: u32, height: u32) -> RgbImage {
        ImageBuffer::from_fn(width, height, |x, y| {
            Rgb([(x % 256) as u8, (y % 256) as u8, 7])
        })
    }

    #[test]
    fn loads_png_with_exact_size() {
        let dir = temp_dir("png");
        let path = dir.join("a.png");
        gradient(40, 20).save(&path).unwrap();
        let loaded = load_image(&path, PREVIEW_MAX_EDGE).unwrap();
        assert_eq!((loaded.width, loaded.height), (40, 20));
        assert_eq!((loaded.preview.width(), loaded.preview.height()), (40, 20));
        assert_eq!(loaded.path, path);
    }

    #[test]
    fn preview_max_edge_keeps_total_preview_pixels_at_the_nine_image_level() {
        for count in 1..=9 {
            assert_eq!(preview_max_edge(count), 2048);
        }
        for (count, edge) in [(10, 1942), (12, 1773), (16, 1536), (25, 1228), (36, 1024)] {
            assert_eq!(preview_max_edge(count), edge, "count {count}");
        }
        let budget = 9u64 * 2048 * 2048;
        let mut previous = u32::MAX;
        for count in 10..=collage_core::MAX_IMAGES {
            let edge = preview_max_edge(count);
            assert!(edge >= 1);
            assert!(count as u64 * u64::from(edge) * u64::from(edge) <= budget);
            assert!(edge <= previous);
            previous = edge;
        }
    }

    #[test]
    fn preview_respects_the_given_max_edge() {
        let dir = temp_dir("max-edge");
        let path = dir.join("a.png");
        gradient(64, 48).save(&path).unwrap();
        let loaded = load_image(&path, 32).unwrap();
        assert_eq!((loaded.preview.width(), loaded.preview.height()), (32, 24));
        assert_eq!((loaded.width, loaded.height), (64, 48));
    }

    #[test]
    fn loads_png_with_source_colours() {
        let dir = temp_dir("colours");
        let path = dir.join("c.png");
        gradient(40, 20).save(&path).unwrap();
        let loaded = load_image(&path, PREVIEW_MAX_EDGE).unwrap();
        // Pixel (5, 3) of the gradient is (5, 3, 7); buffers are row-major.
        let pixel = loaded.preview.as_slice().get(3 * 40 + 5).unwrap();
        assert_eq!((pixel.r, pixel.g, pixel.b, pixel.a), (5, 3, 7, 255));
    }

    #[test]
    fn preview_buffer_adds_opaque_alpha_to_rgb() {
        let img = DynamicImage::ImageRgb8(
            RgbImage::from_raw(2, 1, vec![10, 20, 30, 40, 50, 60]).unwrap(),
        );
        let buf = preview_buffer(&img).unwrap();
        assert_eq!((buf.width(), buf.height()), (2, 1));
        let px: Vec<_> = buf
            .as_slice()
            .iter()
            .map(|p| (p.r, p.g, p.b, p.a))
            .collect();
        assert_eq!(px, vec![(10, 20, 30, 255), (40, 50, 60, 255)]);
    }

    #[test]
    fn preview_buffer_keeps_rgba_alpha() {
        let img =
            DynamicImage::ImageRgba8(image::RgbaImage::from_raw(1, 1, vec![1, 2, 3, 4]).unwrap());
        let buf = preview_buffer(&img).unwrap();
        let p = buf.as_slice().first().unwrap();
        assert_eq!((p.r, p.g, p.b, p.a), (1, 2, 3, 4));
    }

    #[test]
    fn preview_buffer_converts_other_formats() {
        let img = DynamicImage::ImageLuma8(image::GrayImage::from_raw(1, 1, vec![77]).unwrap());
        let buf = preview_buffer(&img).unwrap();
        let p = buf.as_slice().first().unwrap();
        assert_eq!((p.r, p.g, p.b, p.a), (77, 77, 77, 255));
    }

    #[test]
    fn preview_buffer_rejects_empty_images() {
        let img = DynamicImage::ImageRgb8(RgbImage::new(0, 0));
        assert_eq!(
            preview_buffer(&img).unwrap_err(),
            CoreError::InvalidImageSize {
                width: 0,
                height: 0
            }
        );
    }

    #[test]
    fn loads_jpeg() {
        let dir = temp_dir("jpeg");
        let path = dir.join("a.jpg");
        gradient(33, 17).save(&path).unwrap();
        let loaded = load_image(&path, PREVIEW_MAX_EDGE).unwrap();
        assert_eq!((loaded.width, loaded.height), (33, 17));
    }

    #[test]
    fn loads_image_with_wrong_extension_by_content() {
        let dir = temp_dir("ext");
        let path = dir.join("a.dat");
        gradient(8, 8)
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        assert!(load_image(&path, PREVIEW_MAX_EDGE).is_ok());
    }

    #[test]
    fn preview_is_limited_to_max_edge_and_keeps_aspect() {
        let wide = DynamicImage::ImageRgb8(gradient(40, 10));
        let small = downscale(wide, 16);
        assert_eq!(small.width(), 16);
        let expected = 10.0 * 16.0 / 40.0;
        assert!((small.height() as f32 - expected).abs() <= 1.0);
        // Images within the limit are returned untouched.
        let fits = downscale(DynamicImage::ImageRgb8(gradient(16, 8)), 16);
        assert_eq!((fits.width(), fits.height()), (16, 8));
    }

    #[test]
    fn extreme_aspect_ratio_keeps_one_pixel_side() {
        let strip = DynamicImage::ImageRgb8(gradient(48, 1));
        let small = downscale(strip, 16);
        assert_eq!((small.width(), small.height()), (16, 1));
        let tall = downscale(DynamicImage::ImageRgb8(gradient(1, 48)), 16);
        assert_eq!((tall.width(), tall.height()), (1, 16));
    }

    #[test]
    fn corrupt_file_is_an_error_not_a_panic() {
        let dir = temp_dir("corrupt");
        let path = dir.join("broken.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nthis is not a png").unwrap();
        assert!(matches!(
            load_image(&path, PREVIEW_MAX_EDGE),
            Err(CoreError::ImageDecode { .. })
        ));
    }

    #[test]
    fn truncated_png_is_an_error() {
        let dir = temp_dir("truncated");
        let path = dir.join("a.png");
        gradient(64, 64).save(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        assert!(load_image(&path, PREVIEW_MAX_EDGE).is_err());
    }

    #[test]
    fn missing_file_is_an_io_error() {
        let path = std::env::temp_dir().join("dimuli-test-does-not-exist.png");
        assert!(matches!(
            load_image(&path, PREVIEW_MAX_EDGE),
            Err(CoreError::ImageDecode { .. })
        ));
    }

    #[test]
    fn non_image_file_is_an_error() {
        let dir = temp_dir("text");
        let path = dir.join("a.png");
        std::fs::write(&path, b"hello").unwrap();
        assert!(load_image(&path, PREVIEW_MAX_EDGE).is_err());
    }

    /// Inserts an EXIF block with the given orientation right after the JPEG start marker.
    fn jpeg_with_orientation(image: &RgbImage, orientation: u8) -> Vec<u8> {
        let mut plain = Vec::new();
        image
            .write_to(&mut io::Cursor::new(&mut plain), image::ImageFormat::Jpeg)
            .unwrap();
        let mut exif = b"Exif\0\0".to_vec();
        exif.extend_from_slice(&[b'I', b'I', 0x2A, 0, 8, 0, 0, 0]); // TIFF header, IFD at offset 8
        exif.extend_from_slice(&[1, 0]); // one entry
        exif.extend_from_slice(&[0x12, 0x01, 3, 0, 1, 0, 0, 0, orientation, 0, 0, 0]);
        exif.extend_from_slice(&[0, 0, 0, 0]); // no next IFD
        let length = (exif.len() + 2) as u16;
        let mut out = plain.get(..2).unwrap().to_vec();
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(&exif);
        out.extend_from_slice(plain.get(2..).unwrap());
        out
    }

    #[test]
    fn exif_rotation_swaps_reported_size_and_preview() {
        let dir = temp_dir("exif");
        let path = dir.join("rotated.jpg");
        std::fs::write(&path, jpeg_with_orientation(&gradient(40, 20), 6)).unwrap();
        let loaded = load_image(&path, PREVIEW_MAX_EDGE).unwrap();
        assert_eq!((loaded.width, loaded.height), (20, 40));
        assert_eq!((loaded.preview.width(), loaded.preview.height()), (20, 40));
    }

    #[test]
    fn exif_orientation_one_keeps_size() {
        let dir = temp_dir("exif1");
        let path = dir.join("upright.jpg");
        std::fs::write(&path, jpeg_with_orientation(&gradient(40, 20), 1)).unwrap();
        let loaded = load_image(&path, PREVIEW_MAX_EDGE).unwrap();
        assert_eq!((loaded.width, loaded.height), (40, 20));
    }

    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
        chunk.extend_from_slice(&body);
        chunk.extend_from_slice(&crc32(&body).to_be_bytes());
        chunk
    }

    /// A PNG consisting of signature, an IHDR announcing the given size and a stub IDAT; no pixel data.
    /// The decoder needs the IDAT header to finish reading the image info.
    fn png_header_only(width: u32, height: u32) -> Vec<u8> {
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8 bit RGB, no interlace
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        out.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
        out.extend_from_slice(&png_chunk(b"IDAT", &[0]));
        out
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn oversized_image_is_rejected_before_decoding() {
        let dir = temp_dir("huge");
        let path = dir.join("huge.png");
        std::fs::write(&path, png_header_only(20_000, 20_000)).unwrap();
        let r = load_image(&path, PREVIEW_MAX_EDGE);
        assert!(matches!(r, Err(CoreError::ImageTooLarge { .. })), "{r:?}");
        // Within the edge limit but above the pixel budget.
        std::fs::write(&path, png_header_only(10_100, 10_000)).unwrap();
        let r = load_image(&path, PREVIEW_MAX_EDGE);
        assert!(matches!(r, Err(CoreError::ImageTooLarge { .. })), "{r:?}");
    }

    #[test]
    fn panicking_loader_is_skipped_and_done_still_runs() {
        let (tx, rx) = std::sync::mpsc::channel();
        let loader = |path: &Path| -> Result<LoadedImage, CoreError> {
            if path.to_str() == Some("boom") {
                std::panic::panic_any("decoder bug");
            }
            Err(CoreError::InvalidImageSize {
                width: 0,
                height: 0,
            })
        };
        load_in_background_with(
            vec!["ok".into(), "boom".into(), "ok".into()],
            loader,
            move |results| {
                let _ = tx.send(results);
            },
        )
        .unwrap();
        let results = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert_eq!(results.len(), 3);
        assert!(matches!(
            results[0],
            Err(CoreError::InvalidImageSize {
                width: 0,
                height: 0
            })
        ));
        assert!(matches!(
            &results[1],
            Err(CoreError::ImageDecode { reason, .. }) if reason.contains("panicked")
        ));
        assert!(matches!(
            results[2],
            Err(CoreError::InvalidImageSize {
                width: 0,
                height: 0
            })
        ));
    }

    #[test]
    fn transposing_orientations_swap_axes() {
        assert!(swaps_axes(Orientation::Rotate90));
        assert!(swaps_axes(Orientation::Rotate270FlipH));
        assert!(!swaps_axes(Orientation::NoTransforms));
        assert!(!swaps_axes(Orientation::Rotate180));
        assert!(!swaps_axes(Orientation::FlipHorizontal));
    }

    #[test]
    fn background_loading_reports_results_in_order_and_isolates_failures() {
        let dir = temp_dir("bg");
        let good = dir.join("good.png");
        gradient(10, 5).save(&good).unwrap();
        let bad = dir.join("bad.png");
        std::fs::write(&bad, b"nope").unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        load_in_background(vec![bad, good], PREVIEW_MAX_EDGE, move |results| {
            let _ = tx.send(results);
        })
        .unwrap();
        let results = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert_eq!(results.len(), 2);
        assert!(results[0].is_err());
        assert_eq!(results[1].as_ref().unwrap().width, 10);
    }

    #[test]
    fn store_builds_sources_with_original_paths_for_the_collage() {
        let dir = temp_dir("sources");
        let path = dir.join("a.png");
        gradient(12, 6).save(&path).unwrap();
        let mut store = ImageStore::default();
        let meta = store
            .insert(load_image(&path, PREVIEW_MAX_EDGE).unwrap())
            .unwrap();
        let template = collage_core::templates_for(1).remove(0);
        let collage = Collage::new(&[meta], &template).unwrap();
        let sources = store.sources(&collage);
        assert_eq!(
            sources,
            vec![ImageSource {
                id: meta.id(),
                path
            }]
        );
        // After clearing, nothing is left to export.
        store.clear();
        assert!(store.sources(&collage).is_empty());
    }

    #[test]
    fn store_assigns_increasing_ids_and_keeps_preview_size() {
        let dir = temp_dir("store");
        let path = dir.join("a.png");
        gradient(12, 6).save(&path).unwrap();
        let mut store = ImageStore::default();
        let a = store
            .insert(load_image(&path, PREVIEW_MAX_EDGE).unwrap())
            .unwrap();
        let b = store
            .insert(load_image(&path, PREVIEW_MAX_EDGE).unwrap())
            .unwrap();
        assert_ne!(a.id(), b.id());
        assert_eq!(store.len(), 2);
        assert_eq!(store.get(a.id()).unwrap().preview_size, (12, 6));
        store.clear();
        assert_eq!(store.len(), 0);
        assert!(store.get(a.id()).is_none());
    }

    /// A 4x4 buffer of one opaque colour.
    fn flat_buffer(rgb: (u8, u8, u8)) -> SharedPixelBuffer<Rgba8Pixel> {
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(4, 4);
        for pixel in buffer.make_mut_slice() {
            *pixel = Rgba8Pixel {
                r: rgb.0,
                g: rgb.1,
                b: rgb.2,
                a: 255,
            };
        }
        buffer
    }

    fn saturation(value: i8) -> Adjustments {
        Adjustments {
            saturation: value,
            ..Adjustments::default()
        }
    }

    #[test]
    fn filter_preview_leaves_source_untouched() {
        let source = flat_buffer((200, 80, 40));
        let mut store = ImageStore::default();
        let id = store
            .insert(LoadedImage {
                path: "a.png".into(),
                width: 4,
                height: 4,
                preview: source.clone(),
            })
            .unwrap()
            .id();
        let before = source.as_bytes().to_vec();

        let filtered = filter_preview(&source, saturation(-100)).unwrap();

        assert_eq!((filtered.width(), filtered.height()), (4, 4));
        assert_ne!(filtered.as_bytes(), before.as_slice());
        assert_eq!(source.as_bytes(), before.as_slice());
        // The store's unfiltered preview shares the source and is unchanged as well.
        let preview = store.get(id).unwrap().preview.to_rgba8().unwrap();
        assert_eq!(preview.as_bytes(), before.as_slice());
    }

    #[test]
    fn filter_preview_of_neutral_adjustments_keeps_pixels() {
        let source = flat_buffer((10, 20, 30));
        let same = filter_preview(&source, Adjustments::default()).unwrap();
        assert_eq!(same.as_bytes(), source.as_bytes());
    }

    #[test]
    fn filter_store_follows_the_sequence_rules() {
        let mut store = ImageStore::default();
        let id = store
            .insert(LoadedImage {
                path: "a.png".into(),
                width: 4,
                height: 4,
                preview: flat_buffer((1, 2, 3)),
            })
            .unwrap()
            .id();
        let image = Image::from_rgba8(flat_buffer((9, 9, 9)));
        assert!(store.next_to_filter(&[id], 3).is_some());
        assert!(store.set_filtered(id, 3, Some(image.clone())));
        assert!(store.next_to_filter(&[id], 3).is_none());
        assert!(store.next_to_filter(&[id], 4).is_some());
        // Not newer: ignored. Unknown id: ignored.
        assert!(!store.set_filtered(id, 3, None));
        assert!(!store.set_filtered(id, 2, None));
        assert!(!store.set_filtered(ImageId(99), 5, None));
        assert!(store.get(id).unwrap().shown(false) == &image);
        assert!(store.get(id).unwrap().shown(true) == &store.get(id).unwrap().preview);
        store.clear_filtered();
        assert!(store.next_to_filter(&[id], 3).is_some());
        assert!(store.get(id).unwrap().shown(false) == &store.get(id).unwrap().preview);
    }

    #[test]
    fn filter_preview_matches_export() {
        use collage_core::{AspectRatio, ExportOptions, Style, render, templates_for};

        let dir = temp_dir("filter-export");
        let path = dir.join("gradient.png");
        ImageBuffer::from_fn(48, 48, |x, y| {
            Rgb([(x * 5) as u8, (y * 5) as u8, (60 + x + y) as u8])
        })
        .save(&path)
        .unwrap();
        let adjustments = Adjustments {
            saturation: -60,
            brightness: 40,
            ..Adjustments::default()
        };

        // Preview side: no downscale at 48 px, so the preview is the decoded image.
        let loaded = load_image(&path, PREVIEW_MAX_EDGE).unwrap();
        let unfiltered = loaded.preview.clone();
        let filtered = filter_preview(&unfiltered, adjustments).unwrap();

        // Export side: a one-image square collage without padding at the same size.
        let mut store = ImageStore::default();
        let meta = store.insert(loaded).unwrap();
        let template = templates_for(1).remove(0);
        let mut collage = Collage::new(&[meta], &template).unwrap();
        collage.set_aspect(AspectRatio::Square);
        collage.set_style(Style {
            spacing: 0.0,
            padding: 0.0,
            corner_radius: 0.0,
            background: collage_core::Rgba::WHITE,
        });
        collage.set_adjustments(adjustments);
        let jpeg = render(
            &collage,
            &store.sources(&collage),
            ExportOptions {
                long_edge: 48,
                jpeg_quality: 100,
            },
        )
        .unwrap();
        let exported = image::load_from_memory(&jpeg).unwrap().to_rgba8();
        assert_eq!((exported.width(), exported.height()), (48, 48));

        // JPEG (even at quality 100) and chroma handling allow a few levels of difference; 6 is the
        // tolerance. The unfiltered preview must be far away (>= 20 levels somewhere), which proves the
        // filter really ran on both sides.
        let mut worst_filtered = 0i32;
        let mut worst_unfiltered = 0i32;
        for y in [12u32, 24, 36] {
            for x in [12u32, 24, 36] {
                let index = (y * 48 + x) as usize;
                let export = exported.get_pixel(x, y).0;
                let filtered_px = filtered.as_slice().get(index).unwrap();
                let plain_px = unfiltered.as_slice().get(index).unwrap();
                let diff = |p: &Rgba8Pixel| {
                    [(p.r, export[0]), (p.g, export[1]), (p.b, export[2])]
                        .iter()
                        .map(|&(a, b)| (i32::from(a) - i32::from(b)).abs())
                        .max()
                        .unwrap()
                };
                worst_filtered = worst_filtered.max(diff(filtered_px));
                worst_unfiltered = worst_unfiltered.max(diff(plain_px));
            }
        }
        eprintln!("preview/export max difference: {worst_filtered}");
        assert!(
            worst_filtered <= 6,
            "preview differs from export by {worst_filtered}"
        );
        assert!(
            worst_unfiltered >= 20,
            "unfiltered differs only by {worst_unfiltered}"
        );
    }

    fn coloured_buffer(width: u32, height: u32) -> SharedPixelBuffer<Rgba8Pixel> {
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
        for (i, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
            let x = (i as u32 % width) as u8;
            *pixel = Rgba8Pixel {
                r: x.wrapping_mul(5),
                g: 120,
                b: 255 - x.wrapping_mul(3),
                a: 255,
            };
        }
        buffer
    }

    fn loaded(width: u32, height: u32) -> LoadedImage {
        LoadedImage {
            path: "t.png".into(),
            width,
            height,
            preview: coloured_buffer(width, height),
        }
    }

    #[test]
    fn filter_thumbnails_are_square_and_one_per_preset() {
        let source = coloured_buffer(40, 20);
        let thumbs = preset_thumbnails(&source).unwrap();
        assert_eq!(thumbs.len(), Preset::ALL.len());
        assert!(thumbs.iter().all(|t| (t.width(), t.height()) == (20, 20)));

        // Original is the centred 20x20 cut.
        let original = thumbs.first().unwrap();
        for y in 0..20usize {
            for x in 0..20usize {
                let expected = source.as_slice().get(y * 40 + x + 10).copied().unwrap();
                assert_eq!(
                    original.as_slice().get(y * 20 + x).copied().unwrap(),
                    expected
                );
            }
        }

        let bw = Preset::ALL
            .iter()
            .position(|&p| p == Preset::BlackAndWhite)
            .unwrap();
        for pixel in thumbs.get(bw).unwrap().as_slice() {
            let max = pixel.r.max(pixel.g).max(pixel.b);
            let min = pixel.r.min(pixel.g).min(pixel.b);
            assert!(max - min <= 2, "{pixel:?}");
        }
    }

    #[test]
    fn filter_thumbnails_of_large_images_are_capped() {
        let thumbs = preset_thumbnails(&coloured_buffer(300, 200)).unwrap();
        assert_eq!(thumbs.len(), Preset::ALL.len());
        assert!(
            thumbs
                .iter()
                .all(|t| (t.width(), t.height()) == (PRESET_THUMB_PX, PRESET_THUMB_PX))
        );
    }

    #[test]
    fn filter_thumbnails_are_dropped_with_their_source() {
        let mut store = ImageStore::default();
        assert!(store.insert(loaded(8, 8)).is_some());
        let (id, source) = store.thumbnail_source().unwrap();
        let thumbs = preset_thumbnails(&source).unwrap();
        assert!(!store.set_preset_thumbnails(ImageId(99), thumbs.clone()));
        assert!(store.preset_thumbnails().is_empty());
        assert!(store.set_preset_thumbnails(id, thumbs));
        assert_eq!(store.preset_thumbnails().len(), Preset::ALL.len());
        store.clear();
        assert!(store.preset_thumbnails().is_empty());
    }

    #[test]
    fn preview_budget_lists_only_previews_above_the_edge() {
        let sizes = [
            (ImageId(0), (2048, 1536)),
            (ImageId(1), (1000, 800)),
            (ImageId(2), (1773, 1773)),
            (ImageId(3), (800, 1774)),
        ];
        assert_eq!(
            previews_over_budget(&sizes, 1773),
            vec![ImageId(0), ImageId(3)]
        );
        assert!(previews_over_budget(&[], 1).is_empty());
    }

    #[test]
    fn preview_budget_total_stays_at_the_nine_image_level_for_any_add_sequence() {
        let sequences: Vec<Vec<usize>> =
            vec![(1..=36).collect(), vec![9, 36], vec![1, 8, 15, 22, 29, 36]];
        let limit = 9 * u64::from(PREVIEW_MAX_EDGE) * u64::from(PREVIEW_MAX_EDGE);
        for totals in sequences {
            let mut sizes: Vec<(ImageId, (u32, u32))> = Vec::new();
            let mut next = 0_u32;
            for total in totals {
                let edge = preview_max_edge(total);
                // Kept previews above the new edge are decoded again at it.
                for id in previews_over_budget(&sizes, edge) {
                    if let Some(entry) = sizes.iter_mut().find(|(i, _)| *i == id) {
                        entry.1 = (edge, edge);
                    }
                }
                while sizes.len() < total {
                    sizes.push((ImageId(next), (edge, edge)));
                    next += 1;
                }
                let pixels: u64 = sizes
                    .iter()
                    .map(|(_, (w, h))| u64::from(*w) * u64::from(*h))
                    .sum();
                // One row of slack per image for the rounding of the edge.
                let slack = total as u64 * u64::from(PREVIEW_MAX_EDGE);
                assert!(pixels <= limit + slack, "total {total}: {pixels}");
            }
        }
    }

    #[test]
    fn replace_preview_keeps_path_and_resets_the_filtered_copy() {
        let mut store = ImageStore::default();
        let meta = store.insert(loaded(40, 20)).unwrap();
        assert!(store.set_filtered(
            meta.id(),
            1,
            Some(Image::from_rgba8(coloured_buffer(40, 20)))
        ));
        let smaller = LoadedImage {
            path: "t.png".into(),
            width: 40,
            height: 20,
            preview: coloured_buffer(20, 10),
        };
        assert!(store.replace_preview(meta.id(), smaller));
        let stored = store.get(meta.id()).unwrap();
        assert_eq!(stored.preview_size, (20, 10));
        assert_eq!(stored.path, PathBuf::from("t.png"));
        assert!(store.next_to_filter(&[meta.id()], 1).is_some());
        assert!(!store.replace_preview(ImageId(99), loaded(4, 4)));
    }
}
