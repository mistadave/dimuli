mod dataset;
mod exif;
mod faces;
mod metrics;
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
        ),
        Some("scene") => {
            let image = Path::new(option(&args, "--image").ok_or("missing image")?);
            let variant = option(&args, "--variant")
                .and_then(scenes::SceneVariant::from_letter)
                .ok_or("variant must be A, B or C")?;
            classify_scene(image, models, variant)
        }
        _ => Err("unknown command".into()),
    }
}

fn classify_scene(
    image: &Path,
    models: &Path,
    variant: scenes::SceneVariant,
) -> Result<(), Box<dyn std::error::Error>> {
    // The same decoding as for datasets; the folder name is irrelevant here.
    let photo = dataset::read(image.to_path_buf(), "other").ok_or("unreadable image")?;
    let scene = scenes::SceneModel::load(models, variant)?
        .classify(&photo.image, scenes::PREFILTER_THRESHOLD)?;
    let prefilter = scene
        .prefilter
        .map_or_else(|| "-".into(), |share| format!("{share:.6}"));
    println!("nature={:.6} prefilter={prefilter}", scene.nature);
    Ok(())
}
