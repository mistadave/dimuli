//! Filter adjustments for the whole collage (one value for all images).
//!
//! [`apply_adjustments`] is the one pixel function shared by the export and the app preview. Only image
//! pixels are filtered; background, spacing and padding keep their colour. Presets are plain sets of slider
//! values ([`Preset::adjustments`]), there is no preset-specific pixel code.

use crate::error::CoreError;
use crate::geometry::Rect;

/// Largest slider value. Every slider is in `-SLIDER_MAX..=SLIDER_MAX` except fade, which is
/// `0..=SLIDER_MAX`; `0` is neutral.
pub const SLIDER_MAX: i8 = 100;

// Tuning constants. They are tuned visually on the desktop by the owner and must keep the documented bounds.
/// Brightness gamma exponent is `2^(-BRIGHTNESS_STRENGTH * b)`; black and white stay fixed.
const BRIGHTNESS_STRENGTH: f32 = 1.0;
/// Exponent of the contrast S-curve is `1 + CONTRAST_STRENGTH * c` (must be > 0).
const CONTRAST_STRENGTH: f32 = 1.5;
/// Slope reduction of negative contrast, at most 1.0 (1.0 would flatten to a single grey).
const CONTRAST_FLATTEN: f32 = 0.6;
/// Strength of highlights and shadows; at most 0.25 keeps each tone curve monotonic.
const TONE_RANGE_STRENGTH: f32 = 0.25;
/// Linear-light red gain per unit of warmth.
const WARMTH_RED_GAIN: f32 = 0.35;
/// Linear-light blue gain per unit of warmth (applied inverted).
const WARMTH_BLUE_GAIN: f32 = 0.35;
/// Linear-light green gain per unit of tint (applied inverted).
const TINT_GREEN_GAIN: f32 = 0.2;
/// Black level lift at fade 100, in 0..1.
const FADE_LIFT: f32 = 0.22;

/// Gaussian sigma of the clarity blur as a fraction of the image's short edge at the resolution being
/// filtered. The same fraction in preview and export makes them match at any preview size and zoom (D-09);
/// tuned visually by the owner.
pub const DETAIL_SIGMA_REL: f32 = 0.005;
/// A 3-box blur cannot represent smaller sigmas (in pixels); the clarity pass is skipped below.
const SIGMA_MIN_PX: f32 = 0.8;
/// Amount of the unsharp mask at sharpness 100.
const SHARPEN_STRENGTH: f32 = 1.0;
/// Blend towards the blur at sharpness -100, at most 1.0.
const SOFTEN_STRENGTH: f32 = 0.8;

/// Number of entries of the 12-bit channel tables.
const CHANNEL_LEN: usize = 4096;
/// Largest 12-bit value.
const MAX_12: i32 = 4095;

/// Colour adjustments of a collage. All fields are slider values, see [`SLIDER_MAX`]; `0` is neutral.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Adjustments {
    /// Brightness, `-100..=100`; positive is brighter.
    pub brightness: i8,
    /// Contrast, `-100..=100`; positive spreads tones around mid grey.
    pub contrast: i8,
    /// Highlights, `-100..=100`; positive brightens the bright tones.
    pub highlights: i8,
    /// Shadows, `-100..=100`; positive brightens the dark tones.
    pub shadows: i8,
    /// Saturation, `-100..=100`; `-100` is grey.
    pub saturation: i8,
    /// Warmth, `-100..=100`; positive is yellow, negative is blue.
    pub warmth: i8,
    /// Tint, `-100..=100`; positive is magenta, negative is green.
    pub tint: i8,
    /// Fade, `0..=100`; lifts the blacks.
    pub fade: i8,
    /// Sharpness, `-100..=100`; positive is clarity, negative softens. A neighbourhood operation, not part of
    /// the per-pixel colour pipeline of [`apply_adjustments`].
    pub sharpness: i8,
}

impl Adjustments {
    /// Whether every slider is at its neutral value.
    pub fn is_neutral(&self) -> bool {
        *self == Self::default()
    }

    /// Clamps fade to `0..=SLIDER_MAX` and every other slider to `-SLIDER_MAX..=SLIDER_MAX`.
    pub fn sanitized(self) -> Self {
        let sym = |v: i8| v.clamp(-SLIDER_MAX, SLIDER_MAX);
        Self {
            brightness: sym(self.brightness),
            contrast: sym(self.contrast),
            highlights: sym(self.highlights),
            shadows: sym(self.shadows),
            saturation: sym(self.saturation),
            warmth: sym(self.warmth),
            tint: sym(self.tint),
            fade: self.fade.clamp(0, SLIDER_MAX),
            sharpness: sym(self.sharpness),
        }
    }

    /// The value of one slider.
    pub fn get(&self, slider: FilterSlider) -> i8 {
        match slider {
            FilterSlider::Brightness => self.brightness,
            FilterSlider::Contrast => self.contrast,
            FilterSlider::Highlights => self.highlights,
            FilterSlider::Shadows => self.shadows,
            FilterSlider::Saturation => self.saturation,
            FilterSlider::Warmth => self.warmth,
            FilterSlider::Tint => self.tint,
            FilterSlider::Fade => self.fade,
            FilterSlider::Sharpness => self.sharpness,
        }
    }

