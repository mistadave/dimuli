mod dataset;
mod exif;
mod faces;
mod metrics;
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
        _ => Err("unknown command".into()),
    }
}
