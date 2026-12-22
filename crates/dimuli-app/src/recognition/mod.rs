//! Shared local face recognition, independent of the UI and platform I/O.

use std::{
    fmt, io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Component, Path},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use collage_core::suggest::FaceInfo;
use image::{DynamicImage, RgbaImage};

pub mod faces;
use faces::FaceModel;

/// Bumped when preprocessing, thresholds or result meanings change.
pub const RECOGNITION_VERSION: u32 = 1;
const FACE_INPUT: usize = 320;
const FACE_SCORE: f32 = 0.60;
/// Longest edge of a preview that can be analysed.
pub(crate) const MAX_ANALYSIS_EDGE: u32 = 512;

#[derive(Debug)]
pub enum RecognitionError {
    Io(io::Error),
    Manifest,
    Model,
}

impl fmt::Display for RecognitionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "model read failed: {}", error.kind()),
            Self::Manifest => formatter.write_str("invalid model manifest"),
            Self::Model => formatter.write_str("face model load failed"),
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
    fn record(&self, result: Result<FaceInfo, Failure>) -> Option<FaceInfo> {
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
    failures: FailureLog,
}

fn face_file(manifest: &str) -> Result<&str, RecognitionError> {
    let mut lines = manifest.lines();
    if lines.next() != Some("role\tfile\tsha256\tbytes\tlicence\tsource_url\tsource_sha256") {
        return Err(RecognitionError::Manifest);
    }
    let mut result = None;
    for line in lines {
        let mut columns = line.split('\t');
        if columns.next() != Some("faces") {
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
    result.ok_or(RecognitionError::Manifest)
}

fn safe_faces(run: impl FnOnce() -> Result<FaceInfo, ()>) -> Result<FaceInfo, Failure> {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(result) => result.map_err(|()| Failure::Error),
        Err(_) => Err(Failure::Panic),
    }
}

impl Recognizer {
    /// Reads the selected model through the platform's asset reader.
    pub fn load(read: &dyn Fn(&str) -> io::Result<Vec<u8>>) -> Result<Self, RecognitionError> {
        let manifest = read("manifest.tsv")?;
        let file =
            face_file(std::str::from_utf8(&manifest).map_err(|_| RecognitionError::Manifest)?)?;
        let bytes = read(file)?;
        let faces = catch_unwind(AssertUnwindSafe(|| FaceModel::load(&bytes, FACE_INPUT)))
            .map_err(|_| RecognitionError::Model)?
            .map_err(|_| RecognitionError::Model)?;
        Ok(Self {
            faces,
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
        let faces = safe_faces(|| {
            let image = RgbaImage::from_raw(width, height, rgba.to_vec()).ok_or(())?;
            let detection = self
                .faces
                .detect(&DynamicImage::ImageRgba8(image), FACE_SCORE)
                .map_err(|_| ())?;
            let (count, largest_area) = detection.summary(FACE_SCORE);
            Ok(FaceInfo {
                count,
                largest_area,
            })
        });
        Analysis {
            faces: self.failures.record(faces),
        }
    }

    /// The first failed analysis of this recogniser, returned exactly once so that callers log it once.
    pub fn take_failure(&self) -> Option<Failure> {
        self.failures.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::{Arc, OnceLock},
    };

    const HEADER: &str = "role\tfile\tsha256\tbytes\tlicence\tsource_url\tsource_sha256";
    const ROW: &str = "faces\tyunet.onnx\ta\t1\tMIT\tsource\ta";

    /// Reads from the app's model folder, also when the comparison program includes this module.
    fn read_model(name: &str) -> io::Result<Vec<u8>> {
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
        assert_eq!(safe_faces(|| Err(())), Err(Failure::Error));
        assert_eq!(
            safe_faces(|| std::panic::panic_any("test inference panic")),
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
        assert_eq!(log.record(Err(Failure::Panic)), None);
        assert_eq!(log.take(), Some(Failure::Panic));
        assert_eq!(log.record(Err(Failure::Error)), None);
        assert_eq!(log.take(), None);
    }

    #[test]
    fn extreme_shapes_are_handled() {
        let model = recognizer();
        for (width, height) in [(512, 16), (16, 512), (1, 1), (512, 512)] {
            let data = vec![0; (width * height * 4) as usize];
            assert!(model.analyse(&data, width, height).faces.is_some());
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
