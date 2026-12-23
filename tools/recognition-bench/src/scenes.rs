//! The scene variants of the comparison, built from the app's models.

use std::{path::Path, sync::atomic::AtomicU64};

use image::DynamicImage;
use tract_onnx::{prelude::TractResult, tract_core::internal::format_err};

pub(crate) use crate::recognition::scenes::SCORES;
pub(crate) use crate::recognition::scenes::cascade;
use crate::recognition::{
    SCENE_PREFILTER,
    scenes::{MobileNet, SceneModels, TinyClip},
};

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

/// The nature share of the large model alone.
fn large_nature(model: &TinyClip, image: &DynamicImage) -> TractResult<f32> {
    let [nature, ..] = model.scores(image)?;
    Ok(nature)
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
        // The app always runs the large model for the motif scores; the comparison of the nature
        // value keeps the gated run.
        match &self.0 {
            SceneModels::Cascade(small, large) => {
                if !(0.0..=1.0).contains(&prefilter_threshold) {
                    return Err(format_err!("invalid prefilter threshold"));
                }
                cascade(small.nature(image)?, prefilter_threshold, || {
                    large_nature(large, image)
                })
            }
            SceneModels::MobileNet(model) => model.nature(image),
            SceneModels::TinyClip(model) => large_nature(model, image),
        }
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

/// How the app could decide which photos reach the large model for the motifs.
///
/// There is no policy with a wider prefilter: it needs ImageNet class indices for city, animals,
/// food and sunsets, and nothing in the repository says which index of the pinned MobileNetV4 is
/// which label beyond the nine nature classes the app already uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MotifPolicy {
    /// The reference: the large model for every photo, no small model.
    Full,
    /// What the app does: the large model for every photo, the small model gates only nature.
    FullWithNature,
    /// The measured baseline: the small model's nature share also gates the large model.
    OldGate,
}

impl MotifPolicy {
    pub(crate) const ALL: [Self; 3] = [Self::Full, Self::FullWithNature, Self::OldGate];
    /// The policy of the app's runtime.
    pub(crate) const APP: Self = Self::FullWithNature;

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::FullWithNature => "full-with-nature",
            Self::OldGate => "old-gate",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|policy| policy.name() == name)
    }

    /// Whether a photo with this nature share of the small model reaches the large model.
    pub(crate) fn is_candidate(self, small: Option<f32>) -> Option<bool> {
        match self {
            Self::Full | Self::FullWithNature => Some(true),
            Self::OldGate => small.map(|share| share >= SCENE_PREFILTER),
        }
    }

    /// The scores the policy yields from the values of both models, `None` if unknown. Only a
    /// successful exclusion gives known zeros; a failed model is never one.
    pub(crate) fn outcome(
        self,
        small: Option<f32>,
        large: Option<[f32; SCORES]>,
    ) -> Option<[f32; SCORES]> {
        match self {
            Self::Full => large,
            Self::FullWithNature => {
                let share = small?;
                let mut scores = large?;
                if let Some(nature) = scores.first_mut() {
                    *nature = cascade(share, SCENE_PREFILTER, || Ok(*nature)).ok()?;
                }
                Some(scores)
            }
            Self::OldGate => {
                if self.is_candidate(small)? {
                    large
                } else {
                    Some([0.0; SCORES])
                }
            }
        }
    }
}

/// The models one policy runs, for timing the real computation of the nine scores.
pub(crate) enum MotifModel {
    Full(SceneModel),
    FullWithNature(SceneModel),
    OldGate {
        small: SceneModel,
        large: SceneModel,
    },
}

impl MotifModel {
    pub(crate) fn load(directory: &Path, policy: MotifPolicy) -> TractResult<Self> {
        let load = |variant| SceneModel::load(directory, variant);
        Ok(match policy {
            MotifPolicy::Full => Self::Full(load(SceneVariant::TinyClip)?),
            MotifPolicy::FullWithNature => Self::FullWithNature(load(SceneVariant::Cascade)?),
            MotifPolicy::OldGate => Self::OldGate {
                small: load(SceneVariant::MobileNet)?,
                large: load(SceneVariant::TinyClip)?,
            },
        })
    }

    /// The nine scores and whether the large model ran. `candidate` only matters for the old gate:
    /// synthetic images do not have the candidate share of a gallery, so the caller sets it.
    pub(crate) fn scores(
        &self,
        image: &DynamicImage,
        candidate: bool,
    ) -> TractResult<([f32; SCORES], bool)> {
        let all = |model: &SceneModel| {
            model
                .scores(image, SCENE_PREFILTER)?
                .ok_or_else(|| format_err!("the model has no motif scores"))
        };
        Ok(match self {
            // The app's own code path for the cascade.
            Self::Full(model) | Self::FullWithNature(model) => (all(model)?, true),
            Self::OldGate { small, large } => {
                small.classify(image, SCENE_PREFILTER)?;
                if candidate {
                    (all(large)?, true)
                } else {
                    ([0.0; SCORES], false)
                }
            }
        })
    }
}
