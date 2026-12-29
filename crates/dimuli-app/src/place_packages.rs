//! Versioned place packs. A small pointer file publishes each complete, verified data file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use collage_core::suggest::GeoPoint;

use crate::atomic_file::{remove_with_temp, write_atomic};
use crate::place_data::{Directory, MAX_BYTES};
use crate::texts;

mod rows;
mod transfer;

#[cfg(target_os = "android")]
pub(crate) use transfer::parse_frame;
pub(crate) use transfer::{Control, Download, Fetch, FetchError};

#[cfg(test)]
pub(crate) use rows::Row;
pub(crate) use rows::{Area, rows};

pub(crate) const CATALOG_LIMIT: usize = 128 * 1024;
/// Where the packs are published; `DIMULI_PLACE_PACK_URL` overrides it for test builds only.
pub(crate) const ROOT: &str = match option_env!("DIMULI_PLACE_PACK_URL") {
    Some(root) => root,
    None => "https://dimuli.dstaeheli.ch/places",
};
const CATALOG: &str = "catalog.tsv";
const GROUPS: [(&str, &str); 6] = [
    ("AF", texts::PLACES_AFRICA),
    ("AS", texts::PLACES_ASIA),
    ("EU", texts::PLACES_EUROPE),
    ("NA", texts::PLACES_NORTH_AMERICA),
    ("OC", texts::PLACES_OCEANIA),
    ("SA", texts::PLACES_SOUTH_AMERICA),
];

#[derive(Debug, Clone)]
pub(crate) struct Pack {
    code: String,
    group: String,
    name: String,
    bytes: usize,
    hash: String,
    bounds: [f64; 4],
}

impl Pack {
    fn from_line(line: &str) -> io::Result<Self> {
        let fields: Vec<_> = line.split('\t').collect();
        let [code, group, name, bytes, hash, south, west, north, east] = fields.as_slice() else {
            return Err(invalid());
        };
        let bytes = bytes
            .parse()
            .ok()
            .filter(|n| (8..=MAX_BYTES).contains(n))
            .ok_or_else(invalid)?;
        let parse = |v: &str| {
            v.parse::<f64>()
                .ok()
                .filter(|x| x.is_finite())
                .ok_or_else(invalid)
        };
        let bounds = [parse(south)?, parse(west)?, parse(north)?, parse(east)?];
        if !is_country_code(code)
            || !GROUPS.iter().any(|(id, _)| id == group)
            || name.is_empty()
            || name.len() > 120
            || name.chars().any(char::is_control)
            || !is_hash(hash)
            || bounds[0] < -90.0
            || bounds[2] > 90.0
            || bounds[1] < -180.0
            || bounds[3] > 180.0
            || bounds[0] > bounds[2]
            || bounds[1] > bounds[3]
        {
            return Err(invalid());
        }
        Ok(Self {
            code: (*code).into(),
            group: (*group).into(),
            name: (*name).into(),
            bytes,
            hash: (*hash).into(),
            bounds,
        })
    }

    fn data_file(&self) -> String {
        format!("{}-{}.dat", self.code, self.hash)
    }

    fn pointer(&self) -> String {
        format!("{}.current", self.code)
    }

    fn line(&self) -> String {
        let [south, west, north, east] = self.bounds;
        format!(
            // Exponent notation keeps a bound like 1e-320 from growing past the pointer limit.
            "{}\t{}\t{}\t{}\t{}\t{south:e}\t{west:e}\t{north:e}\t{east:e}",
            self.code, self.group, self.name, self.bytes, self.hash
        )
    }

    pub(crate) fn overlaps(&self, point: GeoPoint) -> bool {
        let [south, west, north, east] = self.bounds;
        // A bbox is a coarse index only. Keep a margin for places close to its edge, including
        // points on either side of the antimeridian.
        let lon_margin = (0.06 / point.lat.to_radians().cos().abs().max(0.001)).min(180.0);
        (south - 0.06..=north + 0.06).contains(&point.lat)
            && [point.lon, point.lon + 360.0, point.lon - 360.0]
                .into_iter()
                .any(|lon| (west - lon_margin..=east + lon_margin).contains(&lon))
    }

    pub(crate) fn read_directory(&self, root: &Path) -> io::Result<Directory> {
        let bytes = read_limited(&root.join(self.data_file()), self.bytes)?;
        if bytes.len() != self.bytes {
            return Err(invalid());
        }
        Directory::parse(&bytes)
    }
}

fn is_country_code(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase())
}

fn is_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid place pack metadata")
}

fn read_limited(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid());
    }
    Ok(bytes)
}

fn parse_catalog(bytes: &[u8]) -> io::Result<BTreeMap<String, Pack>> {
    if bytes.len() > CATALOG_LIMIT {
        return Err(invalid());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    let mut lines = text.lines();
    if lines.next() != Some("DPC1") {
        return Err(invalid());
    }
    let mut packs = BTreeMap::new();
    for line in lines {
        let pack = Pack::from_line(line)?;
        if packs.insert(pack.code.clone(), pack).is_some() || packs.len() > 260 {
            return Err(invalid());
        }
    }
    Ok(packs)
}

#[derive(Default)]
pub(crate) struct Inventory {
    /// Whether a usable catalogue is stored, even one without any country.
    listed: bool,
    available: BTreeMap<String, Pack>,
    installed: BTreeMap<String, Pack>,
    /// Countries with a pointer whose data cannot be used. They can be downloaded again or
    /// deleted.
    broken: BTreeSet<String>,
}

/// One job on the packs; countries are named by their code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    Read,
    Refresh,
    Install(Vec<String>),
    Remove(Vec<String>),
}

fn read_pointer(root: &Path, code: &str) -> io::Result<Pack> {
    let bytes = read_limited(&root.join(format!("{code}.current")), 1024)?;
    let line = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let pack = Pack::from_line(line)?;
    if pack.code != code {
        return Err(invalid());
    }
    Ok(pack)
}

