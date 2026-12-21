use std::{fmt::Write as _, path::Path};

use crate::{dataset, exif, faces::FaceModel};

const SCORES: [f32; 9] = [0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.85, 0.9];

#[derive(Clone, Copy)]
struct PhotoResult {
    folder: &'static str,
    front_camera: Option<bool>,
    faces: Option<(u8, f32)>,
}

struct Observation {
    selection: bool,
    result: PhotoResult,
    scores: Vec<(u8, f32)>,
    path: Option<String>,
}

#[derive(Default, Clone, Copy)]
struct Rate {
    hits: usize,
    total: usize,
}

impl Rate {
    fn ratio(self) -> Option<f64> {
        (self.total > 0).then(|| self.hits as f64 / self.total as f64)
    }

    fn display(self) -> String {
        self.ratio().map_or_else(
            || "n/a (0 Fotos)".into(),
            |ratio| format!("{:.1}% ({}/{})", ratio * 100.0, self.hits, self.total),
        )
    }
}

#[derive(Default, Clone, Copy)]
struct Metrics {
    precision: Rate,
    recall: Rate,
    double_hits: usize,
}

#[derive(Clone, Copy)]
enum Criterion {
    Group,
    Selfie,
}

fn selection_half(relative: &str) -> bool {
    relative
        .as_bytes()
        .iter()
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
        })
        % 2
        == 0
}

fn classifications(
    result: PhotoResult,
    area: f32,
    criterion: Criterion,
) -> Option<(bool, bool, bool)> {
    let (count, largest) = result.faces?;
    let group = count >= 3;
    let camera = result.front_camera == Some(true);
    let selfie = camera || (count == 1 && largest >= area);
    let double = (result.folder == "selfie" && group) || (result.folder == "group" && camera);
    Some(match criterion {
        Criterion::Group => (group, result.folder == "group" || double, double),
        Criterion::Selfie => (selfie, result.folder == "selfie" || double, double),
    })
}

fn assess(
    results: &[Observation],
    selection: bool,
    score_index: usize,
    area: f32,
    criterion: Criterion,
) -> Metrics {
    let mut metrics = Metrics::default();
    for observation in results.iter().filter(|value| value.selection == selection) {
        let result = PhotoResult {
            faces: observation.scores.get(score_index).copied(),
            ..observation.result
        };
        let Some((predicted, expected, duplicate)) = classifications(result, area, criterion)
        else {
            continue;
        };
        metrics.precision.total += usize::from(predicted);
        metrics.recall.total += usize::from(expected);
        if predicted && expected {
            metrics.precision.hits += 1;
            metrics.recall.hits += 1;
            metrics.double_hits += usize::from(duplicate);
        }
    }
    metrics
}

fn collect(
    directory: &Path,
    models: &Path,
    input: usize,
    details: bool,
) -> Result<(Vec<Observation>, usize), Box<dyn std::error::Error>> {
    let model = FaceModel::load(models, input)?;
    let mut observations = Vec::new();
    let mut unreadable = 0;
    for folder in dataset::FOLDERS {
        for path in dataset::paths(directory, folder)? {
            let Some(photo) = dataset::read(path, folder) else {
                unreadable += 1;
                continue;
            };
            let relative = photo.path.strip_prefix(directory)?.to_string_lossy();
            let front_camera = photo
                .exif
                .as_deref()
                .and_then(exif::lens_model)
                .map(|lens| exif::is_front_lens(&lens));
            let detection = model.detect(&photo.image, 0.5)?;
            observations.push(Observation {
                selection: selection_half(&relative),
                result: PhotoResult {
                    folder: photo.folder,
                    front_camera,
                    faces: None,
                },
                scores: SCORES.map(|score| detection.summary(score)).to_vec(),
                path: details.then(|| relative.into_owned()),
            });
        }
    }
    Ok((observations, unreadable))
}

#[derive(Clone, Copy)]
struct Choice {
    input: usize,
    index: usize,
    area: f32,
    select: Metrics,
    test: Metrics,
}

