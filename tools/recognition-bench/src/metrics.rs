use std::{fmt::Write as _, path::Path};

use crate::{
    dataset, exif,
    faces::FaceModel,
    scenes::{PREFILTER_THRESHOLD, SceneModel, SceneVariant, cascade},
};

const SCORES: [f32; 9] = [0.5, 0.55, 0.6, 0.65, 0.7, 0.75, 0.8, 0.85, 0.9];
const INPUTS: [usize; 3] = [320, 416, 512];
/// Face setting if no selfie point reaches the required precision.
const DEFAULT_INPUT: usize = 320;
const DEFAULT_SCORE_INDEX: usize = 2;
const DEFAULT_SELFIE_AREA: f32 = 0.12;
const GROUP_AREA: f32 = 0.12;
/// Grid of the MobileNetV4 prefilter, roughly logarithmic.
const PREFILTERS: [f32; 14] = [
    0.001, 0.002, 0.003, 0.005, 0.007, 0.01, 0.015, 0.02, 0.03, 0.05, 0.07, 0.1, 0.15, 0.2,
];
/// Share of the nature photos the prefilter may lose.
const MAX_LOST_NATURE: f64 = 0.02;
/// Point of the series if nothing can be selected.
const REFERENCE_NATURE: f32 = 0.5;
const REFERENCE_FACE_AREA: f32 = 0.03;
/// Candidate share of the latest report, read by `time`.
const SHARE_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/results/candidate-share.txt");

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

/// Raw scene values of one photo, `None` if the model failed on it.
#[derive(Clone, Copy)]
struct SceneValues {
    small: Option<f32>,
    large: Option<f32>,
}

/// Every model runs once per photo; all thresholds are evaluated on these values.
/// The n-th entry of every list belongs to the n-th readable photo.
struct Collected {
    faces: Vec<(usize, Vec<Observation>)>,
    scenes: Vec<SceneValues>,
    unreadable: usize,
}

fn collect(
    directory: &Path,
    models: &Path,
    details: bool,
) -> Result<Collected, Box<dyn std::error::Error>> {
    let face_models = INPUTS
        .iter()
        .map(|&input| FaceModel::load(models, input))
        .collect::<Result<Vec<_>, _>>()?;
    let small = SceneModel::load(models, SceneVariant::MobileNet)?;
    let large = SceneModel::load(models, SceneVariant::TinyClip)?;
    let nature = |model: &SceneModel, image: &image::DynamicImage| {
        model
            .classify(image, PREFILTER_THRESHOLD)
            .ok()
            .map(|scene| scene.nature)
    };
    let mut collected = Collected {
        faces: INPUTS.map(|input| (input, Vec::new())).into(),
        scenes: Vec::new(),
        unreadable: 0,
    };
    for folder in dataset::FOLDERS {
        for path in dataset::paths(directory, folder)? {
            let Some(photo) = dataset::read(path, folder) else {
                collected.unreadable += 1;
                continue;
            };
            let relative = photo.path.strip_prefix(directory)?.to_string_lossy();
            let front_camera = photo
                .exif
                .as_deref()
                .and_then(exif::lens_model)
                .map(|lens| exif::is_front_lens(&lens));
            for (model, (_, observations)) in face_models.iter().zip(&mut collected.faces) {
                let detection = model.detect(&photo.image, 0.5)?;
                observations.push(Observation {
                    selection: selection_half(&relative),
                    result: PhotoResult {
                        folder: photo.folder,
                        front_camera,
                        faces: None,
                    },
                    scores: SCORES.map(|score| detection.summary(score)).to_vec(),
                    path: details.then(|| relative.clone().into_owned()),
                });
            }
            collected.scenes.push(SceneValues {
                small: nature(&small, &photo.image),
                large: nature(&large, &photo.image),
            });
        }
    }
    Ok(collected)
}

#[derive(Clone, Copy)]
struct Choice {
    input: usize,
    index: usize,
    area: f32,
    select: Metrics,
    test: Metrics,
}

/// At least 90 % precision, then the highest recall, then the highest precision.
fn improves(candidate: Metrics, best: Option<Metrics>) -> bool {
    let (Some(precision), Some(recall)) = (candidate.precision.ratio(), candidate.recall.ratio())
    else {
        return false;
    };
    precision >= 0.9
        && best.is_none_or(|previous| {
            let best_recall = previous.recall.ratio().unwrap_or_default();
            recall > best_recall
                || (recall == best_recall
                    && precision > previous.precision.ratio().unwrap_or_default())
        })
}

