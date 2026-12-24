use std::{
    path::Path,
    process::Command,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};

use image::{DynamicImage, Rgb, RgbImage};

use crate::{
    faces,
    recognition::{FACE_SCORE, faces::FaceModel},
    scenes::{MotifModel, MotifPolicy, PREFILTER_THRESHOLD, SCORES, SceneModel, SceneVariant},
};

/// Everything `sizes` reports.
const MODEL_FILES: [&str; 5] = [
    "face_detection_yunet_2026may.onnx",
    "mobilenetv4-int8.onnx",
    "tinyclip-vision-int8.onnx",
    "scene-text.bin",
    "scene-classes.tsv",
];

/// What is timed after the faces.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Load {
    Faces,
    /// The nature value of a variant and the candidate share of its cascade.
    Scene(SceneVariant, f64),
    /// All nine scores under a policy and the candidate share of its gate.
    Motifs(MotifPolicy, f64),
}

/// The work one photo causes.
struct Pipeline {
    faces: FaceModel,
    /// The scene model that sees every photo.
    every: Option<SceneModel>,
    /// The large model of the cascade and the share of photos that reach it.
    candidates: Option<(SceneModel, f64)>,
    /// The models of a motif policy and the share of photos that pass its gate.
    motifs: Option<(MotifModel, f64)>,
}

impl Pipeline {
    fn load(models: &Path, input: usize, load: Load) -> Result<Self, Box<dyn std::error::Error>> {
        let motifs = match load {
            Load::Motifs(policy, share) => Some((MotifModel::load(models, policy)?, share)),
            Load::Faces | Load::Scene(..) => None,
        };
        let (every, candidates) = match load {
            Load::Faces | Load::Motifs(..) => (None, None),
            Load::Scene(SceneVariant::Cascade, share) => (
                Some(SceneModel::load(models, SceneVariant::MobileNet)?),
                Some((SceneModel::load(models, SceneVariant::TinyClip)?, share)),
            ),
            Load::Scene(variant, _) => (Some(SceneModel::load(models, variant)?), None),
        };
        Ok(Self {
            faces: faces::load(models, input)?,
            every,
            candidates,
            motifs,
        })
    }

    /// `number` counts the photos of one worker and spreads the candidates evenly. For a motif
    /// policy the result is the nine scores and whether the large model ran.
    fn process(&self, image: &DynamicImage, number: u64) -> Result<Motifs, String> {
        let text = |error: tract_onnx::prelude::TractError| error.to_string();
        self.faces.detect(image, FACE_SCORE).map_err(text)?;
        if let Some(model) = &self.every {
            model.classify(image, PREFILTER_THRESHOLD).map_err(text)?;
        }
        if let Some((model, share)) = &self.candidates
            && is_candidate(number, *share)
        {
            model.classify(image, PREFILTER_THRESHOLD).map_err(text)?;
        }
        self.motifs
            .as_ref()
            .map(|(model, share)| {
                model
                    .scores(image, is_candidate(number, *share))
                    .map_err(text)
            })
            .transpose()
    }
}

type Motifs = Option<([f32; SCORES], bool)>;

fn is_candidate(number: u64, share: f64) -> bool {
    (number.saturating_add(1) as f64 * share).floor() > (number as f64 * share).floor()
}

#[derive(Default)]
struct Times {
    images: u64,
    /// Photos for which a motif policy ran the large model.
    large_runs: u64,
    total: Duration,
    first_images: u64,
    first: Duration,
    last_images: u64,
    last: Duration,
}

impl Times {
    fn observe(&mut self, duration: Duration, elapsed: Duration, limit: Duration) {
        self.images += 1;
        self.total += duration;
        if elapsed < Duration::from_secs(10) {
            self.first_images += 1;
            self.first += duration;
        }
        if elapsed >= limit.saturating_sub(Duration::from_secs(10)) {
            self.last_images += 1;
            self.last += duration;
        }
    }

    fn combine(&mut self, worker: Self) {
        self.images += worker.images;
        self.large_runs += worker.large_runs;
        self.total += worker.total;
        self.first_images += worker.first_images;
        self.first += worker.first;
        self.last_images += worker.last_images;
        self.last += worker.last;
    }
}

fn test_image(worker: usize) -> DynamicImage {
    let image = RgbImage::from_fn(512, 384, |x, y| {
        let value =
            (x.wrapping_mul(31) ^ y.wrapping_mul(17) ^ (worker as u32).wrapping_mul(13)) as u8;
        Rgb([value, value.wrapping_add(89), value.wrapping_add(173)])
    });
    DynamicImage::ImageRgb8(image)
}

fn worker(
    pipeline: Arc<Pipeline>,
    ready: Arc<Barrier>,
    index: usize,
    limit: Duration,
) -> Result<Times, String> {
    let image = test_image(index);
    ready.wait();
    let start = Instant::now();
    let mut times = Times::default();
    while start.elapsed() < limit {
        let elapsed = start.elapsed();
        let before = Instant::now();
        let motifs = pipeline.process(&image, times.images)?;
        times.large_runs += u64::from(motifs.is_some_and(|(_, large)| large));
        times.observe(before.elapsed(), elapsed, limit);
    }
    Ok(times)
}

