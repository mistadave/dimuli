//! Checks a photo Kotlin decoded for the large preview before it enters the app.

use super::{LargePixels, PlatformEvent};

/// Largest edge accepted across JNI; the app asks for at most 1024 pixels.
pub(super) const MAX_LARGE_EDGE: u32 = 2048;

/// Whether the size is plausible and matches the buffer length; check before copying across JNI.
pub(super) fn large_size_is_valid(width: i32, height: i32, length: usize) -> bool {
    let edge = |value| {
        u32::try_from(value)
            .ok()
            .filter(|value| (1..=MAX_LARGE_EDGE).contains(value))
    };
    match (edge(width), edge(height)) {
        (Some(width), Some(height)) => u64::from(width) * u64::from(height) * 4 == length as u64,
        _ => false,
    }
}

/// `None` for a negative token or id. A missing or wrongly sized buffer means the photo cannot be read.
pub(super) fn large_image_event(
    token: i64,
    id: i64,
    width: i32,
    height: i32,
    rgba: Option<Vec<u8>>,
) -> Option<PlatformEvent> {
    let token = u64::try_from(token).ok()?;
    let id = u64::try_from(id).ok()?;
    let image = rgba
        .filter(|rgba| large_size_is_valid(width, height, rgba.len()))
        .and_then(|rgba| {
            Some(LargePixels {
                width: u32::try_from(width).ok()?,
                height: u32::try_from(height).ok()?,
                rgba,
            })
        });
    Some(PlatformEvent::LargeImage { token, id, image })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(event: Option<PlatformEvent>) -> Option<LargePixels> {
        match event {
            Some(PlatformEvent::LargeImage { image, .. }) => image,
            _ => None,
        }
    }

    #[test]
    fn a_matching_buffer_is_accepted() {
        let got = image(large_image_event(1, 2, 2, 3, Some(vec![0; 24])));
        assert_eq!(got.map(|p| (p.width, p.height)), Some((2, 3)));
    }

    #[test]
    fn wrong_sizes_mean_unreadable_and_negative_ids_are_dropped() {
        assert!(large_size_is_valid(2048, 1, 8192));
        for (width, height, length) in [(0, 1, 0), (-1, 1, 4), (2049, 1, 8196), (2, 2, 15)] {
            assert!(!large_size_is_valid(width, height, length));
            let event = large_image_event(1, 2, width, height, Some(vec![0; length]));
            assert!(event.is_some());
            assert!(image(event).is_none());
        }
        assert!(large_image_event(-1, 2, 1, 1, None).is_none());
        assert!(large_image_event(1, -2, 1, 1, None).is_none());
    }
}
