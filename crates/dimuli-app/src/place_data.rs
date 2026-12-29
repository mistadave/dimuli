//! Bounded reader and geographic lookup for compact settlement directories.

use std::collections::{BTreeMap, HashMap, hash_map::Entry};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use collage_core::suggest::{GeoPoint, PhotoInfo, geo::haversine_m};

use crate::place_packages::{Pack, read_inventory};

pub(crate) const MAX_BYTES: usize = 12 * 1024 * 1024;
const MAX_PLACES: usize = 500_000;
const LATITUDE_SCALE: f64 = 100_000.0;
const SEARCH_LATITUDE: f64 = 0.06;

#[derive(Debug)]
struct Place {
    point: GeoPoint,
    kind: u8,
    name: Arc<str>,
}

#[derive(Debug)]
pub(crate) struct Directory(Vec<Place>);

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid place directory")
}

fn field<const N: usize>(input: &mut &[u8]) -> io::Result<[u8; N]> {
    let (value, tail) = input.split_first_chunk().ok_or_else(invalid)?;
    *input = tail;
    Ok(*value)
}

impl Directory {
    pub(crate) fn parse(mut input: &[u8]) -> io::Result<Self> {
        if input.len() > MAX_BYTES || field::<4>(&mut input)? != *b"DPL1" {
            return Err(invalid());
        }
        let count = u32::from_le_bytes(field(&mut input)?) as usize;
        if count > MAX_PLACES || count > input.len() / 11 {
            return Err(invalid());
        }
        let mut places = Vec::<Place>::with_capacity(count);
        for _ in 0..count {
            let lat = f64::from(i32::from_le_bytes(field(&mut input)?)) / LATITUDE_SCALE;
            let lon = f64::from(i32::from_le_bytes(field(&mut input)?)) / LATITUDE_SCALE;
            let [kind, length] = field(&mut input)?;
            let (name, tail) = input
                .split_at_checked(usize::from(length))
                .ok_or_else(invalid)?;
            let name = std::str::from_utf8(name).map_err(|_| invalid())?;
            if lat.abs() > 90.0
                || lon.abs() > 180.0
                || !(1..=4).contains(&kind)
                || length > 240
                || name.trim().is_empty()
                || name.chars().any(char::is_control)
                || places
                    .last()
                    .is_some_and(|previous| previous.point.lat > lat)
            {
                return Err(invalid());
            }
            places.push(Place {
                point: GeoPoint { lat, lon },
                kind,
                name: Arc::from(name),
            });
            input = tail;
        }
        if !input.is_empty() {
            return Err(invalid());
        }
        Ok(Self(places))
    }

    fn nearby(&self, point: GeoPoint) -> impl Iterator<Item = (&Place, f64)> {
        let first = self
            .0
            .partition_point(|place| place.point.lat < point.lat - SEARCH_LATITUDE);
        self.0
            .iter()
            .skip(first)
            .take_while(move |place| place.point.lat <= point.lat + SEARCH_LATITUDE)
            .filter_map(move |place| {
                let distance = haversine_m(point, place.point);
                let range = match place.kind {
                    1 => 5_000.0,
                    2 => 3_000.0,
                    3 => 1_500.0,
                    _ => 220.0,
                };
                (distance <= range).then_some((place, distance))
            })
    }
}

/// A hamlet needs a close and distinct match. For a group, require a clear majority of its
/// located photos. An unresolved location still counts against a candidate's majority.
fn group_name(
    photos: &[&PhotoInfo],
    mut name_of: impl FnMut(GeoPoint) -> Option<Arc<str>>,
) -> Option<Arc<str>> {
    let mut votes = BTreeMap::<Arc<str>, usize>::new();
    let mut located = 0;
    for point in photos.iter().filter_map(|photo| photo.gps) {
        located += 1;
        if let Some(name) = name_of(point) {
            *votes.entry(name).or_insert(0) += 1;
        }
    }
    let (name, total) = votes.into_iter().max_by_key(|(_, total)| *total)?;
    (total >= 2 && total * 3 >= located * 2).then_some(name)
}

