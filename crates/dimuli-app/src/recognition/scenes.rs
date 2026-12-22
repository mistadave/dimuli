//! Scene models: how likely a photo shows nature. Also used by the comparison program.

use std::{
    io::{self, Cursor},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use image::{DynamicImage, imageops::FilterType};
use tract_onnx::prelude::*;
use tract_onnx::tract_core::internal::{ensure, format_err};

use super::{RecognitionError, role_file};

/// Edge length of the square input of both models.
const SIZE: u32 = 224;
const MOBILENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const MOBILENET_STD: [f32; 3] = [0.229, 0.224, 0.225];
const TINYCLIP_MEAN: [f32; 3] = [0.48145466, 0.4578275, 0.40821073];
const TINYCLIP_STD: [f32; 3] = [0.26862954, 0.261_302_6, 0.275_777_1];
const MOBILENET_CLASSES: usize = 1000;
/// ImageNet classes that count as nature (alp, cliff, geyser ... volcano).
const MOBILENET_NATURE: [usize; 9] = [970, 972, 974, 975, 976, 977, 978, 979, 980];
/// Values of one TinyCLIP embedding.
const EMBEDDING: usize = 512;
/// Prompt groups of the class file; only the first one is nature.
const GROUPS: [&str; 4] = ["nature", "city", "people", "other"];
/// CLIP's logit scale, applied to the similarities before the softmax.
const LOGIT_SCALE: f32 = 100.0;

/// The text side of the large model: model, text embeddings and prompt classes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LargeFiles<'a> {
    pub(crate) model: &'a str,
    pub(crate) text: &'a str,
    pub(crate) classes: &'a str,
}

/// The scene files of the manifest; which roles exist decides the variant.
#[derive(Debug, Clone, Copy)]
pub(crate) enum SceneFiles<'a> {
    /// The small model as prefilter, the large one only for its candidates.
    Cascade(&'a str, LargeFiles<'a>),
    /// The small model only.
    MobileNet(&'a str),
    /// The large model only.
    TinyClip(LargeFiles<'a>),
}

/// Derives the variant from the scene roles; an incomplete set of roles is an error.
pub(crate) fn scene_files(manifest: &str) -> Result<SceneFiles<'_>, RecognitionError> {
    let prefilter = role_file(manifest, "scene_prefilter")?;
    let large = match (
        role_file(manifest, "scene")?,
        role_file(manifest, "scene_text")?,
        role_file(manifest, "scene_classes")?,
    ) {
        (Some(model), Some(text), Some(classes)) => Some(LargeFiles {
            model,
            text,
            classes,
        }),
        (None, None, None) => None,
        _ => return Err(RecognitionError::Manifest),
    };
    match (prefilter, large) {
        (Some(small), Some(large)) => Ok(SceneFiles::Cascade(small, large)),
        (Some(small), None) => Ok(SceneFiles::MobileNet(small)),
        (None, Some(large)) => Ok(SceneFiles::TinyClip(large)),
        (None, None) => Err(RecognitionError::Manifest),
    }
}

struct Network(Arc<TypedRunnableModel>);

impl Network {
    fn load(bytes: &[u8]) -> TractResult<Self> {
        let size = SIZE as usize;
        let model = tract_onnx::onnx()
            .model_for_read(&mut Cursor::new(bytes))?
            .with_input_fact(0, f32::fact([1, 3, size, size]).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self(model))
    }

    fn run(&self, input: Tensor, length: usize) -> TractResult<Vec<f32>> {
        let output = self.0.run(tvec!(input.into()))?;
        let values: Vec<f32> = output
            .first()
            .ok_or_else(|| format_err!("scene model has no output"))?
            .to_plain_array_view::<f32>()?
            .iter()
            .copied()
            .collect();
        ensure!(values.len() == length, "unexpected scene output length");
        Ok(values)
    }
}

/// The small ImageNet classifier.
pub(crate) struct MobileNet(Network);

impl MobileNet {
    pub(crate) fn load(bytes: &[u8]) -> TractResult<Self> {
        Network::load(bytes).map(Self)
    }

    /// The class logits of one image.
    pub(crate) fn logits(&self, image: &DynamicImage) -> TractResult<Vec<f32>> {
        let input = preprocess_scene(image, MOBILENET_MEAN, MOBILENET_STD)?;
        self.0.run(input, MOBILENET_CLASSES)
    }

    pub(crate) fn nature(&self, image: &DynamicImage) -> TractResult<f32> {
        nature_share(&self.logits(image)?, &MOBILENET_NATURE)
    }
}

/// Precomputed text side of TinyCLIP.
struct Prompts {
    /// One row of `EMBEDDING` values per prompt.
    text: Vec<f32>,
    /// Row numbers of the nature prompts.
    nature: Vec<usize>,
}

