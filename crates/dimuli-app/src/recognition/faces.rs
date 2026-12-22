use std::{io::Cursor, sync::Arc};

use image::{DynamicImage, imageops::FilterType};
use tract_onnx::prelude::*;
use tract_onnx::tract_core::internal::{ensure, format_err};

const STRIDES: [usize; 3] = [8, 16, 32];

#[derive(Clone, Copy, Debug)]
pub struct FaceBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub score: f32,
}

pub struct FaceModel {
    model: Arc<TypedRunnableModel>,
    input: usize,
}

pub struct Detection {
    faces: Vec<FaceBox>,
    width: u32,
    height: u32,
}

impl Detection {
    pub fn summary(&self, score: f32) -> (u8, f32) {
        let mut count = 0u8;
        let mut largest = 0.0f32;
        for face in self.faces.iter().filter(|face| face.score >= score) {
            count = count.saturating_add(1);
            largest = largest.max(area_share(*face, self.width, self.height));
        }
        (count, largest)
    }
}

impl FaceModel {
    pub fn load(bytes: &[u8], input: usize) -> TractResult<Self> {
        ensure!([320, 416, 512].contains(&input), "invalid input size");
        let model = tract_onnx::onnx()
            .model_for_read(&mut Cursor::new(bytes))?
            .with_input_fact(0, f32::fact([1, 3, input, input]).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self { model, input })
    }

    /// The unprocessed model outputs and the size of the resized image.
    pub fn raw_outputs(&self, image: &DynamicImage) -> TractResult<(Vec<Vec<f32>>, u32, u32)> {
        let (tensor, width, height) = preprocess(image, self.input)?;
        let output = self.model.run(tvec!(tensor.into()))?;
        let values = output
            .iter()
            .map(|value| {
                Ok(value
                    .to_plain_array_view::<f32>()?
                    .iter()
                    .copied()
                    .collect::<Vec<_>>())
            })
            .collect::<TractResult<Vec<_>>>()?;
        Ok((values, width, height))
    }

    pub fn detect(&self, image: &DynamicImage, score: f32) -> TractResult<Detection> {
        let (values, width, height) = self.raw_outputs(image)?;
        let boxes = decode(&values, self.input, score)?;
        let boxes = boxes
            .into_iter()
            .filter_map(|face| valid_box(face, width, height))
            .collect();
        Ok(Detection {
            faces: non_max_suppression(boxes, 0.3),
            width,
            height,
        })
    }
}

fn preprocess(image: &DynamicImage, input: usize) -> TractResult<(Tensor, u32, u32)> {
    let size = u32::try_from(input)?;
    let resized = image.resize(size, size, FilterType::Triangle).to_rgb8();
    let (width, height) = resized.dimensions();
    let mut data = vec![0.0; input * input * 3];
    for (x, y, pixel) in resized.enumerate_pixels() {
        let offset = y as usize * input + x as usize;
        for (channel, value) in pixel.0.iter().rev().enumerate() {
            if let Some(target) = data.get_mut(channel * input * input + offset) {
                *target = f32::from(*value);
            }
        }
    }
    Ok((
        Tensor::from_shape(&[1, 3, input, input], &data)?,
        width,
        height,
    ))
}

fn decode(outputs: &[Vec<f32>], input: usize, threshold: f32) -> TractResult<Vec<FaceBox>> {
    ensure!(
        outputs.len() == 12 && threshold.is_finite() && (0.0..=1.0).contains(&threshold),
        "invalid face output or threshold"
    );
    let mut faces = Vec::new();
    for (level, stride) in STRIDES.into_iter().enumerate() {
        let cells = input / stride;
        let count = cells * cells;
        let cls = outputs
            .get(level)
            .filter(|x| x.len() == count)
            .ok_or_else(|| format_err!("invalid cls output"))?;
        let obj = outputs
            .get(level + 3)
            .filter(|x| x.len() == count)
            .ok_or_else(|| format_err!("invalid obj output"))?;
        let bbox = outputs
            .get(level + 6)
            .filter(|x| x.len() == count * 4)
            .ok_or_else(|| format_err!("invalid bbox output"))?;
        ensure!(
            outputs
                .get(level + 9)
                .is_some_and(|x| x.len() == count * 10),
            "invalid landmark output"
        );
        for (index, ((class, object), coordinates)) in
            cls.iter().zip(obj).zip(bbox.as_chunks::<4>().0).enumerate()
        {
            let [dx, dy, dw, dh] = coordinates;
            if ![class, object, dx, dy, dw, dh]
                .iter()
                .all(|value| value.is_finite())
            {
                continue;
            }
            let score = (class.clamp(0.0, 1.0) * object.clamp(0.0, 1.0)).sqrt();
            if score < threshold {
                continue;
            }
            let stride = stride as f32;
            let w = dw.exp() * stride;
            let h = dh.exp() * stride;
            let x = ((index % cells) as f32 + dx) * stride - w / 2.0;
            let y = ((index / cells) as f32 + dy) * stride - h / 2.0;
            if [x, y, w, h].iter().all(|value| value.is_finite()) && w > 0.0 && h > 0.0 {
                faces.push(FaceBox { x, y, w, h, score });
            }
        }
    }
    Ok(faces)
}

