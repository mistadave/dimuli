//! Motif report: independent motifs, judged on labelled photos.

use std::{
    collections::HashMap,
    fmt::Write as _,
    io::Write as _,
    path::{Component, Path, PathBuf},
    process::Command,
};

use collage_core::suggest::{self, FaceInfo, PhotoInfo, SceneInfo, SuggestParams};

use super::{FNV_START, Metrics, Rate, fnv1a, improves};
use crate::{
    dataset::{self, Labelled, MOTIFS, MotifError, Split},
    faces,
    recognition::{self, FACE_INPUT, FACE_SCORE, SCENE_PREFILTER},
    scenes::{MotifPolicy, SceneModel, SceneVariant},
};

/// Precision a motif setting has to reach on the selection half, and on the holdout half.
const MOTIF_PRECISION: f64 = 0.9;
/// Recall the holdout half has to reach on top.
const MOTIF_RECALL: f64 = 0.8;
/// Clear positives and clear negatives a motif needs over both halves.
const MOTIF_MIN_SAMPLE: usize = 50;
const MOTIF_REPORT: &str = "motif-report.md";
const MOTIF_MODELS: [&str; 5] = [
    "face_detection_yunet_2026may.onnx",
    "mobilenetv4-int8.onnx",
    "tinyclip-vision-int8.onnx",
    "scene-text.bin",
    "scene-classes.tsv",
];

/// The values of one labelled photo; they stay in memory.
#[derive(Clone, Copy)]
struct MotifPhoto {
    split: Split,
    labels: [bool; MOTIFS.len()],
    faces: Option<FaceInfo>,
    /// Nature share of the small model, which gates the candidates.
    small: Option<f32>,
    /// The nine scores of the large model.
    large: Option<[f32; SceneInfo::COUNT]>,
}

/// The app's nature landscape rule.
fn landscape_rule(scores: [f32; SceneInfo::COUNT], faces: Option<FaceInfo>) -> bool {
    let photo = PhotoInfo {
        id: 0,
        taken_utc_ms: 0,
        utc_offset_min: 0,
        date_exact: false,
        size: (1, 1),
        gps: None,
        altitude_m: None,
        favorite: false,
        bucket: None,
        front_camera: None,
        faces,
        scene: SceneInfo::from_scores(scores),
        colors: None,
    };
    suggest::is_landscape(&photo, &SuggestParams::default())
}

/// The face condition of mountains is the one of landscapes; asked through the core's public rule
/// with scores that pass the nature threshold, so that it cannot drift.
fn shows_no_portrait(faces: Option<FaceInfo>) -> bool {
    landscape_rule([1.0; SceneInfo::COUNT], faces)
}

/// Whether the app would list the photo under the motif. Unknown scores never match.
fn predicted_motif(
    scores: Option<[f32; SceneInfo::COUNT]>,
    faces: Option<FaceInfo>,
    motif: usize,
    threshold: f32,
) -> bool {
    scores
        .and_then(|scores| scores.get(motif + 1).copied())
        .is_some_and(|score| score >= threshold)
        && (MOTIFS.get(motif) != Some(&"mountain") || shows_no_portrait(faces))
}

fn labelled_as(photo: &MotifPhoto, motif: usize) -> bool {
    photo.labels.get(motif) == Some(&true)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    photos: usize,
    tp: usize,
    fp: usize,
    fn_: usize,
}

impl Counts {
    fn metrics(self) -> Metrics {
        Metrics {
            precision: Rate {
                hits: self.tp,
                total: self.tp + self.fp,
            },
            recall: Rate {
                hits: self.tp,
                total: self.tp + self.fn_,
            },
            double_hits: 0,
        }
    }

    fn row(self) -> String {
        let metrics = self.metrics();
        format!(
            "{} | {} | {} | {} | {} | {}",
            self.photos,
            self.tp,
            self.fp,
            self.fn_,
            percent(metrics.precision),
            percent(metrics.recall)
        )
    }
}

fn percent(rate: Rate) -> String {
    rate.ratio()
        .map_or_else(|| "n/a".into(), |ratio| format!("{:.1}%", ratio * 100.0))
}

fn count_motif(
    photos: &[MotifPhoto],
    policy: MotifPolicy,
    split: Split,
    motif: usize,
    threshold: f32,
) -> Counts {
    let mut counts = Counts::default();
    for photo in photos.iter().filter(|photo| photo.split == split) {
        let scores = policy.outcome(photo.small, photo.large);
        let predicted = predicted_motif(scores, photo.faces, motif, threshold);
        let expected = labelled_as(photo, motif);
        counts.photos += 1;
        counts.tp += usize::from(predicted && expected);
        counts.fp += usize::from(predicted && !expected);
        counts.fn_ += usize::from(!predicted && expected);
    }
    counts
}

