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
    recognition::faces::FaceModel,
    scenes::{PREFILTER_THRESHOLD, SceneModel, SceneVariant},
};

/// Everything `sizes` reports.
const MODEL_FILES: [&str; 5] = [
    "face_detection_yunet_2026may.onnx",
    "mobilenetv4-int8.onnx",
    "tinyclip-vision-int8.onnx",
    "scene-text.bin",
    "scene-classes.tsv",
];

/// The work one photo causes.
struct Pipeline {
    faces: FaceModel,
    /// The scene model that sees every photo.
    every: Option<SceneModel>,
    /// The large model of the cascade and the share of photos that reach it.
    candidates: Option<(SceneModel, f64)>,
}

impl Pipeline {
    fn load(
        models: &Path,
        input: usize,
        scene: Option<(SceneVariant, f64)>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let (every, candidates) = match scene {
            None => (None, None),
            Some((SceneVariant::Cascade, share)) => (
                Some(SceneModel::load(models, SceneVariant::MobileNet)?),
                Some((SceneModel::load(models, SceneVariant::TinyClip)?, share)),
            ),
            Some((variant, _)) => (Some(SceneModel::load(models, variant)?), None),
        };
        Ok(Self {
            faces: faces::load(models, input)?,
            every,
            candidates,
        })
    }

    /// `number` counts the photos of one worker and spreads the candidates evenly.
    fn process(&self, image: &DynamicImage, number: u64) -> Result<(), String> {
        let text = |error: tract_onnx::prelude::TractError| error.to_string();
        self.faces.detect(image, 0.6).map_err(text)?;
        if let Some(model) = &self.every {
            model.classify(image, PREFILTER_THRESHOLD).map_err(text)?;
        }
        if let Some((model, share)) = &self.candidates
            && is_candidate(number, *share)
        {
            model.classify(image, PREFILTER_THRESHOLD).map_err(text)?;
        }
        Ok(())
    }
}

fn is_candidate(number: u64, share: f64) -> bool {
    (number.saturating_add(1) as f64 * share).floor() > (number as f64 * share).floor()
}

#[derive(Default)]
struct Times {
    images: u64,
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
        pipeline.process(&image, times.images)?;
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
    scene: Option<(SceneVariant, f64)>,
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
    let pipeline = Arc::new(Pipeline::load(models, input, scene)?);
    let label = match scene {
        None => "model=faces".into(),
        Some((variant, share)) => {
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
        println!(
            "time {label} input={input} threads={threads} seconds={seconds} images={} per_image_worker_ms={:.3} throughput_ms={throughput_ms:.3} first10s_ms={:.3} last10s_ms={:.3} for3000_s={:.3}",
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
}
