//! The checked-in app models for tests, independent of the gitignored local `models/` folder.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

/// The name this program expects and the name of the same file in the app.
const FILES: [(&str, &str); 5] = [
    ("face_detection_yunet_2026may.onnx", "yunet.onnx"),
    ("mobilenetv4-int8.onnx", "mobilenetv4-int8.onnx"),
    ("tinyclip-vision-int8.onnx", "tinyclip-vision-int8.onnx"),
    ("scene-text.bin", "scene-text.bin"),
    ("scene-classes.tsv", "scene-classes.tsv"),
];

/// A temporary models directory of links to the app models, removed on drop.
pub(crate) struct TestModels(PathBuf);

impl TestModels {
    pub(crate) fn new() -> Self {
        // Tests run in parallel, so every instance needs its own directory.
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "dimuli-test-models-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        // Guard first, so that a failing link still removes the directory.
        let models = Self(path);
        let app = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/dimuli-app/models");
        for (name, app_name) in FILES {
            std::os::unix::fs::symlink(app.join(app_name), models.0.join(name)).unwrap();
        }
        models
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestModels {
    fn drop(&mut self) {
        // Removes the links only, never their targets.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