fn benchmark(
    pipeline: &Arc<Pipeline>,
    threads: usize,
    limit: Duration,
) -> Result<(Times, Duration), String> {
    thread::scope(|scope| {
        let ready = Arc::new(Barrier::new(threads + 1));
        let mut handles = Vec::with_capacity(threads);
        for index in 0..threads {
            let pipeline = Arc::clone(pipeline);
            let ready = Arc::clone(&ready);
            handles.push(scope.spawn(move || worker(pipeline, ready, index, limit)));
        }
        ready.wait();
        let start = Instant::now();
        let mut times = Times::default();
        for handle in handles {
            times.combine(handle.join().map_err(|_| "worker panicked")??);
        }
        Ok((times, start.elapsed()))
    })
}

fn average_ms(duration: Duration, count: u64) -> f64 {
    if count == 0 {
        0.0
    } else {
        duration.as_secs_f64() * 1000.0 / count as f64
    }
}

pub(crate) fn run(
    models: &Path,
    input: usize,
    threads: &str,
    seconds: u64,
    load: Load,
) -> Result<(), Box<dyn std::error::Error>> {
    if !(1..=3600).contains(&seconds) {
        return Err("invalid duration".into());
    }
    let threads = threads
        .split(',')
        .map(str::parse::<usize>)
        .collect::<Result<Vec<_>, _>>()?;
    if threads.is_empty() || threads.iter().any(|threads| ![1, 4].contains(threads)) {
        return Err("thread counts must be 1 or 4".into());
    }
    let pipeline = Arc::new(Pipeline::load(models, input, load)?);
    let label = match load {
        Load::Faces => "model=faces".into(),
        Load::Motifs(policy, share) => format!(
            "model=faces+motifs policy={} candidate_share={share}",
            policy.name()
        ),
        Load::Scene(variant, share) => {
            let share = match variant {
                SceneVariant::Cascade => share.to_string(),
                _ => "-".into(),
            };
            format!(
                "model=faces+scene variant={} candidate_share={share}",
                variant.letter()
            )
        }
    };
    for threads in threads {
        let (times, elapsed) = benchmark(&pipeline, threads, Duration::from_secs(seconds))?;
        if times.images == 0 {
            return Err("no completed inference".into());
        }
        let throughput_ms = average_ms(elapsed, times.images);
        let large_runs = match load {
            Load::Motifs(..) => format!(
                " large_runs={} candidate_fraction={:.4}",
                times.large_runs,
                times.large_runs as f64 / times.images as f64
            ),
            Load::Faces | Load::Scene(..) => String::new(),
        };
        println!(
            "time {label} input={input} threads={threads} seconds={seconds}{large_runs} images={} per_image_worker_ms={:.3} throughput_ms={throughput_ms:.3} first10s_ms={:.3} last10s_ms={:.3} for3000_s={:.3}",
            times.images,
            average_ms(times.total, times.images),
            average_ms(times.first, times.first_images),
            average_ms(times.last, times.last_images),
            throughput_ms * 3.0
        );
    }
    Ok(())
}

/// File size and gzip size (as packed into an APK) of every model file.
pub(crate) fn sizes(models: &Path) -> Result<(), Box<dyn std::error::Error>> {
    for file in MODEL_FILES {
        let path = models.join(file);
        let bytes = std::fs::metadata(&path)?.len();
        // The system tool avoids a compression crate for this one number.
        let packed = Command::new("gzip")
            .args(["-9", "-n", "-c"])
            .arg(&path)
            .output()?;
        if !packed.status.success() {
            return Err("gzip failed".into());
        }
        println!(
            "size file={file} bytes={bytes} gzip_bytes={}",
            packed.stdout.len()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_models::TestModels;

    #[test]
    fn first_and_last_windows_measure_worker_times() {
        let mut times = Times::default();
        let limit = Duration::from_secs(60);
        times.observe(Duration::from_millis(10), Duration::from_secs(1), limit);
        times.observe(Duration::from_millis(20), Duration::from_secs(30), limit);
        times.observe(Duration::from_millis(30), Duration::from_secs(55), limit);
        assert_eq!(times.images, 3);
        assert!((average_ms(times.first, times.first_images) - 10.0).abs() < 1e-6);
        assert!((average_ms(times.last, times.last_images) - 30.0).abs() < 1e-6);
    }

    #[test]
    fn motif_timing_reports_nine_scores() {
        let models = TestModels::new();
        let image = test_image(0);
        let load = |policy, share| {
            Arc::new(Pipeline::load(models.path(), 320, Load::Motifs(policy, share)).unwrap())
        };
        let mut reference = None;
        for (policy, share, expected_large) in [
            (MotifPolicy::Full, 1.0, 8),
            (MotifPolicy::FullWithNature, 1.0, 8),
            (MotifPolicy::OldGate, 0.25, 2),
            (MotifPolicy::OldGate, 0.0, 0),
        ] {
            let pipeline = load(policy, share);
            let mut large_runs = 0;
            for number in 0..8 {
                let (scores, large) = pipeline.process(&image, number).unwrap().unwrap();
                assert_eq!(scores.len(), 9);
                assert!(scores.iter().all(|score| (0.0..=1.0).contains(score)));
                if !large {
                    assert_eq!(scores, [0.0; SCORES]);
                } else {
                    // Every policy computes the same motif values; the app gates only nature.
                    let full = *reference.get_or_insert(scores);
                    assert_eq!(scores[1..], full[1..]);
                }
                large_runs += u64::from(large);
            }
            assert_eq!(large_runs, expected_large, "{}", policy.name());
        }
        // The timed loop counts the large runs of all workers.
        let (times, _) = benchmark(
            &load(MotifPolicy::FullWithNature, 1.0),
            4,
            Duration::from_millis(200),
        )
        .unwrap();
        assert!(times.images > 0);
        assert_eq!(times.large_runs, times.images);
    }
}
