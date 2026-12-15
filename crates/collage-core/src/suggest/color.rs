//! HSV saturation and hue statistics for suggestion thumbnails.

use image::RgbImage;

use super::ColorStats;

/// Number of equal-width, centred bins in the hue circle.
pub const HUE_BINS: usize = 12;
/// Pixels with HSV saturation strictly above this threshold contribute to the hue distribution.
pub const SATURATION_FOR_HUE: f32 = 0.25;

/// Measures HSV saturation and hue on every other row and column of an RGB thumbnail.
///
/// Sampling starts at the top-left pixel. Hue shares are relative to saturated samples.
/// Empty thumbnails return zero for every statistic.
pub fn color_stats(rgb: &RgbImage) -> ColorStats {
    let mut samples = 0u64;
    let mut saturated = 0u64;
    let mut saturation_sum = 0.0f64;
    let mut hue_counts = [0u64; HUE_BINS];
    for y in (0..rgb.height()).step_by(2) {
        for x in (0..rgb.width()).step_by(2) {
            let Some(pixel) = rgb.get_pixel_checked(x, y) else {
                continue;
            };
            let [red, green, blue] = pixel.0;
            let max = red.max(green).max(blue);
            let min = red.min(green).min(blue);
            let chroma = f32::from(max - min);
            let saturation = if max == 0 {
                0.0
            } else {
                chroma / f32::from(max)
            };
            samples += 1;
            saturation_sum += f64::from(saturation);
            if saturation > SATURATION_FOR_HUE {
                saturated += 1;
                let bin = hue_bin(red, green, blue, max, chroma);
                if let Some(count) = hue_counts.get_mut(bin) {
                    *count += 1;
                }
            }
        }
    }
    let sample_denominator = samples.max(1) as f64;
    let hue_denominator = saturated.max(1) as f64;
    ColorStats {
        mean_saturation: (saturation_sum / sample_denominator) as f32,
        saturated_share: (saturated as f64 / sample_denominator) as f32,
        hue_share: hue_counts.map(|count| (count as f64 / hue_denominator) as f32),
    }
}

fn hue_bin(red: u8, green: u8, blue: u8, max: u8, chroma: f32) -> usize {
    let (r, g, b) = (f32::from(red), f32::from(green), f32::from(blue));
    let hue = 60.0
        * if max == red {
            (g - b) / chroma
        } else if max == green {
            2.0 + (b - r) / chroma
        } else {
            4.0 + (r - g) / chroma
        };
    let bin_width = 360.0 / HUE_BINS as f32;
    let bin = ((hue + bin_width / 2.0).rem_euclid(360.0) / bin_width).floor();
    bin.clamp(0.0, (HUE_BINS - 1) as f32) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.001, "{actual} vs {expected}");
    }

    fn expect_bins(stats: ColorStats, expected: impl Fn(usize) -> f32) {
        for (index, share) in stats.hue_share.into_iter().enumerate() {
            close(share, expected(index));
        }
    }

    #[test]
    fn color_stats_of_pure_blue() {
        let stats = color_stats(&RgbImage::from_pixel(16, 16, Rgb([0, 0, 255])));
        close(stats.mean_saturation, 1.0);
        close(stats.saturated_share, 1.0);
        expect_bins(stats, |bin| f32::from(bin == 8));
    }

    #[test]
    fn color_stats_of_grey_is_unsaturated() {
        let stats = color_stats(&RgbImage::from_pixel(16, 16, Rgb([128; 3])));
        close(stats.mean_saturation, 0.0);
        close(stats.saturated_share, 0.0);
        expect_bins(stats, |_| 0.0);
    }

    #[test]
    fn color_stats_splits_red_and_green() {
        let image = RgbImage::from_fn(16, 16, |x, _| {
            Rgb(if x < 8 { [255, 0, 0] } else { [0, 255, 0] })
        });
        let stats = color_stats(&image);
        expect_bins(stats, |bin| if bin == 0 || bin == 4 { 0.5 } else { 0.0 });
    }

    #[test]
    fn color_stats_puts_350_degrees_into_the_red_bin() {
        let image = RgbImage::from_pixel(16, 16, Rgb([240, 0, 40]));
        expect_bins(color_stats(&image), |bin| f32::from(bin == 0));
    }

    #[test]
    fn color_stats_of_an_empty_image_is_zero() {
        for (width, height) in [(0, 0), (0, 4), (4, 0)] {
            let stats = color_stats(&RgbImage::new(width, height));
            close(stats.mean_saturation, 0.0);
            close(stats.saturated_share, 0.0);
            expect_bins(stats, |_| 0.0);
        }
    }

    #[test]
    fn color_stats_samples_even_coordinates_and_uses_strict_threshold() {
        let image = RgbImage::from_fn(4, 4, |x, y| {
            Rgb(match (x, y) {
                (0, 0) => [0, 255, 0],
                (0, 2) => [160, 120, 120],
                (2, 0) | (2, 2) => [0; 3],
                _ => [0, 0, 255],
            })
        });
        let stats = color_stats(&image);
        close(stats.mean_saturation, 0.3125);
        close(stats.saturated_share, 0.25);
        expect_bins(stats, |bin| f32::from(bin == 4));
    }
}
