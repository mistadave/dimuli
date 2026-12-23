use std::{
    collections::{HashMap, HashSet},
    fmt,
    io::Read as _,
    path::{Component, Path, PathBuf},
};

use image::{DynamicImage, ImageDecoder, ImageReader, Limits, metadata::Orientation};

pub(crate) const FOLDERS: [&str; 4] = ["group", "selfie", "landscape", "other"];
const MAX_ALLOC: u64 = 256 * 1024 * 1024;
/// The motifs of the label file, in the order of the scores after nature.
pub(crate) const MOTIFS: [&str; 8] = [
    "mountain", "beach", "city", "water", "forest", "animal", "food", "sunset",
];
const LABEL_HEADER: &str = "file\tgroup\tsplit\tlabels";
const MAX_LABEL_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) struct Photo {
    pub(crate) folder: &'static str,
    pub(crate) image: DynamicImage,
    pub(crate) path: PathBuf,
    pub(crate) exif: Option<Vec<u8>>,
}

pub(crate) fn paths(root: &Path, folder: &str) -> std::io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(root.join(folder))? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

pub(crate) fn read(path: PathBuf, folder: &'static str) -> Option<Photo> {
    let mut reader = ImageReader::open(&path).ok()?.with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || width > 16_384
        || height > 16_384
        || u64::from(width) * u64::from(height) > 64_000_000
        || decoder.total_bytes() > MAX_ALLOC
    {
        return None;
    }
    let exif = decoder.exif_metadata().ok().flatten();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    let image = image.resize(512, 512, image::imageops::FilterType::Triangle);
    Some(Photo {
        folder,
        image,
        path,
        exif,
    })
}

/// A failure of the motif report. The text is fixed apart from a line number, so that no file
/// name, path or label of a private dataset can reach the terminal.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MotifError {
    line: Option<usize>,
    reason: &'static str,
}

impl MotifError {
    pub(crate) fn new(reason: &'static str) -> Self {
        Self { line: None, reason }
    }

    fn at(line: usize, reason: &'static str) -> Self {
        Self {
            line: Some(line),
            reason,
        }
    }
}

impl fmt::Display for MotifError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(formatter, "labels line {line}: {}", self.reason),
            None => formatter.write_str(self.reason),
        }
    }
}

impl std::error::Error for MotifError {}

/// The half a photo belongs to: settings are chosen on one and checked on the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Split {
    Selection,
    Holdout,
}

/// One row of the label file.
#[derive(Debug)]
pub(crate) struct Labelled {
    /// Canonical path inside the dataset.
    pub(crate) path: PathBuf,
    pub(crate) split: Split,
    /// One flag per entry of [`MOTIFS`].
    pub(crate) labels: [bool; MOTIFS.len()],
}

/// The repository that holds this program.
pub(crate) fn repository() -> Result<PathBuf, MotifError> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|_| MotifError::new("cannot resolve the repository"))
}

/// The canonical dataset directory. Private photos must stay outside the repository; the only
/// exception are the public sample images.
pub(crate) fn local_dataset(directory: &Path) -> Result<PathBuf, MotifError> {
    let root = directory
        .canonicalize()
        .ok()
        .filter(|root| root.is_dir())
        .ok_or(MotifError::new("the dataset is not a directory"))?;
    let repository = repository()?;
    if root.starts_with(&repository)
        && !root.starts_with(repository.join("tools/recognition-bench/sample"))
    {
        return Err(MotifError::new(
            "a private dataset must be outside the repository",
        ));
    }
    Ok(root)
}