/// The grid of the motif thresholds, ascending.
fn motif_thresholds() -> impl DoubleEndedIterator<Item = f32> {
    (1..=19).map(|step| step as f32 / 20.0).chain([0.97, 0.99])
}

/// Highest recall with at least 90 % precision on the selection half, then the highest precision,
/// then the higher threshold. `None` is unqualified. The holdout half is never read.
fn select_threshold(photos: &[MotifPhoto], policy: MotifPolicy, motif: usize) -> Option<f32> {
    let mut best: Option<(f32, Metrics)> = None;
    // Descending, and `improves` is strict: the higher threshold wins a tie.
    for threshold in motif_thresholds().rev() {
        let metrics = count_motif(photos, policy, Split::Selection, motif, threshold).metrics();
        if improves(metrics, best.map(|(_, metrics)| metrics)) {
            best = Some((threshold, metrics));
        }
    }
    best.map(|(threshold, _)| threshold)
}

/// Clear positives and negatives of one half; photos without scores are no evidence.
fn sample(photos: &[MotifPhoto], split: Split, motif: usize) -> (usize, usize) {
    photos
        .iter()
        .filter(|photo| {
            photo.split == split && MotifPolicy::APP.outcome(photo.small, photo.large).is_some()
        })
        .fold((0, 0), |(positive, negative), photo| {
            let expected = labelled_as(photo, motif);
            (
                positive + usize::from(expected),
                negative + usize::from(!expected),
            )
        })
}

fn adequate(photos: &[MotifPhoto], motif: usize) -> bool {
    let (selection, holdout) = (
        sample(photos, Split::Selection, motif),
        sample(photos, Split::Holdout, motif),
    );
    selection.0 + holdout.0 >= MOTIF_MIN_SAMPLE
        && selection.1 + holdout.1 >= MOTIF_MIN_SAMPLE
        && [selection.0, selection.1, holdout.0, holdout.1]
            .iter()
            .all(|&count| count > 0)
}

fn holdout_status(sufficient: bool, holdout: Option<Counts>) -> &'static str {
    let reaches = |rate: Rate, target| rate.ratio().is_some_and(|ratio| ratio >= target);
    match holdout.map(Counts::metrics) {
        _ if !sufficient => "insufficient sample (owner decision)",
        None => "not evaluated",
        Some(metrics)
            if reaches(metrics.precision, MOTIF_PRECISION)
                && reaches(metrics.recall, MOTIF_RECALL) =>
        {
            "meets targets"
        }
        Some(_) => "misses targets",
    }
}

fn threshold_text(threshold: Option<f32>) -> String {
    threshold.map_or_else(|| "unqualified".into(), |value| format!("{value:.2}"))
}

fn share_text(hits: usize, total: usize) -> String {
    if total == 0 {
        "n/a".into()
    } else {
        format!(
            "{:.1}% ({hits}/{total})",
            hits as f64 / total as f64 * 100.0
        )
    }
}

/// Positives of one half that the policy never hands to the large model, among those it knows.
fn skipped_positives(
    photos: &[MotifPhoto],
    policy: MotifPolicy,
    split: Split,
    motif: usize,
) -> (usize, usize) {
    photos
        .iter()
        .filter(|photo| photo.split == split && labelled_as(photo, motif))
        .filter_map(|photo| policy.is_candidate(photo.small))
        .fold((0, 0), |(skipped, total), candidate| {
            (skipped + usize::from(!candidate), total + 1)
        })
}

/// Candidates and photos with a known decision.
fn candidates(photos: &[MotifPhoto], policy: MotifPolicy) -> (usize, usize) {
    photos
        .iter()
        .filter_map(|photo| policy.is_candidate(photo.small))
        .fold((0, 0), |(found, total), candidate| {
            (found + usize::from(candidate), total + 1)
        })
}

/// Photos of one half under the app's landscape rule, and those of the reference it loses.
fn landscapes_of(photos: &[MotifPhoto], policy: MotifPolicy, split: Split) -> (usize, usize) {
    let matches = |photo: &MotifPhoto, policy: MotifPolicy| {
        policy
            .outcome(photo.small, photo.large)
            .is_some_and(|scores| landscape_rule(scores, photo.faces))
    };
    photos
        .iter()
        .filter(|photo| photo.split == split)
        .fold((0, 0), |(found, lost), photo| {
            let here = matches(photo, policy);
            (
                found + usize::from(here),
                lost + usize::from(!here && matches(photo, MotifPolicy::Full)),
            )
        })
}

