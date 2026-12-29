//! Versioned place packs. A small pointer file publishes each complete, verified data file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use collage_core::suggest::GeoPoint;

use crate::atomic_file::{remove_with_temp, write_atomic};
use crate::place_data::{Directory, MAX_BYTES};
use crate::texts;

pub(crate) const CATALOG_LIMIT: usize = 128 * 1024;
pub(crate) const ROOT: Option<&str> = option_env!("DIMULI_PLACE_PACK_URL");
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
    code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase()) && code != "CH"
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

pub(crate) type Fetch = Box<dyn Fn(&str, usize, &str) -> io::Result<Vec<u8>> + Send>;

/// What a selection stands for, stable while the list around it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ScopeId {
    World,
    Continent(&'static str),
    Country(String),
}

#[derive(Clone)]
pub(crate) struct Scope {
    id: ScopeId,
    pub(crate) name: String,
    codes: Vec<String>,
}

/// The position in `next` of what was selected at `index` of `previous`; the first entry (the
/// whole world) if it is gone.
pub(crate) fn reselect(previous: &[Scope], index: i32, next: &[Scope]) -> usize {
    usize::try_from(index)
        .ok()
        .and_then(|index| previous.get(index))
        .and_then(|selected| next.iter().position(|scope| scope.id == selected.id))
        .unwrap_or(0)
}

#[derive(Default)]
pub(crate) struct Inventory {
    available: BTreeMap<String, Pack>,
    installed: BTreeMap<String, Pack>,
    /// Countries with a pointer whose data cannot be used. They can be downloaded again or
    /// deleted.
    broken: BTreeSet<String>,
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Read,
    Refresh,
    Install,
    Remove,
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
fn read_catalog(root: &Path) -> BTreeMap<String, Pack> {
    match read_limited(&root.join(CATALOG), CATALOG_LIMIT).and_then(|bytes| parse_catalog(&bytes)) {
        Ok(packs) => packs,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                log::error!("could not read the place pack catalogue: {error}");
            }
            BTreeMap::new()
        }
    }
}

