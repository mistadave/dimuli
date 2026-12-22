//! Shared local image recognition (faces and scenes), independent of the UI and platform I/O.

use std::{
    fmt, io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Component, Path},
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use collage_core::suggest::{FaceInfo, SceneInfo};
use image::{DynamicImage, RgbaImage};
use tract_onnx::prelude::TractResult;

pub mod faces;
pub(crate) mod scenes;
use faces::FaceModel;
use scenes::SceneModels;

/// Bumped when preprocessing, thresholds or result meanings change.
/// This includes every change of [`SCENE_PREFILTER`] and of how the platforms read the front camera, which
/// is stored together with the results (version 3: the lens name is read from the file).
pub const RECOGNITION_VERSION: u32 = 3;
/// The manifest the app was built with; its hashes identify the model files.
const MANIFEST: &str = include_str!("../../models/manifest.tsv");
const FACE_INPUT: usize = 320;
const FACE_SCORE: f32 = 0.60;
/// Share of the small scene model from which the cascade asks the large one.
const SCENE_PREFILTER: f32 = 0.200;
/// Longest edge of a preview that can be analysed.
pub(crate) const MAX_ANALYSIS_EDGE: u32 = 512;

/// Identifies what produced stored results: the model files and [`RECOGNITION_VERSION`]. A change of either
/// makes them invalid.
#[allow(
    dead_code,
    reason = "the comparison program shares this module and stores nothing"
)]
pub(crate) fn model_key() -> u64 {
    key_of(MANIFEST, RECOGNITION_VERSION)
}

/// FNV-1a over the manifest text and the version.
#[allow(dead_code, reason = "only used by `model_key`")]
fn key_of(manifest: &str, version: u32) -> u64 {
    manifest
        .bytes()
        .chain(version.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

#[derive(Debug)]
pub enum RecognitionError {
    Io(io::Error),
    Manifest,
    Model,
    SceneModel,
}

impl fmt::Display for RecognitionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "model read failed: {}", error.kind()),
            Self::Manifest => formatter.write_str("invalid model manifest"),
            Self::Model => formatter.write_str("face model load failed"),
            Self::SceneModel => formatter.write_str("scene model load failed"),
        }
    }
}
impl std::error::Error for RecognitionError {}
impl From<io::Error> for RecognitionError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Analysis {
    pub faces: Option<FaceInfo>,
    pub scene: Option<SceneInfo>,
}

/// Why the analysis of a preview failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Error,
    Panic,
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Error => "model error",
            Self::Panic => "panic",
        })
    }
}

/// Keeps the first failure for the caller to log; this module is shared with a program without a logger.
#[derive(Default)]
struct FailureLog {
    first: OnceLock<Failure>,
    taken: AtomicBool,
}

impl FailureLog {
    fn record<T>(&self, result: Result<T, Failure>) -> Option<T> {
        result
            .map_err(|failure| {
                // Later failures are not reported.
                let _ = self.first.set(failure);
            })
            .ok()
    }

    fn take(&self) -> Option<Failure> {
        let failure = *self.first.get()?;
        (!self.taken.swap(true, Ordering::Relaxed)).then_some(failure)
    }
}

pub struct Recognizer {
    faces: FaceModel,
    /// Without scene models the recogniser still finds faces.
    scenes: Result<SceneModels, RecognitionError>,
    large_runs: AtomicU64,
    failures: FailureLog,
}

/// The file of one role in the manifest, `None` if the role is absent.
fn role_file<'a>(manifest: &'a str, role: &str) -> Result<Option<&'a str>, RecognitionError> {
    let mut lines = manifest.lines();
    if lines.next() != Some("role\tfile\tsha256\tbytes\tlicence\tsource_url\tsource_sha256") {
        return Err(RecognitionError::Manifest);
    }
    let mut result = None;
    for line in lines {
        let mut columns = line.split('\t');
        if columns.next() != Some(role) {
            continue;
        }
        let file = columns.next().ok_or(RecognitionError::Manifest)?;
        if result.is_some() || columns.count() != 5 {
            return Err(RecognitionError::Manifest);
        }
        let mut parts = Path::new(file).components();
        if !matches!(parts.next(), Some(Component::Normal(_))) || parts.next().is_some() {
            return Err(RecognitionError::Manifest);
        }
        result = Some(file);
    }
    Ok(result)
}

