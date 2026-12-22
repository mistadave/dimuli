//! The scene variants of the comparison, built from the app's models.

use std::{path::Path, sync::atomic::AtomicU64};

use image::DynamicImage;
use tract_onnx::prelude::TractResult;

pub(crate) use crate::recognition::scenes::cascade;
use crate::recognition::scenes::{MobileNet, SCORES, SceneModels, TinyClip};

const MOBILENET_FILE: &str = "mobilenetv4-int8.onnx";
const TINYCLIP_FILE: &str = "tinyclip-vision-int8.onnx";
const TEXT_FILE: &str = "scene-text.bin";
const CLASSES_FILE: &str = "scene-classes.tsv";

/// The order of the scores of the large model.
pub(crate) const SCORE_NAMES: [&str; SCORES] = [
    "nature", "mountain", "beach", "city", "water", "forest", "animal", "food", "sunset",
];

/// Provisional MobileNetV4 nature share from which the cascade asks TinyCLIP.
/// Not measured yet: the report has to sweep it (0.001 to 0.2) before it is fixed.
/// It is deliberately low because a rejected photo can never count as nature.
pub(crate) const PREFILTER_THRESHOLD: f32 = 0.02;

/// The three candidates of the comparison.
#[derive(Clone, Copy, Debug)]
pub(crate) enum SceneVariant {
    /// A: MobileNetV4 as prefilter, TinyCLIP only for its candidates.
    Cascade,
    /// B: MobileNetV4 only.
    MobileNet,
    /// C: TinyCLIP only.
    TinyClip,
}

impl SceneVariant {
    pub(crate) fn letter(self) -> char {
        match self {
            Self::Cascade => 'A',
            Self::MobileNet => 'B',
            Self::TinyClip => 'C',
        }
    }

    pub(crate) fn from_letter(letter: &str) -> Option<Self> {
        match letter {
            "A" => Some(Self::Cascade),
            "B" => Some(Self::MobileNet),
            "C" => Some(Self::TinyClip),
            _ => None,
        }
    }
}

fn load_small(directory: &Path) -> TractResult<MobileNet> {
    MobileNet::load(&std::fs::read(directory.join(MOBILENET_FILE))?)
}

fn load_large(directory: &Path) -> TractResult<TinyClip> {
    TinyClip::load(
        &std::fs::read(directory.join(TINYCLIP_FILE))?,
        &std::fs::read(directory.join(TEXT_FILE))?,
        &std::fs::read_to_string(directory.join(CLASSES_FILE))?,
    )
}

/// The loaded models of one variant, read from the models directory of this program.
pub(crate) struct SceneModel(SceneModels);

impl SceneModel {
    pub(crate) fn load(directory: &Path, variant: SceneVariant) -> TractResult<Self> {
        Ok(Self(match variant {
            SceneVariant::Cascade => {
                SceneModels::Cascade(load_small(directory)?, load_large(directory)?)
            }
            SceneVariant::MobileNet => SceneModels::MobileNet(load_small(directory)?),
            SceneVariant::TinyClip => SceneModels::TinyClip(load_large(directory)?),
        }))
    }

    /// The nature share; `prefilter_threshold` only affects the cascade.
    pub(crate) fn classify(
        &self,
        image: &DynamicImage,
        prefilter_threshold: f32,
    ) -> TractResult<f32> {
        // Only the app reports how often the large model ran.
        self.0
            .nature(image, prefilter_threshold, &AtomicU64::new(0))
    }

    /// Nature and motif scores named like [`SCORE_NAMES`], `None` for the small model alone.
    pub(crate) fn scores(
        &self,
        image: &DynamicImage,
        prefilter_threshold: f32,
    ) -> TractResult<Option<[f32; SCORES]>> {
        self.0
            .scores(image, prefilter_threshold, &AtomicU64::new(0))
    }

    /// The share that gates the cascade, `None` for single models.
    pub(crate) fn prefilter_share(&self, image: &DynamicImage) -> TractResult<Option<f32>> {
        match &self.0 {
            SceneModels::Cascade(small, _) => small.nature(image).map(Some),
            SceneModels::MobileNet(_) | SceneModels::TinyClip(_) => Ok(None),
        }
    }
}