impl Prompts {
    fn parse(text: &[u8], classes: &str) -> TractResult<Self> {
        let mut rows = 0usize;
        let mut nature = Vec::new();
        for (row, line) in classes.lines().enumerate() {
            let group = line
                .split_once('\t')
                .filter(|(group, prompt)| GROUPS.contains(group) && !prompt.is_empty())
                .map(|(group, _)| group)
                .ok_or_else(|| format_err!("invalid line in the scene classes"))?;
            if Some(&group) == GROUPS.first() {
                nature.push(row);
            }
            rows += 1;
        }
        ensure!(!nature.is_empty(), "the scene classes have no nature row");
        ensure!(
            rows.checked_mul(EMBEDDING * size_of::<f32>()) == Some(text.len()),
            "the scene text embeddings have an unexpected length"
        );
        let text: Vec<f32> = text
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect();
        ensure!(
            text.iter().all(|value| value.is_finite()),
            "the scene text embeddings have non-finite values"
        );
        Ok(Self { text, nature })
    }

    fn nature(&self, embedding: &[f32]) -> TractResult<f32> {
        let logits: Vec<f32> = self
            .text
            .as_chunks::<EMBEDDING>()
            .0
            .iter()
            .map(|row| LOGIT_SCALE * row.iter().zip(embedding).map(|(a, b)| a * b).sum::<f32>())
            .collect();
        nature_share(&logits, &self.nature)
    }
}

/// The large zero-shot classifier.
pub(crate) struct TinyClip {
    network: Network,
    prompts: Prompts,
}

impl TinyClip {
    /// Loads the image model, the text embeddings and the prompt classes.
    pub(crate) fn load(model: &[u8], text: &[u8], classes: &str) -> TractResult<Self> {
        Ok(Self {
            prompts: Prompts::parse(text, classes)?,
            network: Network::load(model)?,
        })
    }

    /// The image embedding of one image.
    pub(crate) fn embedding(&self, image: &DynamicImage) -> TractResult<Vec<f32>> {
        let input = preprocess_scene(image, TINYCLIP_MEAN, TINYCLIP_STD)?;
        self.network.run(input, EMBEDDING)
    }

    pub(crate) fn nature(&self, image: &DynamicImage) -> TractResult<f32> {
        self.prompts.nature(&self.embedding(image)?)
    }
}

/// The loaded models of one variant.
pub(crate) enum SceneModels {
    Cascade(MobileNet, TinyClip),
    MobileNet(MobileNet),
    TinyClip(TinyClip),
}

impl SceneModels {
    /// Loads the variant that the manifest lists, through the platform's asset reader.
    pub(crate) fn load(
        manifest: &str,
        read: &dyn Fn(&str) -> io::Result<Vec<u8>>,
    ) -> Result<Self, RecognitionError> {
        let small = |file| -> Result<MobileNet, RecognitionError> {
            let bytes = read(file)?;
            model_result(|| MobileNet::load(&bytes))
        };
        let large = |files: LargeFiles<'_>| -> Result<TinyClip, RecognitionError> {
            let model = read(files.model)?;
            let text = read(files.text)?;
            let classes = String::from_utf8(read(files.classes)?)
                .map_err(|_| RecognitionError::SceneModel)?;
            model_result(|| TinyClip::load(&model, &text, &classes))
        };
        Ok(match scene_files(manifest)? {
            SceneFiles::Cascade(prefilter, files) => {
                Self::Cascade(small(prefilter)?, large(files)?)
            }
            SceneFiles::MobileNet(file) => Self::MobileNet(small(file)?),
            SceneFiles::TinyClip(files) => Self::TinyClip(large(files)?),
        })
    }

    /// The nature share of one image, 0 if the cascade rejects it. `large_runs` counts the calls of the large model;
    /// `prefilter_threshold` only affects the cascade.
    pub(crate) fn nature(
        &self,
        image: &DynamicImage,
        prefilter_threshold: f32,
        large_runs: &AtomicU64,
    ) -> TractResult<f32> {
        let run_large = |model: &TinyClip| {
            large_runs.fetch_add(1, Ordering::Relaxed);
            model.nature(image)
        };
        match self {
            Self::Cascade(small, large) => {
                ensure!(
                    (0.0..=1.0).contains(&prefilter_threshold),
                    "invalid prefilter threshold"
                );
                let share = small.nature(image)?;
                cascade(share, prefilter_threshold, || run_large(large))
            }
            Self::MobileNet(model) => model.nature(image),
            Self::TinyClip(model) => run_large(model),
        }
    }
}

/// Turns a model loading error or panic into a [`RecognitionError`].
fn model_result<T>(load: impl FnOnce() -> TractResult<T>) -> Result<T, RecognitionError> {
    catch_unwind(AssertUnwindSafe(load))
        .map_err(|_| RecognitionError::SceneModel)?
        .map_err(|_| RecognitionError::SceneModel)
}