/// The catalogue as far as it is usable; a damaged one is replaced by the next refresh.
fn read_catalog(root: &Path) -> Option<BTreeMap<String, Pack>> {
    match read_limited(&root.join(CATALOG), CATALOG_LIMIT).and_then(|bytes| parse_catalog(&bytes)) {
        Ok(packs) => Some(packs),
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                log::error!("could not read the place pack catalogue: {error}");
            }
            None
        }
    }
}

/// Reads what is available and installed. A broken entry is logged and does not affect the
/// others; only an unreadable directory fails.
pub(crate) fn read_inventory(root: &Path) -> io::Result<Inventory> {
    let catalog = read_catalog(root);
    let mut inventory = Inventory {
        listed: catalog.is_some(),
        available: catalog.unwrap_or_default(),
        ..Inventory::default()
    };
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(inventory),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let name = entry?.file_name();
        let Some(code) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".current"))
            .filter(|code| is_country_code(code))
        else {
            continue;
        };
        match read_pointer(root, code) {
            // The size is checked without reading the data: enough to find a cut off file.
            Ok(pack)
                if fs::metadata(root.join(pack.data_file()))
                    .is_ok_and(|data| data.is_file() && data.len() == pack.bytes as u64) =>
            {
                inventory.installed.insert(pack.code.clone(), pack);
            }
            Ok(_) => {
                log::error!("an installed place pack is missing or has the wrong size");
                inventory.broken.insert(code.to_owned());
            }
            Err(error) => {
                log::error!("could not read a place pack pointer: {error}");
                inventory.broken.insert(code.to_owned());
            }
        }
    }
    Ok(inventory)
}

impl Inventory {
    pub(crate) fn installed(&self) -> impl Iterator<Item = &Pack> {
        self.installed.values()
    }

    pub(crate) fn has_list(&self) -> bool {
        self.listed
    }

    /// Whether the stored list is valid and has nothing in it.
    pub(crate) fn offers_nothing(&self) -> bool {
        self.listed && self.available.is_empty()
    }

    /// The catalogue packs of `codes` that are not installed in that version.
    fn missing<'a>(&'a self, codes: &'a [String]) -> impl Iterator<Item = &'a Pack> {
        codes.iter().filter_map(|code| {
            let pack = self.available.get(code)?;
            self.installed
                .get(code)
                .is_none_or(|current| current.hash != pack.hash)
                .then_some(pack)
        })
    }

    /// The countries of `codes` that a download would load, missing or outdated, and the size of
    /// their data according to the catalogue.
    pub(crate) fn pending(&self, codes: &[String]) -> (Vec<String>, usize) {
        let bytes = self
            .missing(codes)
            .fold(0usize, |sum, pack| sum.saturating_add(pack.bytes));
        let codes = self.missing(codes).map(|pack| pack.code.clone()).collect();
        (codes, bytes)
    }

    /// Shows a country as installed before the directory is read again at the end of a job.
    pub(crate) fn mark_installed(&mut self, code: &str) {
        if let Some(pack) = self.available.get(code) {
            self.installed.insert(pack.code.clone(), pack.clone());
            self.broken.remove(code);
        }
    }

    fn installed_hashes(&self) -> BTreeMap<&str, &str> {
        self.installed
            .values()
            .map(|pack| (pack.code.as_str(), pack.hash.as_str()))
            .collect()
    }
}

/// German dictionary order: accented letters sort like their base letter, case is ignored.
fn sort_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len());
    for letter in name.chars().flat_map(char::to_lowercase) {
        match letter {
            'ä' | 'à' | 'á' | 'â' | 'ã' | 'å' => key.push('a'),
            'ç' => key.push('c'),
            'è' | 'é' | 'ê' | 'ë' => key.push('e'),
            'ì' | 'í' | 'î' | 'ï' => key.push('i'),
            'ñ' => key.push('n'),
            'ö' | 'ò' | 'ó' | 'ô' | 'õ' => key.push('o'),
            'ü' | 'ù' | 'ú' | 'û' => key.push('u'),
            'ß' => key.push_str("ss"),
            other => key.push(other),
        }
    }
    key
}

/// The result of one action on the packs.
pub(crate) struct Outcome {
    pub(crate) result: io::Result<()>,
    pub(crate) inventory: io::Result<Inventory>,
    /// Whether other place names can be found now than before the action.
    pub(crate) changed: bool,
}

/// Why a download ended before all countries were tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    Cancelled,
    /// Two transfers in a row failed.
    ConnectionLost,
    RateLimited,
    /// A file could not be written on the device.
    Storage,
}

/// A country whose pack was skipped or could not be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failed {
    pub(crate) code: String,
    pub(crate) name: String,
}

/// What a download did. `requested` counts the packs that had to be loaded.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Report {
    pub(crate) requested: usize,
    pub(crate) loaded: usize,
    /// How many of the `loaded` packs replaced an installed version.
    pub(crate) updated: usize,
    pub(crate) failed: Vec<Failed>,
    pub(crate) stop: Option<Stop>,
}

impl Report {
    /// Cancelling is not an error; a skipped country or any other early end is.
    fn result(&self) -> io::Result<()> {
        if self.failed.is_empty() && matches!(self.stop, None | Some(Stop::Cancelled)) {
            Ok(())
        } else {
            Err(io::Error::other("not all place packs were loaded"))
        }
    }
}

/// [`run_controlled`] for tests that neither watch nor cancel.
#[cfg(test)]
pub(crate) fn run(root: &Path, server: &str, action: &Action, fetch: Option<&Fetch>) -> Outcome {
    run_controlled(root, server, action, fetch, &Arc::default()).0
}

