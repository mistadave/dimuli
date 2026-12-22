//! Desktop stand-in for the large-preview loader: decodes the gallery files on a short-lived thread.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use collage_core::decode_image;

use super::{LargePixels, PlatformEvent, post_event};

/// Loads `files` in order, one event each, until a newer load or a cancel moves `generation` on.
pub(super) fn load(
    files: Vec<(u64, Option<PathBuf>)>,
    generation: Arc<AtomicU64>,
    token: u64,
    edge: u32,
) {
    let mine = generation.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
    let spawned = std::thread::Builder::new()
        .name("large-images".into())
        .spawn(move || {
            for (id, path) in files {
                if generation.load(Ordering::SeqCst) != mine {
                    return;
                }
                let image = path.and_then(|path| pixels(&path, edge));
                if generation.load(Ordering::SeqCst) != mine {
                    return;
                }
                post_event(PlatformEvent::LargeImage { token, id, image });
            }
        });
    if let Err(error) = spawned {
        log::error!("cannot start loading the large preview: {error}");
    }
}

fn pixels(path: &std::path::Path, edge: u32) -> Option<LargePixels> {
    let image = decode_image(path).ok()?;
    let image = if image.width().max(image.height()) > edge {
        image.thumbnail(edge, edge)
    } else {
        image
    };
    let rgba = image.into_rgba8();
    Some(LargePixels {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}