fn choose(best: &mut Option<Choice>, candidate: Choice) {
    let Some(precision) = candidate.select.precision.ratio() else {
        return;
    };
    let Some(recall) = candidate.select.recall.ratio() else {
        return;
    };
    if precision < 0.9 {
        return;
    }
    if best.is_none_or(|previous| {
        recall > previous.select.recall.ratio().unwrap_or_default()
            || (recall == previous.select.recall.ratio().unwrap_or_default()
                && precision > previous.select.precision.ratio().unwrap_or_default())
    }) {
        *best = Some(candidate);
    }
}

fn sweep(
    report: &mut String,
    observations: &[Observation],
    input: usize,
    criterion: Criterion,
    choice: &mut Option<Choice>,
) -> std::fmt::Result {
    let title = match criterion {
        Criterion::Group => "Gruppe",
        Criterion::Selfie => "Selfie",
    };
    writeln!(
        report,
        "\n### {title} – {input} px\n\n| Score | Fläche | Präzision Auswahl | Trefferquote Auswahl | Präzision Prüfung | Trefferquote Prüfung | Doppelt Auswahl / Prüfung |\n|---|---|---|---|---|---|---|"
    )?;
    let areas: Vec<f32> = match criterion {
        Criterion::Group => vec![0.12],
        Criterion::Selfie => (4..=25).map(|x| x as f32 / 100.0).collect(),
    };
    for (index, score) in SCORES.iter().enumerate() {
        for &area in &areas {
            let select = assess(observations, true, index, area, criterion);
            let test = assess(observations, false, index, area, criterion);
            writeln!(
                report,
                "| {score:.2} | {area:.2} | {} | {} | {} | {} | {} / {} |",
                select.precision.display(),
                select.recall.display(),
                test.precision.display(),
                test.recall.display(),
                select.double_hits,
                test.double_hits
            )?;
            choose(
                choice,
                Choice {
                    input,
                    index,
                    area,
                    select,
                    test,
                },
            );
        }
    }
    Ok(())
}

fn describe_choice(report: &mut String, name: &str, choice: Option<Choice>) -> std::fmt::Result {
    let Some(choice) = choice else {
        return writeln!(
            report,
            "- {name}: kein Punkt mit mindestens 90 % Präzision in der Auswahlhälfte."
        );
    };
    let score = SCORES.get(choice.index).copied().unwrap_or_default();
    writeln!(
        report,
        "- {name}: {} px, Score {score:.2}, Fläche {:.2}; Auswahl: Präzision {}, Trefferquote {}; Prüfung: Präzision {}, Trefferquote {}.",
        choice.input,
        choice.area,
        choice.select.precision.display(),
        choice.select.recall.display(),
        choice.test.precision.display(),
        choice.test.recall.display()
    )
}

fn selfie_origins(
    report: &mut String,
    observations: &[Observation],
    index: usize,
    area: f32,
) -> std::fmt::Result {
    writeln!(
        report,
        "\n### Selfie-Treffer nach Herkunft\n\n| Hälfte | Nur Frontkamera | Nur Gesichtsfläche | Beides | Ohne LensModel |\n|---|---|---|---|---|"
    )?;
    for (selection, label) in [(true, "Auswahl"), (false, "Prüfung")] {
        let mut camera_only = 0;
        let mut area_only = 0;
        let mut both = 0;
        let mut missing = 0;
        for observation in observations
            .iter()
            .filter(|value| value.selection == selection)
        {
            let camera = observation.result.front_camera == Some(true);
            let face = observation
                .scores
                .get(index)
                .is_some_and(|(count, largest)| *count == 1 && *largest >= area);
            missing += usize::from(observation.result.front_camera.is_none());
            match (camera, face) {
                (true, true) => both += 1,
                (true, false) => camera_only += 1,
                (false, true) => area_only += 1,
                _ => {}
            }
        }
        writeln!(
            report,
            "| {label} | {camera_only} | {area_only} | {both} | {missing} |"
        )?;
    }
    Ok(())
}