/// Runs an action and reports what it left behind, also after a partial failure. The job can be
/// watched and cancelled through `control`. A download also returns its report.
pub(crate) fn run_controlled(
    root: &Path,
    server: &str,
    action: &Action,
    fetch: Option<&Fetch>,
    control: &Arc<Control>,
) -> (Outcome, Option<Report>) {
    let before =
        matches!(action, Action::Install(_) | Action::Remove(_)).then(|| read_inventory(root));
    let (result, report) = manage(root, server, action, fetch, control);
    let inventory = read_inventory(root);
    let changed = before.is_some_and(|before| match (before, &inventory) {
        (Ok(before), Ok(after)) => before.installed_hashes() != after.installed_hashes(),
        // Unknown, so assume the worst.
        _ => true,
    });
    let outcome = Outcome {
        result,
        inventory,
        changed,
    };
    (outcome, report)
}

/// Deletes data and temporary files that no pointer refers to, left by an interrupted action or a
/// failed deletion. Only names of pack files are touched; call it with the writer lock held.
fn remove_unreferenced(root: &Path) {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                log::error!("could not list the place pack directory: {error}");
            }
            return;
        }
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if entry.file_type().is_ok_and(|kind| kind.is_file())
            && is_unreferenced(root, name)
            && let Err(error) = fs::remove_file(entry.path())
        {
            log::error!("could not delete an unused place pack file: {error}");
        }
    }
}

fn is_unreferenced(root: &Path, name: &str) -> bool {
    let (published, temporary) = name
        .strip_suffix(".tmp")
        .map_or((name, false), |published| (published, true));
    if let Some(code) = published.strip_suffix(".current") {
        return temporary && is_country_code(code);
    }
    let Some((code, hash)) = published
        .strip_suffix(".dat")
        .and_then(|stem| stem.split_once('-'))
    else {
        return false;
    };
    if !is_country_code(code) || !is_hash(hash) {
        return false;
    }
    // Under the writer lock no write is running, so every temporary file is a leftover.
    temporary
        || match read_pointer(root, code) {
            Ok(pack) => pack.data_file() != published,
            // With an unreadable pointer it is unknown which file it means.
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        }
}

fn manage(
    root: &Path,
    server: &str,
    action: &Action,
    fetch: Option<&Fetch>,
    control: &Arc<Control>,
) -> (io::Result<()>, Option<Report>) {
    static WRITER: Mutex<()> = Mutex::new(());
    // It guards no data, so it stays usable after a panic of an earlier worker.
    let _writer = WRITER.lock().unwrap_or_else(PoisonError::into_inner);
    remove_unreferenced(root);
    let unsupported = || io::Error::from(io::ErrorKind::Unsupported);
    let url = Some(server)
        .filter(|url| url.starts_with("https://") && !url.ends_with('/'))
        .ok_or_else(unsupported);
    let fetch = fetch.ok_or_else(unsupported);
    let result = match action {
        Action::Read => Ok(()),
        Action::Refresh => url.and_then(|url| refresh(root, url, fetch?, control)),
        Action::Install(codes) => {
            let report = fetch.and_then(|fetch| install(root, url, codes, fetch, control));
            return match report {
                Ok(report) => (report.result(), Some(report)),
                Err(error) => (Err(error), None),
            };
        }
        Action::Remove(codes) => remove(root, codes),
    };
    (result, None)
}

/// Fetches one file within its time limit. A cancel or an expired limit outranks whatever the
/// reader says, so a connection that was cut on purpose is not taken for a failed transfer.
fn fetch_in_time(
    fetch: &Fetch,
    url: &str,
    limit: usize,
    control: &Arc<Control>,
) -> Result<Download, FetchError> {
    control.start_pack(limit, Instant::now());
    let download = fetch(url, limit, control);
    control.check(Instant::now())?;
    download
}

fn refresh(root: &Path, url: &str, fetch: &Fetch, control: &Arc<Control>) -> io::Result<()> {
    let url = format!("{url}/{CATALOG}");
    let download = fetch_in_time(fetch, &url, CATALOG_LIMIT, control).map_err(|error| {
        io::Error::other(format!("could not fetch the place pack list: {error:?}"))
    })?;
    parse_catalog(&download.data)?;
    write_atomic(root, CATALOG, &download.data)
}

/// Loads the missing packs of `codes` one by one. A pack that cannot be used is skipped; the job
/// ends early when it is cancelled, the connection seems gone or going on would not help.
fn install(
    root: &Path,
    url: io::Result<&str>,
    codes: &[String],
    fetch: &Fetch,
    control: &Arc<Control>,
) -> io::Result<Report> {
    let inventory = read_inventory(root)?;
    let missing: Vec<_> = inventory.missing(codes).collect();
    let mut report = Report {
        requested: missing.len(),
        ..Report::default()
    };
    if missing.is_empty() {
        return Ok(report);
    }
    let url = url?;
    let mut lost_in_a_row = 0;
    for pack in missing {
        if control.is_cancelled() {
            report.stop = Some(Stop::Cancelled);
            break;
        }
        let address = format!("{url}/{}", pack.data_file());
        let download = fetch_in_time(fetch, &address, pack.bytes, control);
        let lost = matches!(download, Err(FetchError::Transport | FetchError::TimedOut));
        lost_in_a_row = if lost { lost_in_a_row + 1 } else { 0 };
        match download {
            Ok(download) if is_intact(pack, &download) => {
                match activate(root, &inventory, pack, &download.data) {
                    Ok(()) => {
                        report.loaded += 1;
                        // The inventory still shows the state before this job.
                        if inventory.installed.contains_key(&pack.code) {
                            report.updated += 1;
                        }
                        control.finish_pack(&pack.code, pack.bytes);
                        continue;
                    }
                    Err(error) => {
                        log::error!("could not store a place pack: {error}");
                        report.stop = Some(Stop::Storage);
                    }
                }
            }
            Ok(_) => log::error!("skipped a place pack with a wrong checksum, size or format"),
            Err(FetchError::Cancelled) => {
                report.stop = Some(Stop::Cancelled);
                break;
            }
            Err(error) => {
                log::error!("could not download a place pack: {error:?}");
                if error == FetchError::RateLimited {
                    report.stop = Some(Stop::RateLimited);
                } else if lost_in_a_row >= 2 {
                    report.stop = Some(Stop::ConnectionLost);
                }
            }
        }
        control.skip_pack(pack.bytes);
        report.failed.push(Failed {
            code: pack.code.clone(),
            name: pack.name.clone(),
        });
        if report.stop.is_some() {
            break;
        }
    }
    Ok(report)
}