/// Candidates for the name of one point, collected over any number of directories. The hamlet
/// rule is decided once over all of them, so a border does not change what counts as ambiguous.
#[derive(Default)]
struct Candidates {
    hamlet: Option<(Arc<str>, f64)>,
    /// Distance to the nearest hamlet named differently from `hamlet`.
    rival_m: Option<f64>,
    settlement: Option<(Arc<str>, f64)>,
}

impl Candidates {
    /// Between equally near places the one added first stays. The same name is never a rival,
    /// because neighbouring packs may both hold a place at their border.
    fn add(&mut self, directory: &Directory, point: GeoPoint) {
        for (place, distance) in directory.nearby(point) {
            if place.kind != 4 {
                if self.settlement.as_ref().is_none_or(|(_, m)| distance < *m) {
                    self.settlement = Some((Arc::clone(&place.name), distance));
                }
                continue;
            }
            let rival = match &self.hamlet {
                Some((name, best)) if distance < *best => {
                    let rival = (*name != place.name).then_some(*best);
                    self.hamlet = Some((Arc::clone(&place.name), distance));
                    rival
                }
                Some((name, _)) => (*name != place.name).then_some(distance),
                None => {
                    self.hamlet = Some((Arc::clone(&place.name), distance));
                    None
                }
            };
            if let Some(rival) = rival {
                self.rival_m = Some(self.rival_m.map_or(rival, |m| m.min(rival)));
            }
        }
    }

    /// An unambiguous hamlet, otherwise the nearest larger settlement.
    fn name(self) -> Option<Arc<str>> {
        let rival_m = self.rival_m;
        self.hamlet
            .filter(|(_, distance)| rival_m.is_none_or(|rival| distance + 80.0 < rival))
            .or(self.settlement)
            .map(|(name, _)| name)
    }
}

/// Names points for one suggestion run.
///
/// Points are resolved pack by pack, not photo by photo: coarse bounding boxes of large countries
/// make several packs match one point, and each must be read only once. Only one decoded pack is
/// held at a time, which bounds memory when a gallery spans many countries.
pub(crate) struct Lookup<'a> {
    swiss: Option<&'a Directory>,
    root: Option<PathBuf>,
    packs: Vec<Pack>,
    /// One answer per distinct coordinate, misses included.
    names: HashMap<(u64, u64), Option<Arc<str>>>,
    #[cfg(test)]
    reads: usize,
}

fn key(point: GeoPoint) -> (u64, u64) {
    (point.lat.to_bits(), point.lon.to_bits())
}

