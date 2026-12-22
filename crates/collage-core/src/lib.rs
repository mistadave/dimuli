//! Platform-independent collage logic for dimuli.
//!
//! All lengths are in **collage units**: `1.0` equals the width of the collage. The height follows from the
//! [`AspectRatio`]. Conversion to pixels happens only in the UI and in the export renderer.

#![warn(missing_docs)]

pub mod collage;
pub mod crop;
pub mod decode;
pub mod error;
pub mod exif;
pub mod filter;
pub mod geometry;
pub mod layout;
pub mod render;
pub mod suggest;
pub mod templates;

pub use collage::{AspectRatio, Cell, CellPlacement, Collage, ImageId, ImageMeta, Rgba, Style};
pub use crop::{CellTransform, MAX_ZOOM, source_crop};
pub use decode::{DECODE_MAX_PIXELS, decode_image, decode_unoriented};
pub use error::CoreError;
pub use exif::{EXIF_HEAD_BYTES, front_camera};
pub use filter::{
    Adjustments, DETAIL_SIGMA_REL, FilterLuts, FilterSlider, Preset, SLIDER_MAX, apply_adjustments,
    detail_px_for_crop,
};
pub use geometry::{Rect, Size, Vec2};
pub use layout::{CellId, Divider, DividerId, LayoutNode, MIN_CELL_SIZE, SplitDir};
pub use render::{
    EXPORT_LONG_EDGE, ExportOptions, ImageSource, render, render_preview, render_preview_from,
};
pub use templates::{Template, templates_for};

/// Maximum number of images in one collage, a 6x6 grid. The 36-image templates also include
/// rows of 7 or 8 cells (e.g. `rows-7-7-7-7-8`), so the effective style scaling applies to those, too.
///
/// Above it the 48 px divider handles cover too much of the cells on a phone for pan and swap
/// (see `docs/ARCHITECTURE.md`). The core keeps rejecting more ([`CoreError::TooManyImages`], empty
/// `templates_for`); this constant is the single source of the cap.
pub const MAX_IMAGES: usize = 36;
