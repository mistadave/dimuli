use std::path::Path;

use tract_onnx::prelude::TractResult;

use crate::{dataset, recognition::faces::FaceModel};

const MODEL_FILE: &str = "face_detection_yunet_2026may.onnx";

/// The app's face model, read from the models directory of this program.
pub(crate) fn load(models: &Path, input: usize) -> TractResult<FaceModel> {
    FaceModel::load(&std::fs::read(models.join(MODEL_FILE))?, input)
}

pub(crate) fn count_folders(
    directory: &Path,
    models: &Path,
    input: usize,
    score: f32,
) -> Result<(), Box<dyn std::error::Error>> {
    let model = load(models, input)?;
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