/// The holdout half must not take part in choosing a policy, so only the app's own one reads it.
fn reads_holdout(policy: MotifPolicy, selection_only: bool) -> bool {
    !selection_only && policy == MotifPolicy::APP
}

/// Every policy judged on the same values, each with its own thresholds from the selection half.
fn policy_section(
    report: &mut String,
    photos: &[MotifPhoto],
    selection_only: bool,
) -> std::fmt::Result {
    writeln!(
        report,
        "\n## Candidate policies\n\nEach photo ran through both models once. `full` is the reference, `{}` is what the app does, `old-gate` also gates the large model at a nature share of {SCENE_PREFILTER:.3}. A wider prefilter is not compared: the repository has no verifiable ImageNet label mapping for non-nature classes. A skipped positive can never be found. A policy is chosen on the selection half only, so the holdout half is read for `{}` alone.",
        MotifPolicy::APP.name(),
        MotifPolicy::APP.name()
    )?;
    for policy in MotifPolicy::ALL {
        let (found, total) = candidates(photos, policy);
        writeln!(
            report,
            "\n### {}\n\nCandidate share (photos that reach the large model): {}.\n\n| Motif | Skipped positives selection | Skipped positives holdout | Threshold | Selection TP / FP / FN | Selection precision / recall | Holdout TP / FP / FN | Holdout precision / recall |\n|---|---|---|---|---|---|---|---|",
            policy.name(),
            share_text(found, total)
        )?;
        for (motif, name) in MOTIFS.iter().enumerate() {
            let threshold = select_threshold(photos, policy, motif);
            let skipped = |split| {
                let (skipped, total) = skipped_positives(photos, policy, split, motif);
                share_text(skipped, total)
            };
            let cells = |split| {
                threshold.map_or_else(
                    || "n/a | n/a".into(),
                    |value| {
                        let counts = count_motif(photos, policy, split, motif, value);
                        let metrics = counts.metrics();
                        format!(
                            "{} / {} / {} | {} / {}",
                            counts.tp,
                            counts.fp,
                            counts.fn_,
                            percent(metrics.precision),
                            percent(metrics.recall)
                        )
                    },
                )
            };
            let (holdout_skipped, holdout) = if !reads_holdout(policy, selection_only) {
                (
                    "not evaluated".into(),
                    "not evaluated | not evaluated".into(),
                )
            } else {
                (skipped(Split::Holdout), cells(Split::Holdout))
            };
            writeln!(
                report,
                "| {name} | {} | {holdout_skipped} | {} | {} | {holdout} |",
                skipped(Split::Selection),
                threshold_text(threshold),
                cells(Split::Selection)
            )?;
        }
    }
    writeln!(
        report,
        "\n## Landscape rule by policy\n\nPhotos the app's landscape rule accepts, and how many of the reference it loses. The motif labels say nothing about landscapes; precision and recall come from the `report` command.\n\n| Policy | Selection found / lost | Holdout found / lost |\n|---|---|---|"
    )?;
    for policy in MotifPolicy::ALL {
        let cell = |split| {
            let (found, lost) = landscapes_of(photos, policy, split);
            format!("{found} / {lost}")
        };
        let holdout = if !reads_holdout(policy, selection_only) {
            "not evaluated".into()
        } else {
            cell(Split::Holdout)
        };
        writeln!(
            report,
            "| {} | {} | {holdout} |",
            policy.name(),
            cell(Split::Selection)
        )?;
    }
    Ok(())
}