/// The gate of the cascade: `large` runs only for candidates, every other photo
/// gets the nature share 0.
pub(crate) fn cascade(
    prefilter: f32,
    threshold: f32,
    large: impl FnOnce() -> TractResult<f32>,
) -> TractResult<f32> {
    if prefilter >= threshold {
        large()
    } else {
        Ok(0.0)
    }
}

/// Squashes the whole image to the square model input (nothing is cropped away)
/// and returns it as NCHW RGB, normalised with `mean` and `std`.
pub(crate) fn preprocess_scene(
    image: &DynamicImage,
    mean: [f32; 3],
    std: [f32; 3],
) -> TractResult<Tensor> {
    ensure!(image.width() > 0 && image.height() > 0, "empty image");
    let resized = image::imageops::resize(&image.to_rgb8(), SIZE, SIZE, FilterType::Triangle);
    let mut data = Vec::with_capacity(3 * (SIZE * SIZE) as usize);
    for (channel, (mean, std)) in mean.into_iter().zip(std).enumerate() {
        data.extend(resized.pixels().map(|pixel| {
            let value = pixel.0.get(channel).copied().unwrap_or_default();
            (f32::from(value) / 255.0 - mean) / std
        }));
    }
    Tensor::from_shape(&[1, 3, SIZE as usize, SIZE as usize], &data)
}