fn face_file(manifest: &str) -> Result<&str, RecognitionError> {
    role_file(manifest, "faces")?.ok_or(RecognitionError::Manifest)
}

/// Runs one model; an error or panic becomes a [`Failure`].
fn guarded<T, E>(run: impl FnOnce() -> Result<T, E>) -> Result<T, Failure> {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(result) => result.map_err(|_| Failure::Error),
        Err(_) => Err(Failure::Panic),
    }
}

impl Analysis {
    /// A photo counts as analysed only if faces and scene are both known.
    pub fn is_complete(&self) -> bool {
        self.faces.is_some() && self.scene.is_some()
    }
}

impl Recognizer {
    /// Reads the selected models through the platform's asset reader. Only a failing face
    /// model is an error; see [`Recognizer::scene_load_error`] for the scene models.
    pub fn load(read: &dyn Fn(&str) -> io::Result<Vec<u8>>) -> Result<Self, RecognitionError> {
        let manifest = read("manifest.tsv")?;
        let manifest = std::str::from_utf8(&manifest).map_err(|_| RecognitionError::Manifest)?;
        let bytes = read(face_file(manifest)?)?;
        let faces = catch_unwind(AssertUnwindSafe(|| FaceModel::load(&bytes, FACE_INPUT)))
            .map_err(|_| RecognitionError::Model)?
            .map_err(|_| RecognitionError::Model)?;
        Ok(Self {
            faces,
            scenes: SceneModels::load(manifest, read),
            large_runs: AtomicU64::new(0),
            failures: FailureLog::default(),
        })
    }

    /// Analyses tightly packed RGBA pixels from an oriented preview; failed results remain unknown.
    pub fn analyse(&self, rgba: &[u8], width: u32, height: u32) -> Analysis {
        if width == 0
            || height == 0
            || width.max(height) > MAX_ANALYSIS_EDGE
            || u64::from(width) * u64::from(height) * 4 != rgba.len() as u64
        {
            return Analysis::default();
        }
        let Some(image) = RgbaImage::from_raw(width, height, rgba.to_vec()) else {
            return Analysis::default();
        };
        let image = DynamicImage::ImageRgba8(image);
        let faces = guarded(|| {
            let detection = self.faces.detect(&image, FACE_SCORE)?;
            let (count, largest_area) = detection.summary(FACE_SCORE);
            TractResult::Ok(FaceInfo {
                count,
                largest_area,
            })
        });
        // Faces and scene are independent: one can be known while the other failed.
        let nature = self.scenes.as_ref().ok().and_then(|models| {
            let nature = guarded(|| models.nature(&image, SCENE_PREFILTER, &self.large_runs));
            self.failures.record(nature)
        });
        Analysis {
            faces: self.failures.record(faces),
            scene: nature.map(|nature| SceneInfo { nature }),
        }
    }

    /// Why the scene models are not available, for the caller to log once after loading.
    pub fn scene_load_error(&self) -> Option<&RecognitionError> {
        self.scenes.as_ref().err()
    }

    /// How often the large scene model has run since loading.
    pub fn large_runs(&self) -> u64 {
        self.large_runs.load(Ordering::Relaxed)
    }

    /// The first failed analysis of this recogniser, returned exactly once so that callers log it once.
    pub fn take_failure(&self) -> Option<Failure> {
        self.failures.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_key_changes_with_a_model_hash_and_the_version() {
        let key = key_of(MANIFEST, RECOGNITION_VERSION);
        assert_eq!(key, model_key());
        assert_ne!(key, key_of(MANIFEST, RECOGNITION_VERSION + 1));
        let other = MANIFEST.replacen("ebafce4e", "ebafce4f", 1);
        assert_ne!(other, MANIFEST);
        assert_ne!(key, key_of(&other, RECOGNITION_VERSION));
    }
    use std::{
        fs,
        path::PathBuf,
        sync::{Arc, OnceLock},
    };

    const HEADER: &str = "role\tfile\tsha256\tbytes\tlicence\tsource_url\tsource_sha256";
    const ROW: &str = "faces\tyunet.onnx\ta\t1\tMIT\tsource\ta";

    /// Reads from the app's model folder, also when the comparison program includes this module.
    pub(super) fn read_model(name: &str) -> io::Result<Vec<u8>> {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let models = if root.join("models/manifest.tsv").is_file() {
            root.join("models")
        } else {
            root.join("../../crates/dimuli-app/models")
        };
        fs::read(models.join(name))
    }

    /// The bytes of the face model named in the manifest.
    pub(super) fn face_model_bytes() -> Vec<u8> {
        let manifest = String::from_utf8(read_model("manifest.tsv").unwrap()).unwrap();
        read_model(face_file(&manifest).unwrap()).unwrap()
    }

    fn recognizer() -> &'static Arc<Recognizer> {
        static MODEL: OnceLock<Arc<Recognizer>> = OnceLock::new();
        MODEL.get_or_init(|| Arc::new(Recognizer::load(&read_model).unwrap()))
    }

