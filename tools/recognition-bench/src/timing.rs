use std::{
    path::Path,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};

use image::{DynamicImage, Rgb, RgbImage};

use crate::faces::FaceModel;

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
    model: Arc<FaceModel>,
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
        model
            .detect(&image, 0.6)
            .map_err(|error| error.to_string())?;
        times.observe(before.elapsed(), elapsed, limit);
    }
    Ok(times)
}

fn benchmark(
    model: &Arc<FaceModel>,
    threads: usize,
    limit: Duration,
) -> Result<(Times, Duration), String> {
    thread::scope(|scope| {
        let ready = Arc::new(Barrier::new(threads + 1));
        let mut handles = Vec::with_capacity(threads);
        for index in 0..threads {
            let model = Arc::clone(model);
            let ready = Arc::clone(&ready);
            handles.push(scope.spawn(move || worker(model, ready, index, limit)));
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
    let model = Arc::new(FaceModel::load(models, input)?);
    for threads in threads {
        let (times, elapsed) = benchmark(&model, threads, Duration::from_secs(seconds))?;
        if times.images == 0 {
            return Err("no completed inference".into());
        }
        let throughput_ms = average_ms(elapsed, times.images);
        println!(
            "time model=faces input={input} threads={threads} seconds={seconds} images={} per_image_worker_ms={:.3} throughput_ms={throughput_ms:.3} first10s_ms={:.3} last10s_ms={:.3} for3000_s={:.3}",
            times.images,
            average_ms(times.total, times.images),
            average_ms(times.first, times.first_images),
            average_ms(times.last, times.last_images),
            throughput_ms * 3.0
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
