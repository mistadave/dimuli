//! The list of the place data screen: the world, the continents and the countries below an open
//! continent, with the sizes of what is missing or outdated.

use std::collections::BTreeSet;

use super::{GROUPS, Inventory, is_country_code, sort_key};
use crate::texts;

/// What a row stands for; its key travels to the UI and back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Area {
    World,
    /// A group of the catalogue. Some group codes are country codes too, hence the key prefixes.
    Continent(&'static str),
    Country(String),
}

impl Area {
    pub(crate) fn key(&self) -> String {
        match self {
            Self::World => "world".to_owned(),
            Self::Continent(id) => format!("continent:{id}"),
            Self::Country(code) => format!("country:{code}"),
        }
    }

    /// `None` for anything that is not a key made by [`Area::key`].
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        if key == "world" {
            return Some(Self::World);
        }
        if let Some(id) = key.strip_prefix("continent:") {
            return GROUPS
                .iter()
                .find(|(group, _)| *group == id)
                .map(|(group, _)| Self::Continent(group));
        }
        key.strip_prefix("country:")
            .filter(|code| is_country_code(code))
            .map(|code| Self::Country(code.to_owned()))
    }
}

/// A number of countries and their size together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Amount {
    pub(crate) countries: usize,
    pub(crate) bytes: usize,
}