/// Whether the download is what the catalogue promises.
fn is_intact(pack: &Pack, download: &Download) -> bool {
    download.sha256 == pack.hash
        && download.data.len() == pack.bytes
        && Directory::parse(&download.data).is_ok()
}

/// Writes the checked data, then the pointer that makes it the active version.
fn activate(root: &Path, inventory: &Inventory, pack: &Pack, data: &[u8]) -> io::Result<()> {
    let filename = pack.data_file();
    write_atomic(root, &filename, data)?;
    if let Err(error) = write_atomic(root, &pack.pointer(), pack.line().as_bytes()) {
        let _ = remove_with_temp(root, &filename);
        return Err(error);
    }
    // The update is active already; a leftover is cleaned up by a later action.
    if let Some(old) = inventory.installed.get(&pack.code)
        && old.hash != pack.hash
        && let Err(error) = remove_with_temp(root, &old.data_file())
    {
        log::error!("could not delete a replaced place pack: {error}");
    }
    Ok(())
}

fn remove(root: &Path, codes: &[String]) -> io::Result<()> {
    let inventory = read_inventory(root)?;
    for code in codes {
        if inventory.installed.contains_key(code) || inventory.broken.contains(code) {
            remove_with_temp(root, &format!("{code}.current"))?;
        }
    }
    // The data files are unreferenced now.
    remove_unreferenced(root);
    Ok(())
}

pub(crate) fn storage(data_dir: Option<PathBuf>) -> Option<PathBuf> {
    data_dir.map(|dir| dir.join("place-packs"))
}