/// Versions and aggregate values that reproduce the report. It names no file.
struct Provenance {
    hashes: Vec<(&'static str, String)>,
    fingerprint: u64,
    unreadable: usize,
}

fn render(
    photos: &[MotifPhoto],
    provenance: &Provenance,
    selection_only: bool,
) -> Result<String, std::fmt::Error> {
    let half = |split| photos.iter().filter(|photo| photo.split == split).count();
    let app = MotifPolicy::APP;
    let unknown = photos
        .iter()
        .filter(|photo| app.outcome(photo.small, photo.large).is_none())
        .count();
    let unknown_faces = photos.iter().filter(|photo| photo.faces.is_none()).count();
    let mut report = format!(
        "# Motif report\n\nReadable photos: selection {}, holdout {}. Unreadable (not evaluated): {}. Without scene scores (count as not found): {unknown}. Without face result (never a mountain): {unknown_faces}.\n",
        half(Split::Selection),
        half(Split::Holdout),
        provenance.unreadable
    );
    let chosen: Vec<_> = (0..MOTIFS.len())
        .map(|motif| select_threshold(photos, app, motif))
        .collect();
    let columns = "| Motif | Threshold | Photos | TP | FP | FN | Precision | Recall |\n|---|---|---|---|---|---|---|---|";
    writeln!(
        report,
        "\n## Selection half (thresholds are chosen here)\n\n{columns}"
    )?;
    for (motif, (name, &threshold)) in MOTIFS.iter().zip(&chosen).enumerate() {
        let counts = threshold.map_or_else(
            || "n/a | n/a | n/a | n/a | n/a | n/a".into(),
            |value| count_motif(photos, app, Split::Selection, motif, value).row(),
        );
        writeln!(
            report,
            "| {name} | {} | {counts} |",
            threshold_text(threshold)
        )?;
    }
    if selection_only {
        writeln!(
            report,
            "\n## Holdout half\n\nNot evaluated (`--selection-only`)."
        )?;
    } else {
        writeln!(
            report,
            "\n## Holdout half (evaluate once, after freezing every setting)\n\n{columns}"
        )?;
        for (motif, (name, &threshold)) in MOTIFS.iter().zip(&chosen).enumerate() {
            let counts = threshold.map_or_else(
                || "n/a | n/a | n/a | n/a | n/a | n/a".into(),
                |value| count_motif(photos, app, Split::Holdout, motif, value).row(),
            );
            writeln!(
                report,
                "| {name} | {} | {counts} |",
                threshold_text(threshold)
            )?;
        }
    }
    writeln!(
        report,
        "\n## Sample and status\n\nRequired: {MOTIF_MIN_SAMPLE} positives and {MOTIF_MIN_SAMPLE} negatives over both halves, and both kinds in each half. Targets on the holdout half: precision {:.0} %, recall {:.0} %.\n\n| Motif | Positives selection / holdout | Negatives selection / holdout | Status |\n|---|---|---|---|",
        MOTIF_PRECISION * 100.0,
        MOTIF_RECALL * 100.0
    )?;
    for (motif, (name, &threshold)) in MOTIFS.iter().zip(&chosen).enumerate() {
        let selection = sample(photos, Split::Selection, motif);
        let holdout = sample(photos, Split::Holdout, motif);
        let counts = threshold
            .filter(|_| !selection_only)
            .map(|value| count_motif(photos, app, Split::Holdout, motif, value));
        let status = holdout_status(adequate(photos, motif), counts);
        let status = if threshold.is_none() {
            format!("unqualified; {status}")
        } else {
            status.into()
        };
        writeln!(
            report,
            "| {name} | {} / {} | {} / {} | {status} |",
            selection.0, holdout.0, selection.1, holdout.1
        )?;
    }
    policy_section(&mut report, photos, selection_only)?;
    writeln!(
        report,
        "\n## Settings\n\n```tsv\nkey\tvalue\npolicy_in_app\t{}",
        app.name()
    )?;
    for policy in MotifPolicy::ALL {
        for (motif, name) in MOTIFS.iter().enumerate() {
            writeln!(
                report,
                "threshold.{}.{name}\t{}",
                policy.name(),
                threshold_text(select_threshold(photos, policy, motif))
            )?;
        }
    }
    writeln!(
        report,
        "mountain_face_area_max\t{}\nface_input\t{FACE_INPUT}\nface_score\t{FACE_SCORE}\nscene_prefilter\t{SCENE_PREFILTER}\nrecognition_version\t{}",
        SuggestParams::default().landscape_max_face_area,
        recognition::RECOGNITION_VERSION
    )?;
    for (file, hash) in &provenance.hashes {
        writeln!(report, "sha256.{file}\t{hash}")?;
    }
    writeln!(
        report,
        "split_fingerprint\t{:016x}\n```",
        provenance.fingerprint
    )?;
    Ok(report)
}

/// The system tool avoids a hashing crate. The hashes identify the prompts and models used.
fn model_hashes(models: &Path) -> Result<Vec<(&'static str, String)>, MotifError> {
    MOTIF_MODELS
        .into_iter()
        .map(|file| {
            let output = Command::new("sha256sum")
                .arg(models.join(file))
                .output()
                .ok()
                .filter(|output| output.status.success())
                .ok_or(MotifError::new("cannot hash a model file"))?;
            let hash = String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .next()
                .map(str::to_owned)
                .ok_or(MotifError::new("cannot hash a model file"))?;
            Ok((file, hash))
        })
        .collect()
}

/// Decodes and judges every labelled photo once.
fn collect_motifs(
    models: &Path,
    rows: &[Labelled],
) -> Result<(Vec<MotifPhoto>, Provenance), Box<dyn std::error::Error>> {
    let load_failed = || MotifError::new("cannot load the models");
    let face = faces::load(models, FACE_INPUT).map_err(|_| load_failed())?;
    let small = SceneModel::load(models, SceneVariant::MobileNet).map_err(|_| load_failed())?;
    let large = SceneModel::load(models, SceneVariant::TinyClip).map_err(|_| load_failed())?;
    let mut photos = Vec::with_capacity(rows.len());
    let mut pixels = HashMap::new();
    let mut identities = Vec::with_capacity(rows.len());
    let mut unreadable = 0;
    for row in rows {
        let Some(photo) = dataset::read(row.path.clone(), "other") else {
            unreadable += 1;
            continue;
        };
        // A content hash instead of a name: the fingerprint survives renaming and names nothing.
        let size = [photo.image.width(), photo.image.height()].map(u32::to_le_bytes);
        let content = fnv1a(
            fnv1a(FNV_START, size.as_flattened()),
            photo.image.as_bytes(),
        );
        if pixels
            .insert(content, row.split)
            .is_some_and(|other| other != row.split)
        {
            return Err(MotifError::new("the same picture is in both halves").into());
        }
        let labels = row
            .labels
            .iter()
            .rev()
            .fold(0u8, |mask, &label| mask << 1 | u8::from(label));
        identities.push((row.split == Split::Holdout, labels, content));
        let faces = face.detect(&photo.image, FACE_SCORE).ok().map(|detection| {
            let (count, largest_area) = detection.summary(FACE_SCORE);
            FaceInfo {
                count,
                largest_area,
            }
        });
        photos.push(MotifPhoto {
            split: row.split,
            labels: row.labels,
            faces,
            small: small.classify(&photo.image, SCENE_PREFILTER).ok(),
            large: large
                .scores(&photo.image, SCENE_PREFILTER)
                .ok()
                .flatten()
                .filter(|&scores| SceneInfo::from_scores(scores).is_some()),
        });
    }
    identities.sort_unstable();
    let fingerprint = identities
        .iter()
        .fold(FNV_START, |hash, (holdout, labels, content)| {
            fnv1a(
                fnv1a(hash, &[u8::from(*holdout), *labels]),
                &content.to_le_bytes(),
            )
        });
    Ok((
        photos,
        Provenance {
            hashes: model_hashes(models)?,
            fingerprint,
            unreadable,
        },
    ))
}

/// The canonical form of a path that may not exist yet.
fn resolve(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let existing = absolute.ancestors().find(|ancestor| ancestor.exists())?;
    let rest = absolute.strip_prefix(existing).ok()?;
    rest.components()
        .all(|part| matches!(part, Component::Normal(_)))
        .then(|| existing.canonicalize().map(|base| base.join(rest)))?
        .ok()
}

/// The report belongs outside the dataset, and inside the repository only into the ignored
/// results. An earlier report is kept: the holdout half is meant to be read once.
fn report_path(output: &Path, dataset: &Path) -> Result<PathBuf, MotifError> {
    let repository = dataset::repository()?;
    let results = repository.join("tools/recognition-bench/results");
    let allowed = |path: &Path| {
        !path.starts_with(dataset) && (!path.starts_with(&repository) || path.starts_with(&results))
    };
    let refused = || {
        MotifError::new(
            "the output must be outside the dataset and outside the repository or in results/",
        )
    };
    let directory = resolve(output)
        .filter(|path| allowed(path))
        .ok_or_else(refused)?;
    std::fs::create_dir_all(&directory).map_err(|_| refused())?;
    let file = directory
        .canonicalize()
        .ok()
        .filter(|path| allowed(path))
        .ok_or_else(refused)?
        .join(MOTIF_REPORT);
    if file.symlink_metadata().is_ok() {
        return Err(MotifError::new("the output already has a motif report"));
    }
    Ok(file)
}

pub(crate) fn motif_report(
    models: &Path,
    dataset: &Path,
    labels: &Path,
    output: &Path,
    selection_only: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let root = dataset::local_dataset(dataset)?;
    let rows = dataset::labelled(&root, labels)?;
    let file = report_path(output, &root)?;
    let (photos, provenance) = collect_motifs(models, &rows)?;
    let report = render(&photos, &provenance, selection_only)?;
    let write_failed = || MotifError::new("cannot write the report");
    std::fs::File::create_new(file)
        .and_then(|mut file| file.write_all(report.as_bytes()))
        .map_err(|_| write_failed())?;
    println!(
        "motif-report photos={} unreadable={} written={MOTIF_REPORT}",
        photos.len(),
        provenance.unreadable
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_models::TestModels;

    const APP: MotifPolicy = MotifPolicy::APP;
    const PORTRAIT: Option<FaceInfo> = Some(FaceInfo {
        count: 1,
        largest_area: 0.3,
    });
    const HIKER: Option<FaceInfo> = Some(FaceInfo {
        count: 1,
        largest_area: 0.01,
    });
    const NO_FACE: Option<FaceInfo> = Some(FaceInfo {
        count: 0,
        largest_area: 0.0,
    });

    /// One photo with the same score for every motif.
    fn motif_photo(split: Split, motifs: &[&str], score: f32) -> MotifPhoto {
        MotifPhoto {
            split,
            labels: MOTIFS.map(|name| motifs.contains(&name)),
            faces: NO_FACE,
            small: Some(0.5),
            large: Some([score; SceneInfo::COUNT]),
        }
    }

    fn motif(name: &str) -> usize {
        MOTIFS.iter().position(|motif| *motif == name).unwrap()
    }

    #[test]
    fn motif_metrics_use_selection_only() {
        use Split::{Holdout, Selection};
        let both = ["beach", "sunset"];
        let mut photos = vec![
            motif_photo(Selection, &both, 0.82),
            motif_photo(Selection, &both, 0.62),
            motif_photo(Selection, &[], 0.42),
        ];
        // Multi-label: both classes count the same photo.
        for name in both {
            // Every threshold from 0.45 to 0.60 finds both without error: the higher one wins.
            let chosen = select_threshold(&photos, APP, motif(name)).unwrap();
            assert!((chosen - 0.6).abs() < 1e-6, "{chosen}");
            assert_eq!(
                count_motif(&photos, APP, Selection, motif(name), chosen),
                Counts {
                    photos: 3,
                    tp: 2,
                    fp: 0,
                    fn_: 0
                }
            );
        }
        // Different holdout labels and scores never move the threshold.
        for (labels, score) in [(&both[..], 0.1), (&[], 0.99), (&both, 0.99), (&[], 0.01)] {
            let mut other = photos.clone();
            other.extend([motif_photo(Holdout, labels, score); 5]);
            assert_eq!(
                select_threshold(&other, APP, motif("beach")),
                select_threshold(&photos, APP, motif("beach"))
            );
        }
        // Recall ties: the more precise setting wins over the higher threshold.
        let mut ties: Vec<_> = vec![motif_photo(Selection, &["food"], 0.99); 9];
        ties.push(motif_photo(Selection, &[], 0.99));
        ties.push(motif_photo(Selection, &["food"], 0.3));
        ties.extend([motif_photo(Selection, &[], 0.2); 3]);
        let chosen = select_threshold(&ties, APP, motif("food")).unwrap();
        assert!((chosen - 0.3).abs() < 1e-6, "{chosen}");

        // Zero denominators: no positives, no predictions, no photos.
        assert_eq!(select_threshold(&photos, APP, motif("animal")), None);
        assert_eq!(select_threshold(&[], APP, motif("beach")), None);
        let empty = Counts::default();
        assert_eq!(empty.row(), "0 | 0 | 0 | 0 | n/a | n/a");
        assert_eq!(share_text(0, 0), "n/a");
        // Precision stays below 90 % at every threshold.
        photos.push(motif_photo(Selection, &[], 0.99));
        assert_eq!(select_threshold(&photos, APP, motif("beach")), None);

        // Mountains need faces that are known and small; the other motifs do not.
        let scores = Some([0.95; SceneInfo::COUNT]);
        for (faces, expected) in [
            (NO_FACE, true),
            (HIKER, true),
            (PORTRAIT, false),
            (None, false),
        ] {
            assert_eq!(
                predicted_motif(scores, faces, motif("mountain"), 0.9),
                expected
            );
            assert!(predicted_motif(scores, faces, motif("city"), 0.9));
        }
        assert!(!predicted_motif(None, NO_FACE, motif("city"), 0.05));

        // Each motif reads its own score, one past the nature value.
        for (index, _) in MOTIFS.iter().enumerate() {
            let mut own = [0.0; SceneInfo::COUNT];
            own[index + 1] = 1.0;
            let found: Vec<_> = (0..MOTIFS.len())
                .filter(|&other| predicted_motif(Some(own), NO_FACE, other, 0.5))
                .collect();
            assert_eq!(found, [index]);
        }
    }

    #[test]
    fn motif_status_reports_thin_samples_honestly() {
        use Split::{Holdout, Selection};
        let mut photos = Vec::new();
        for split in [Selection, Holdout] {
            photos.extend([motif_photo(split, &["city"], 0.9); 25]);
            photos.extend([motif_photo(split, &[], 0.1); 25]);
        }
        let city = motif("city");
        assert!(adequate(&photos, city));
        let holdout = count_motif(&photos, APP, Holdout, city, 0.5);
        assert_eq!(holdout_status(true, Some(holdout)), "meets targets");
        assert_eq!(
            holdout_status(false, Some(holdout)),
            "insufficient sample (owner decision)"
        );
        assert_eq!(
            holdout_status(true, Some(Counts::default())),
            "misses targets"
        );
        // 49 positives.
        photos.remove(0);
        assert!(!adequate(&photos, city));
        // Enough in total, but none in one half.
        let one_sided: Vec<_> = [motif_photo(Selection, &["city"], 0.9); 60]
            .into_iter()
            .chain([motif_photo(Selection, &[], 0.1); 60])
            .chain([motif_photo(Holdout, &[], 0.1); 60])
            .collect();
        assert!(!adequate(&one_sided, city));
        // Photos without scores are no evidence.
        let unknown = [MotifPhoto {
            large: None,
            ..motif_photo(Selection, &["city"], 0.9)
        }];
        assert_eq!(sample(&unknown, Selection, city), (0, 0));
    }

    #[test]
    fn motif_report_and_errors_stay_private() {
        let base = std::env::temp_dir().join(format!("dimuli-private-{}", std::process::id()));
        let root = base.join("set");
        std::fs::create_dir_all(root.join("SECRETFOLDER")).unwrap();
        let models = TestModels::new();
        let picture = |name: &str, blue| {
            image::RgbImage::from_pixel(32, 24, image::Rgb([20, 90, blue]))
                .save(root.join(name))
                .unwrap();
        };
        picture("SECRETFOLDER/SECRETONE.png", 10);
        picture("SECRETTWO.png", 200);
        std::fs::write(root.join("SECRETBROKEN.png"), b"no picture").unwrap();
        let labels = root.join("labels.tsv");
        let write = |rows: &str| {
            std::fs::write(&labels, format!("file\tgroup\tsplit\tlabels\n{rows}")).unwrap();
        };
        write(
            "SECRETFOLDER/SECRETONE.png\tSECRETGROUP\tselection\twater\nSECRETTWO.png\tg2\tholdout\t\nSECRETBROKEN.png\tg3\tholdout\t\n",
        );
        let run = |output: &Path| motif_report(models.path(), &root, &labels, output, false);
        let out = base.join("out");
        run(&out).unwrap();
        let report = std::fs::read_to_string(out.join(MOTIF_REPORT)).unwrap();
        for private in ["SECRET", "dimuli-private", ".png", "g2"] {
            assert!(!report.contains(private), "{private}");
        }
        assert!(report.contains("Unreadable (not evaluated): 1"));
        assert!(report.contains("insufficient sample"));
        assert!(report.contains("split_fingerprint\t"));
        for name in MOTIFS {
            assert!(report.contains(&format!("threshold.full-with-nature.{name}\t")));
        }

        let refuse = |output: &Path| {
            let message = run(output).unwrap_err().to_string();
            assert!(!message.contains("SECRET") && !message.contains("dimuli-private"));
            message
        };
        assert!(refuse(&out).contains("already has"));
        assert!(refuse(&root.join("out")).contains("outside"));
        assert!(refuse(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src")).contains("outside"));
        assert!(refuse(&base.join("new/../set")).contains("outside"));
        std::os::unix::fs::symlink(&root, base.join("alias")).unwrap();
        assert!(refuse(&base.join("alias/out")).contains("outside"));
        assert!(!root.join("out").exists());

        // The same picture under two names must not cross the halves.
        picture("SECRETTWO.png", 10);
        assert!(refuse(&base.join("second")).contains("both halves"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn motif_policies_count_candidate_losses() {
        use MotifPolicy::{Full, FullWithNature, OldGate};
        use Split::{Holdout, Selection};
        /// Clear nature and clear labelled motifs, nothing else.
        fn clear(split: Split, labels: &[&str]) -> MotifPhoto {
            let mut photo = motif_photo(split, labels, 0.05);
            let mut scores = [0.05; SceneInfo::COUNT];
            scores[0] = 0.95;
            for (score, &label) in scores[1..].iter_mut().zip(&photo.labels) {
                if label {
                    *score = 0.95;
                }
            }
            photo.large = Some(scores);
            photo
        }
        // A clear landscape the small model sees, clear subjects it does not call nature.
        let nature = |split| clear(split, &["mountain", "water"]);
        let other = |split| MotifPhoto {
            small: Some(0.01),
            ..clear(split, &["city", "animal"])
        };
        let negative = |split| MotifPhoto {
            small: Some(0.01),
            ..motif_photo(split, &[], 0.05)
        };
        let photos: Vec<_> = [Selection, Holdout]
            .into_iter()
            .flat_map(|split| [nature(split), other(split), negative(split)])
            .collect();

        for policy in [Full, FullWithNature] {
            assert_eq!(candidates(&photos, policy), (6, 6));
        }
        assert_eq!(candidates(&photos, OldGate), (2, 6));
        for split in [Selection, Holdout] {
            // Non-nature subjects are lost by the old gate only; labels count independently.
            for name in ["city", "animal"] {
                let motif = motif(name);
                assert_eq!(skipped_positives(&photos, OldGate, split, motif), (1, 1));
                assert_eq!(skipped_positives(&photos, Full, split, motif), (0, 1));
                assert_eq!(count_motif(&photos, APP, split, motif, 0.5).tp, 1);
                let gated = count_motif(&photos, OldGate, split, motif, 0.5);
                assert_eq!((gated.tp, gated.fp, gated.fn_), (0, 0, 1));
            }
            assert_eq!(
                skipped_positives(&photos, OldGate, split, motif("water")),
                (0, 1)
            );
            // The reference takes both clear photos as landscapes, nature gating only one.
            assert_eq!(landscapes_of(&photos, Full, split), (2, 0));
            assert_eq!(landscapes_of(&photos, FullWithNature, split), (1, 1));
            assert_eq!(landscapes_of(&photos, OldGate, split), (1, 1));
        }
        assert_eq!(select_threshold(&photos, Full, motif("city")), Some(0.95));
        assert_eq!(select_threshold(&photos, OldGate, motif("city")), None);

        // The gate includes its threshold; a failed model is unknown, never a known zero.
        let large = Some([0.7; SceneInfo::COUNT]);
        let zeros = Some([0.0; SceneInfo::COUNT]);
        assert_eq!(OldGate.outcome(Some(SCENE_PREFILTER), large), large);
        assert_eq!(OldGate.outcome(Some(0.0), large), zeros);
        assert_eq!(OldGate.outcome(Some(0.0), None), zeros);
        assert_eq!(OldGate.outcome(Some(0.9), None), None);
        assert_eq!(OldGate.outcome(None, large), None);
        assert_eq!(FullWithNature.outcome(None, large), None);
        assert_eq!(FullWithNature.outcome(Some(0.0), None), None);
        assert_eq!(Full.outcome(None, large), large);
        let gated = FullWithNature.outcome(Some(0.0), large).unwrap();
        assert_eq!(gated[0], 0.0);
        assert_eq!(gated[1..], [0.7; SceneInfo::COUNT - 1]);

        let provenance = Provenance {
            hashes: Vec::new(),
            fingerprint: 1,
            unreadable: 0,
        };
        let report = render(&photos, &provenance, false).unwrap();
        assert!(report.contains(
            "### old-gate\n\nCandidate share (photos that reach the large model): 33.3% (2/6)."
        ));
        // Only the app's policy reads the holdout half.
        assert!(report.contains("A policy is chosen on the selection half only"));
        assert!(report.contains("| city | 100.0% (1/1) | not evaluated | unqualified |"));
        assert!(!report.contains("| city | 100.0% (1/1) | 100.0% (1/1) |"));
        assert!(report.contains("| full | 2 / 0 | not evaluated |"));
        assert!(report.contains("| full-with-nature | 1 / 1 | 1 / 1 |"));
        assert!(report.contains("| old-gate | 1 / 1 | not evaluated |"));
        // Without the holdout half nothing of it shows.
        let frozen = render(&photos, &provenance, true).unwrap();
        assert!(frozen.contains("| full-with-nature | 1 / 1 | not evaluated |"));
        assert!(!frozen.contains("| 1 / 1 | 1 / 1 |"));
    }
}
