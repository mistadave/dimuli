//! Scene models of the recognition comparison: how likely a photo shows nature.

use std::{path::Path, sync::Arc};

use image::{DynamicImage, imageops::FilterType};
use tract_onnx::prelude::*;
use tract_onnx::tract_core::internal::{ensure, format_err};

const MOBILENET_FILE: &str = "mobilenetv4-int8.onnx";
const TINYCLIP_FILE: &str = "tinyclip-vision-int8.onnx";
const TEXT_FILE: &str = "scene-text.bin";
const CLASSES_FILE: &str = "scene-classes.tsv";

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
/// Rows of `scene-text.bin` and `scene-classes.tsv`, one per prompt.
const PROMPTS: usize = 23;
/// Prompt groups written by `export_tinyclip.py`; only the first one is nature.
const GROUPS: [&str; 4] = ["nature", "city", "people", "other"];
/// CLIP's logit scale, applied to the similarities before the softmax.
const LOGIT_SCALE: f32 = 100.0;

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

/// Result for one photo.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Scene {
    /// Nature share of the deciding model, 0 if the cascade rejected the photo.
    pub(crate) nature: f32,
    /// MobileNetV4 share that gated the cascade, `None` for single models.
    pub(crate) prefilter: Option<f32>,
}

struct Network(Arc<TypedRunnableModel>);