/// A reader that serves the published files from a local folder, by the last part of the
/// address; for the desktop preview and tests. The checksum is the one in the file name.
/// `DIMULI_PLACE_PACK_DELAY_MS` slows every block down, so that progress can be seen.
#[cfg(any(test, not(target_os = "android")))]
pub(crate) fn directory_fetch(dir: PathBuf) -> Fetch {
    let delay = std::env::var("DIMULI_PLACE_PACK_DELAY_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .map(std::time::Duration::from_millis);
    Box::new(move |url, max, control| {
        let name = url
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty() && !name.contains("..") && !name.contains('\\'))
            .ok_or(FetchError::Rejected)?;
        let data = read_limited(&dir.join(name), max).map_err(|_| FetchError::Rejected)?;
        let mut received = 0;
        for block in data.chunks(16 * 1024) {
            if let Some(delay) = delay {
                std::thread::sleep(delay);
            }
            received += block.len();
            control.progress(received, Instant::now())?;
        }
        let sha256 = name
            .strip_suffix(".dat")
            .and_then(|stem| stem.split_once('-'))
            .map_or_else(String::new, |(_, hash)| hash.to_owned());
        Ok(Download { data, sha256 })
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const SERVER: &str = "https://places.example";

    pub(crate) fn row(code: &str, group: &str, name: &str, hash: char) -> String {
        format!(
            "{code}\t{group}\t{name}\t8\t{}\t40\t-5\t51\t10",
            hash.to_string().repeat(64)
        )
    }

    fn codes(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|code| (*code).to_owned()).collect()
    }

    #[test]
    fn checks_the_catalogue_and_offers_missing_and_outdated_countries() -> io::Result<()> {
        let france = row("FR", "EU", "Frankreich", 'a');
        let italy = row("IT", "EU", "Italien", 'b');
        let mut inventory = Inventory {
            available: parse_catalog(format!("DPC1\n{france}\n{italy}\n").as_bytes())?,
            installed: BTreeMap::from([("FR".into(), Pack::from_line(&france)?)]),
            ..Inventory::default()
        };
        let both = codes(&["FR", "IT", "JP"]);
        let missing = |inventory: &Inventory| -> Vec<String> {
            inventory.missing(&both).map(|p| p.code.clone()).collect()
        };
        assert_eq!(missing(&inventory), ["IT"]);
        assert!(parse_catalog(format!("DPC1\n{france}\n{france}\n").as_bytes()).is_err());
        assert!(Pack::from_line(&france.replace("FR", "../")).is_err());
        inventory.available.insert(
            "FR".into(),
            Pack::from_line(&row("FR", "EU", "Frankreich", 'd'))?,
        );
        assert_eq!(missing(&inventory), ["FR", "IT"]);
        Ok(())
    }

    #[test]
    fn place_pack_address_is_restricted() -> io::Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let root = Root::new("address", &[pack_line("FR", 'a')])?;
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let fetch: Fetch = Box::new(move |_, _, _| {
            counted.fetch_add(1, Ordering::Relaxed);
            Err(FetchError::Transport)
        });
        for server in ["http://places.example", "https://places.example/", ""] {
            for action in [Action::Refresh, Action::Install(codes(&["FR"]))] {
                let result = run(&root.0, server, &action, Some(&fetch)).result;
                assert_eq!(
                    result.map_err(|error| error.kind()),
                    Err(io::ErrorKind::Unsupported),
                    "{server:?}"
                );
            }
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert!(ROOT.starts_with("https://") && ROOT.ends_with("/places"));
        Ok(())
    }

    #[test]
    fn a_directory_fetch_reads_only_files_of_its_folder_up_to_the_limit() -> io::Result<()> {
        let root = Root::new("directory", &[])?;
        fs::write(root.0.join("data"), b"1234")?;
        let fetch = directory_fetch(root.0.clone());
        let control = Arc::default();
        let read = fetch("https://places.example/data", 4, &control);
        assert!(read.is_ok_and(|read| read.data == b"1234" && read.sha256.is_empty()));
        fs::write(root.0.join("FR-abc.dat"), b"1")?;
        let read = fetch("https://places.example/FR-abc.dat", 4, &control);
        assert!(read.is_ok_and(|read| read.sha256 == "abc"));
        for (url, limit) in [
            ("https://places.example/data", 3),
            ("https://places.example/..", 8),
            ("https://places.example/..\\data", 8),
            ("https://places.example/", 8),
            ("https://places.example/absent", 8),
        ] {
            let read = fetch(url, limit, &control);
            assert_eq!(read.err(), Some(FetchError::Rejected), "{url}");
        }
        Ok(())
    }

    #[test]
    fn failed_update_leaves_previous_directory_available_after_reopen() -> io::Result<()> {
        let root =
            std::env::temp_dir().join(format!("dimuli-place-pack-test-{}", std::process::id()));
        let france = codes(&["FR"]);
        let install = Action::Install(france.clone());
        let mut data = b"DPL1\x01\0\0\0".to_vec();
        data.extend(4_885_600i32.to_le_bytes());
        data.extend(235_200i32.to_le_bytes());
        data.extend_from_slice(b"\x01\x05Paris");
        let old = row("FR", "EU", "Frankreich", 'a').replace("\t8\t", "\t23\t");
        let new = row("FR", "EU", "Frankreich", 'b').replace("\t8\t", "\t23\t");
        let fetch: Fetch = Box::new(move |url, _, _| {
            assert!(url.starts_with("https://places.example/FR-"));
            Ok(downloaded(url, data.clone()))
        });
        let fail: Fetch = Box::new(|_, _, _| Err(FetchError::Transport));
        write_atomic(&root, CATALOG, format!("DPC1\n{old}\n").as_bytes())?;
        run(&root, SERVER, &install, Some(&fetch)).result?;
        write_atomic(&root, CATALOG, format!("DPC1\n{new}\n").as_bytes())?;
        assert!(run(&root, SERVER, &install, Some(&fail)).result.is_err());
        let reopened = read_inventory(&root)?;
        let pack = reopened
            .installed()
            .next()
            .expect("previously installed pack");
        assert_eq!(pack.hash, "a".repeat(64));
        pack.read_directory(&root)?;
        let mut lookup = crate::place_data::Lookup::new(Some(&root));
        assert_eq!(
            lookup
                .name_at(GeoPoint {
                    lat: 48.856,
                    lon: 2.352
                })
                .as_deref(),
            Some("Paris")
        );
        run(&root, SERVER, &Action::Remove(france), None).result?;
        assert!(read_inventory(&root)?.installed().next().is_none());
        fs::remove_dir_all(root)
    }

    /// A valid directory with one village, 23 bytes long.
    pub(crate) fn paris() -> Vec<u8> {
        let mut data = b"DPL1\x01\0\0\0".to_vec();
        data.extend(4_885_600i32.to_le_bytes());
        data.extend(235_200i32.to_le_bytes());
        data.extend_from_slice(b"\x01\x05Paris");
        data
    }

    pub(crate) fn pack_line(code: &str, hash: char) -> String {
        row(code, "EU", code, hash).replace("\t8\t", "\t23\t")
    }

    /// The published Swiss pack and its data. It is found through the published catalogue, so that
    /// a data update breaks no path.
    pub(crate) fn swiss_pack() -> io::Result<(Pack, Vec<u8>)> {
        let published = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/places");
        let catalogue = fs::read_to_string(published.join(CATALOG))?;
        let line = catalogue
            .lines()
            .find(|line| line.starts_with("CH\t"))
            .ok_or_else(|| io::Error::other("no Swiss pack in the published catalogue"))?;
        let pack = Pack::from_line(line)?;
        let data = fs::read(published.join(pack.data_file()))?;
        Ok((pack, data))
    }

    /// A device directory with the published Swiss pack installed.
    pub(crate) fn swiss_root(name: &str) -> io::Result<Root> {
        let (pack, data) = swiss_pack()?;
        let root = Root::new(name, &[pack.line()])?;
        fs::write(root.0.join(pack.data_file()), data)?;
        fs::write(root.0.join(pack.pointer()), pack.line())?;
        Ok(root)
    }

    /// A pack directory with a catalogue, removed again when the test ends.
    pub(crate) struct Root(pub(crate) PathBuf);

    impl Root {
        pub(crate) fn new(name: &str, catalogue: &[String]) -> io::Result<Self> {
            let root =
                std::env::temp_dir().join(format!("dimuli-packs-{name}-{}", std::process::id()));
            let lines: String = catalogue.iter().map(|line| format!("{line}\n")).collect();
            let text = format!("DPC1\n{lines}");
            write_atomic(&root, CATALOG, text.as_bytes())?;
            Ok(Self(root))
        }

        fn run(&self, action: &Action, fetch: &Fetch) -> Outcome {
            run(&self.0, SERVER, action, Some(fetch))
        }

        fn download(&self, list: &[&str], fetch: &Fetch, control: &Arc<Control>) -> Downloaded {
            let (outcome, report) =
                run_controlled(&self.0, SERVER, &install(list), Some(fetch), control);
            Downloaded {
                outcome,
                report: report.expect("a download reports"),
            }
        }

        fn files(&self) -> io::Result<Vec<String>> {
            let mut names = Vec::new();
            for entry in fs::read_dir(&self.0)? {
                names.push(
                    entry?
                        .file_name()
                        .to_string_lossy()
                        .replace(&"a".repeat(64), "a"),
                );
            }
            names.sort();
            Ok(names)
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            if let Err(error) = fs::remove_dir_all(&self.0) {
                log::warn!("could not remove test packs: {error}");
            }
        }
    }

    struct Downloaded {
        outcome: Outcome,
        report: Report,
    }

    /// What an honest reader returns for the file at `url`: the checksum is in its name.
    fn downloaded(url: &str, data: Vec<u8>) -> Download {
        let sha256 = url
            .strip_suffix(".dat")
            .and_then(|stem| stem.rsplit_once('-'))
            .map_or_else(String::new, |(_, hash)| hash.to_owned());
        Download { data, sha256 }
    }

    fn serve(data: Vec<u8>) -> Fetch {
        Box::new(move |url, _, _| Ok(downloaded(url, data.clone())))
    }

    /// Serves every pack except those of the countries in `failing`, and records what was asked.
    fn failing(failing: &[(&'static str, FetchError)]) -> (Fetch, Arc<Mutex<Vec<String>>>) {
        let failing = failing.to_vec();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let record = asked.clone();
        let fetch: Fetch = Box::new(move |url, _, _| {
            let code = url
                .rsplit('/')
                .next()
                .and_then(|name| name.get(..2))
                .unwrap_or_default();
            record.lock().expect("record").push(code.to_owned());
            match failing.iter().find(|(failed, _)| *failed == code) {
                Some((_, error)) => Err(*error),
                None => Ok(downloaded(url, paris())),
            }
        });
        (fetch, asked)
    }

    const FOUR: [&str; 4] = ["FR", "IT", "AT", "DE"];

    fn four(name: &str) -> io::Result<Root> {
        Root::new(name, &FOUR.map(|code| pack_line(code, 'a')))
    }

    fn failed_codes(report: &Report) -> Vec<&str> {
        report.failed.iter().map(|f| f.code.as_str()).collect()
    }

    fn install(list: &[&str]) -> Action {
        Action::Install(codes(list))
    }

    fn remove(list: &[&str]) -> Action {
        Action::Remove(codes(list))
    }

    fn installed_codes(outcome: Outcome) -> io::Result<Vec<String>> {
        Ok(outcome.inventory?.installed.into_keys().collect())
    }

    #[test]
    fn a_download_of_the_wrong_size_or_format_installs_nothing() -> io::Result<()> {
        let root = Root::new("bad-download", &[pack_line("FR", 'a')])?;
        for data in [paris()[..22].to_vec(), vec![0; 23]] {
            let outcome = root.run(&install(&["FR"]), &serve(data));
            assert!(outcome.result.is_err());
            assert!(!outcome.changed);
            assert_eq!(root.files()?, [CATALOG]);
        }
        Ok(())
    }

    #[test]
    fn a_refresh_with_an_invalid_catalogue_keeps_the_old_one() -> io::Result<()> {
        let root = Root::new("bad-catalogue", &[pack_line("FR", 'a')])?;
        let outcome = root.run(&Action::Refresh, &serve(b"DPC1\nnonsense\n".to_vec()));
        assert!(outcome.result.is_err());
        assert!(outcome.inventory?.available.contains_key("FR"));
        Ok(())
    }

    #[test]
    fn a_failure_in_the_second_country_still_loads_the_third() -> io::Result<()> {
        let root = four("partial")?;
        let (fetch, _) = failing(&[("IT", FetchError::Rejected)]);
        let job = root.download(&["FR", "IT", "AT"], &fetch, &Arc::default());
        assert!(job.outcome.result.is_err());
        assert!(job.outcome.changed);
        assert_eq!(installed_codes(job.outcome)?, ["AT", "FR"]);
        assert_eq!((job.report.requested, job.report.loaded), (3, 2));
        assert_eq!(job.report.updated, 0);
        assert_eq!(failed_codes(&job.report), ["IT"]);
        assert_eq!(job.report.stop, None);
        Ok(())
    }

    #[test]
    fn place_download_with_wrong_checksum_is_skipped() -> io::Result<()> {
        let old = [pack_line("FR", 'a'), pack_line("IT", 'a')];
        let root = Root::new("checksum", &old)?;
        root.run(&install(&["FR"]), &serve(paris())).result?;
        let new = format!("DPC1\n{}\n{}\n", pack_line("FR", 'b'), pack_line("IT", 'b'));
        write_atomic(&root.0, CATALOG, new.as_bytes())?;
        let fetch: Fetch = Box::new(|url, _, _| {
            let mut download = downloaded(url, paris());
            if url.contains("/FR-") {
                download.sha256 = "c".repeat(64);
            }
            Ok(download)
        });
        let job = root.download(&["FR", "IT"], &fetch, &Arc::default());
        assert!(job.outcome.result.is_err());
        assert_eq!(failed_codes(&job.report), ["FR"]);
        assert_eq!(job.report.stop, None);
        let inventory = job.outcome.inventory?;
        assert_eq!(inventory.installed["FR"].hash, "a".repeat(64));
        inventory.installed["FR"].read_directory(&root.0)?;
        assert_eq!(inventory.installed["IT"].hash, "b".repeat(64));
        // Neither the failed update of FR nor the first installation of IT counts.
        assert_eq!((job.report.loaded, job.report.updated), (1, 0));
        Ok(())
    }

    #[test]
    fn place_download_stops_after_two_transport_errors() -> io::Result<()> {
        for (name, second) in [
            ("lost", FetchError::Transport),
            ("lost-slow", FetchError::TimedOut),
        ] {
            let root = four(name)?;
            let (fetch, asked) = failing(&[("IT", FetchError::Transport), ("AT", second)]);
            let job = root.download(&FOUR, &fetch, &Arc::default());
            assert!(job.outcome.result.is_err());
            assert_eq!(job.report.stop, Some(Stop::ConnectionLost));
            assert_eq!(failed_codes(&job.report), ["IT", "AT"]);
            assert_eq!(*asked.lock().expect("record"), ["FR", "IT", "AT"]);
            assert_eq!(installed_codes(job.outcome)?, ["FR"]);
        }
        Ok(())
    }

    #[test]
    fn place_single_transport_error_does_not_stop_the_job() -> io::Result<()> {
        // A success or an answer of the server between two errors starts the count again.
        for (name, errors) in [
            (
                "single",
                vec![("FR", FetchError::Transport), ("AT", FetchError::TimedOut)],
            ),
            (
                "answered",
                vec![
                    ("FR", FetchError::Transport),
                    ("IT", FetchError::Rejected),
                    ("AT", FetchError::Transport),
                ],
            ),
        ] {
            let root = four(name)?;
            let (fetch, asked) = failing(&errors);
            let job = root.download(&FOUR, &fetch, &Arc::default());
            assert!(job.outcome.result.is_err());
            assert_eq!(job.report.stop, None, "{name}");
            assert_eq!(job.report.failed.len(), errors.len());
            assert_eq!(*asked.lock().expect("record"), FOUR);
        }
        Ok(())
    }

    #[test]
    fn place_download_stops_on_rate_limit() -> io::Result<()> {
        let root = four("limited")?;
        let (fetch, asked) = failing(&[("IT", FetchError::RateLimited)]);
        let job = root.download(&FOUR, &fetch, &Arc::default());
        assert!(job.outcome.result.is_err());
        assert_eq!(job.report.stop, Some(Stop::RateLimited));
        assert_eq!(failed_codes(&job.report), ["IT"]);
        assert_eq!(*asked.lock().expect("record"), ["FR", "IT"]);
        assert_eq!(installed_codes(job.outcome)?, ["FR"]);
        Ok(())
    }

    #[test]
    fn place_download_stops_when_storage_fails() -> io::Result<()> {
        // A directory in place of a temporary file makes writing the data or the pointer fail.
        let data = format!("IT-{}.dat.tmp", "a".repeat(64));
        for (name, blocked) in [
            ("full-data", data.as_str()),
            ("full-pointer", "IT.current.tmp"),
        ] {
            let root = four(name)?;
            fs::create_dir(root.0.join(blocked))?;
            let (fetch, asked) = failing(&[]);
            let job = root.download(&FOUR, &fetch, &Arc::default());
            assert!(job.outcome.result.is_err());
            assert_eq!(job.report.stop, Some(Stop::Storage), "{name}");
            assert_eq!(failed_codes(&job.report), ["IT"]);
            assert_eq!(*asked.lock().expect("record"), ["FR", "IT"]);
            assert_eq!(installed_codes(job.outcome)?, ["FR"]);
        }
        Ok(())
    }

    #[test]
    fn place_report_counts_replaced_versions_as_updated() -> io::Result<()> {
        let root = Root::new("updated", &[pack_line("FR", 'a'), pack_line("IT", 'a')])?;
        let first = root.download(&["FR"], &serve(paris()), &Arc::default());
        first.outcome.result?;
        assert_eq!((first.report.loaded, first.report.updated), (1, 0));
        let new = format!("DPC1\n{}\n{}\n", pack_line("FR", 'b'), pack_line("IT", 'b'));
        write_atomic(&root.0, CATALOG, new.as_bytes())?;
        let job = root.download(&["FR", "IT"], &serve(paris()), &Arc::default());
        job.outcome.result?;
        assert_eq!((job.report.loaded, job.report.updated), (2, 1));
        Ok(())
    }

    #[test]
    fn switzerland_is_a_pack_like_every_other_country() -> io::Result<()> {
        let root = Root::new("switzerland", &[pack_line("CH", 'a')])?;
        assert!(read_inventory(&root.0)?.available.contains_key("CH"));
        let job = root.download(&["CH"], &serve(paris()), &Arc::default());
        assert!(job.outcome.result.is_ok());
        assert_eq!(installed_codes(job.outcome)?, ["CH"]);
        Ok(())
    }

    #[test]
    fn place_empty_job_downloads_nothing() -> io::Result<()> {
        let root = four("empty-job")?;
        let (fetch, asked) = failing(&[]);
        for list in [&[][..], &["JP"]] {
            let job = root.download(list, &fetch, &Arc::default());
            job.outcome.result?;
            assert!(!job.outcome.changed);
            assert_eq!(job.report, Report::default());
        }
        assert!(asked.lock().expect("record").is_empty());
        Ok(())
    }

    #[test]
    fn place_cancel_between_packs_keeps_finished_countries() -> io::Result<()> {
        let root = four("cancel-between")?;
        let (fetch, asked) = failing(&[]);
        let control = Arc::new(Control::default());
        control.cancel_after_packs(1);
        let job = root.download(&FOUR, &fetch, &control);
        job.outcome.result?;
        assert!(job.outcome.changed);
        assert_eq!(job.report.stop, Some(Stop::Cancelled));
        assert_eq!((job.report.requested, job.report.loaded), (4, 1));
        assert!(job.report.failed.is_empty());
        assert_eq!(*asked.lock().expect("record"), ["FR"]);
        let done = control.snapshot();
        assert_eq!(
            (done.finished, done.finished_bytes),
            (vec!["FR".to_owned()], 23)
        );
        Ok(())
    }

    #[test]
    fn place_cancel_during_a_pack_discards_only_that_pack() -> io::Result<()> {
        // The reader notices the cancel itself, sees its connection cut, or finishes anyway.
        for (name, ending) in [
            ("cancel-seen", Some(FetchError::Cancelled)),
            ("cancel-cut", Some(FetchError::Transport)),
            ("cancel-late", None),
        ] {
            let root = four(name)?;
            let fetch: Fetch = Box::new(move |url, _, control| {
                if url.contains("/IT-") {
                    control.cancel();
                    if let Some(error) = ending {
                        return Err(error);
                    }
                }
                Ok(downloaded(url, paris()))
            });
            let job = root.download(&FOUR, &fetch, &Arc::default());
            job.outcome.result?;
            assert_eq!(job.report.stop, Some(Stop::Cancelled), "{name}");
            assert!(job.report.failed.is_empty(), "{name}");
            assert_eq!(root.files()?, ["FR-a.dat", "FR.current", CATALOG]);

            let (fetch, asked) = failing(&[]);
            root.download(&FOUR, &fetch, &Arc::default())
                .outcome
                .result?;
            assert_eq!(*asked.lock().expect("record"), ["IT", "AT", "DE"]);
        }
        Ok(())
    }

    #[test]
    fn place_cancel_after_the_last_pack_reports_success() -> io::Result<()> {
        let root = four("cancel-last")?;
        let control = Arc::new(Control::default());
        control.cancel_after_packs(2);
        let job = root.download(&["FR", "IT"], &serve(paris()), &control);
        assert!(control.is_cancelled());
        job.outcome.result?;
        assert_eq!(job.report.stop, None);
        assert_eq!((job.report.requested, job.report.loaded), (2, 2));
        assert_eq!(
            job.outcome.inventory?.installed.keys().collect::<Vec<_>>(),
            ["FR", "IT"]
        );
        Ok(())
    }

    #[test]
    fn actions_that_leave_the_installed_packs_alone_are_no_change() -> io::Result<()> {
        let root = Root::new("no-change", &[pack_line("FR", 'a')])?;
        assert!(root.run(&install(&["FR"]), &serve(paris())).changed);
        for action in [Action::Read, install(&["FR"])] {
            assert!(!root.run(&action, &serve(paris())).changed);
        }
        assert!(!root.run(&remove(&["IT"]), &serve(paris())).changed);
        assert!(root.run(&remove(&["FR"]), &serve(paris())).changed);
        assert_eq!(root.files()?, [CATALOG]);
        Ok(())
    }

    #[test]
    fn leftovers_are_deleted_and_other_files_stay() -> io::Result<()> {
        let root = Root::new("leftovers", &[pack_line("FR", 'a')])?;
        root.run(&install(&["FR"]), &serve(paris())).result?;
        let old = "b".repeat(64);
        for name in [
            format!("FR-{old}.dat"),
            format!("FR-{old}.dat.tmp"),
            format!("IT-{old}.dat"),
            "FR.current.tmp".into(),
            "notes.txt".into(),
            "FR-short.dat".into(),
        ] {
            fs::write(root.0.join(name), b"x")?;
        }
        let outcome = root.run(&Action::Read, &serve(Vec::new()));
        assert_eq!(installed_codes(outcome)?, ["FR"]);
        assert_eq!(
            root.files()?,
            [
                "FR-a.dat",
                "FR-short.dat",
                "FR.current",
                CATALOG,
                "notes.txt"
            ]
        );
        Ok(())
    }

    #[test]
    fn a_replaced_file_that_cannot_be_deleted_does_not_stop_the_update() -> io::Result<()> {
        let old = [pack_line("FR", 'a'), pack_line("IT", 'a')];
        let root = Root::new("stuck", &old)?;
        root.run(&install(&["FR", "IT"]), &serve(paris())).result?;
        // A directory in place of the temporary file makes the deletion fail.
        fs::create_dir(root.0.join(format!("FR-{}.dat.tmp", "a".repeat(64))))?;
        let new = format!("DPC1\n{}\n{}\n", pack_line("FR", 'b'), pack_line("IT", 'b'));
        write_atomic(&root.0, CATALOG, new.as_bytes())?;
        let outcome = root.run(&install(&["FR", "IT"]), &serve(paris()));
        outcome.result?;
        let hashes: Vec<_> = outcome
            .inventory?
            .installed
            .into_values()
            .map(|pack| pack.hash)
            .collect();
        assert_eq!(hashes, ["b".repeat(64), "b".repeat(64)]);
        Ok(())
    }

    #[test]
    fn a_pointer_that_does_not_match_its_name_leaves_the_other_packs_usable() -> io::Result<()> {
        let root = Root::new("mismatch", &[pack_line("FR", 'a'), pack_line("IT", 'a')])?;
        root.run(&install(&["FR"]), &serve(paris())).result?;
        fs::write(root.0.join("IT.current"), pack_line("FR", 'a'))?;
        fs::write(root.0.join("DE.current"), b"\xff")?;
        fs::write(root.0.join(CATALOG), b"broken")?;
        let inventory = read_inventory(&root.0)?;
        assert_eq!(inventory.installed.keys().collect::<Vec<_>>(), ["FR"]);
        assert_eq!(inventory.broken.iter().collect::<Vec<_>>(), ["DE", "IT"]);
        // The damaged countries have lost their continent and are listed after the areas.
        let mut listed = rows(&inventory);
        inventory.unfold(&mut listed, &BTreeSet::from(["EU"]));
        let removable: Vec<_> = listed
            .iter()
            .filter(|row| row.can_remove)
            .filter_map(|row| match &row.area {
                Some(Area::Country(code)) => Some((code.as_str(), row.nested)),
                _ => None,
            })
            .collect();
        assert_eq!(removable, [("FR", true), ("DE", false), ("IT", false)]);
        let outcome = root.run(&remove(&["DE", "IT"]), &serve(Vec::new()));
        outcome.result?;
        assert!(outcome.inventory?.broken.is_empty());
        assert_eq!(root.files()?, ["FR-a.dat", "FR.current", CATALOG]);
        Ok(())
    }

    #[test]
    fn a_data_file_of_the_wrong_size_is_offered_again() -> io::Result<()> {
        let root = Root::new("cut-off", &[pack_line("FR", 'a')])?;
        root.run(&install(&["FR"]), &serve(paris())).result?;
        fs::write(root.0.join(format!("FR-{}.dat", "a".repeat(64))), b"DPL1")?;
        let inventory = read_inventory(&root.0)?;
        assert!(inventory.installed.is_empty());
        assert_eq!(inventory.broken.iter().collect::<Vec<_>>(), ["FR"]);
        assert_eq!(inventory.missing(&codes(&["FR"])).count(), 1);
        let outcome = root.run(&install(&["FR"]), &serve(paris()));
        assert!(outcome.changed);
        assert_eq!(installed_codes(outcome)?, ["FR"]);
        Ok(())
    }

    #[test]
    fn a_tiny_bound_still_gives_a_readable_pointer() -> io::Result<()> {
        let line = pack_line("FR", 'a').replace("\t40\t-5\t51\t10", "\t1e-320\t1e-320\t51\t10");
        let root = Root::new("tiny-bound", std::slice::from_ref(&line))?;
        let outcome = root.run(&install(&["FR"]), &serve(paris()));
        assert_eq!(installed_codes(outcome)?, ["FR"]);
        Ok(())
    }
}
