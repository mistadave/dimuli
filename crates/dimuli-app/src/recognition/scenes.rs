//! Scene models: how likely a photo shows nature or one of the motifs. Also used by the comparison program.

use std::{
    io::{self, Cursor},
    ops::Range,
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
/// Prompt groups of the class file, in this order and each in one block. The first [`NATURE_GROUPS`]
/// are the prompt set of the nature value, then one positive and one negative group per motif.
const GROUPS: [&str; 20] = [
    "nature",
    "city",
    "people",
    "other",
    "mountain_pos",
    "mountain_neg",
    "beach_pos",
    "beach_neg",
    "city_pos",
    "city_neg",
    "water_pos",
    "water_neg",
    "forest_pos",
    "forest_neg",
    "animal_pos",
    "animal_neg",
    "food_pos",
    "food_neg",
    "sunset_pos",
    "sunset_neg",
];
/// Fixed row counts of the nature prompt set: the calibrated nature value depends on its denominator.
const NATURE_GROUPS: [usize; 4] = [8, 4, 4, 7];
/// Upper bound of the class file.
const MAX_PROMPTS: usize = 256;
/// Number of scores per photo: nature, mountain, beach, city, water, forest, animal, food, sunset.
pub(crate) const SCORES: usize = 1 + (GROUPS.len() - NATURE_GROUPS.len()) / 2;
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
    /// Rows of the whole nature prompt set, from the first row on.
    nature_set: usize,
    /// Positive and negative rows of each motif, in score order.
    motifs: Vec<(Range<usize>, Range<usize>)>,
}

impl Prompts {
    fn parse(text: &[u8], classes: &str) -> TractResult<Self> {
        let groups = group_rows(classes)?;
        let rows = groups.last().map_or(0, |group| group.end);
        let (nature_groups, motif_groups) = groups
            .split_at_checked(NATURE_GROUPS.len())
            .ok_or_else(|| format_err!("the scene classes miss a group"))?;
        ensure!(
            nature_groups
                .iter()
                .map(ExactSizeIterator::len)
                .eq(NATURE_GROUPS),
            "the nature prompt set has an unexpected size"
        );
        let nature = nature_groups.first().cloned().unwrap_or_default().collect();
        let nature_set = nature_groups.last().map_or(0, |group| group.end);
        let motifs = motif_groups
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[positive, negative]| (positive.clone(), negative.clone()))
            .collect();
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
        Ok(Self {
            text,
            nature,
            nature_set,
            motifs,
        })
    }

    /// The scaled similarity of the embedding to every prompt.
    fn logits(&self, embedding: &[f32]) -> TractResult<Vec<f32>> {
        ensure!(
            embedding.len() == EMBEDDING && embedding.iter().all(|value| value.is_finite()),
            "invalid image embedding"
        );
        let logits: Vec<f32> = self
            .text
            .as_chunks::<EMBEDDING>()
            .0
            .iter()
            .map(|row| LOGIT_SCALE * row.iter().zip(embedding).map(|(a, b)| a * b).sum::<f32>())
            .collect();
        // Huge but finite inputs can still overflow.
        ensure!(
            logits.iter().all(|value| value.is_finite()),
            "invalid logits"
        );
        Ok(logits)
    }

    fn nature_of(&self, logits: &[f32]) -> TractResult<f32> {
        let set = logits
            .get(..self.nature_set)
            .ok_or_else(|| format_err!("nature prompts outside the logits"))?;
        nature_share(set, &self.nature)
    }

    fn nature(&self, embedding: &[f32]) -> TractResult<f32> {
        self.nature_of(&self.logits(embedding)?)
    }

    /// The nature share and one independent score per motif, in the order of [`SCORES`].
    fn scores(&self, embedding: &[f32]) -> TractResult<[f32; SCORES]> {
        let logits = self.logits(embedding)?;
        let best = |rows: &Range<usize>| -> TractResult<f32> {
            logits
                .get(rows.clone())
                .and_then(|values| values.iter().copied().reduce(f32::max))
                .ok_or_else(|| format_err!("motif prompts outside the logits"))
        };
        let mut scores = [0.0; SCORES];
        let (nature, motifs) = scores
            .split_first_mut()
            .ok_or_else(|| format_err!("no scores"))?;
        *nature = self.nature_of(&logits)?;
        for (score, (positive, negative)) in motifs.iter_mut().zip(&self.motifs) {
            // Two-way softmax of the best positive and negative prompt; an overflow of exp gives 0.
            let margin = f64::from(best(negative)?) - f64::from(best(positive)?);
            *score = (1.0 / (1.0 + margin.exp())) as f32;
        }
        Ok(scores)
    }
}