impl<'a> Lookup<'a> {
    pub(crate) fn new(swiss: Option<&'a Directory>, root: Option<&Path>) -> Self {
        let packs = root
            .and_then(|path| match read_inventory(path) {
                Ok(inventory) => Some(inventory.installed().cloned().collect()),
                Err(error) => {
                    log::error!("could not read place pack inventory: {error}");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            swiss,
            root: root.map(Path::to_owned),
            packs,
            names: HashMap::new(),
            #[cfg(test)]
            reads: 0,
        }
    }

    /// The name of each group, in order, decided by [`group_name`]. Passing all groups of a run
    /// at once lets every pack be read once for all of them.
    pub(crate) fn names_of(&mut self, groups: &[&[&PhotoInfo]]) -> Vec<Option<Arc<str>>> {
        self.resolve(
            groups
                .iter()
                .flat_map(|photos| photos.iter())
                .filter_map(|photo| photo.gps),
        );
        groups
            .iter()
            .map(|photos| group_name(photos, |point| self.resolved(point)))
            .collect()
    }

    fn resolved(&self, point: GeoPoint) -> Option<Arc<str>> {
        self.names.get(&key(point))?.clone()
    }

    fn resolve(&mut self, points: impl Iterator<Item = GeoPoint>) {
        let mut fresh = Vec::new();
        for point in points {
            if let Entry::Vacant(slot) = self.names.entry(key(point)) {
                slot.insert(None);
                let mut candidates = Candidates::default();
                if let Some(directory) = self.swiss {
                    candidates.add(directory, point);
                }
                fresh.push((point, candidates));
            }
        }
        self.add_packs(&mut fresh);
        for (point, candidates) in fresh {
            self.names.insert(key(point), candidates.name());
        }
    }

    fn add_packs(&mut self, fresh: &mut [(GeoPoint, Candidates)]) {
        let Some(root) = self.root.as_ref() else {
            return;
        };
        // The inventory order decides between equally near places, so keep it.
        for pack in &self.packs {
            let mut wanted = fresh
                .iter_mut()
                .filter(|(point, _)| pack.overlaps(*point))
                .peekable();
            if wanted.peek().is_none() {
                continue;
            }
            #[cfg(test)]
            {
                self.reads += 1;
            }
            match pack.read_directory(root) {
                Ok(directory) => {
                    for (point, candidates) in wanted {
                        candidates.add(&directory, *point);
                    }
                }
                Err(error) => log::error!("could not open an installed place pack: {error}"),
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn name_at(&mut self, point: GeoPoint) -> Option<Arc<str>> {
        self.resolve(std::iter::once(point));
        self.resolved(point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &[u8] = include_bytes!("../../../android/app/src/main/assets/places/CH.dat");

    #[test]
    fn swiss_directory_contains_grindelwald_and_hamlets() -> io::Result<()> {
        let directory = Directory::parse(DATA)?;
        assert!(
            directory
                .0
                .iter()
                .any(|place| &*place.name == "Grindelwald")
        );
        assert!(directory.0.iter().any(|place| place.kind == 4));
        Ok(())
    }

    #[test]
    fn rejects_truncated_and_corrupt_place_directories() {
        assert!(Directory::parse(&DATA[..DATA.len() - 1]).is_err());
        for (index, value) in [(0, 0), (4, 255), (11, 127), (16, 0), (18, 255)] {
            let mut corrupt = DATA.to_vec();
            corrupt[index] = value;
            assert!(
                Directory::parse(&corrupt).is_err(),
                "accepted corruption at {index}"
            );
        }
    }

    #[test]
    fn a_hamlet_requires_a_close_unambiguous_match() {
        let point = |lon| GeoPoint { lat: 46.0, lon };
        let mut directory = Directory(vec![
            Place {
                point: point(8.0),
                kind: 4,
                name: Arc::from("Weiler A"),
            },
            Place {
                point: point(8.0004),
                kind: 4,
                name: Arc::from("Weiler B"),
            },
            Place {
                point: point(8.006),
                kind: 3,
                name: Arc::from("Dorf"),
            },
        ]);
        let closest = |directory: &Directory, at| {
            let mut candidates = Candidates::default();
            candidates.add(directory, at);
            candidates.name()
        };
        assert_eq!(closest(&directory, point(8.0002)).as_deref(), Some("Dorf"));
        directory.0.remove(1);
        assert_eq!(
            closest(&directory, point(8.0002)).as_deref(),
            Some("Weiler A")
        );
        assert!(closest(&directory, point(9.0)).is_none());
    }

    /// An installed pack root that is removed again when the test ends.
    struct PackRoot(PathBuf);

    impl PackRoot {
        fn new(name: &str) -> io::Result<Self> {
            let root =
                std::env::temp_dir().join(format!("dimuli-lookup-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&root)?;
            Ok(Self(root))
        }

        /// Installs a pack of villages, sorted by latitude, whose bounding box covers Europe.
        fn install(&self, code: &str, places: &[(f64, f64, &str)]) -> io::Result<()> {
            let places: Vec<_> = places
                .iter()
                .map(|&(lat, lon, n)| (lat, lon, 3, n))
                .collect();
            self.install_kinds(code, &places)
        }

        fn install_kinds(&self, code: &str, places: &[(f64, f64, u8, &str)]) -> io::Result<()> {
            let mut data = b"DPL1".to_vec();
            data.extend(
                u32::try_from(places.len())
                    .map_err(|_| invalid())?
                    .to_le_bytes(),
            );
            for &(lat, lon, kind, name) in places {
                #[allow(clippy::cast_possible_truncation)]
                for degrees in [lat, lon] {
                    data.extend(((degrees * LATITUDE_SCALE).round() as i32).to_le_bytes());
                }
                data.extend([kind, u8::try_from(name.len()).map_err(|_| invalid())?]);
                data.extend(name.as_bytes());
            }
            let hash = "a".repeat(64);
            std::fs::write(self.0.join(format!("{code}-{hash}.dat")), &data)?;
            std::fs::write(
                self.0.join(format!("{code}.current")),
                format!("{code}\tEU\t{code}\t{}\t{hash}\t40\t-5\t55\t20", data.len()),
            )
        }
    }

    impl Drop for PackRoot {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.0) {
                log::warn!("could not remove test packs: {error}");
            }
        }
    }

    fn photo(lat: f64, lon: f64) -> PhotoInfo {
        PhotoInfo {
            id: 0,
            taken_utc_ms: 0,
            utc_offset_min: 0,
            date_exact: true,
            size: (4, 3),
            gps: Some(GeoPoint { lat, lon }),
            altitude_m: None,
            favorite: false,
            bucket: None,
            front_camera: None,
            faces: None,
            scene: None,
            colors: None,
        }
    }

    fn names(lookup: &mut Lookup<'_>, groups: &[&[&PhotoInfo]]) -> Vec<Option<String>> {
        lookup
            .names_of(groups)
            .into_iter()
            .map(|name| name.map(|name| name.to_string()))
            .collect()
    }

    #[test]
    fn each_of_several_overlapping_packs_is_read_once_per_run() -> io::Result<()> {
        let root = PackRoot::new("overlap")?;
        root.install("AA", &[(46.0, 8.0, "Alpha"), (47.0, 9.01, "Far")])?;
        root.install("BB", &[(47.0, 9.0, "Beta")])?;
        root.install("CC", &[(48.0, 10.0, "Gamma"), (49.0, 11.0, "Tie C")])?;
        root.install("DD", &[(49.0, 11.0, "Tie D")])?;
        let (a, b) = (photo(46.0, 8.001), photo(47.0, 9.001));
        let (c, tie) = (photo(48.0, 10.001), photo(49.0, 11.0));
        let groups: [&[&PhotoInfo]; 5] = [
            &[&a, &a],
            &[&b, &b],
            &[&c, &c],
            &[&a, &a, &b],
            &[&tie, &tie],
        ];
        let mut lookup = Lookup::new(None, Some(&root.0));
        let expected = ["Alpha", "Beta", "Gamma", "Alpha", "Tie C"];
        let expected: Vec<_> = expected.map(|name| Some(name.to_owned())).into();
        assert_eq!(names(&mut lookup, &groups), expected);
        assert_eq!(lookup.reads, 4);
        assert_eq!(names(&mut lookup, &groups), expected);
        assert_eq!(lookup.reads, 4);
        Ok(())
    }

    #[test]
    fn a_point_without_a_nearby_place_is_resolved_only_once() -> io::Result<()> {
        let root = PackRoot::new("miss")?;
        for code in ["AA", "BB", "CC"] {
            root.install(code, &[(46.0, 8.0, "Alpha")])?;
        }
        let nowhere = photo(50.0, 12.0);
        let group: [&PhotoInfo; 2] = [&nowhere, &nowhere];
        let mut lookup = Lookup::new(None, Some(&root.0));
        assert_eq!(names(&mut lookup, &[&group, &group]), [None, None]);
        assert_eq!(lookup.reads, 3);
        assert_eq!(names(&mut lookup, &[&group]), [None]);
        assert_eq!(lookup.reads, 3);
        Ok(())
    }

    #[test]
    fn a_corrupt_pack_is_skipped_and_the_others_still_answer() -> io::Result<()> {
        let root = PackRoot::new("corrupt")?;
        root.install("AA", &[(46.0, 8.0, "Alpha")])?;
        root.install("BB", &[(46.0, 8.001, "Beta")])?;
        // Of the right size, so that only reading it shows the damage.
        let file = root.0.join(format!("BB-{}.dat", "a".repeat(64)));
        let size = std::fs::read(&file)?.len();
        std::fs::write(file, vec![0; size])?;
        let a = photo(46.0, 8.001);
        let mut lookup = Lookup::new(None, Some(&root.0));
        assert_eq!(names(&mut lookup, &[&[&a, &a]]), [Some("Alpha".to_owned())]);
        assert_eq!(lookup.reads, 2);
        Ok(())
    }

    #[test]
    fn no_pack_is_read_when_no_group_needs_a_name() -> io::Result<()> {
        let root = PackRoot::new("unused")?;
        root.install("AA", &[(46.0, 8.0, "Alpha")])?;
        let unlocated = PhotoInfo {
            gps: None,
            ..photo(0.0, 0.0)
        };
        let outside = photo(-30.0, 150.0);
        let mut lookup = Lookup::new(None, Some(&root.0));
        assert!(names(&mut lookup, &[]).is_empty());
        assert_eq!(
            names(&mut lookup, &[&[&unlocated], &[&outside, &outside]]),
            [None, None]
        );
        assert_eq!(lookup.reads, 0);
        Ok(())
    }

    /// Names a point north of which two packs hold places; offsets are in metres.
    fn border_name(
        test: &str,
        first: &[(f64, u8, &str)],
        second: &[(f64, u8, &str)],
    ) -> io::Result<Option<String>> {
        let root = PackRoot::new(test)?;
        for (code, places) in [("AA", first), ("BB", second)] {
            let places: Vec<_> = places
                .iter()
                .map(|&(metres, kind, name)| (46.0 + metres / 111_195.0, 8.0, kind, name))
                .collect();
            root.install_kinds(code, &places)?;
        }
        let name = Lookup::new(None, Some(&root.0)).name_at(GeoPoint {
            lat: 46.0,
            lon: 8.0,
        });
        Ok(name.map(|name| name.to_string()))
    }

    #[test]
    fn hamlets_of_two_packs_can_make_each_other_ambiguous() -> io::Result<()> {
        let name = border_name(
            "rivals",
            &[(100.0, 4, "West"), (900.0, 3, "Dorf")],
            &[(120.0, 4, "Ost")],
        )?;
        assert_eq!(name.as_deref(), Some("Dorf"));
        Ok(())
    }

    #[test]
    fn an_unambiguous_hamlet_beats_a_nearer_village_of_another_pack() -> io::Result<()> {
        let name = border_name("village", &[(200.0, 4, "Weiler")], &[(150.0, 3, "Dorf")])?;
        assert_eq!(name.as_deref(), Some("Weiler"));
        Ok(())
    }

    #[test]
    fn a_border_hamlet_held_by_two_packs_is_no_rival_of_itself() -> io::Result<()> {
        let name = border_name(
            "duplicate",
            &[(100.0, 4, "Grenze"), (900.0, 3, "Dorf")],
            &[(105.0, 4, "Grenze")],
        )?;
        assert_eq!(name.as_deref(), Some("Grenze"));
        Ok(())
    }

    #[test]
    fn a_distant_rival_hamlet_of_another_pack_does_not_count() -> io::Result<()> {
        let name = border_name("distant", &[(100.0, 4, "West")], &[(190.0, 4, "Ost")])?;
        assert_eq!(name.as_deref(), Some("West"));
        Ok(())
    }
}