fn write_details(details: &mut String, values: &[Observation], input: usize) -> std::fmt::Result {
    for item in values {
        let Some(path) = &item.path else {
            continue;
        };
        for (score, (count, area)) in SCORES.iter().zip(&item.scores) {
            writeln!(
                details,
                "\"{}\",{input},{score},{count},{area},{:?}",
                path.replace('"', "\"\""),
                item.result.front_camera
            )?;
        }
    }
    Ok(())
}

fn check_details_directory(output: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = project
        .parent()
        .and_then(Path::parent)
        .ok_or("invalid project root")?;
    let absolute = output.canonicalize()?;
    if absolute.starts_with(root) && !absolute.starts_with(project.join("results")) {
        return Err(
            "details require the ignored results directory or a directory outside the repository"
                .into(),
        );
    }
    Ok(())
}

pub(crate) fn report(
    directory: &Path,
    models: &Path,
    output: &Path,
    include_details: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(output)?;
    if include_details {
        check_details_directory(output)?;
    }
    let mut report = String::from(
        "# YuNet-Vergleich\n\nAuswahl und Prüfung: feste FNV-1a-Hälften des relativen Pfads. Gruppen-Selfies zählen doppelt. Überlappungen werden aus erkannter Gruppengrösse bzw. Frontkamera abgeleitet. Nicht lesbare Fotos zählen separat.\n",
    );
    let mut details = String::from("path,input,score,faces,largest_area,front_camera\n");
    let mut group = None;
    let mut selfie = None;
    let mut all = Vec::new();
    for input in [320, 416, 512] {
        let (observations, unreadable) = collect(directory, models, input, include_details)?;
        writeln!(
            report,
            "\n{input} px: {} lesbar, {unreadable} nicht lesbar",
            observations.len()
        )?;
        sweep(
            &mut report,
            &observations,
            input,
            Criterion::Group,
            &mut group,
        )?;
        sweep(
            &mut report,
            &observations,
            input,
            Criterion::Selfie,
            &mut selfie,
        )?;
        if include_details {
            write_details(&mut details, &observations, input)?;
        }
        all.push((input, observations));
    }
    writeln!(report, "\n## Auswahl der Schwellen\n")?;
    describe_choice(&mut report, "Gruppe", group)?;
    describe_choice(&mut report, "Selfie", selfie)?;
    let (input, index, area) = selfie.map_or((320, 2, 0.12), |choice| {
        (choice.input, choice.index, choice.area)
    });
    if let Some((_, observations)) = all.iter().find(|(size, _)| *size == input) {
        selfie_origins(&mut report, observations, index, area)?;
    }
    std::fs::write(output.join("report.md"), report)?;
    if include_details {
        std::fs::write(output.join("details.csv"), details)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_is_stable() {
        let paths = ["group/a.jpg", "selfie/b.png", "other/c.jpg"];
        for path in paths {
            assert_eq!(selection_half(path), selection_half(path));
        }
        assert_ne!(selection_half("a"), selection_half("b"));
    }

    #[test]
    fn group_selfie_counts_twice_and_is_no_error() {
        let photo = PhotoResult {
            folder: "selfie",
            front_camera: Some(true),
            faces: Some((3, 0.1)),
        };
        assert_eq!(
            classifications(photo, 0.12, Criterion::Group),
            Some((true, true, true))
        );
        assert_eq!(
            classifications(photo, 0.12, Criterion::Selfie),
            Some((true, true, true))
        );
    }

    #[test]
    fn empty_class_reports_not_available() {
        assert_eq!(Rate::default().display(), "n/a (0 Fotos)");
    }

    #[test]
    fn report_contains_no_file_names() -> std::fmt::Result {
        let observations = [Observation {
            selection: true,
            result: PhotoResult {
                folder: "selfie",
                front_camera: Some(true),
                faces: None,
            },
            scores: vec![(1, 0.2); 9],
            path: Some("private_unique_name.jpg".into()),
        }];
        let mut report = String::new();
        sweep(
            &mut report,
            &observations,
            320,
            Criterion::Selfie,
            &mut None,
        )?;
        selfie_origins(&mut report, &observations, 0, 0.12)?;
        assert!(!report.contains("private_unique_name"));
        Ok(())
    }
}