/// The rows of every group in [`GROUPS`]; each group must be one non-empty block in that order.
fn group_rows(classes: &str) -> TractResult<Vec<Range<usize>>> {
    let mut groups: Vec<Range<usize>> = Vec::with_capacity(GROUPS.len());
    for (row, line) in classes.lines().enumerate() {
        ensure!(row < MAX_PROMPTS, "the scene classes have too many rows");
        let (group, _) = line
            .split_once('\t')
            .filter(|(_, prompt)| !prompt.is_empty())
            .ok_or_else(|| format_err!("invalid line in the scene classes"))?;
        let current = groups
            .len()
            .checked_sub(1)
            .and_then(|last| GROUPS.get(last));
        match groups.last_mut() {
            Some(rows) if current == Some(&group) => rows.end = row + 1,
            _ => {
                ensure!(
                    GROUPS.get(groups.len()) == Some(&group),
                    "unexpected group in the scene classes"
                );
                groups.push(row..row + 1);
            }
        }
    }
    ensure!(
        groups.len() == GROUPS.len(),
        "the scene classes miss a group"
    );
    Ok(groups)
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

    /// The raw scores of one image from a single embedding, in the order of [`SCORES`].
    pub(crate) fn scores(&self, image: &DynamicImage) -> TractResult<[f32; SCORES]> {
        self.prompts.scores(&self.embedding(image)?)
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

    /// All scores of one image, `None` for the small model alone, which cannot judge motifs.
    /// Unlike [`SceneModels::nature`], the cascade runs the large model for every photo: the
    /// prefilter only knows nature, so it gates the nature score and no motif.
    pub(crate) fn scores(
        &self,
        image: &DynamicImage,
        prefilter_threshold: f32,
        large_runs: &AtomicU64,
    ) -> TractResult<Option<[f32; SCORES]>> {
        let run_large = |model: &TinyClip| {
            large_runs.fetch_add(1, Ordering::Relaxed);
            model.scores(image)
        };
        match self {
            Self::Cascade(small, large) => {
                ensure!(
                    (0.0..=1.0).contains(&prefilter_threshold),
                    "invalid prefilter threshold"
                );
                let share = small.nature(image)?;
                let mut scores = run_large(large)?;
                if let Some(nature) = scores.first_mut() {
                    *nature = cascade(share, prefilter_threshold, || Ok(*nature))?;
                }
                Ok(Some(scores))
            }
            Self::MobileNet(_) => Ok(None),
            Self::TinyClip(model) => run_large(model).map(Some),
        }
    }
}

/// So far only the comparison program and the tests ask for motif scores; this reference keeps
/// the app build free of dead-code warnings until the scan uses them.
const _: ScoresMethod = SceneModels::scores;
type ScoresMethod =
    fn(&SceneModels, &DynamicImage, f32, &AtomicU64) -> TractResult<Option<[f32; SCORES]>>;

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

    // Relative to this file, so it also resolves when included through `#[path]`.
    const REFERENCE: &str =
        include_str!("../../../../tools/recognition-bench/reference/scenes.tsv");

    fn reference_rows() -> Vec<Vec<&'static str>> {
        REFERENCE
            .lines()
            .filter(|line| !line.starts_with('#') && !line.is_empty())
            .map(|line| line.split('\t').collect())
            .collect()
    }

    fn reference_row(name: &str) -> Vec<f32> {
        let rows = reference_rows();
        let row = rows.iter().find(|row| row.first() == Some(&name)).unwrap();
        let values = row.get(1..).unwrap();
        values.iter().map(|value| value.parse().unwrap()).collect()
    }

    #[test]
    fn scenes_match_the_reference_values() {
        let rows = reference_rows();
        assert_eq!(rows.len(), 3);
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
            let actual: Vec<f32> = [nature]
                .into_iter()
                .chain(output.into_iter().take(8))
                .collect();
            let expected = reference_row(name);
            assert_eq!(actual.len(), expected.len(), "{name}");
            for (actual, expected) in actual.iter().zip(expected) {
                assert!(
                    (actual - expected).abs() <= TOLERANCE,
                    "{name}: {actual} instead of {expected}"
                );
            }
        }
    }

    /// A class file with the given row count per group.
    fn classes(counts: &[(&str, usize)]) -> String {
        counts
            .iter()
            .flat_map(|(group, count)| (0..*count).map(move |row| format!("{group}\tp{row}\n")))
            .collect()
    }

    fn valid_counts() -> Vec<(&'static str, usize)> {
        let nature = NATURE_GROUPS.into_iter();
        GROUPS
            .into_iter()
            .zip(nature.chain(std::iter::repeat(2)))
            .collect()
    }

    fn zero_text(counts: &[(&str, usize)]) -> Vec<u8> {
        let rows: usize = counts.iter().map(|(_, count)| count).sum();
        vec![0; rows * EMBEDDING * size_of::<f32>()]
    }

    /// Sets one value of one row of the text embeddings.
    fn set_value(text: &mut [u8], row: usize, column: usize, value: f32) {
        let start = (row * EMBEDDING + column) * size_of::<f32>();
        text.get_mut(start..start + size_of::<f32>())
            .unwrap()
            .copy_from_slice(&value.to_le_bytes());
    }

    fn rejected(counts: &[(&str, usize)]) -> bool {
        Prompts::parse(&zero_text(counts), &classes(counts)).is_err()
    }

    #[test]
    fn motif_prompt_validation_and_reference() {
        let valid = valid_counts();
        assert!(!rejected(&valid));

        let mut swapped = valid.clone();
        swapped.swap(4, 5);
        assert!(rejected(&swapped), "wrong order");
        let mut unknown = valid.clone();
        unknown.get_mut(6).unwrap().0 = "desert_pos";
        assert!(rejected(&unknown), "wrong group");
        let mut split = valid.clone();
        split.push(("mountain_pos", 1));
        assert!(rejected(&split), "group in two blocks");
        for index in 0..valid.len() {
            let mut missing = valid.clone();
            missing.remove(index);
            assert!(rejected(&missing), "missing {index}");
        }
        for index in 0..NATURE_GROUPS.len() {
            let mut changed = valid.clone();
            changed.get_mut(index).unwrap().1 += 1;
            assert!(rejected(&changed), "nature set size {index}");
        }
        let mut huge = valid.clone();
        huge.last_mut().unwrap().1 = MAX_PROMPTS;
        assert!(rejected(&huge), "too many rows");
        assert!(Prompts::parse(&[], "").is_err());
        assert!(Prompts::parse(&zero_text(&valid), "nature\t\n").is_err());

        let text = zero_text(&valid);
        let names = classes(&valid);
        // Row 0 is a nature prompt, rows 23/25 are the mountain pair, rows 27/29 the beach pair.
        let mut crafted = text.clone();
        set_value(&mut crafted, 0, 0, 0.01);
        set_value(&mut crafted, 24, 0, 0.02);
        set_value(&mut crafted, 29, 0, 1.0);
        let prompts = Prompts::parse(&crafted, &names).unwrap();
        let mut embedding = vec![0.0; EMBEDDING];
        embedding[..1].fill(1.0);
        let scores = prompts.scores(&embedding).unwrap();
        let e = std::f32::consts::E;
        let expected = [
            // e^1 for one nature row against 22 rows of e^0.
            (e + 7.0) / (e + 22.0),
            // The best positive prompt has logit 2, the best negative one 0.
            e * e / (e * e + 1.0),
            // The negative prompt wins by 100.
            0.0,
            0.5,
            0.5,
            0.5,
            0.5,
            0.5,
            0.5,
        ];
        for (score, expected) in scores.iter().zip(expected) {
            assert!((score - expected).abs() < 1e-5, "{score} {expected}");
        }
        assert!((prompts.nature(&embedding).unwrap() - expected[0]).abs() < 1e-5);

        for length in [0, EMBEDDING - 1, EMBEDDING + 1] {
            assert!(prompts.scores(&vec![0.0; length]).is_err());
        }
        for value in [f32::NAN, f32::INFINITY, f32::MAX] {
            assert!(prompts.scores(&vec![value; EMBEDDING]).is_err(), "{value}");
        }

        // The shipped files against the values computed independently with ONNX Runtime.
        let expected = reference_row("tinyclip_scores");
        let SceneModels::Cascade(_, large) = repo_models() else {
            std::panic::panic_any("the repository ships the cascade");
        };
        let scores = large.scores(&pattern()).unwrap();
        assert_eq!(expected.len(), scores.len());
        for (score, expected) in scores.iter().zip(expected) {
            assert!((score - expected).abs() <= TOLERANCE, "{score} {expected}");
        }
        assert!((scores[0] - reference_row("tinyclip")[0]).abs() <= TOLERANCE);
    }

    #[test]
    fn scores_gate_only_nature_with_the_prefilter() {
        let calls = AtomicU64::new(0);
        let models = repo_models();
        let gated = models.scores(&pattern(), 0.2, &calls).unwrap().unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let open = models.scores(&pattern(), 0.0, &calls).unwrap().unwrap();
        assert!(gated[0].abs() < 1e-6 && open[0] > 0.0);
        assert_eq!(gated[1..], open[1..]);
        assert!(gated.iter().all(|score| (0.0..=1.0).contains(score)));
        assert!(models.scores(&pattern(), f32::NAN, &calls).is_err());

        let SceneModels::Cascade(small, large) = models else {
            std::panic::panic_any("the repository ships the cascade");
        };
        let large_only = SceneModels::TinyClip(large);
        assert_eq!(
            large_only.scores(&pattern(), 0.2, &calls).unwrap(),
            Some(open)
        );
        let small_only = SceneModels::MobileNet(small);
        let before = calls.load(Ordering::Relaxed);
        assert_eq!(small_only.scores(&pattern(), 0.2, &calls).unwrap(), None);
        assert_eq!(calls.load(Ordering::Relaxed), before);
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
        let valid = valid_counts();
        let text = zero_text(&valid);
        let names = classes(&valid);
        assert!(Prompts::parse(&text, &names).is_ok());
        for wrong in [0, text.len() - 1, text.len() - 4, text.len() + 4] {
            assert!(Prompts::parse(&vec![0; wrong], &names).is_err(), "{wrong}");
        }
        for value in [f32::NAN, f32::INFINITY] {
            let mut broken = text.clone();
            set_value(&mut broken, 30, 7, value);
            assert!(Prompts::parse(&broken, &names).is_err(), "{value}");
        }
    }
}
