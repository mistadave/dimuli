mod dataset;
mod faces;
mod metrics;
// The app's own face and scene pipeline, so that the measurements never drift from it.
#[allow(dead_code)]
#[path = "../../../crates/dimuli-app/src/recognition/mod.rs"]
mod recognition;
mod scenes;
mod timing;

use std::{env, path::Path};

fn main() {
    if run().is_err() {
        eprintln!("Recognition comparison failed; check arguments, model and dataset.");
        std::process::exit(1);
    }
}

fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2).find_map(|pair| {
        (pair.first()?.as_str() == name)
            .then(|| pair.last().map(String::as_str))
            .flatten()
    })
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let models = Path::new(option(&args, "--models").ok_or("missing models directory")?);
    let input = option(&args, "--input").unwrap_or("320").parse()?;
    match args.first().map(String::as_str) {
        Some("faces") => {
            let directory = Path::new(option(&args, "--dataset").ok_or("missing dataset")?);
            let score = option(&args, "--score").unwrap_or("0.6").parse()?;
            faces::count_folders(directory, models, input, score)
        }
        Some("report") => {
            let directory = Path::new(option(&args, "--dataset").ok_or("missing dataset")?);
            let output = Path::new(option(&args, "--out").ok_or("missing output directory")?);
            metrics::report(
                directory,
                models,
                output,
                args.iter().any(|arg| arg == "--details"),
            )
        }
        Some("time") => timing::run(
            models,
            input,
            option(&args, "--threads").unwrap_or("1,4"),
            option(&args, "--seconds").unwrap_or("60").parse()?,
            scene_load(&args)?,
        ),
        Some("sizes") => timing::sizes(models),
        Some("scene") => {
            let image = Path::new(option(&args, "--image").ok_or("missing image")?);
            let variant = option(&args, "--variant")
                .and_then(scenes::SceneVariant::from_letter)
                .ok_or("variant must be A, B or C")?;
            let motifs = args.iter().any(|arg| arg == "--motifs");
            classify_scene(image, models, variant, motifs)
        }
        _ => Err("unknown command".into()),
    }
}

/// `--variant` adds a scene variant to the timing, without it only faces run.
fn scene_load(
    args: &[String],
) -> Result<Option<(scenes::SceneVariant, f64)>, Box<dyn std::error::Error>> {
    let Some(letter) = option(args, "--variant") else {
        return Ok(None);
    };
    let variant = scenes::SceneVariant::from_letter(letter).ok_or("variant must be A, B or C")?;
    let share = match option(args, "--candidate-share") {
        Some(share) => share.parse()?,
        None => metrics::last_candidate_share().unwrap_or(0.3),
    };
    if !(0.0..=1.0).contains(&share) {
        return Err("candidate share must be between 0 and 1".into());
    }
    Ok(Some((variant, share)))
}

fn classify_scene(
    image: &Path,
    models: &Path,
    variant: scenes::SceneVariant,
    motifs: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    // The same decoding as for datasets; the folder name is irrelevant here.
    let photo = dataset::read(image.to_path_buf(), "other").ok_or("unreadable image")?;
    let model = scenes::SceneModel::load(models, variant)?;
    let nature = model.classify(&photo.image, scenes::PREFILTER_THRESHOLD)?;
    let prefilter = model
        .prefilter_share(&photo.image)?
        .map_or_else(|| "-".into(), |share| format!("{share:.6}"));
    println!("nature={nature:.6} prefilter={prefilter}");
    if motifs {
        let scores = model
            .scores(&photo.image, scenes::PREFILTER_THRESHOLD)?
            .ok_or("this variant has no motif scores")?;
        // The nature score is already on the line above.
        let line: Vec<_> = scenes::SCORE_NAMES
            .iter()
            .zip(scores)
            .skip(1)
            .map(|(name, score)| format!("{name}={score:.6}"))
            .collect();
        println!("{}", line.join(" "));
    }
    Ok(())
}
