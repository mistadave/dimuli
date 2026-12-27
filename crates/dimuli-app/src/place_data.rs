//! Bounded reader and geographic lookup for compact settlement directories.

use std::collections::{BTreeMap, VecDeque};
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
pub(crate) fn group_name(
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

fn closest(directory: &Directory, point: GeoPoint) -> Option<(&Place, f64)> {
    let mut hamlet: Option<(&Place, f64)> = None;
    let mut next_hamlet = f64::INFINITY;
    let mut settlement: Option<(&Place, f64)> = None;
    for (place, distance) in directory.nearby(point) {
        if place.kind == 4 {
            if let Some((best, best_distance)) = hamlet {
                if distance < best_distance {
                    if best.name != place.name {
                        next_hamlet = next_hamlet.min(best_distance);
                    }
                    hamlet = Some((place, distance));
                } else if best.name != place.name {
                    next_hamlet = next_hamlet.min(distance);
                }
            } else {
                hamlet = Some((place, distance));
            }
        } else if settlement.is_none_or(|(_, best)| distance < best) {
            settlement = Some((place, distance));
        }
    }
    let unambiguous_hamlet = hamlet.filter(|(_, distance)| distance + 80.0 < next_hamlet);
    unambiguous_hamlet.or(settlement)
}

/// Only open downloaded directories near a referenced point. Bound decoded directory memory
/// when a gallery contains photo groups from many countries.
pub(crate) struct Lookup<'a> {
    swiss: Option<&'a Directory>,
    root: Option<PathBuf>,
    packs: Vec<Pack>,
    recent: VecDeque<(usize, Directory)>,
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
            recent: VecDeque::new(),
        }
    }

    pub(crate) fn name_at(&mut self, point: GeoPoint) -> Option<Arc<str>> {
        let mut best = self
            .swiss
            .and_then(|dir| closest(dir, point))
            .map(|(place, distance)| (Arc::clone(&place.name), distance));
        let Some(root) = self.root.as_ref() else {
            return best.map(|(name, _)| name);
        };
        for (index, pack) in self
            .packs
            .iter()
            .enumerate()
            .filter(|(_, pack)| pack.overlaps(point))
        {
            let cached = self.recent.iter().position(|(id, _)| *id == index);
            let directory = if let Some(slot) = cached {
                self.recent.remove(slot).map(|(_, dir)| dir)
            } else {
                match pack.read_directory(root) {
                    Ok(dir) => Some(dir),
                    Err(error) => {
                        log::error!("could not open an installed place pack: {error}");
                        None
                    }
                }
            };
            if let Some(directory) = directory {
                if let Some((place, distance)) = closest(&directory, point)
                    && best
                        .as_ref()
                        .is_none_or(|(_, candidate)| distance < *candidate)
                {
                    best = Some((Arc::clone(&place.name), distance));
                }
                self.recent.push_front((index, directory));
                self.recent.truncate(2);
            }
        }
        best.map(|(name, _)| name)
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
        assert_eq!(
            closest(&directory, point(8.0002))
                .map(|(place, _)| place.name.to_string())
                .as_deref(),
            Some("Dorf")
        );
        directory.0.remove(1);
        assert_eq!(
            closest(&directory, point(8.0002)).map(|(place, _)| place.name.as_ref()),
            Some("Weiler A")
        );
        assert!(closest(&directory, point(9.0)).is_none());
    }
}
