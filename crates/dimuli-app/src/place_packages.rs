//! Versioned place packs. A small pointer file publishes each complete, verified data file.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use collage_core::suggest::GeoPoint;

use crate::atomic_file::{remove_with_temp, write_atomic};
use crate::place_data::{Directory, MAX_BYTES};

pub(crate) const CATALOG_LIMIT: usize = 128 * 1024;
pub(crate) const ROOT: Option<&str> = option_env!("DIMULI_PLACE_PACK_URL");
const CATALOG: &str = "catalog.tsv";
const GROUPS: [(&str, &str); 6] = [
    ("AF", "Afrika"),
    ("AS", "Asien"),
    ("EU", "Europa"),
    ("NA", "Nordamerika"),
    ("OC", "Ozeanien"),
    ("SA", "Südamerika"),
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
        if code.len() != 2
            || !code.bytes().all(|b| b.is_ascii_uppercase())
            || *code == "CH"
            || !GROUPS.iter().any(|(id, _)| id == group)
            || name.is_empty()
            || name.len() > 120
            || name.chars().any(char::is_control)
            || hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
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
            "{}\t{}\t{}\t{}\t{}\t{south}\t{west}\t{north}\t{east}",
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

#[derive(Clone)]
pub(crate) struct Scope {
    pub(crate) name: String,
    codes: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Inventory {
    available: BTreeMap<String, Pack>,
    installed: BTreeMap<String, Pack>,
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Read,
    Refresh,
    Install,
    Remove,
}

pub(crate) fn read_inventory(root: &Path) -> io::Result<Inventory> {
    let available = match read_limited(&root.join(CATALOG), CATALOG_LIMIT) {
        Ok(bytes) => parse_catalog(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
        Err(error) => return Err(error),
    };
    let mut installed = BTreeMap::new();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Inventory {
                available,
                installed,
            });
        }
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry.path().extension().is_none_or(|ext| ext != "current") {
            continue;
        }
        let bytes = read_limited(&entry.path(), 1024)?;
        let line = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
        let pack = Pack::from_line(line)?;
        if entry.file_name() != std::ffi::OsStr::new(&pack.pointer()) {
            return Err(invalid());
        }
        if root.join(pack.data_file()).is_file() {
            installed.insert(pack.code.clone(), pack);
        }
    }
    Ok(Inventory {
        available,
        installed,
    })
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
        if countries.is_empty() {
            return Vec::new();
        }
        let mut scopes = vec![Scope {
            name: "Ganze Welt".into(),
            codes: countries.keys().cloned().collect(),
        }];
        for (id, name) in GROUPS {
            let codes: Vec<_> = countries
                .values()
                .filter(|pack| pack.group == id)
                .map(|pack| pack.code.clone())
                .collect();
            if !codes.is_empty() {
                scopes.push(Scope {
                    name: name.into(),
                    codes,
                });
            }
        }
        let mut single: Vec<_> = countries
            .into_values()
            .map(|pack| Scope {
                name: pack.name,
                codes: vec![pack.code],
            })
            .collect();
        single.sort_by_cached_key(|scope| (sort_key(&scope.name), scope.name.clone()));
        scopes.extend(single);
        scopes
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
                if let Some(old) = inventory.installed.get(&pack.code) {
                    remove_with_temp(root, &old.data_file())?;
                }
            }
            Ok(())
        }
        Action::Remove => {
            let scope = scope.ok_or_else(invalid)?;
            let inventory = read_inventory(root)?;
            for code in &scope.codes {
                if let Some(pack) = inventory.installed.get(code) {
                    remove_with_temp(root, &pack.pointer())?;
                    remove_with_temp(root, &pack.data_file())?;
                }
            }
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
            installed: BTreeMap::new(),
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
        let scope = Scope {
            name: "Frankreich".into(),
            codes: vec!["FR".into()],
        };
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
}