/// Summed softmax probability of the `nature` indices.
fn nature_share(logits: &[f32], nature: &[usize]) -> TractResult<f32> {
    ensure!(
        !logits.is_empty() && logits.iter().all(|value| value.is_finite()),
        "invalid logits"
    );
    // Subtracting the maximum keeps the exponentials finite.
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let exponential = |value: &f32| f64::from(*value - max).exp();
    let total: f64 = logits.iter().map(exponential).sum();
    let mut share = 0.0;
    for &index in nature {
        let value = logits
            .get(index)
            .ok_or_else(|| format_err!("nature class outside the logits"))?;
        share += exponential(value);
    }
    Ok((share / total) as f32)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use image::{DynamicImage, Rgb, RgbImage};

    use super::{super::tests::read_model, *};

    const HEADER: &str = "role\tfile\tsha256\tbytes\tlicence\tsource_url\tsource_sha256";
    const TOLERANCE: f32 = 0.01;

    fn manifest(roles: &[&str]) -> String {
        roles.iter().fold(HEADER.to_owned(), |text, role| {
            format!("{text}\n{role}\t{role}.bin\ta\t1\tMIT\tsource\ta")
        })
    }

    fn repo_manifest() -> String {
        String::from_utf8(read_model("manifest.tsv").unwrap()).unwrap()
    }

    fn repo_models() -> SceneModels {
        SceneModels::load(&repo_manifest(), &read_model).unwrap()
    }

    /// The deterministic input described in the reference files.
    fn pattern() -> DynamicImage {
        let data = (0..512 * 384 * 3usize)
            .map(|index| (index * 7919 % 256) as u8)
            .collect();
        DynamicImage::ImageRgb8(RgbImage::from_raw(512, 384, data).unwrap())
    }

    #[test]
    fn variant_follows_the_manifest() {
        let all = ["scene_prefilter", "scene", "scene_text", "scene_classes"];
        assert!(matches!(
            scene_files(&manifest(&all)),
            Ok(SceneFiles::Cascade(..))
        ));
        assert!(matches!(
            scene_files(&manifest(&["faces", "scene_prefilter"])),
            Ok(SceneFiles::MobileNet("scene_prefilter.bin"))
        ));
        assert!(matches!(
            scene_files(&manifest(&["scene", "scene_text", "scene_classes"])),
            Ok(SceneFiles::TinyClip(_))
        ));
        for incomplete in [
            &[][..],
            &["faces"],
            &["scene"],
            &["scene", "scene_text"],
            &["scene_prefilter", "scene_classes"],
            &["scene_prefilter", "scene", "scene_text"],
            &["scene_prefilter", "scene_prefilter"],
        ] {
            assert!(
                scene_files(&manifest(incomplete)).is_err(),
                "{incomplete:?}"
            );
        }
    }

    #[test]
    fn scenes_match_the_reference_values() {
        // Relative to this file, so it also resolves when included through `#[path]`.
        let rows: Vec<Vec<&str>> =
            include_str!("../../../../tools/recognition-bench/reference/scenes.tsv")
                .lines()
                .filter(|line| !line.starts_with('#') && !line.is_empty())
                .map(|line| line.split('\t').collect())
                .collect();
        assert_eq!(rows.len(), 2);
        let SceneModels::Cascade(small, large) = repo_models() else {
            std::panic::panic_any("the repository ships the cascade");
        };
        let image = pattern();
        for (name, nature, output) in [
            (
                "mobilenetv4",
                small.nature(&image).unwrap(),
                small.logits(&image).unwrap(),
            ),
            (
                "tinyclip",
                large.nature(&image).unwrap(),
                large.embedding(&image).unwrap(),
            ),
        ] {
            let row = rows.iter().find(|row| row.first() == Some(&name)).unwrap();
            let actual: Vec<f32> = [nature]
                .into_iter()
                .chain(output.into_iter().take(8))
                .collect();
            let expected = row.get(1..).unwrap();
            assert_eq!(actual.len(), expected.len(), "{name}");
            for (actual, expected) in actual.iter().zip(expected) {
                let expected: f32 = expected.parse().unwrap();
                assert!(
                    (actual - expected).abs() <= TOLERANCE,
                    "{name}: {actual} instead of {expected}"
                );
            }
        }
    }

    #[test]
    fn cascade_skips_the_large_model_below_the_threshold() {
        let models = repo_models();
        let calls = AtomicU64::new(0);
        // The reference pattern has a nature share of 0.002.
        let nature = models.nature(&pattern(), 0.2, &calls).unwrap();
        assert!(nature.abs() < 1e-6);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let nature = models.nature(&pattern(), 0.0, &calls).unwrap();
        assert!((nature - 0.027_676).abs() <= TOLERANCE);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(models.nature(&pattern(), f32::NAN, &calls).is_err());
    }

    #[test]
    fn cascade_gate_includes_the_threshold() {
        let mut calls = 0;
        let nature = [0.001, 0.5, 0.03, 0.019, 0.02, f32::NAN].map(|share| {
            cascade(share, 0.02, || {
                calls += 1;
                Ok(0.9)
            })
            .unwrap()
        });
        assert_eq!(calls, 3);
        for (value, expected) in nature.iter().zip([0.0, 0.9, 0.9, 0.0, 0.9, 0.0]) {
            assert!((value - expected).abs() < 1e-6);
        }
    }

    #[test]
    fn softmax_nature_share() {
        // exp of the logits is 1, 2, 3, 4.
        let logits = [0.0, 2.0f32.ln(), 3.0f32.ln(), 4.0f32.ln()];
        assert!((nature_share(&logits, &[1, 3]).unwrap() - 0.6).abs() < 1e-5);
        let large = logits.map(|value| value + 1000.0);
        assert!((nature_share(&large, &[1, 3]).unwrap() - 0.6).abs() < 1e-3);
        assert!(nature_share(&[], &[]).is_err());
        assert!(nature_share(&[0.0, f32::NAN], &[0]).is_err());
        assert!(nature_share(&logits, &[4]).is_err());
    }

    #[test]
    fn resize_squashes_the_whole_image() {
        let red = Rgb([255, 0, 0]);
        let grey = Rgb([128, 128, 128]);
        for (width, height) in [(64, 16), (16, 64), (1, 1)] {
            let image = RgbImage::from_fn(width, height, |x, y| {
                let border = x == 0 || y == 0 || x >= width - 1 || y >= height - 1;
                if border { red } else { grey }
            });
            let tensor =
                preprocess_scene(&DynamicImage::ImageRgb8(image), [0.0; 3], [1.0; 3]).unwrap();
            let values = tensor.to_plain_array_view::<f32>().unwrap();
            assert_eq!(values.shape(), [1, 3, 224, 224]);
            // The corner keeps the border colour: nothing was cropped away.
            assert!((values.get([0, 0, 0, 0]).unwrap() - 1.0).abs() < 1e-3);
            assert!(values.get([0, 1, 0, 0]).unwrap().abs() < 1e-3);
        }
        let empty = DynamicImage::ImageRgb8(RgbImage::new(0, 4));
        assert!(preprocess_scene(&empty, [0.0; 3], [1.0; 3]).is_err());
    }

    #[test]
    fn embedding_file_with_wrong_length_is_rejected() {
        let classes = "nature\tlake\ncity\tstreet\n";
        let length = 2 * 512 * 4;
        assert!(Prompts::parse(&vec![0; length], classes).is_ok());
        for wrong in [0, length - 1, length - 4, length + 4] {
            assert!(Prompts::parse(&vec![0; wrong], classes).is_err());
        }
        let mut infinite = vec![0; length];
        infinite.splice(..4, f32::INFINITY.to_le_bytes());
        assert!(Prompts::parse(&infinite, classes).is_err());
        for invalid in [
            "",
            "city\tstreet\ncity\tpark\n",
            "water\tlake\nnature\tsea\n",
        ] {
            assert!(Prompts::parse(&vec![0; length], invalid).is_err());
        }
    }
}