impl FromIterator<usize> for Amount {
    fn from_iter<I: IntoIterator<Item = usize>>(sizes: I) -> Self {
        sizes.into_iter().fold(Self::default(), |sum, bytes| Self {
            countries: sum.countries.saturating_add(1),
            bytes: sum.bytes.saturating_add(bytes),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    /// `None` for a heading.
    pub(crate) area: Option<Area>,
    pub(crate) name: String,
    /// State and size; empty for a heading.
    pub(crate) detail: String,
    /// A country below its continent.
    pub(crate) nested: bool,
    /// A continent, which opens to its countries.
    pub(crate) expandable: bool,
    pub(crate) expanded: bool,
    pub(crate) has_update: bool,
    /// The catalogue has countries that are not on the device.
    pub(crate) can_load: bool,
    /// Only countries; areas are updated through their countries or all at once.
    pub(crate) can_update: bool,
    pub(crate) can_remove: bool,
}

/// The list with every continent closed: all areas, then the countries on the device that belong
/// to no continent (damaged and gone from the catalogue), which could not be deleted on their own
/// otherwise. Countries are in German dictionary order. [`Inventory::unfold`] opens continents.
pub(crate) fn rows(inventory: &Inventory) -> Vec<Row> {
    let mut rows = Vec::new();
    let areas = std::iter::once(Area::World)
        .chain(GROUPS.iter().map(|(id, _)| Area::Continent(id)))
        .filter_map(|area| inventory.area_row(area));
    let areas: Vec<_> = areas.collect();
    if !areas.is_empty() {
        rows.push(heading(texts::PLACES_ALL_AREAS));
        rows.extend(areas);
    }
    rows.extend(inventory.country_rows(&inventory.ungrouped_codes(), false));
    rows
}

fn heading(name: &str) -> Row {
    Row {
        area: None,
        name: name.to_owned(),
        detail: String::new(),
        nested: false,
        expandable: false,
        expanded: false,
        has_update: false,
        can_load: false,
        can_update: false,
        can_remove: false,
    }
}

impl Inventory {
    /// The countries of `area`, from the catalogue and from the device.
    pub(crate) fn codes_in(&self, area: &Area) -> Vec<String> {
        if let Area::Country(code) = area {
            let known = self.available.contains_key(code) || self.is_present(code);
            return known.then(|| code.clone()).into_iter().collect();
        }
        let codes: BTreeSet<&String> = self
            .available
            .keys()
            .chain(self.installed.keys())
            .chain(&self.broken)
            .collect();
        codes
            .into_iter()
            .filter(|code| match area {
                Area::Continent(id) => self
                    .available
                    .get(*code)
                    .or_else(|| self.installed.get(*code))
                    .is_some_and(|pack| pack.group == *id),
                _ => true,
            })
            .cloned()
            .collect()
    }

    /// The countries on the device that no continent lists.
    fn ungrouped_codes(&self) -> Vec<String> {
        let grouped: BTreeSet<String> = GROUPS
            .iter()
            .flat_map(|(id, _)| self.codes_in(&Area::Continent(id)))
            .collect();
        filtered(&self.present_codes(&self.codes_in(&Area::World)), |code| {
            !grouped.contains(code)
        })
    }

    /// Installed or damaged: there is something to delete.
    fn is_present(&self, code: &str) -> bool {
        self.installed.contains_key(code) || self.broken.contains(code)
    }

    /// In the catalogue, and not installed or damaged.
    fn is_missing(&self, code: &str) -> bool {
        self.available.contains_key(code) && !self.installed.contains_key(code)
    }

    /// Installed, and the catalogue has another version.
    fn is_outdated(&self, code: &str) -> bool {
        matches!(
            (self.available.get(code), self.installed.get(code)),
            (Some(new), Some(old)) if new.hash != old.hash
        )
    }

    pub(crate) fn missing_codes(&self, codes: &[String]) -> Vec<String> {
        filtered(codes, |code| self.is_missing(code))
    }

    pub(crate) fn update_codes(&self, codes: &[String]) -> Vec<String> {
        filtered(codes, |code| self.is_outdated(code))
    }

    pub(crate) fn present_codes(&self, codes: &[String]) -> Vec<String> {
        filtered(codes, |code| self.is_present(code))
    }

    /// What loading would fetch; updates are not part of it.
    pub(crate) fn missing_amount(&self, codes: &[String]) -> Amount {
        codes
            .iter()
            .filter(|code| self.is_missing(code))
            .filter_map(|code| self.available.get(code))
            .map(|pack| pack.bytes)
            .collect()
    }

    /// What updating would fetch; missing countries are not part of it.
    pub(crate) fn update_amount(&self, codes: &[String]) -> Amount {
        codes
            .iter()
            .filter(|code| self.is_outdated(code))
            .filter_map(|code| self.available.get(code))
            .map(|pack| pack.bytes)
            .collect()
    }

    /// The usable countries on the device.
    pub(crate) fn installed_amount(&self, codes: &[String]) -> Amount {
        codes
            .iter()
            .filter_map(|code| self.installed.get(code))
            .map(|pack| pack.bytes)
            .collect()
    }

    pub(crate) fn area_name(&self, area: &Area) -> String {
        match area {
            Area::World => texts::PLACES_WORLD.to_owned(),
            Area::Continent(id) => GROUPS
                .iter()
                .find(|(group, _)| group == id)
                .map_or(*id, |(_, name)| name)
                .to_owned(),
            // A damaged country that left the catalogue has no name any more.
            Area::Country(code) => self
                .available
                .get(code)
                .or_else(|| self.installed.get(code))
                .map_or_else(|| code.clone(), |pack| pack.name.clone()),
        }
    }

    /// Inserts the countries of the open continents below their rows.
    pub(crate) fn unfold(&self, rows: &mut Vec<Row>, expanded: &BTreeSet<&'static str>) {
        for id in expanded {
            let area = Some(Area::Continent(id));
            let Some(index) = rows.iter().position(|row| row.area == area) else {
                continue;
            };
            if let Some(row) = rows.get_mut(index) {
                row.expanded = true;
            }
            let countries = self.country_rows(&self.codes_in(&Area::Continent(id)), true);
            let after = index.saturating_add(1);
            rows.splice(after..after, countries);
        }
    }

    fn country_rows(&self, codes: &[String], nested: bool) -> Vec<Row> {
        let mut rows: Vec<Row> = codes
            .iter()
            .map(|code| self.country_row(code, nested))
            .collect();
        rows.sort_by_cached_key(|row| (sort_key(&row.name), row.name.clone()));
        rows
    }

    fn country_row(&self, code: &str, nested: bool) -> Row {
        let available = self.available.get(code);
        let installed = self.installed.get(code);
        let outdated = self.is_outdated(code);
        let (state, pack) = if self.broken.contains(code) {
            (texts::PLACES_BROKEN, available)
        } else if outdated {
            (texts::PLACES_UPDATE, available)
        } else if installed.is_some() {
            (texts::PLACES_INSTALLED, installed)
        } else {
            (texts::PLACES_NOT_LOADED, available)
        };
        let area = Area::Country(code.to_owned());
        Row {
            name: self.area_name(&area),
            detail: texts::place_detail(state, pack.map(|pack| pack.bytes)),
            nested,
            has_update: outdated,
            can_load: self.is_missing(code),
            can_update: outdated,
            can_remove: self.is_present(code),
            area: Some(area),
            ..heading("")
        }
    }

    /// `None` for an area without any country.
    fn area_row(&self, area: Area) -> Option<Row> {
        let codes = self.codes_in(&area);
        if codes.is_empty() {
            return None;
        }
        let missing = self.missing_amount(&codes);
        let updates = self.update_amount(&codes);
        let detail = texts::place_area_detail(
            self.installed_amount(&codes).countries,
            codes.len(),
            (missing.countries > 0).then_some(missing.bytes),
            (updates.countries > 0).then_some(updates.bytes),
        );
        Some(Row {
            name: self.area_name(&area),
            detail,
            expandable: matches!(area, Area::Continent(_)),
            has_update: updates.countries > 0,
            can_load: missing.countries > 0,
            can_remove: !self.present_codes(&codes).is_empty(),
            area: Some(area),
            ..heading("")
        })
    }
}

fn filtered(codes: &[String], keep: impl Fn(&str) -> bool) -> Vec<String> {
    codes.iter().filter(|code| keep(code)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;

    use super::super::tests::row as line;
    use super::super::{Pack, parse_catalog};
    use super::*;

    fn catalogue(names: &[(&str, &str)]) -> io::Result<BTreeMap<String, Pack>> {
        let lines: Vec<_> = names
            .iter()
            .map(|(code, name)| line(code, "EU", name, 'a'))
            .collect();
        parse_catalog(format!("DPC1\n{}\n", lines.join("\n")).as_bytes())
    }

    #[test]
    fn place_rows_sort_in_german_order() -> io::Result<()> {
        let inventory = Inventory {
            available: catalogue(&[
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
            ])?,
            ..Inventory::default()
        };
        let mut all = rows(&inventory);
        inventory.unfold(&mut all, &BTreeSet::from(["EU"]));
        let listed: Vec<_> = all
            .into_iter()
            .filter(|row| row.nested)
            .map(|row| row.name)
            .collect();
        assert_eq!(
            listed,
            [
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

    /// A catalogue pack of the given group and size.
    fn sized(code: &str, group: &str, name: &str, hash: char, bytes: usize) -> io::Result<Pack> {
        Pack::from_line(&line(code, group, name, hash).replace("\t8\t", &format!("\t{bytes}\t")))
    }

    fn inventory(available: &[Pack], installed: &[Pack]) -> Inventory {
        let map = |packs: &[Pack]| -> BTreeMap<String, Pack> {
            packs
                .iter()
                .map(|pack| (pack.code.clone(), pack.clone()))
                .collect()
        };
        Inventory {
            available: map(available),
            installed: map(installed),
            ..Inventory::default()
        }
    }

    fn summary(row: &Row) -> (&str, &str, bool, bool, bool) {
        (
            row.name.as_str(),
            row.detail.as_str(),
            row.can_load,
            row.can_update,
            row.can_remove,
        )
    }

    #[test]
    fn place_sizes_keep_missing_and_updates_apart() -> io::Result<()> {
        let mut inventory = inventory(
            &[
                sized("AT", "EU", "Österreich", 'a', 3_000_000)?,
                sized("FR", "EU", "Frankreich", 'a', 4_000_000)?,
                sized("IT", "EU", "Italien", 'a', 5_000_000)?,
                sized("LI", "EU", "Liechtenstein", 'a', 200_000)?,
            ],
            &[
                sized("FR", "EU", "Frankreich", 'b', 3_500_000)?,
                sized("LI", "EU", "Liechtenstein", 'a', 200_000)?,
            ],
        );
        // A damaged country counts as missing, not as an update.
        inventory.broken.insert("IT".into());
        let codes = inventory.codes_in(&Area::Continent("EU"));
        let amount = |countries, bytes| Amount { countries, bytes };
        assert_eq!(inventory.missing_amount(&codes), amount(2, 8_000_000));
        assert_eq!(inventory.update_amount(&codes), amount(1, 4_000_000));
        assert_eq!(inventory.installed_amount(&codes), amount(2, 3_700_000));
        let europe = inventory.area_row(Area::Continent("EU")).expect("Europe");
        assert_eq!(
            europe.detail,
            "Teilweise installiert · 2 von 4 Ländern · fehlend 8 MB · Updates 4 MB"
        );
        assert!(europe.can_load && europe.can_remove && europe.has_update);
        assert!(!europe.can_update);
        Ok(())
    }

    #[test]
    fn place_rows_list_world_then_continents() -> io::Result<()> {
        let available = [
            sized("FR", "EU", "Frankreich", 'a', 8)?,
            sized("IT", "EU", "Italien", 'a', 8)?,
            sized("AF", "AS", "Afghanistan", 'a', 8)?,
            sized("NA", "AF", "Namibia", 'a', 8)?,
            sized("CA", "NA", "Kanada", 'a', 8)?,
            sized("BR", "SA", "Brasilien", 'a', 8)?,
            sized("FJ", "OC", "Fidschi", 'a', 8)?,
        ];
        let old = sized("IT", "EU", "Italien", 'b', 8)?;
        let inventory = inventory(&available, &[old]);
        let mut listed = rows(&inventory);
        let names: Vec<_> = listed.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Alle Gebiete",
                "Ganze Welt",
                "Afrika",
                "Asien",
                "Europa",
                "Nordamerika",
                "Ozeanien",
                "Südamerika",
            ]
        );
        // An installed country is listed once, below its open continent.
        inventory.unfold(&mut listed, &BTreeSet::from(["EU"]));
        let italy: Vec<_> = listed.iter().filter(|row| row.name == "Italien").collect();
        assert_eq!(italy.len(), 1);
        assert!(italy.iter().all(|row| row.nested));
        assert_eq!(
            italy.first().map(|row| summary(row)),
            Some((
                "Italien",
                "Update verfügbar · unter 0,1 MB",
                false,
                true,
                true
            ))
        );
        let none = super::rows(&Inventory::default());
        assert!(none.is_empty());
        Ok(())
    }

    #[test]
    fn place_rows_keep_countries_of_no_continent_deletable() -> io::Result<()> {
        let france = sized("FR", "EU", "Frankreich", 'a', 8)?;
        let mut inventory = inventory(std::slice::from_ref(&france), &[]);
        // Damaged: one country is still in the catalogue, the other has left it.
        inventory.broken.extend(["FR".into(), "XK".into()]);
        let mut listed = rows(&inventory);
        inventory.unfold(&mut listed, &BTreeSet::from(["EU"]));
        let countries: Vec<_> = listed
            .iter()
            .filter(|row| matches!(row.area, Some(Area::Country(_))))
            .map(|row| (row.name.as_str(), row.nested, row.can_remove))
            .collect();
        assert_eq!(countries, [("Frankreich", true, true), ("XK", false, true)]);
        assert_eq!(listed.last().map(|row| row.name.as_str()), Some("XK"));
        Ok(())
    }

    #[test]
    fn place_area_keys_tell_continents_from_countries() {
        for (area, key) in [
            (Area::World, "world"),
            (Area::Continent("AF"), "continent:AF"),
            (Area::Country("AF".into()), "country:AF"),
            (Area::Country("NA".into()), "country:NA"),
            (Area::Country("CH".into()), "country:CH"),
        ] {
            assert_eq!(area.key(), key);
            assert_eq!(Area::from_key(key), Some(area));
        }
        for key in [
            "continent:",
            "continent:XX",
            "continent:eu",
            "header:Europa",
            "",
            "FR",
            "country:",
            "country:fr",
            "country:../",
        ] {
            assert_eq!(Area::from_key(key), None, "{key}");
        }
    }
}