fn clip(face: FaceBox, width: u32, height: u32) -> Option<FaceBox> {
    let x = face.x.clamp(0.0, width as f32);
    let y = face.y.clamp(0.0, height as f32);
    let w = (face.x + face.w).clamp(0.0, width as f32) - x;
    let h = (face.y + face.h).clamp(0.0, height as f32) - y;
    (w > 0.0 && h > 0.0).then_some(FaceBox {
        x,
        y,
        w,
        h,
        score: face.score,
    })
}

pub fn area_share(face: FaceBox, width: u32, height: u32) -> f32 {
    clip(face, width, height).map_or(0.0, |face| face.w * face.h / (width as f32 * height as f32))
}

/// Discard tiny or mostly off-image boxes before overlap suppression.
fn valid_box(face: FaceBox, width: u32, height: u32) -> Option<FaceBox> {
    let clipped = clip(face, width, height)?;
    let minimum_edge = width.max(height) as f32 * 0.02;
    let original_area = face.w * face.h;
    let clipped_area = clipped.w * clipped.h;
    (clipped.w.min(clipped.h) >= minimum_edge
        && original_area.is_finite()
        && clipped_area >= original_area * 0.5)
        .then_some(clipped)
}

fn iou(a: FaceBox, b: FaceBox) -> f32 {
    let intersection = ((a.x + a.w).min(b.x + b.w) - a.x.max(b.x)).max(0.0)
        * ((a.y + a.h).min(b.y + b.h) - a.y.max(b.y)).max(0.0);
    intersection / (a.w * a.h + b.w * b.h - intersection)
}

fn non_max_suppression(mut faces: Vec<FaceBox>, threshold: f32) -> Vec<FaceBox> {
    faces.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept = Vec::new();
    for face in faces {
        if kept
            .iter()
            .all(|previous| iou(face, *previous) <= threshold)
        {
            kept.push(face);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(x: f32, score: f32) -> FaceBox {
        FaceBox {
            x,
            y: 10.0,
            w: 20.0,
            h: 20.0,
            score,
        }
    }

    #[test]
    fn three_boxes_make_three_faces() {
        let detection = Detection {
            faces: vec![face(10.0, 0.9), face(35.0, 0.8), face(60.0, 0.7)],
            width: 100,
            height: 100,
        };
        assert_eq!(detection.summary(0.6).0, 3);
        assert!((detection.summary(0.6).1 - 0.04).abs() < 1e-5);
    }

    #[test]
    fn overlapping_boxes_count_once() {
        let kept =
            non_max_suppression(vec![face(10.0, 0.9), face(11.0, 0.8), face(60.0, 0.7)], 0.3);
        assert_eq!(kept.len(), 2);
        assert!((kept.first().unwrap().score - 0.9).abs() < 1e-5);
    }

    #[test]
    fn low_score_small_and_cut_off_boxes_do_not_count() {
        let tiny = FaceBox {
            w: 1.0,
            ..face(10.0, 0.9)
        };
        assert!(valid_box(tiny, 100, 100).is_none());
        assert!(valid_box(face(-11.0, 0.9), 100, 100).is_none());
        let half = valid_box(face(-10.0, 0.9), 100, 100).unwrap();
        assert!((area_share(half, 100, 100) - 0.02).abs() < 1e-5);
        let detection = Detection {
            faces: vec![face(10.0, 0.59)],
            width: 100,
            height: 100,
        };
        assert_eq!(detection.summary(0.60).0, 0);
    }
}