impl Network {
    fn load(path: &Path) -> TractResult<Self> {
        let size = SIZE as usize;
        let model = tract_onnx::onnx()
            .model_for_path(path)?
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

struct MobileNet(Network);

impl MobileNet {
    fn load(directory: &Path) -> TractResult<Self> {
        Network::load(&directory.join(MOBILENET_FILE)).map(Self)
    }

    fn logits(&self, image: &DynamicImage) -> TractResult<Vec<f32>> {
        let input = preprocess_scene(image, MOBILENET_MEAN, MOBILENET_STD)?;
        self.0.run(input, MOBILENET_CLASSES)
    }

    fn nature(&self, image: &DynamicImage) -> TractResult<f32> {
        nature_share(&self.logits(image)?, &MOBILENET_NATURE)
    }
}

/// Precomputed text side of TinyCLIP.
struct Prompts {
    /// `PROMPTS` rows of `EMBEDDING` values.
    text: Vec<f32>,
    /// Row numbers of the nature prompts.
    nature: Vec<usize>,
}

impl Prompts {
    fn load(directory: &Path) -> TractResult<Self> {
        Self::parse(
            &std::fs::read(directory.join(TEXT_FILE))?,
            &std::fs::read_to_string(directory.join(CLASSES_FILE))?,
        )
    }

    fn parse(text: &[u8], classes: &str) -> TractResult<Self> {
        let mut rows = 0;
        let mut nature = Vec::new();
        for (row, line) in classes.lines().enumerate() {
            let group = line
                .split_once('\t')
                .filter(|(group, prompt)| GROUPS.contains(group) && !prompt.is_empty())
                .map(|(group, _)| group)
                .ok_or_else(|| format_err!("invalid line in {CLASSES_FILE}"))?;
            if Some(&group) == GROUPS.first() {
                nature.push(row);
            }
            rows += 1;
        }
        ensure!(
            rows == PROMPTS && !nature.is_empty(),
            "{CLASSES_FILE} has unexpected rows"
        );
        ensure!(
            text.len() == PROMPTS * EMBEDDING * size_of::<f32>(),
            "{TEXT_FILE} has an unexpected length"
        );
        let text: Vec<f32> = text
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect();
        ensure!(
            text.iter().all(|value| value.is_finite()),
            "{TEXT_FILE} has non-finite values"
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

struct TinyClip {
    network: Network,
    prompts: Prompts,
}

impl TinyClip {
    fn load(directory: &Path) -> TractResult<Self> {
        Ok(Self {
            prompts: Prompts::load(directory)?,
            network: Network::load(&directory.join(TINYCLIP_FILE))?,
        })
    }

    fn embedding(&self, image: &DynamicImage) -> TractResult<Vec<f32>> {
        let input = preprocess_scene(image, TINYCLIP_MEAN, TINYCLIP_STD)?;
        self.network.run(input, EMBEDDING)
    }

    fn nature(&self, image: &DynamicImage) -> TractResult<f32> {
        self.prompts.nature(&self.embedding(image)?)
    }
}

enum Stages {
    Cascade(MobileNet, TinyClip),
    MobileNet(MobileNet),
    TinyClip(TinyClip),
}

/// The loaded models of one variant.
pub(crate) struct SceneModel(Stages);

impl SceneModel {
    pub(crate) fn load(directory: &Path, variant: SceneVariant) -> TractResult<Self> {
        Ok(Self(match variant {
            SceneVariant::Cascade => {
                Stages::Cascade(MobileNet::load(directory)?, TinyClip::load(directory)?)
            }
            SceneVariant::MobileNet => Stages::MobileNet(MobileNet::load(directory)?),
            SceneVariant::TinyClip => Stages::TinyClip(TinyClip::load(directory)?),
        }))
    }

    /// `prefilter_threshold` only affects the cascade.
    pub(crate) fn classify(
        &self,
        image: &DynamicImage,
        prefilter_threshold: f32,
    ) -> TractResult<Scene> {
        let (nature, prefilter) = match &self.0 {
            Stages::Cascade(small, large) => {
                ensure!(
                    (0.0..=1.0).contains(&prefilter_threshold),
                    "invalid prefilter threshold"
                );
                let share = small.nature(image)?;
                let nature = cascade(share, prefilter_threshold, || large.nature(image))?;
                (nature, Some(share))
            }
            Stages::MobileNet(model) => (model.nature(image)?, None),
            Stages::TinyClip(model) => (model.nature(image)?, None),
        };
        Ok(Scene { nature, prefilter })
    }
}

/// The gate of variant A: `large` runs only for candidates, every other photo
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
pub(crate) fn nature_share(logits: &[f32], nature: &[usize]) -> TractResult<f32> {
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
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use image::{Rgb, RgbImage};

    use super::*;
    use crate::faces::FaceModel;

    const TOLERANCE: f32 = 0.01;

    #[test]
    fn cascade_runs_the_large_model_only_for_candidates() {
        let shares = [0.001, 0.5, 0.03, 0.019, 0.02, f32::NAN];
        let mut calls = 0;
        let nature = shares.map(|share| {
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
        for (width, height) in [(64, 16), (16, 64)] {
            let image = RgbImage::from_fn(width, height, |x, y| {
                let border = x < 4 || y < 4 || x >= width - 4 || y >= height - 4;
                if border { red } else { grey }
            });
            let image = DynamicImage::ImageRgb8(image);
            let tensor = preprocess_scene(&image, [0.0; 3], [1.0; 3]).unwrap();
            let values = tensor.to_plain_array_view::<f32>().unwrap();
            let last = SIZE as usize - 1;
            let middle = SIZE as usize / 2;
            for (y, x) in [(0, middle), (last, middle), (middle, 0), (middle, last)] {
                assert!((values[[0, 0, y, x]] - 1.0).abs() < 1e-3);
                assert!(values[[0, 1, y, x]].abs() < 1e-3);
            }
            assert!((values[[0, 1, middle, middle]] - 128.0 / 255.0).abs() < 1e-3);
        }
    }

    #[test]
    fn embedding_file_with_wrong_length_is_rejected() {
        let classes = "nature\tlake\n".repeat(PROMPTS);
        let length = PROMPTS * EMBEDDING * 4;
        assert!(Prompts::parse(&vec![0; length], &classes).is_ok());
        for wrong in [0, length - 1, length - 4, length + 4] {
            assert!(Prompts::parse(&vec![0; wrong], &classes).is_err());
        }
        let short = "nature\tlake\n".repeat(PROMPTS - 1);
        assert!(Prompts::parse(&vec![0; length], &short).is_err());
        let unknown = "water\tlake\n".repeat(PROMPTS);
        assert!(Prompts::parse(&vec![0; length], &unknown).is_err());
    }

    /// The deterministic input described in the reference files.
    fn pattern() -> DynamicImage {
        let data = (0..512 * 384 * 3usize)
            .map(|index| (index * 7919 % 256) as u8)
            .collect();
        DynamicImage::ImageRgb8(RgbImage::from_raw(512, 384, data).unwrap())
    }

    fn rows(table: &str) -> Vec<Vec<&str>> {
        table
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
            .map(|line| line.split('\t').collect())
            .collect()
    }

    /// Returns the largest absolute difference, which must stay in tolerance.
    fn compare(label: &str, actual: &[f32], expected: &[&str]) -> f32 {
        assert_eq!(actual.len(), expected.len(), "{label}: value count");
        actual
            .iter()
            .zip(expected)
            .map(|(actual, expected)| {
                let expected: f32 = expected.parse().unwrap();
                let difference = (actual - expected).abs();
                assert!(
                    difference <= TOLERANCE,
                    "{label}: {actual} instead of {expected}"
                );
                difference
            })
            .fold(0.0, f32::max)
    }

    fn check_faces(models: &Path, image: &DynamicImage) -> f32 {
        let table = rows(include_str!("../reference/faces.tsv"));
        assert_eq!(table.len(), 27, "faces.tsv: row count");
        let mut largest = 0.0f32;
        for input in [320, 416, 512] {
            let model = FaceModel::load(models, input).unwrap();
            let (outputs, _, _) = model.raw_outputs(image).unwrap();
            let mut checked = 0;
            for row in table.iter().filter(|row| row[0] == input.to_string()) {
                let level = ["8", "16", "32"]
                    .iter()
                    .position(|stride| *stride == row[1])
                    .unwrap();
                let cell: usize = row[3].parse().unwrap();
                let class = outputs[level][cell];
                let object = outputs[level + 3][cell];
                let score = (class.clamp(0.0, 1.0) * object.clamp(0.0, 1.0)).sqrt();
                let mut actual = vec![score, class, object];
                actual.extend_from_slice(&outputs[level + 6][cell * 4..cell * 4 + 4]);
                largest = largest.max(compare("yunet", &actual, &row[4..]));
                checked += 1;
            }
            assert_eq!(checked, 9, "faces.tsv: rows for input {input}");
        }
        largest
    }

    #[test]
    fn reference_values_match() {
        let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("models");
        for file in [
            "face_detection_yunet_2026may.onnx",
            MOBILENET_FILE,
            TINYCLIP_FILE,
            TEXT_FILE,
            CLASSES_FILE,
        ] {
            assert!(
                models.join(file).is_file(),
                "model file models/{file} is missing, run scripts/build-models.sh"
            );
        }
        let image = pattern();
        println!(
            "yunet: largest difference {:e}",
            check_faces(&models, &image)
        );

        let table = rows(include_str!("../reference/scenes.tsv"));
        assert_eq!(table.len(), 2, "scenes.tsv: row count");
        let small = MobileNet::load(&models).unwrap();
        let large = TinyClip::load(&models).unwrap();
        for (name, variant, output) in [
            (
                "mobilenetv4",
                SceneVariant::MobileNet,
                small.logits(&image).unwrap(),
            ),
            (
                "tinyclip",
                SceneVariant::TinyClip,
                large.embedding(&image).unwrap(),
            ),
        ] {
            let row = table.iter().find(|row| row[0] == name).unwrap();
            let model = SceneModel::load(&models, variant).unwrap();
            let scene = model.classify(&image, PREFILTER_THRESHOLD).unwrap();
            let nature = compare(name, &[scene.nature], &row[1..2]);
            let values = compare(name, &output[..8], &row[2..]);
            println!("{name}: largest difference nature {nature:e}, outputs {values:e}");
        }
    }
}