fn choose(best: &mut Option<Choice>, candidate: Choice) {
    if improves(candidate.select, best.map(|choice| choice.select)) {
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

/// Landscape needs a nature scene and, if there are faces, only small ones.
/// A photo without a scene value never counts.
fn is_landscape(
    nature: Option<f32>,
    largest_face: f32,
    nature_threshold: f32,
    max_face_area: f32,
) -> bool {
    nature.is_some_and(|nature| nature >= nature_threshold) && largest_face < max_face_area
}

#[derive(Clone, Copy)]
struct LandscapePhoto {
    selection: bool,
    folder: &'static str,
    scene: SceneValues,
    largest_face: f32,
    group: bool,
    selfie: bool,
}

#[derive(Clone, Copy)]
struct Setting {
    nature: f32,
    face_area: f32,
    /// Only used by variant A.
    prefilter: f32,
}

fn nature_value(scene: SceneValues, variant: SceneVariant, prefilter: f32) -> Option<f32> {
    match variant {
        SceneVariant::MobileNet => scene.small,
        SceneVariant::TinyClip => scene.large,
        SceneVariant::Cascade => cascade(scene.small?, prefilter, || {
            scene
                .large
                .ok_or_else(|| tract_onnx::prelude::TractError::msg("no scene value"))
        })
        .ok(),
    }
}

fn predicted_landscape(photo: &LandscapePhoto, variant: SceneVariant, setting: Setting) -> bool {
    is_landscape(
        nature_value(photo.scene, variant, setting.prefilter),
        photo.largest_face,
        setting.nature,
        setting.face_area,
    )
}

fn assess_landscape(
    photos: &[LandscapePhoto],
    selection: bool,
    variant: SceneVariant,
    setting: Setting,
) -> Metrics {
    let mut metrics = Metrics::default();
    for photo in photos.iter().filter(|photo| photo.selection == selection) {
        let predicted = predicted_landscape(photo, variant, setting);
        let expected = photo.folder == "landscape";
        metrics.precision.total += usize::from(predicted);
        metrics.recall.total += usize::from(expected);
        metrics.precision.hits += usize::from(predicted && expected);
        metrics.recall.hits += usize::from(predicted && expected);
    }
    metrics
}

/// Nature photos of the selection half that the prefilter rejects.
fn lost_nature(photos: &[LandscapePhoto], prefilter: f32) -> Rate {
    let mut lost = Rate::default();
    for photo in photos
        .iter()
        .filter(|photo| photo.selection && photo.folder == "landscape")
    {
        lost.total += 1;
        lost.hits += usize::from(photo.scene.small.is_none_or(|share| share < prefilter));
    }
    lost
}

/// The highest grid value within the loss limit, which saves the most large runs.
fn select_prefilter(photos: &[LandscapePhoto]) -> Option<f32> {
    PREFILTERS.into_iter().rev().find(|&prefilter| {
        lost_nature(photos, prefilter)
            .ratio()
            .is_some_and(|ratio| ratio <= MAX_LOST_NATURE)
    })
}

fn nature_thresholds() -> impl Iterator<Item = f32> {
    (4..=19).map(|step| step as f32 / 20.0)
}

fn face_areas() -> impl Iterator<Item = f32> {
    (1..=20).map(|step| step as f32 / 200.0)
}

/// Searches nature threshold and face area on the selection half only.
fn select_setting(
    photos: &[LandscapePhoto],
    variant: SceneVariant,
    prefilter: f32,
) -> Option<Setting> {
    let mut best: Option<(Setting, Metrics)> = None;
    for nature in nature_thresholds() {
        for face_area in face_areas() {
            let setting = Setting {
                nature,
                face_area,
                prefilter,
            };
            let metrics = assess_landscape(photos, true, variant, setting);
            if improves(metrics, best.map(|(_, previous)| previous)) {
                best = Some((setting, metrics));
            }
        }
    }
    best.map(|(setting, _)| setting)
}

fn series(
    report: &mut String,
    photos: &[LandscapePhoto],
    variant: SceneVariant,
    title: &str,
    settings: impl Iterator<Item = (f32, Setting)>,
) -> std::fmt::Result {
    writeln!(
        report,
        "\n#### Reihe {title}\n\n| {title} | Präzision Auswahl | Trefferquote Auswahl | Präzision Prüfung | Trefferquote Prüfung |\n|---|---|---|---|---|"
    )?;
    for (value, setting) in settings {
        let select = assess_landscape(photos, true, variant, setting);
        let test = assess_landscape(photos, false, variant, setting);
        writeln!(
            report,
            "| {value:.3} | {} | {} | {} | {} |",
            select.precision.display(),
            select.recall.display(),
            test.precision.display(),
            test.recall.display()
        )?;
    }
    Ok(())
}

/// Folder against recognised class on the check half.
fn confusion(
    report: &mut String,
    photos: &[LandscapePhoto],
    variant: SceneVariant,
    setting: Setting,
) -> std::fmt::Result {
    writeln!(
        report,
        "\n#### Verwechslung (Prüfhälfte, ein Foto kann mehrere Klassen haben)\n\n| Ordner | Fotos | Landschaft | Gruppe | Selfie | keine |\n|---|---|---|---|---|---|"
    )?;
    for folder in dataset::FOLDERS {
        let mut counts = [0usize; 5];
        for photo in photos
            .iter()
            .filter(|photo| !photo.selection && photo.folder == folder)
        {
            let landscape = predicted_landscape(photo, variant, setting);
            let found = [
                true,
                landscape,
                photo.group,
                photo.selfie,
                !(landscape || photo.group || photo.selfie),
            ];
            for (count, found) in counts.iter_mut().zip(found) {
                *count += usize::from(found);
            }
        }
        let [total, landscape, group, selfie, none] = counts;
        writeln!(
            report,
            "| {folder} | {total} | {landscape} | {group} | {selfie} | {none} |"
        )?;
    }
    Ok(())
}

/// Writes one variant and returns the selected prefilter of the cascade.
fn landscape_variant(
    report: &mut String,
    photos: &[LandscapePhoto],
    variant: SceneVariant,
) -> Result<Option<f32>, std::fmt::Error> {
    let cascaded = matches!(variant, SceneVariant::Cascade);
    let name = match variant {
        SceneVariant::Cascade => "Kaskade",
        SceneVariant::MobileNet => "nur MobileNetV4-small",
        SceneVariant::TinyClip => "nur TinyCLIP",
    };
    writeln!(report, "\n### Variante {} – {name}\n", variant.letter())?;
    let selected_prefilter = cascaded.then(|| select_prefilter(photos)).flatten();
    let prefilter = selected_prefilter.unwrap_or(PREFILTER_THRESHOLD);
    if cascaded {
        match selected_prefilter {
            Some(value) => writeln!(
                report,
                "- Gewählter Vorfilter: {value:.3}; verlorene Naturfotos Auswahl: {}.",
                lost_nature(photos, value).display()
            )?,
            None => writeln!(
                report,
                "- Kein Vorfilter wählbar: auch der kleinste Wert verliert mehr als 2 % der Naturfotos der Auswahlhälfte, oder dort gibt es keine. Reihen mit dem vorläufigen Wert {PREFILTER_THRESHOLD:.3}."
            )?,
        }
    }
    let usable = !cascaded || selected_prefilter.is_some();
    let selected = usable
        .then(|| select_setting(photos, variant, prefilter))
        .flatten();
    let setting = selected.unwrap_or(Setting {
        nature: REFERENCE_NATURE,
        face_area: REFERENCE_FACE_AREA,
        prefilter,
    });
    if selected.is_some() {
        let select = assess_landscape(photos, true, variant, setting);
        let test = assess_landscape(photos, false, variant, setting);
        writeln!(
            report,
            "- Gewählt: Naturschwelle {:.2}, `landscape_max_face_area` {:.3}.\n- Auswahlhälfte: Präzision {}, Trefferquote {}.\n- **Prüfhälfte: Präzision {}, Trefferquote {}.**",
            setting.nature,
            setting.face_area,
            select.precision.display(),
            select.recall.display(),
            test.precision.display(),
            test.recall.display()
        )?;
    } else {
        writeln!(
            report,
            "- Keine Auswahl möglich: die Mindestwerte (Präzision 90 % in der Auswahlhälfte{}) werden nicht erreicht. Die Reihen und die Tabelle nutzen den nicht gewählten Bezugspunkt Naturschwelle {REFERENCE_NATURE:.2}, Fläche {REFERENCE_FACE_AREA:.3}.",
            if cascaded {
                ", Vorfilter mit höchstens 2 % Verlust"
            } else {
                ""
            }
        )?;
    }
    series(
        report,
        photos,
        variant,
        "Naturschwelle",
        nature_thresholds().map(|nature| (nature, Setting { nature, ..setting })),
    )?;
    series(
        report,
        photos,
        variant,
        "landscape_max_face_area",
        face_areas().map(|face_area| {
            (
                face_area,
                Setting {
                    face_area,
                    ..setting
                },
            )
        }),
    )?;
    if cascaded {
        series(
            report,
            photos,
            variant,
            "Vorfilterschwelle",
            PREFILTERS.into_iter().map(|prefilter| {
                (
                    prefilter,
                    Setting {
                        prefilter,
                        ..setting
                    },
                )
            }),
        )?;
        let mut candidates = Rate::default();
        for photo in photos {
            candidates.total += 1;
            candidates.hits += usize::from(photo.scene.small.is_some_and(|p| p >= prefilter));
        }
        writeln!(
            report,
            "\nAnteil der Fotos, die das grosse Modell brauchen (alle lesbaren, Vorfilter {prefilter:.3}): {}",
            candidates.display()
        )?;
    }
    confusion(report, photos, variant, setting)?;
    Ok(selected_prefilter)
}

/// The face setting of a choice, or the default one.
fn face_setting(choice: Option<Choice>) -> (usize, usize, f32) {
    choice.map_or(
        (DEFAULT_INPUT, DEFAULT_SCORE_INDEX, DEFAULT_SELFIE_AREA),
        |choice| (choice.input, choice.index, choice.area),
    )
}

fn landscape_photos(
    collected: &Collected,
    group: Option<Choice>,
    selfie: Option<Choice>,
) -> Vec<LandscapePhoto> {
    let observations = |input: usize| {
        collected
            .faces
            .iter()
            .find(|(size, _)| *size == input)
            .map(|(_, values)| values.as_slice())
            .unwrap_or_default()
    };
    let (selfie_input, selfie_index, selfie_area) = face_setting(selfie);
    let (group_input, group_index, _) = face_setting(group);
    let predicted = |observation: &Observation, index: usize, area, criterion| {
        let result = PhotoResult {
            faces: observation.scores.get(index).copied(),
            ..observation.result
        };
        classifications(result, area, criterion).is_some_and(|(predicted, _, _)| predicted)
    };
    observations(selfie_input)
        .iter()
        .zip(observations(group_input))
        .zip(&collected.scenes)
        .map(|((face, group_face), &scene)| LandscapePhoto {
            selection: face.selection,
            folder: face.result.folder,
            scene,
            largest_face: face.scores.get(selfie_index).map_or(0.0, |(_, area)| *area),
            group: predicted(group_face, group_index, GROUP_AREA, Criterion::Group),
            selfie: predicted(face, selfie_index, selfie_area, Criterion::Selfie),
        })
        .collect()
}

/// Writes all three variants and returns the selected prefilter of the cascade.
fn landscapes(
    report: &mut String,
    photos: &[LandscapePhoto],
    group: Option<Choice>,
    selfie: Option<Choice>,
) -> Result<Option<f32>, std::fmt::Error> {
    let (input, index, _) = face_setting(selfie);
    let origin = |choice: Option<Choice>| {
        if choice.is_some() {
            "gewählt"
        } else {
            "Standardwert, keine Auswahl möglich"
        }
    };
    let (group_origin, selfie_origin) = (origin(group), origin(selfie));
    let score = SCORES.get(index).copied().unwrap_or_default();
    let missing = photos
        .iter()
        .filter(|photo| photo.scene.small.is_none() || photo.scene.large.is_none())
        .count();
    writeln!(
        report,
        "\n## Landschaften\n\nRegel: Naturwert ab der Schwelle und grösstes Gesicht unter `landscape_max_face_area`. Gesichter: {input} px, Score {score:.2}. Gesichtseinstellung Selfie (auch für Landschaften): {selfie_origin}; Gruppe: {group_origin}. Gewählt wird nur auf der Auswahlhälfte. Fotos ohne vollständigen Szenenwert: {missing}."
    )?;
    let prefilter = landscape_variant(report, photos, SceneVariant::Cascade)?;
    landscape_variant(report, photos, SceneVariant::MobileNet)?;
    landscape_variant(report, photos, SceneVariant::TinyClip)?;
    Ok(prefilter)
}

/// Stores the candidate share for `time`, or removes an outdated one.
fn store_candidate_share(photos: &[LandscapePhoto], prefilter: Option<f32>) -> std::io::Result<()> {
    let path = Path::new(SHARE_FILE);
    let Some(prefilter) = prefilter.filter(|_| !photos.is_empty()) else {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    let candidates = photos
        .iter()
        .filter(|photo| photo.scene.small.is_some_and(|share| share >= prefilter))
        .count();
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::write(
        path,
        format!("{:.4}\n", candidates as f64 / photos.len() as f64),
    )
}

/// The candidate share of the latest report, if there is a usable one.
pub(crate) fn last_candidate_share() -> Option<f64> {
    std::fs::read_to_string(SHARE_FILE)
        .ok()?
        .trim()
        .parse()
        .ok()
        .filter(|share| (0.0..=1.0).contains(share))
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
        "# Erkennungsvergleich\n\nAuswahl und Prüfung: feste FNV-1a-Hälften des relativen Pfads. Gruppen-Selfies zählen doppelt. Überlappungen werden aus erkannter Gruppengrösse bzw. Frontkamera abgeleitet. Nicht lesbare Fotos zählen separat.\n",
    );
    let mut details = String::from("path,input,score,faces,largest_area,front_camera\n");
    let mut group = None;
    let mut selfie = None;
    let collected = collect(directory, models, include_details)?;
    for (input, observations) in &collected.faces {
        writeln!(
            report,
            "\n{input} px: {} lesbar, {} nicht lesbar",
            observations.len(),
            collected.unreadable
        )?;
        sweep(
            &mut report,
            observations,
            *input,
            Criterion::Group,
            &mut group,
        )?;
        sweep(
            &mut report,
            observations,
            *input,
            Criterion::Selfie,
            &mut selfie,
        )?;
        if include_details {
            write_details(&mut details, observations, *input)?;
        }
    }
    writeln!(report, "\n## Auswahl der Schwellen\n")?;
    describe_choice(&mut report, "Gruppe", group)?;
    describe_choice(&mut report, "Selfie", selfie)?;
    let (input, index, area) = face_setting(selfie);
    if let Some((_, observations)) = collected.faces.iter().find(|(size, _)| *size == input) {
        selfie_origins(&mut report, observations, index, area)?;
    }
    let photos = landscape_photos(&collected, group, selfie);
    let prefilter = landscapes(&mut report, &photos, group, selfie)?;
    store_candidate_share(&photos, prefilter)?;
    std::fs::write(output.join("report.md"), report)?;
    if include_details {
        std::fs::write(output.join("details.csv"), details)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::faces::{FaceBox, area_share};

    #[test]
    fn landscape_needs_nature_and_small_faces() {
        // A portrait in front of mountains.
        assert!(!is_landscape(Some(0.9), 0.2, 0.5, 0.03));
        // A small hiker in a panorama, and no face at all.
        assert!(is_landscape(Some(0.9), 0.01, 0.5, 0.03));
        assert!(is_landscape(Some(0.9), 0.0, 0.5, 0.03));
        assert!(!is_landscape(Some(0.4), 0.0, 0.5, 0.03));
    }

    #[test]
    fn portrait_format_counts() {
        for (width, height) in [(384, 512), (512, 384)] {
            let face = FaceBox {
                x: 10.0,
                y: 10.0,
                w: width as f32 * 0.1,
                h: height as f32 * 0.1,
                score: 0.9,
            };
            let share = area_share(face, width, height);
            assert!(is_landscape(Some(0.9), share, 0.5, 0.03));
            assert!(!is_landscape(Some(0.9), share, 0.5, 0.005));
        }
    }

    #[test]
    fn unknown_scene_never_counts() {
        assert!(!is_landscape(None, 0.0, 0.0, 1.0));
        assert!(!is_landscape(Some(f32::NAN), 0.0, 0.0, 1.0));
        let unknown = SceneValues {
            small: None,
            large: None,
        };
        for variant in [
            SceneVariant::Cascade,
            SceneVariant::MobileNet,
            SceneVariant::TinyClip,
        ] {
            assert!(nature_value(unknown, variant, 0.02).is_none());
        }
    }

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