/// The canonical path of a file that is named relative to the dataset and stays inside it.
fn contained(root: &Path, name: &str) -> Option<PathBuf> {
    let relative = Path::new(name);
    let plain = !name.contains("://")
        && relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
    if !plain {
        return None;
    }
    let path = root.join(relative).canonicalize().ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

fn parse_labels(line: usize, text: &str) -> Result<[bool; MOTIFS.len()], MotifError> {
    let mut labels = [false; MOTIFS.len()];
    if text.is_empty() {
        return Ok(labels);
    }
    for name in text.split(',') {
        let flag = MOTIFS
            .iter()
            .position(|motif| *motif == name)
            .and_then(|index| labels.get_mut(index))
            .ok_or(MotifError::at(line, "unknown label"))?;
        if std::mem::replace(flag, true) {
            return Err(MotifError::at(line, "repeated label"));
        }
    }
    Ok(labels)
}

/// Reads and validates the label file of a dataset from [`local_dataset`]. A group (near
/// duplicates, a burst, an outing) never appears in both halves.
pub(crate) fn labelled(root: &Path, file: &Path) -> Result<Vec<Labelled>, MotifError> {
    let file = file
        .canonicalize()
        .ok()
        .filter(|file| file.starts_with(root) && file.is_file())
        .ok_or(MotifError::new(
            "the label file must be a file inside the dataset",
        ))?;
    let mut text = String::new();
    let unreadable = MotifError::new("the label file is unreadable or too large");
    let length = std::fs::File::open(file)
        .and_then(|file| file.take(MAX_LABEL_BYTES + 1).read_to_string(&mut text));
    if !length.is_ok_and(|length| length as u64 <= MAX_LABEL_BYTES) {
        return Err(unreadable);
    }
    let mut lines = text.strip_prefix('\u{feff}').unwrap_or(&text).lines();
    if lines.next() != Some(LABEL_HEADER) {
        return Err(MotifError::at(
            1,
            "expected the header file, group, split, labels",
        ));
    }
    let mut rows = Vec::new();
    let mut files = HashSet::new();
    let mut groups = HashMap::new();
    for (number, line) in (2..).zip(lines) {
        if line.is_empty() {
            continue;
        }
        let mut columns = line.split('\t');
        let (Some(name), Some(group), Some(split), Some(labels), None) = (
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
        ) else {
            return Err(MotifError::at(number, "expected four columns"));
        };
        let split = match split {
            "selection" => Split::Selection,
            "holdout" => Split::Holdout,
            _ => return Err(MotifError::at(number, "unknown split")),
        };
        if group.is_empty() {
            return Err(MotifError::at(number, "empty group"));
        }
        if *groups.entry(group).or_insert(split) != split {
            return Err(MotifError::at(number, "the group is in both halves"));
        }
        let labels = parse_labels(number, labels)?;
        let path = contained(root, name).ok_or(MotifError::at(
            number,
            "the file is missing or not a plain path inside the dataset",
        ))?;
        if !files.insert(path.clone()) {
            return Err(MotifError::at(number, "the file is listed twice"));
        }
        rows.push(Labelled {
            path,
            split,
            labels,
        });
    }
    if rows.is_empty() {
        return Err(MotifError::new("the label file has no rows"));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataset_skips_unreadable_files() {
        let path = std::env::temp_dir().join(format!("dimuli-invalid-{}", std::process::id()));
        assert!(std::fs::write(&path, b"invalid").is_ok());
        assert!(read(path.clone(), "other").is_none());
        assert!(std::fs::remove_file(path).is_ok());
    }

    #[test]
    fn motif_split_rejects_leakage() {
        let base = std::env::temp_dir().join(format!("dimuli-leakage-{}", std::process::id()));
        let root = base.join("set");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        for name in ["set/a.png", "set/sub/b.png", "outside.png"] {
            std::fs::write(base.join(name), b"x").unwrap();
        }
        std::os::unix::fs::symlink(base.join("outside.png"), root.join("link.png")).unwrap();
        let root = local_dataset(&root).unwrap();
        let file = root.join("labels.tsv");
        let load = |body: &str| {
            std::fs::write(&file, format!("{LABEL_HEADER}\n{body}")).unwrap();
            labelled(&root, &file)
        };
        let reason = |body: &str| load(body).unwrap_err().to_string();

        let rows =
            load("a.png\tg1\tselection\tmountain,water\r\nsub/b.png\tg2\tholdout\t\n").unwrap();
        assert_eq!(rows.len(), 2);
        let first = rows.first().unwrap();
        assert_eq!(first.split, Split::Selection);
        assert_eq!(
            first.labels,
            [true, false, false, true, false, false, false, false]
        );
        assert_eq!(rows.get(1).unwrap().labels, [false; 8]);
        // The same group may repeat within one half.
        assert!(load("a.png\tg\tholdout\t\nsub/b.png\tg\tholdout\tfood\n").is_ok());

        assert_eq!(
            reason("a.png\tg\tselection\t\nsub/b.png\tg\tholdout\t\n"),
            "labels line 3: the group is in both halves"
        );
        for (body, expected) in [
            ("a.png\tg\ttraining\t\n", "unknown split"),
            ("a.png\tg\tselection\tvolcano\n", "unknown label"),
            ("a.png\tg\tselection\tcity,city\n", "repeated label"),
            ("a.png\tg\tselection\tcity,\n", "unknown label"),
            ("a.png\t\tselection\t\n", "empty group"),
            ("a.png\tg\tselection\n", "four columns"),
            ("a.png\tg\tselection\t\t\n", "four columns"),
            (
                "a.png\tg\tselection\t\na.png\th\tholdout\t\n",
                "listed twice",
            ),
            ("../outside.png\tg\tselection\t\n", "plain path"),
            ("sub/../a.png\tg\tselection\t\n", "plain path"),
            ("link.png\tg\tselection\t\n", "plain path"),
            ("/etc/hostname\tg\tselection\t\n", "plain path"),
            ("file:///etc/hostname\tg\tselection\t\n", "plain path"),
            ("https://example.org/a.png\tg\tselection\t\n", "plain path"),
            ("sub\tg\tselection\t\n", "plain path"),
            ("missing.png\tg\tselection\t\n", "plain path"),
            ("", "no rows"),
        ] {
            let message = reason(body);
            assert!(message.contains(expected), "{body:?}: {message}");
            for private in ["a.png", "outside", "volcano", "hostname", "dimuli-leakage"] {
                assert!(!message.contains(private), "{message}");
            }
        }

        std::fs::write(&file, "file\tsplit\n").unwrap();
        assert!(labelled(&root, &file).is_err());
        assert!(labelled(&root, &base.join("outside.png")).is_err());
        assert!(local_dataset(&base.join("absent")).is_err());
        assert!(local_dataset(Path::new(env!("CARGO_MANIFEST_DIR"))).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }
}
