use std::path::{Path, PathBuf};

use image::{DynamicImage, ImageDecoder, ImageReader, Limits, metadata::Orientation};

pub(crate) const FOLDERS: [&str; 4] = ["group", "selfie", "landscape", "other"];
const MAX_ALLOC: u64 = 256 * 1024 * 1024;

pub(crate) struct Photo {
    pub(crate) folder: &'static str,
    pub(crate) image: DynamicImage,
    pub(crate) path: PathBuf,
    pub(crate) exif: Option<Vec<u8>>,
}

pub(crate) fn paths(root: &Path, folder: &str) -> std::io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(root.join(folder))? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

pub(crate) fn read(path: PathBuf, folder: &'static str) -> Option<Photo> {
    let mut reader = ImageReader::open(&path).ok()?.with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || width > 16_384
        || height > 16_384
        || u64::from(width) * u64::from(height) > 64_000_000
        || decoder.total_bytes() > MAX_ALLOC
    {
        return None;
    }
    let exif = decoder.exif_metadata().ok().flatten();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    let image = image.resize(512, 512, image::imageops::FilterType::Triangle);
    Some(Photo {
        folder,
        image,
        path,
        exif,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataset_skips_unreadable_files() {
        let path = std::env::temp_dir().join(format!("dimuli-invalid-{}", std::process::id()));
        assert!(std::fs::write(&path, b"invalid").is_ok());
        assert!(read(path.clone(), "other").is_none());
        assert!(std::fs::remove_file(path).is_ok());
    }
}