    /// Sets one slider; the value is clamped to the range of that slider.
    #[must_use]
    pub fn with(mut self, slider: FilterSlider, value: i8) -> Self {
        match slider {
            FilterSlider::Brightness => self.brightness = value,
            FilterSlider::Contrast => self.contrast = value,
            FilterSlider::Highlights => self.highlights = value,
            FilterSlider::Shadows => self.shadows = value,
            FilterSlider::Saturation => self.saturation = value,
            FilterSlider::Warmth => self.warmth = value,
            FilterSlider::Tint => self.tint = value,
            FilterSlider::Fade => self.fade = value,
            FilterSlider::Sharpness => self.sharpness = value,
        }
        self.sanitized()
    }

    /// Every slider multiplied by `percent / 100` (intensity), rounded half away from zero.
    /// `percent` above 100 counts as 100.
    #[must_use]
    pub fn scaled(self, percent: u8) -> Self {
        let p = i32::from(percent.min(100));
        let scale = |v: i8| -> i8 {
            let n = i32::from(v) * p;
            let rounded = if n >= 0 {
                (n + 50) / 100
            } else {
                (n - 50) / 100
            };
            i8::try_from(rounded).unwrap_or(0)
        };
        Self {
            brightness: scale(self.brightness),
            contrast: scale(self.contrast),
            highlights: scale(self.highlights),
            shadows: scale(self.shadows),
            saturation: scale(self.saturation),
            warmth: scale(self.warmth),
            tint: scale(self.tint),
            fade: scale(self.fade),
            sharpness: scale(self.sharpness),
        }
        .sanitized()
    }
}

/// One adjustment slider of the filter panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterSlider {
    /// [`Adjustments::brightness`].
    Brightness,
    /// [`Adjustments::contrast`].
    Contrast,
    /// [`Adjustments::highlights`].
    Highlights,
    /// [`Adjustments::shadows`].
    Shadows,
    /// [`Adjustments::saturation`].
    Saturation,
    /// [`Adjustments::warmth`].
    Warmth,
    /// [`Adjustments::tint`].
    Tint,
    /// [`Adjustments::fade`].
    Fade,
    /// [`Adjustments::sharpness`].
    Sharpness,
}

impl FilterSlider {
    /// All sliders in display order; the UI label list is indexed the same way.
    pub const ALL: [FilterSlider; 9] = [
        FilterSlider::Brightness,
        FilterSlider::Contrast,
        FilterSlider::Highlights,
        FilterSlider::Shadows,
        FilterSlider::Saturation,
        FilterSlider::Warmth,
        FilterSlider::Tint,
        FilterSlider::Fade,
        FilterSlider::Sharpness,
    ];

    /// Inclusive `(min, max)` of the slider.
    pub fn range(self) -> (i8, i8) {
        match self {
            FilterSlider::Fade => (0, SLIDER_MAX),
            _ => (-SLIDER_MAX, SLIDER_MAX),
        }
    }
}

/// A filter preset. A preset is only a set of slider values (see [`Preset::adjustments`]); there is no
/// preset-specific pixel code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// All sliders neutral.
    Original,
    /// Stronger colours and contrast.
    Vivid,
    /// Warm cast.
    Warm,
    /// Cool cast.
    Cool,
    /// Faded, warm, soft.
    Vintage,
    /// Black and white.
    BlackAndWhite,
    /// Brown monochrome.
    Sepia,
    /// Dark, contrasty, sharp.
    Dramatic,
}

impl Preset {
    /// All presets in display order; the German UI names (Original, Lebendig, Warm, Kühl, Vintage,
    /// Schwarzweiß, Sepia, Dramatisch) are indexed the same way.
    pub const ALL: [Preset; 8] = [
        Preset::Original,
        Preset::Vivid,
        Preset::Warm,
        Preset::Cool,
        Preset::Vintage,
        Preset::BlackAndWhite,
        Preset::Sepia,
        Preset::Dramatic,
    ];

    /// The slider values of the preset at full intensity.
    pub fn adjustments(self) -> Adjustments {
        // Values are tuned visually by the owner.
        let base = Adjustments::default();
        match self {
            Preset::Original => base,
            Preset::Vivid => Adjustments {
                contrast: 20,
                saturation: 35,
                shadows: 10,
                sharpness: 20,
                ..base
            },
            Preset::Warm => Adjustments {
                warmth: 45,
                saturation: 10,
                tint: 5,
                ..base
            },
            Preset::Cool => Adjustments {
                warmth: -40,
                tint: -5,
                contrast: 5,
                ..base
            },
            Preset::Vintage => Adjustments {
                fade: 40,
                saturation: -30,
                warmth: 25,
                contrast: -15,
                highlights: -20,
                sharpness: -15,
                ..base
            },
            Preset::BlackAndWhite => Adjustments {
                saturation: -100,
                contrast: 25,
                ..base
            },
            Preset::Sepia => Adjustments {
                saturation: -100,
                warmth: 60,
                tint: 10,
                fade: 15,
                contrast: -5,
                ..base
            },
            Preset::Dramatic => Adjustments {
                contrast: 45,
                saturation: -15,
                highlights: -25,
                shadows: -20,
                sharpness: 40,
                brightness: -5,
                ..base
            },
        }
    }
}