/// Reads what is available and installed. A broken entry is logged and does not affect the
/// others; only an unreadable directory fails.
pub(crate) fn read_inventory(root: &Path) -> io::Result<Inventory> {
    let mut inventory = Inventory {
        available: read_catalog(root),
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

    fn missing<'a>(&'a self, scope: &'a Scope) -> impl Iterator<Item = &'a Pack> {
        scope.codes.iter().filter_map(|code| {
            let pack = self.available.get(code)?;
            self.installed
                .get(code)
                .is_none_or(|current| current.hash != pack.hash)
                .then_some(pack)
        })
    }

    pub(crate) fn scopes(&self) -> Vec<Scope> {
        let mut countries = self.installed.clone();
        countries.extend(self.available.clone());
        if countries.is_empty() && self.broken.is_empty() {
            return Vec::new();
        }
        let mut world = self.broken.clone();
        world.extend(countries.keys().cloned());
        let mut scopes = vec![Scope {
            id: ScopeId::World,
            name: texts::PLACES_WORLD.into(),
            codes: world.into_iter().collect(),
        }];
        for (id, name) in GROUPS {
            let codes: Vec<_> = countries
                .values()
                .filter(|pack| pack.group == id)
                .map(|pack| pack.code.clone())
                .collect();
            if !codes.is_empty() {
                scopes.push(Scope {
                    id: ScopeId::Continent(id),
                    name: name.into(),
                    codes,
                });
            }
        }
        let mut single: Vec<_> = countries
            .into_values()
            .map(|pack| Scope {
                id: ScopeId::Country(pack.code.clone()),
                name: pack.name,
                codes: vec![pack.code],
            })
            .collect();
        single.sort_by_cached_key(|scope| (sort_key(&scope.name), scope.name.clone()));
        scopes.extend(single);
        scopes
    }

    /// Whether anything of the scope is on the device, usable or not.
    pub(crate) fn removable(&self, scope: &Scope) -> bool {
        scope
            .codes
            .iter()
            .any(|code| self.installed.contains_key(code) || self.broken.contains(code))
    }

    fn installed_hashes(&self) -> BTreeMap<&str, &str> {
        self.installed
            .values()
            .map(|pack| (pack.code.as_str(), pack.hash.as_str()))
            .collect()
    }

    pub(crate) fn sizes(&self, scope: &Scope) -> (usize, usize, usize) {
        let missing = self.missing(scope).map(|pack| pack.bytes).sum();
        let installed = scope
            .codes
            .iter()
            .filter_map(|code| self.installed.get(code))
            .map(|pack| pack.bytes)
            .sum();
        let updates = self
            .missing(scope)
            .filter(|pack| self.installed.contains_key(&pack.code))
            .count();
        (missing, installed, updates)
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

/// Runs an action and reports what it left behind, also after a partial failure.
pub(crate) fn run(
    root: &Path,
    server: Option<&str>,
    action: Action,
    scope: Option<&Scope>,
    fetch: &Fetch,
) -> Outcome {
    let before = matches!(action, Action::Install | Action::Remove).then(|| read_inventory(root));
    let result = manage(root, server, action, scope, fetch);
    let inventory = read_inventory(root);
    let changed = before.is_some_and(|before| match (before, &inventory) {
        (Ok(before), Ok(after)) => before.installed_hashes() != after.installed_hashes(),
        // Unknown, so assume the worst.
        _ => true,
    });
    Outcome {
        result,
        inventory,
        changed,
    }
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

pub(crate) fn manage(
    root: &Path,
    server: Option<&str>,
    action: Action,
    scope: Option<&Scope>,
    fetch: &Fetch,
) -> io::Result<()> {
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = WRITER
        .lock()
        .map_err(|_| io::Error::other("place pack worker stopped"))?;
    remove_unreferenced(root);
    let url = || {
        server
            .filter(|url| url.starts_with("https://") && !url.ends_with('/'))
            .ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))
    };
    match action {
        Action::Read => Ok(()),
        Action::Refresh => {
            let bytes = fetch(&format!("{}/{CATALOG}", url()?), CATALOG_LIMIT, "")?;
            parse_catalog(&bytes)?;
            write_atomic(root, CATALOG, &bytes)
        }
        Action::Install => {
            let scope = scope.ok_or_else(invalid)?;
            let inventory = read_inventory(root)?;
            for pack in inventory.missing(scope) {
                let filename = pack.data_file();
                let bytes = fetch(&format!("{}/{filename}", url()?), pack.bytes, &pack.hash)?;
                if bytes.len() != pack.bytes {
                    return Err(invalid());
                }
                Directory::parse(&bytes)?;
                write_atomic(root, &filename, &bytes)?;
                if let Err(error) = write_atomic(root, &pack.pointer(), pack.line().as_bytes()) {
                    let _ = remove_with_temp(root, &filename);
                    return Err(error);
                }
                // The update is active already; a leftover is cleaned up by a later action.
                if let Some(old) = inventory.installed.get(&pack.code)
                    && let Err(error) = remove_with_temp(root, &old.data_file())
                {
                    log::error!("could not delete a replaced place pack: {error}");
                }
            }
            Ok(())
        }
        Action::Remove => {
            let scope = scope.ok_or_else(invalid)?;
            let inventory = read_inventory(root)?;
            for code in &scope.codes {
                if inventory.installed.contains_key(code) || inventory.broken.contains(code) {
                    remove_with_temp(root, &format!("{code}.current"))?;
                }
            }
            // The data files are unreferenced now.
            remove_unreferenced(root);
            Ok(())
        }
    }
}

pub(crate) fn storage(data_dir: Option<PathBuf>) -> Option<PathBuf> {
    data_dir.map(|dir| dir.join("place-packs"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(code: &str, group: &str, name: &str, hash: char) -> String {
        format!(
            "{code}\t{group}\t{name}\t8\t{}\t40\t-5\t51\t10",
            hash.to_string().repeat(64)
        )
    }

    #[test]
    fn checks_catalogue_and_reuses_countries_across_regions() -> io::Result<()> {
        let france = row("FR", "EU", "Frankreich", 'a');
        let italy = row("IT", "EU", "Italien", 'b');
        let japan = row("JP", "AS", "Japan", 'c');
        let mut inventory = Inventory {
            available: parse_catalog(format!("DPC1\n{france}\n{italy}\n{japan}\n").as_bytes())?,
            installed: BTreeMap::from([("FR".into(), Pack::from_line(&france)?)]),
            broken: BTreeSet::new(),
        };
        let scopes = inventory.scopes();
        assert_eq!(
            inventory.sizes(scopes.iter().find(|s| s.name == "Europa").expect("Europe")),
            (8, 8, 0)
        );
        assert_eq!(inventory.sizes(scopes.first().expect("world")), (16, 8, 0));
        assert!(parse_catalog(format!("DPC1\n{france}\n{france}\n").as_bytes()).is_err());
        assert!(Pack::from_line(&france.replace("FR", "../")).is_err());
        inventory.available.insert(
            "FR".into(),
            Pack::from_line(&row("FR", "EU", "Frankreich", 'd'))?,
        );
        assert_eq!(inventory.sizes(scopes.first().expect("world")), (24, 8, 1));
        Ok(())
    }

    #[test]
    fn single_countries_sort_in_german_order_after_world_and_continents() -> io::Result<()> {
        let names = [
            ("ZY", "Zypern"),
            ("EG", "Ägypten"),
            ("AF", "Afghanistan"),
            ("ET", "Äthiopien"),
            ("AL", "Albanien"),
            ("ST", "São Tomé und Príncipe"),
            ("SB", "Sankt Lucia"),
            ("AT", "Österreich"),
            ("OM", "Oman"),
            ("PE", "Peru"),
            ("ZA", "Südafrika"),
            ("SD", "Sudan"),
        ];
        let rows: Vec<_> = names
            .iter()
            .map(|(code, name)| row(code, "EU", name, 'a'))
            .collect();
        let inventory = Inventory {
            available: parse_catalog(format!("DPC1\n{}\n", rows.join("\n")).as_bytes())?,
            ..Inventory::default()
        };
        let listed: Vec<_> = inventory
            .scopes()
            .into_iter()
            .map(|scope| scope.name)
            .collect();
        assert_eq!(
            listed,
            [
                "Ganze Welt",
                "Europa",
                "Afghanistan",
                "Ägypten",
                "Albanien",
                "Äthiopien",
                "Oman",
                "Österreich",
                "Peru",
                "Sankt Lucia",
                "São Tomé und Príncipe",
                "Südafrika",
                "Sudan",
                "Zypern",
            ]
        );
        Ok(())
    }

    #[test]
    fn failed_update_leaves_previous_directory_available_after_reopen() -> io::Result<()> {
        let root =
            std::env::temp_dir().join(format!("dimuli-place-pack-test-{}", std::process::id()));
        let server = Some("https://places.example");
        let scope = scope_of(&["FR"]);
        let mut data = b"DPL1\x01\0\0\0".to_vec();
        data.extend(4_885_600i32.to_le_bytes());
        data.extend(235_200i32.to_le_bytes());
        data.extend_from_slice(b"\x01\x05Paris");
        let old = row("FR", "EU", "Frankreich", 'a').replace("\t8\t", "\t23\t");
        let new = row("FR", "EU", "Frankreich", 'b').replace("\t8\t", "\t23\t");
        let fetch: Fetch = Box::new(move |url, _, hash| {
            assert!(url.starts_with("https://places.example/FR-"));
            assert_eq!(hash, "a".repeat(64));
            Ok(data.clone())
        });
        let fail: Fetch = Box::new(|_, _, _| Err(io::Error::from(io::ErrorKind::Interrupted)));
        write_atomic(&root, CATALOG, format!("DPC1\n{old}\n").as_bytes())?;
        manage(&root, server, Action::Install, Some(&scope), &fetch)?;
        write_atomic(&root, CATALOG, format!("DPC1\n{new}\n").as_bytes())?;
        assert!(manage(&root, server, Action::Install, Some(&scope), &fail).is_err());
        let reopened = read_inventory(&root)?;
        let pack = reopened
            .installed()
            .next()
            .expect("previously installed pack");
        assert_eq!(pack.hash, "a".repeat(64));
        pack.read_directory(&root)?;
        let mut lookup = crate::place_data::Lookup::new(None, Some(&root));
        assert_eq!(
            lookup
                .name_at(GeoPoint {
                    lat: 48.856,
                    lon: 2.352
                })
                .as_deref(),
            Some("Paris")
        );
        manage(&root, server, Action::Remove, Some(&scope), &fail)?;
        assert!(read_inventory(&root)?.installed().next().is_none());
        fs::remove_dir_all(root)
    }

    fn scope_of(codes: &[&str]) -> Scope {
        Scope {
            id: ScopeId::World,
            name: "Auswahl".into(),
            codes: codes.iter().map(|code| (*code).to_owned()).collect(),
        }
    }

    /// A valid directory with one village, 23 bytes long.
    fn paris() -> Vec<u8> {
        let mut data = b"DPL1\x01\0\0\0".to_vec();
        data.extend(4_885_600i32.to_le_bytes());
        data.extend(235_200i32.to_le_bytes());
        data.extend_from_slice(b"\x01\x05Paris");
        data
    }

    fn pack_line(code: &str, hash: char) -> String {
        row(code, "EU", code, hash).replace("\t8\t", "\t23\t")
    }

    /// A pack directory with a catalogue, removed again when the test ends.
    struct Root(PathBuf);

    impl Root {
        fn new(name: &str, catalogue: &[String]) -> io::Result<Self> {
            let root =
                std::env::temp_dir().join(format!("dimuli-packs-{name}-{}", std::process::id()));
            let text = format!("DPC1\n{}\n", catalogue.join("\n"));
            write_atomic(&root, CATALOG, text.as_bytes())?;
            Ok(Self(root))
        }

        fn run(&self, action: Action, codes: &[&str], fetch: &Fetch) -> Outcome {
            let server = Some("https://places.example");
            run(&self.0, server, action, Some(&scope_of(codes)), fetch)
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

    fn serve(data: Vec<u8>) -> Fetch {
        Box::new(move |_, _, _| Ok(data.clone()))
    }

    fn installed_codes(outcome: Outcome) -> io::Result<Vec<String>> {
        Ok(outcome.inventory?.installed.into_keys().collect())
    }

    #[test]
    fn a_download_of_the_wrong_size_or_format_installs_nothing() -> io::Result<()> {
        let root = Root::new("bad-download", &[pack_line("FR", 'a')])?;
        for data in [paris()[..22].to_vec(), vec![0; 23]] {
            let outcome = root.run(Action::Install, &["FR"], &serve(data));
            assert!(outcome.result.is_err());
            assert!(!outcome.changed);
            assert_eq!(root.files()?, [CATALOG]);
        }
        Ok(())
    }

    #[test]
    fn a_refresh_with_an_invalid_catalogue_keeps_the_old_one() -> io::Result<()> {
        let root = Root::new("bad-catalogue", &[pack_line("FR", 'a')])?;
        let outcome = root.run(Action::Refresh, &[], &serve(b"DPC1\nnonsense\n".to_vec()));
        assert!(outcome.result.is_err());
        assert!(outcome.inventory?.available.contains_key("FR"));
        Ok(())
    }

    #[test]
    fn a_failure_in_the_second_country_keeps_the_first_and_counts_as_a_change() -> io::Result<()> {
        let root = Root::new("partial", &[pack_line("FR", 'a'), pack_line("IT", 'a')])?;
        let data = paris();
        let fetch: Fetch = Box::new(move |url, _, _| {
            if url.contains("/IT-") {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            Ok(data.clone())
        });
        let outcome = root.run(Action::Install, &["FR", "IT"], &fetch);
        assert!(outcome.result.is_err());
        assert!(outcome.changed);
        assert_eq!(installed_codes(outcome)?, ["FR"]);
        Ok(())
    }

    #[test]
    fn actions_that_leave_the_installed_packs_alone_are_no_change() -> io::Result<()> {
        let root = Root::new("no-change", &[pack_line("FR", 'a')])?;
        assert!(root.run(Action::Install, &["FR"], &serve(paris())).changed);
        for action in [Action::Read, Action::Install] {
            assert!(!root.run(action, &["FR"], &serve(paris())).changed);
        }
        assert!(!root.run(Action::Remove, &["IT"], &serve(paris())).changed);
        assert!(root.run(Action::Remove, &["FR"], &serve(paris())).changed);
        assert_eq!(root.files()?, [CATALOG]);
        Ok(())
    }

    #[test]
    fn leftovers_are_deleted_and_other_files_stay() -> io::Result<()> {
        let root = Root::new("leftovers", &[pack_line("FR", 'a')])?;
        root.run(Action::Install, &["FR"], &serve(paris())).result?;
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
        let outcome = root.run(Action::Read, &[], &serve(Vec::new()));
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
        root.run(Action::Install, &["FR", "IT"], &serve(paris()))
            .result?;
        // A directory in place of the temporary file makes the deletion fail.
        fs::create_dir(root.0.join(format!("FR-{}.dat.tmp", "a".repeat(64))))?;
        let new = format!("DPC1\n{}\n{}\n", pack_line("FR", 'b'), pack_line("IT", 'b'));
        write_atomic(&root.0, CATALOG, new.as_bytes())?;
        let outcome = root.run(Action::Install, &["FR", "IT"], &serve(paris()));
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
        root.run(Action::Install, &["FR"], &serve(paris())).result?;
        fs::write(root.0.join("IT.current"), pack_line("FR", 'a'))?;
        fs::write(root.0.join("DE.current"), b"\xff")?;
        fs::write(root.0.join(CATALOG), b"broken")?;
        let inventory = read_inventory(&root.0)?;
        assert_eq!(inventory.installed.keys().collect::<Vec<_>>(), ["FR"]);
        assert_eq!(inventory.broken.iter().collect::<Vec<_>>(), ["DE", "IT"]);
        let world = inventory.scopes().into_iter().next().ok_or_else(invalid)?;
        assert!(inventory.removable(&world));
        let outcome = root.run(Action::Remove, &["DE", "IT"], &serve(Vec::new()));
        outcome.result?;
        assert!(outcome.inventory?.broken.is_empty());
        assert_eq!(root.files()?, ["FR-a.dat", "FR.current", CATALOG]);
        Ok(())
    }

    #[test]
    fn a_data_file_of_the_wrong_size_is_offered_again() -> io::Result<()> {
        let root = Root::new("cut-off", &[pack_line("FR", 'a')])?;
        root.run(Action::Install, &["FR"], &serve(paris())).result?;
        fs::write(root.0.join(format!("FR-{}.dat", "a".repeat(64))), b"DPL1")?;
        let inventory = read_inventory(&root.0)?;
        assert!(inventory.installed.is_empty());
        assert!(inventory.removable(&scope_of(&["FR"])));
        assert_eq!(inventory.sizes(&scope_of(&["FR"])), (23, 0, 0));
        let outcome = root.run(Action::Install, &["FR"], &serve(paris()));
        assert!(outcome.changed);
        assert_eq!(installed_codes(outcome)?, ["FR"]);
        Ok(())
    }

    #[test]
    fn a_tiny_bound_still_gives_a_readable_pointer() -> io::Result<()> {
        let line = pack_line("FR", 'a').replace("\t40\t-5\t51\t10", "\t1e-320\t1e-320\t51\t10");
        let root = Root::new("tiny-bound", std::slice::from_ref(&line))?;
        let outcome = root.run(Action::Install, &["FR"], &serve(paris()));
        assert_eq!(installed_codes(outcome)?, ["FR"]);
        Ok(())
    }

    #[test]
    fn the_selection_follows_its_area_when_the_list_changes() -> io::Result<()> {
        let inventory = |rows: &[String]| -> io::Result<Vec<Scope>> {
            Ok(Inventory {
                available: parse_catalog(format!("DPC1\n{}\n", rows.join("\n")).as_bytes())?,
                ..Inventory::default()
            }
            .scopes())
        };
        let france = row("FR", "EU", "Frankreich", 'a');
        let italy = row("IT", "EU", "Italien", 'a');
        let egypt = row("EG", "AF", "Ägypten", 'a');
        // World, Europe, France, Italy; then World, Africa, Europe, Egypt, France, Italy.
        let before = inventory(&[france.clone(), italy.clone()])?;
        let after = inventory(&[france.clone(), italy, egypt])?;
        assert_eq!(reselect(&before, 3, &after), 5);
        assert_eq!(reselect(&before, 1, &after), 2);
        assert_eq!(reselect(&before, 3, &inventory(&[france])?), 0);
        assert_eq!(reselect(&before, -1, &after), 0);
        assert_eq!(reselect(&[], 0, &after), 0);
        Ok(())
    }
}