    #[test]
    fn manifest_is_parsed_and_unknown_roles_are_ignored() {
        let manifest = format!("{HEADER}\nunknown\tignored\n{ROW}\n");
        assert_eq!(face_file(&manifest).unwrap(), "yunet.onnx");
        assert!(face_file(HEADER).is_err());
        assert!(face_file(&format!("{HEADER}\n{ROW}\n{ROW}")).is_err());
        assert!(
            face_file(&format!(
                "{HEADER}\n{}",
                ROW.replace("yunet.onnx", "../outside")
            ))
            .is_err()
        );
    }

    #[test]
    fn analyse_rejects_wrong_buffer_lengths() {
        assert_eq!(recognizer().analyse(&[0; 3], 1, 1).faces, None);
        assert_eq!(recognizer().analyse(&[], u32::MAX, u32::MAX).faces, None);
    }

    #[test]
    fn analyse_turns_a_panic_or_model_error_into_unknown() {
        assert_eq!(guarded(|| Err::<(), ()>(())), Err(Failure::Error));
        assert_eq!(
            guarded(|| -> Result<(), ()> { std::panic::panic_any("test inference panic") }),
            Err(Failure::Panic)
        );
    }

    #[test]
    fn only_the_first_failure_is_reported_once() {
        let found = FaceInfo {
            count: 1,
            largest_area: 0.5,
        };
        let log = FailureLog::default();
        assert_eq!(log.record(Ok(found)), Some(found));
        assert_eq!(log.take(), None);
        assert_eq!(log.record::<FaceInfo>(Err(Failure::Panic)), None);
        assert_eq!(log.take(), Some(Failure::Panic));
        assert_eq!(log.record::<FaceInfo>(Err(Failure::Error)), None);
        assert_eq!(log.take(), None);
    }

    #[test]
    fn scene_failure_keeps_the_faces() {
        let manifest = String::from_utf8(read_model("manifest.tsv").unwrap()).unwrap();
        let faces = face_file(&manifest).unwrap().to_owned();
        let broken = Recognizer::load(&|name| {
            if name == "manifest.tsv" || name == faces {
                read_model(name)
            } else {
                Ok(b"broken".to_vec())
            }
        })
        .unwrap();
        assert!(broken.scene_load_error().is_some());
        let analysis = broken.analyse(&[0; 64 * 64 * 4], 64, 64);
        assert!(analysis.faces.is_some());
        assert_eq!(analysis.scene, None);
        assert_eq!(broken.take_failure(), None);
    }

    #[test]
    fn extreme_shapes_are_handled() {
        let model = recognizer();
        for (width, height) in [(512, 16), (16, 512), (1, 1), (512, 512)] {
            let data = vec![0; (width * height * 4) as usize];
            let analysis = model.analyse(&data, width, height);
            assert!(analysis.faces.is_some());
            assert!(
                analysis
                    .scene
                    .is_some_and(|scene| (0.0..=1.0).contains(&scene.nature))
            );
        }
    }

    #[test]
    fn recognizer_is_shared_between_threads() {
        let expected = recognizer().analyse(&[0; 64 * 64 * 4], 64, 64);
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let model = Arc::clone(recognizer());
                std::thread::spawn(move || model.analyse(&[0; 64 * 64 * 4], 64, 64))
            })
            .collect();
        for thread in threads {
            assert_eq!(thread.join().unwrap(), expected);
        }
    }
}