/// Lookup tables of one filter job. Built once per job (about 0.3 ms) and shared by every pixel.
#[derive(Debug, Clone)]
pub struct FilterLuts {
    /// 8-bit in, 12-bit out.
    tone: [u16; 256],
    /// Saturation factor in 1/256 units.
    saturation_q8: i32,
    /// 12-bit in, 8-bit out; red, green, blue.
    channels: [[u8; CHANNEL_LEN]; 3],
    /// No colour slider is set: the pixels are left untouched.
    colour_neutral: bool,
    /// Sharpness slider, `-100..=100`.
    sharpness: i8,
}

impl FilterLuts {
    /// Builds the tables for `adjustments` (sanitized first).
    pub fn new(adjustments: Adjustments) -> Self {
        let a = adjustments.sanitized();
        let norm = |v: i8| f32::from(v) / 100.0;
        let (b, c, h, s) = (
            norm(a.brightness),
            norm(a.contrast),
            norm(a.highlights),
            norm(a.shadows),
        );
        let (sigma, w, t, f) = (
            norm(a.saturation),
            norm(a.warmth),
            norm(a.tint),
            norm(a.fade),
        );

        let mut tone = [0u16; 256];
        let mut max_so_far = 0u16;
        for (v, entry) in tone.iter_mut().enumerate() {
            let mut x = v as f32 / 255.0;
            x = x.powf(2f32.powf(-BRIGHTNESS_STRENGTH * b));
            if c > 0.0 {
                let p = 1.0 + CONTRAST_STRENGTH * c;
                x = if x < 0.5 {
                    0.5 * (2.0 * x).powf(p)
                } else {
                    1.0 - 0.5 * (2.0 * (1.0 - x)).powf(p)
                };
            } else if c < 0.0 {
                x = 0.5 + (x - 0.5) * (1.0 + CONTRAST_FLATTEN * c);
            }
            x += h * TONE_RANGE_STRENGTH * 4.0 * x * x * (1.0 - x);
            x += s * TONE_RANGE_STRENGTH * 4.0 * x * (1.0 - x) * (1.0 - x);
            let q = (x.clamp(0.0, 1.0) * MAX_12 as f32).round() as u16;
            // Running maximum: the table never decreases.
            max_so_far = max_so_far.max(q);
            *entry = max_so_far;
        }

        let saturation_q8 = ((1.0 + sigma) * 256.0).round() as i32;

        let lift = FADE_LIFT * f;
        let gains = [
            1.0 + WARMTH_RED_GAIN * w,
            1.0 - TINT_GREEN_GAIN * t,
            1.0 - WARMTH_BLUE_GAIN * w,
        ];
        let mut channels = [[0u8; CHANNEL_LEN]; 3];
        for (table, gain) in channels.iter_mut().zip(gains) {
            for (i, entry) in table.iter_mut().enumerate() {
                let y = i as f32 / MAX_12 as f32;
                let linear = (srgb_to_linear(y) * gain).clamp(0.0, 1.0);
                let encoded = lift + linear_to_srgb(linear) * (1.0 - lift);
                *entry = (encoded * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }

        let colour_neutral = Adjustments { sharpness: 0, ..a }.is_neutral();
        Self {
            tone,
            saturation_q8,
            channels,
            colour_neutral,
            sharpness: a.sharpness,
        }
    }
}

fn srgb_to_linear(y: f32) -> f32 {
    if y <= 0.04045 {
        y / 12.92
    } else {
        ((y + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(l: f32) -> f32 {
    if l <= 0.003_130_8 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    }
}

/// Applies the adjustments to tightly packed RGBA8 pixels (`width * height * 4` bytes); alpha is untouched.
///
/// Order: tone (brightness, contrast, highlights, shadows), saturation, white balance and fade, then
/// clarity (luma unsharp mask, negative values soften). A neutral setting returns without touching a byte.
/// Preview and export filter after resizing, so a pixel gets the same result in both.
///
/// `detail_px` is the length in pixels of the short edge of the whole image at this buffer's resolution: a
/// preview of the whole image passes `min(width, height)`, an export cell passes [`detail_px_for_crop`]. The
/// clarity blur sigma is [`DETAIL_SIGMA_REL`] times that length; a non-finite `detail_px` or a sigma below
/// 0.8 px skips clarity.
///
/// # Errors
///
/// [`CoreError::InvalidImageSize`] if the slice length does not match `width * height * 4`.
pub fn apply_adjustments(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    luts: &FilterLuts,
    detail_px: f32,
) -> Result<(), CoreError> {
    let expected = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|n| n.checked_mul(4));
    if expected != Some(rgba.len() as u64) {
        return Err(CoreError::InvalidImageSize { width, height });
    }
    if luts.colour_neutral && luts.sharpness == 0 {
        return Ok(());
    }
    if !luts.colour_neutral {
        apply_colour(rgba, luts);
    }
    if luts.sharpness != 0 {
        let sigma = DETAIL_SIGMA_REL * detail_px;
        if sigma.is_finite() && sigma >= SIGMA_MIN_PX {
            let slider = f32::from(luts.sharpness) / 100.0;
            let strength = if slider > 0.0 {
                SHARPEN_STRENGTH
            } else {
                SOFTEN_STRENGTH
            };
            sharpen_luma(
                rgba,
                width as usize,
                height as usize,
                sigma,
                slider * strength,
            );
        }
    }
    Ok(())
}

/// Per-pixel colour pipeline of [`apply_adjustments`].
fn apply_colour(rgba: &mut [u8], luts: &FilterLuts) {
    let [red, green, blue] = &luts.channels;
    let lookup = |table: &[u8; CHANNEL_LEN], v: i32| -> u8 {
        table.get(v.clamp(0, MAX_12) as usize).copied().unwrap_or(0)
    };
    let tone = |v: u8| -> i32 { i32::from(luts.tone.get(usize::from(v)).copied().unwrap_or(0)) };
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    for px in pixels {
        let [r, g, b, _] = px;
        let (tr, tg, tb) = (tone(*r), tone(*g), tone(*b));
        let y = (77 * tr + 150 * tg + 29 * tb) >> 8;
        let sat = |c: i32| (y + (((c - y) * luts.saturation_q8) >> 8)).clamp(0, MAX_12);
        *r = lookup(red, sat(tr));
        *g = lookup(green, sat(tg));
        *b = lookup(blue, sat(tb));
    }
}

/// Short edge, in pixels of a `cell_width` x `cell_height` cell, of the whole image whose normalized `crop`
/// the cell shows (D-09): the smaller of `cell_width / crop.width` and `cell_height / crop.height`. A
/// non-finite or non-positive crop side falls back to the cell side.
///
/// Accepted difference to the preview: within about two sigma of a cell border the export blurs with
/// clamp-to-edge, while the preview sees the neighbouring pixels outside the crop.
pub fn detail_px_for_crop(crop: Rect, cell_width: u32, cell_height: u32) -> f32 {
    let full = |px: u32, frac: f32| {
        if frac.is_finite() && frac > 0.0 {
            px as f32 / frac
        } else {
            px as f32
        }
    };
    full(cell_width, crop.width).min(full(cell_height, crop.height))
}

/// Widths of three box blurs approximating a Gaussian of `sigma` pixels (Kovesi 2010): passes are a mix of the
/// two odd widths around the ideal one, so sigma steps stay fine. Returns the pass radii; zeros for a
/// non-finite or non-positive sigma.
fn box_radii(sigma: f32) -> [usize; 3] {
    const PASSES: f32 = 3.0;
    if !sigma.is_finite() || sigma <= 0.0 {
        return [0; 3];
    }
    // Bounds the arithmetic; the caller clamps the radii to the image size anyway.
    let sigma = sigma.min(1.0e5);
    let ideal = (12.0 * sigma * sigma / PASSES + 1.0).sqrt();
    let mut lower = ideal.floor().max(1.0);
    if lower % 2.0 == 0.0 {
        lower -= 1.0;
    }
    let lower = lower.max(1.0);
    let upper = lower + 2.0;
    let lower_passes =
        ((12.0 * sigma * sigma - PASSES * lower * lower - 4.0 * PASSES * lower - 3.0 * PASSES)
            / (-4.0 * lower - 4.0))
            .round()
            .clamp(0.0, PASSES) as usize;
    let radius = |i: usize| {
        let width = if i < lower_passes { lower } else { upper };
        ((width - 1.0) / 2.0) as usize
    };
    [radius(0), radius(1), radius(2)]
}

/// One box blur of radius `r` over a line with clamp-to-edge sampling, in O(n) with a running sum.
fn box_line(src: &[u16], dst: &mut [u16], r: usize) {
    let n = src.len();
    let (Some(&first), Some(&last)) = (src.first(), src.last()) else {
        return;
    };
    let window = 2 * r as u64 + 1;
    // Window of pixel 0: `r` copies of the first sample, then samples 0..=r (the missing ones repeat `last`).
    let taken = (r + 1).min(n);
    let head: u64 = src.iter().take(taken).map(|&v| u64::from(v)).sum();
    let mut sum = r as u64 * u64::from(first) + head + (r + 1 - taken) as u64 * u64::from(last);
    let sample = |idx: isize| -> u64 {
        let clamped = idx.clamp(0, n as isize - 1) as usize;
        src.get(clamped).map_or(0, |&v| u64::from(v))
    };
    for (i, out) in dst.iter_mut().enumerate().take(n) {
        *out = ((sum + window / 2) / window).min(u64::from(u16::MAX)) as u16;
        // Add before subtracting: the removed sample is part of the sum, so this never underflows.
        sum = sum + sample(i as isize + r as isize + 1) - sample(i as isize - r as isize);
    }
}

/// Gaussian-like blur of a `width` x `height` plane: three passes of a horizontal and a vertical box blur.
/// Cost is O(width * height) for any `sigma`; radii are clamped to the larger image side.
fn blur_plane(plane: &[u16], width: usize, height: usize, sigma: f32) -> Vec<u16> {
    let mut cur = plane.to_vec();
    if width == 0 || height == 0 || width.checked_mul(height) != Some(plane.len()) {
        return cur;
    }
    let cap = width.max(height);
    let mut row_out = vec![0u16; width];
    let mut col = vec![0u16; height];
    let mut col_out = vec![0u16; height];
    for radius in box_radii(sigma) {
        let r = radius.min(cap);
        if r == 0 {
            continue;
        }
        for row in cur.chunks_exact_mut(width) {
            box_line(row, &mut row_out, r);
            row.copy_from_slice(&row_out);
        }
        for x in 0..width {
            for (c, v) in col.iter_mut().zip(cur.iter().skip(x).step_by(width)) {
                *c = *v;
            }
            box_line(&col, &mut col_out, r);
            for (v, c) in cur.iter_mut().skip(x).step_by(width).zip(&col_out) {
                *v = *c;
            }
        }
    }
    cur
}

/// Unsharp mask on luma: adds `amount * (luma - blurred luma)` to R, G and B. A negative `amount` blends
/// towards the blur. Alpha and fully transparent pixels stay untouched. The planes are local and freed on
/// return.
fn sharpen_luma(rgba: &mut [u8], width: usize, height: usize, sigma: f32, amount: f32) {
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    // Luma times 256 with the weights of the saturation step; at most 255 * 256, so it fits a u16.
    let luma: Vec<u16> = pixels
        .iter()
        .map(|&[r, g, b, _]| (77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b)) as u16)
        .collect();
    let blurred = blur_plane(&luma, width, height, sigma);
    for ((px, &l), &b) in pixels.iter_mut().zip(&luma).zip(&blurred) {
        let [r, g, bl, a] = px;
        if *a == 0 {
            continue;
        }
        let delta = amount * (f32::from(l) - f32::from(b)) / 256.0;
        for c in [r, g, bl] {
            *c = (f32::from(*c) + delta).round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adj(f: impl FnOnce(&mut Adjustments)) -> Adjustments {
        let mut a = Adjustments::default();
        f(&mut a);
        a
    }

    /// Filters a single opaque pixel.
    fn one(a: Adjustments, rgb: [u8; 3]) -> [u8; 3] {
        let mut buf = [rgb[0], rgb[1], rgb[2], 255];
        apply_adjustments(&mut buf, 1, 1, &FilterLuts::new(a), 1.0).unwrap();
        [buf[0], buf[1], buf[2]]
    }

    fn grey(a: Adjustments, v: u8) -> u8 {
        one(a, [v, v, v])[0]
    }

    #[test]
    fn neutral_adjustments_leave_pixels_unchanged() {
        let original: Vec<u8> = vec![
            0, 0, 0, 255, 255, 255, 255, 255, 10, 200, 30, 128, 255, 0, 0, 0, 1, 2, 3, 4, 250, 251,
            252, 17, 90, 91, 92, 255, 128, 64, 32, 200,
        ];
        let mut buf = original.clone();
        apply_adjustments(
            &mut buf,
            4,
            2,
            &FilterLuts::new(Adjustments::default()),
            1.0,
        )
        .unwrap();
        assert_eq!(buf, original);
    }

    #[test]
    fn brightness_raises_mid_grey_and_keeps_black_and_white() {
        let up = adj(|a| a.brightness = 50);
        assert!(grey(up, 128) >= 138);
        assert!(grey(up, 0) <= 1);
        assert!(grey(up, 255) >= 254);
        let down = adj(|a| a.brightness = -50);
        assert!(grey(down, 128) <= 118);
    }

    #[test]
    fn contrast_spreads_and_flattens_around_mid_grey() {
        let up = adj(|a| a.contrast = 50);
        assert!(grey(up, 64) <= 59);
        assert!(grey(up, 192) >= 197);
        let down = adj(|a| a.contrast = -50);
        assert!(grey(down, 64) >= 69);
        assert!(grey(down, 192) <= 187);
    }

    #[test]
    fn highlights_change_bright_tones_more_than_dark() {
        let a = adj(|a| a.highlights = -50);
        let bright = 200 - i32::from(grey(a, 200));
        let dark = 50 - i32::from(grey(a, 50));
        assert!(bright > 0 && bright > dark, "{bright} vs {dark}");
    }

    #[test]
    fn shadows_change_dark_tones_more_than_bright() {
        let a = adj(|a| a.shadows = 50);
        let dark = i32::from(grey(a, 50)) - 50;
        let bright = i32::from(grey(a, 200)) - 200;
        assert!(dark > 0 && dark > bright, "{dark} vs {bright}");
    }

    #[test]
    fn saturation_minus_100_makes_grey_and_plus_spreads_channels() {
        let [r, g, b] = one(adj(|a| a.saturation = -100), [200, 100, 50]);
        assert!(r.abs_diff(g) <= 1 && g.abs_diff(b) <= 1, "{r} {g} {b}");
        let [r, _, b] = one(adj(|a| a.saturation = 50), [200, 100, 50]);
        assert!(i32::from(r) - i32::from(b) > 150);
    }

    #[test]
    fn warmth_shifts_grey_towards_red_or_blue() {
        let [r, _, b] = one(adj(|a| a.warmth = 50), [128; 3]);
        assert!(r >= b + 3, "{r} {b}");
        let [r, _, b] = one(adj(|a| a.warmth = -50), [128; 3]);
        assert!(b >= r + 3, "{r} {b}");
    }

    #[test]
    fn tint_shifts_grey_towards_magenta_or_green() {
        let [r, g, b] = one(adj(|a| a.tint = 50), [128; 3]);
        assert!(g + 3 <= r && g + 3 <= b, "{r} {g} {b}");
        let [r, g, _] = one(adj(|a| a.tint = -50), [128; 3]);
        assert!(g >= r + 3, "{r} {g}");
    }

    #[test]
    fn fade_lifts_black() {
        let a = adj(|a| a.fade = 50);
        assert!(grey(a, 0) >= 20);
        assert!(grey(a, 255) >= 254);
    }

    #[test]
    fn tone_lut_is_monotonic_at_all_extremes() {
        let values = [-100i8, -50, 0, 50, 100];
        for &brightness in &values {
            for &contrast in &values {
                for &highlights in &values {
                    for &shadows in &values {
                        let luts = FilterLuts::new(Adjustments {
                            brightness,
                            contrast,
                            highlights,
                            shadows,
                            ..Adjustments::default()
                        });
                        assert!(luts.tone.windows(2).all(|w| w[0] <= w[1]));
                    }
                }
            }
        }
    }

    #[test]
    fn channel_luts_are_monotonic_at_all_extremes() {
        for warmth in [-100i8, 0, 100] {
            for tint in [-100i8, 0, 100] {
                for fade in [0i8, 100] {
                    let luts = FilterLuts::new(Adjustments {
                        warmth,
                        tint,
                        fade,
                        ..Adjustments::default()
                    });
                    for table in &luts.channels {
                        assert!(table.windows(2).all(|w| w[0] <= w[1]));
                    }
                }
            }
        }
    }

    #[test]
    fn apply_adjustments_rejects_a_wrong_buffer_length() {
        let luts = FilterLuts::new(adj(|a| a.saturation = -100));
        let mut short = [0u8; 7];
        assert_eq!(
            apply_adjustments(&mut short, 1, 2, &luts, 1.0),
            Err(CoreError::InvalidImageSize {
                width: 1,
                height: 2
            })
        );
        let mut tiny = [0u8; 4];
        assert!(apply_adjustments(&mut tiny, u32::MAX, u32::MAX, &luts, 1.0).is_err());
        assert!(apply_adjustments(&mut tiny, 0, 5, &luts, 1.0).is_err());
        // The length is checked even when nothing would change.
        let neutral = FilterLuts::new(Adjustments::default());
        assert!(apply_adjustments(&mut short, 1, 2, &neutral, 1.0).is_err());
    }

    #[test]
    fn adjustments_sanitized_clamps_every_slider() {
        let a = Adjustments {
            brightness: -128,
            contrast: 127,
            fade: -5,
            warmth: 40,
            ..Adjustments::default()
        }
        .sanitized();
        assert_eq!(
            (a.brightness, a.contrast, a.fade, a.warmth),
            (-100, 100, 0, 40)
        );
        assert_eq!(adj(|a| a.fade = 120).sanitized().fade, 100);
    }

    #[test]
    fn filter_slider_all_lists_nine_distinct_sliders_in_ui_order() {
        use FilterSlider::*;
        assert_eq!(
            FilterSlider::ALL,
            [
                Brightness, Contrast, Highlights, Shadows, Saturation, Warmth, Tint, Fade,
                Sharpness
            ]
        );
    }

    #[test]
    fn filter_slider_ranges_and_get_with_round_trip() {
        for slider in FilterSlider::ALL {
            let (min, max) = slider.range();
            assert_eq!(max, 100);
            assert_eq!(
                min,
                if slider == FilterSlider::Fade {
                    0
                } else {
                    -100
                }
            );
            let a = Adjustments::default().with(slider, 30);
            assert_eq!(a.get(slider), 30);
            // Only that field changed.
            for other in FilterSlider::ALL {
                if other != slider {
                    assert_eq!(a.get(other), 0);
                }
            }
            assert_eq!(
                Adjustments::default().with(slider, i8::MAX).get(slider),
                100
            );
            assert_eq!(
                Adjustments::default().with(slider, i8::MIN).get(slider),
                min
            );
        }
        assert_eq!(Adjustments::default().with(FilterSlider::Fade, -10).fade, 0);
    }

    #[test]
    fn preset_all_starts_with_neutral_original() {
        assert_eq!(Preset::ALL.len(), 8);
        assert_eq!(Preset::ALL[0], Preset::Original);
        assert!(Preset::Original.adjustments().is_neutral());
        for (i, p) in Preset::ALL.iter().enumerate() {
            assert!(!Preset::ALL[i + 1..].contains(p));
        }
    }

    #[test]
    fn preset_values_are_in_range_and_not_neutral_except_original() {
        for p in Preset::ALL.into_iter().skip(1) {
            let a = p.adjustments();
            assert!(!a.is_neutral(), "{p:?}");
            assert_eq!(a, a.sanitized(), "{p:?}");
        }
    }

    #[test]
    fn preset_scaled_by_intensity_rounds_half_away_from_zero() {
        let a = adj(|a| {
            a.brightness = 45;
            a.contrast = -45;
            a.warmth = 5;
            a.fade = 100;
        });
        assert_eq!(a.scaled(100), a);
        assert!(a.scaled(0).is_neutral());
        let half = a.scaled(50);
        assert_eq!((half.brightness, half.contrast, half.warmth), (23, -23, 3));
        assert_eq!(half.fade, 50);
        assert_eq!(a.scaled(150), a.scaled(100));
    }

    /// `n` x `n` RGBA buffer with a vertical step edge in the middle: grey 60 left, 190 right, opaque.
    fn step_edge(n: usize) -> Vec<u8> {
        (0..n * n)
            .flat_map(|i| {
                let v = if i % n < n / 2 { 60 } else { 190 };
                [v, v, v, 255]
            })
            .collect()
    }

    fn sharpened(n: usize, sigma: f32, amount: f32) -> Vec<u8> {
        let mut buf = step_edge(n);
        sharpen_luma(&mut buf, n, n, sigma, amount);
        buf
    }

    /// Value of the red channel at `(x, y)` of an `n`-wide RGBA buffer.
    fn red_at(buf: &[u8], n: usize, x: usize, y: usize) -> u8 {
        buf.get((y * n + x) * 4).copied().unwrap()
    }

    #[test]
    fn clarity_follows_the_slider_sign() {
        let n = 64;
        let detail = 2.0 / DETAIL_SIGMA_REL;
        let run = |sharpness: i8| {
            let mut buf = step_edge(n);
            let luts = FilterLuts::new(adj(|a| a.sharpness = sharpness));
            apply_adjustments(&mut buf, n as u32, n as u32, &luts, detail).unwrap();
            red_at(&buf, n, n / 2, n / 2)
        };
        let plain = run(0);
        assert_eq!(plain, 190);
        assert!(run(100) > plain, "sharpen {}", run(100));
        assert!(run(-100) < plain, "soften {}", run(-100));
    }

    /// Effective sigma (square root of the second moment) along x and y of a blurred centre impulse.
    fn impulse_sigma(sigma: f32) -> (f64, f64) {
        let n = 64usize;
        let mut plane = vec![0u16; n * n];
        if let Some(v) = plane.get_mut(n / 2 * n + n / 2) {
            *v = u16::MAX;
        }
        let out = blur_plane(&plane, n, n, sigma);
        let moment = |along_x: bool| {
            let (mut total, mut mean, mut sq) = (0f64, 0f64, 0f64);
            for (i, &v) in out.iter().enumerate() {
                let pos = if along_x { i % n } else { i / n } as f64;
                let w = f64::from(v);
                total += w;
                mean += w * pos;
                sq += w * pos * pos;
            }
            mean /= total;
            (sq / total - mean * mean).sqrt()
        };
        (moment(true), moment(false))
    }

    #[test]
    fn box_blur_impulse_matches_sigma_within_ten_percent() {
        for sigma in [2.0f32, 3.0, 6.0] {
            let (sx, sy) = impulse_sigma(sigma);
            for measured in [sx, sy] {
                let ratio = measured / f64::from(sigma);
                assert!(
                    (0.9..=1.1).contains(&ratio),
                    "sigma {sigma}: measured {measured}"
                );
            }
            eprintln!("sigma {sigma}: measured x {sx:.3} y {sy:.3}");
        }
    }

    #[test]
    fn box_blur_keeps_a_flat_image() {
        let plane = vec![12_345u16; 20 * 13];
        for sigma in [0.9f32, 2.5, 7.0, 40.0] {
            assert_eq!(blur_plane(&plane, 20, 13, sigma), plane, "sigma {sigma}");
        }
    }

    #[test]
    fn box_blur_handles_radius_larger_than_the_image() {
        let plane: Vec<u16> = (0..64)
            .map(|i| if i % 8 < 4 { 100 } else { 60_000 })
            .collect();
        let (lo, hi) = (100u16, 60_000u16);
        for sigma in [50.0f32, 1.0e4, f32::MAX] {
            let out = blur_plane(&plane, 8, 8, sigma);
            assert_eq!(out.len(), 64);
            assert!(out.iter().all(|v| (lo..=hi).contains(v)), "sigma {sigma}");
        }
        assert_eq!(box_radii(f32::NAN), [0; 3]);
        assert_eq!(box_radii(f32::INFINITY), [0; 3]);
        assert_eq!(box_radii(-1.0), [0; 3]);
        // Degenerate planes do not panic.
        assert!(blur_plane(&[], 0, 0, 3.0).is_empty());
        assert_eq!(blur_plane(&[1, 2, 3], 2, 2, 3.0), vec![1, 2, 3]);
    }

    #[test]
    fn blur_skipped_below_minimum_sigma_or_invalid_detail() {
        let luts = FilterLuts::new(adj(|a| a.sharpness = 100));
        let original = step_edge(16);
        // Sigma 0.32 px is below SIGMA_MIN_PX.
        for detail in [64.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -50.0] {
            let mut buf = original.clone();
            apply_adjustments(&mut buf, 16, 16, &luts, detail).unwrap();
            assert_eq!(buf, original, "detail {detail}");
        }
        let mut buf = original.clone();
        apply_adjustments(&mut buf, 16, 16, &luts, 400.0).unwrap();
        assert_ne!(buf, original);
    }

    /// Overshoot (value minus 190) of the first `count` bright-side pixels next to the edge of an `n` px image.
    fn overshoot_profile(n: usize, count: usize) -> Vec<i32> {
        let buf = sharpened(n, 0.05 * n as f32, 1.0);
        (n / 2..n / 2 + count)
            .map(|x| i32::from(red_at(&buf, n, x, n / 2)) - 190)
            .collect()
    }

    #[test]
    fn sharpen_is_scale_invariant() {
        // A discrete step is sampled at different fractions of sigma at N = 32 and 64, so the peak of the two
        // cannot match exactly. Compare at equal relative positions instead: pixel k at N = 32 covers the
        // pixels 2k and 2k + 1 at N = 64.
        let small = overshoot_profile(32, 4);
        let large = overshoot_profile(64, 8);
        eprintln!("overshoot N=32: {small:?}; N=64: {large:?}");
        for (k, &s) in small.iter().enumerate() {
            let pair = large.get(2 * k..2 * k + 2).unwrap_or(&[]);
            let avg = pair.iter().sum::<i32>() / 2;
            assert!((s - avg).abs() <= 6, "k {k}: {s} vs {avg}");
        }
        // Integrated overshoot per image width (same relative extent) agrees within 20 %.
        let area = |p: &[i32], n: f32| p.iter().map(|&v| v.max(0) as f32).sum::<f32>() / n;
        let (a32, a64) = (
            area(&overshoot_profile(32, 16), 32.0),
            area(&overshoot_profile(64, 32), 64.0),
        );
        assert!((a32 - a64).abs() <= 0.2 * a32.max(a64), "{a32} vs {a64}");
        assert!(small.first().is_some_and(|&v| v > 30) && large.first().is_some_and(|&v| v > 30));
    }

    #[test]
    fn sharpen_keeps_alpha_and_transparent_pixels() {
        let n = 16;
        let mut buf = step_edge(n);
        for (i, [_, _, _, a]) in buf.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *a = match i % 3 {
                0 => 0,
                1 => 128,
                _ => 255,
            };
        }
        let original = buf.clone();
        sharpen_luma(&mut buf, n, n, 2.0, 1.0);
        for (before, after) in original
            .as_chunks::<4>()
            .0
            .iter()
            .zip(buf.as_chunks::<4>().0)
        {
            assert_eq!(before[3], after[3]);
            if before[3] == 0 {
                assert_eq!(before, after);
            }
        }
        assert_ne!(original, buf);
    }

    fn rect(width: f32, height: f32) -> Rect {
        Rect::new(0.0, 0.0, width, height)
    }

    #[test]
    fn detail_px_for_full_crop_is_the_short_cell_side() {
        assert!((detail_px_for_crop(rect(1.0, 1.0), 40, 30) - 30.0).abs() < 1e-3);
        assert!((detail_px_for_crop(rect(1.0, 1.0), 30, 40) - 30.0).abs() < 1e-3);
    }

    #[test]
    fn detail_px_grows_with_zoom_and_survives_bad_crops() {
        assert!((detail_px_for_crop(rect(0.2, 0.2), 40, 30) - 150.0).abs() < 1e-2);
        for bad in [f32::NAN, 0.0, -1.0, f32::INFINITY] {
            let d = detail_px_for_crop(rect(bad, bad), 40, 30);
            assert!(d.is_finite() && (d - 30.0).abs() < 1e-3, "{bad}: {d}");
        }
        assert!(detail_px_for_crop(rect(1.0, 1.0), 0, 0).abs() < 1e-6);
    }

    #[test]
    fn detail_px_preview_and_export_agree() {
        // 4:3 image in a square 600 px cell: cover crop shows 75 % of the width, all of the height.
        let export = detail_px_for_crop(rect(0.75, 1.0), 600, 600);
        assert!((export - 600.0).abs() < 1e-2, "{export}");
        let preview = 768.0f32;
        let rel = |detail: f32| DETAIL_SIGMA_REL * detail / detail;
        assert!((rel(export) - rel(preview)).abs() < 1e-9);
        assert!((DETAIL_SIGMA_REL * export / 600.0 - DETAIL_SIGMA_REL).abs() < 1e-9);
    }
}
