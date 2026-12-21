use std::{path::Path, sync::Arc};

use image::{DynamicImage, imageops::FilterType};
use tract_onnx::prelude::*;
use tract_onnx::tract_core::internal::{ensure, format_err};

use crate::dataset;

const MODEL_FILE: &str = "face_detection_yunet_2026may.onnx";
const STRIDES: [usize; 3] = [8, 16, 32];

#[derive(Clone, Copy, Debug)]
pub(crate) struct FaceBox {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
    pub(crate) score: f32,
}

pub(crate) struct FaceModel {
    model: Arc<TypedRunnableModel>,
    input: usize,
}

pub(crate) struct Detection {
    faces: Vec<FaceBox>,
    width: u32,
    height: u32,
}

impl Detection {
    pub(crate) fn summary(&self, score: f32) -> (u8, f32) {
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
    pub(crate) fn load(directory: &Path, input: usize) -> TractResult<Self> {
        ensure!([320, 416, 512].contains(&input), "invalid input size");
        let model = tract_onnx::onnx()
            .model_for_path(directory.join(MODEL_FILE))?
            .with_input_fact(0, f32::fact([1, 3, input, input]).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self { model, input })
    }

    /// The unprocessed model outputs and the size of the resized image.
    pub(crate) fn raw_outputs(
        &self,
        image: &DynamicImage,
    ) -> TractResult<(Vec<Vec<f32>>, u32, u32)> {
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

    pub(crate) fn detect(&self, image: &DynamicImage, score: f32) -> TractResult<Detection> {
        let (values, width, height) = self.raw_outputs(image)?;
        let boxes = decode(&values, self.input, score)?;
        let boxes = boxes
            .into_iter()
            .filter(|face| area_share(*face, width, height) > 0.0)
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

pub(crate) fn area_share(face: FaceBox, width: u32, height: u32) -> f32 {
    clip(face, width, height).map_or(0.0, |face| face.w * face.h / (width as f32 * height as f32))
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

pub(crate) fn count_folders(
    directory: &Path,
    models: &Path,
    input: usize,
    score: f32,
) -> Result<(), Box<dyn std::error::Error>> {
    let model = FaceModel::load(models, input)?;
    for folder in dataset::FOLDERS {
        let mut counts = [0usize; 4];
        let mut unreadable = 0;
        for path in dataset::paths(directory, folder)? {
            let Some(photo) = dataset::read(path, folder) else {
                unreadable += 1;
                continue;
            };
            debug_assert_eq!(photo.folder, folder);
            let (faces, _) = model.detect(&photo.image, score)?.summary(score);
            if let Some(count) = counts.get_mut(usize::from(faces.min(3))) {
                *count += 1;
            }
        }
        let [zero, one, two, three] = counts;
        println!(
            "folder={folder} photos={} faces0={zero} faces1={one} faces2={two} faces3plus={three} unreadable={unreadable}",
            counts.iter().sum::<usize>()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn outputs() -> Vec<Vec<f32>> {
        [1, 1, 4, 10]
            .into_iter()
            .flat_map(|size| STRIDES.map(|stride| vec![0.0; (320 / stride).pow(2) * size]))
            .collect()
    }

    #[test]
    fn decode_finds_one_box() {
        let mut values = outputs();
        values[1][21] = 1.0;
        values[4][21] = 1.0;
        let boxes = decode(&values, 320, 0.6).unwrap();
        assert_eq!(boxes.len(), 1);
        let face = boxes.first().unwrap();
        assert!((face.x - 8.0).abs() < 1e-3);
        assert!((face.y - 8.0).abs() < 1e-3);
        assert!((face.w - 16.0).abs() < 1e-3);
    }

    #[test]
    fn decode_ignores_non_finite_and_short_outputs() {
        let mut values = outputs();
        values[1][21] = f32::NAN;
        values[4][21] = f32::INFINITY;
        assert!(decode(&values, 320, 0.6).unwrap().is_empty());
        values[1].pop();
        assert!(decode(&values, 320, 0.6).is_err());
    }

    #[test]
    fn nms_keeps_the_best_of_overlapping_boxes() {
        let best = FaceBox {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            score: 0.9,
        };
        let duplicate = FaceBox {
            x: 1.0,
            score: 0.8,
            ..best
        };
        let distinct = FaceBox {
            x: 20.0,
            ..duplicate
        };
        let faces = non_max_suppression(vec![duplicate, distinct, best], 0.3);
        assert_eq!(faces.len(), 2);
        assert!((faces.first().unwrap().score - 0.9).abs() < 1e-3);
    }

    #[test]
    fn area_share_ignores_padding() {
        let face = FaceBox {
            x: 0.0,
            y: 128.0,
            w: 256.0,
            h: 256.0,
            score: 0.9,
        };
        assert!((area_share(face, 512, 256) - 0.25).abs() < 1e-3);
    }
}
