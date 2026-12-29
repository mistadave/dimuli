//! The list of the place data screen: one row per country.

use std::collections::BTreeSet;

use super::{Inventory, is_country_code, sort_key};
use crate::texts;

/// What a row stands for; its key travels to the UI and back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Area {
    Country(String),
}

impl Area {
    pub(crate) fn key(&self) -> String {
        match self {
            Self::Country(code) => format!("country:{code}"),
        }
    }

    /// `None` for anything that is not a key made by [`Area::key`].
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        key.strip_prefix("country:")
            .filter(|code| is_country_code(code))
            .map(|code| Self::Country(code.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) area: Area,
    pub(crate) name: String,
    /// State and size.
    pub(crate) detail: String,
    /// The catalogue has a version that is not installed.
    pub(crate) can_load: bool,
    pub(crate) can_remove: bool,
}

/// Countries on the device first, then the others, each in German dictionary order.
pub(crate) fn rows(inventory: &Inventory) -> Vec<Row> {
    let codes: BTreeSet<&String> = inventory
        .available
        .keys()
        .chain(inventory.installed.keys())
        .chain(&inventory.broken)
        .collect();
    let mut rows: Vec<Row> = codes.into_iter().map(|code| row(inventory, code)).collect();
    rows.sort_by_cached_key(|row| (!row.can_remove, sort_key(&row.name), row.name.clone()));
    rows
}

fn row(inventory: &Inventory, code: &str) -> Row {
    let available = inventory.available.get(code);
    let installed = inventory.installed.get(code);
    let broken = inventory.broken.contains(code);
    let outdated = matches!((available, installed), (Some(a), Some(i)) if a.hash != i.hash);
    let (state, pack) = if broken {
        (texts::PLACES_BROKEN, available)
    } else if outdated {
        (texts::PLACES_UPDATE, available)
    } else if installed.is_some() {
        (texts::PLACES_INSTALLED, installed)
    } else {
        (texts::PLACES_NOT_LOADED, available)
    };
    Row {
        area: Area::Country(code.to_owned()),
        // A damaged country that left the catalogue has no name any more.
        name: available
            .or(installed)
            .map_or_else(|| code.to_owned(), |pack| pack.name.clone()),
        detail: texts::place_detail(state, pack.map(|pack| pack.bytes)),
        can_load: available.is_some() && (installed.is_none() || outdated),
        can_remove: installed.is_some() || broken,
    }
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
        let listed: Vec<_> = rows(&inventory).into_iter().map(|row| row.name).collect();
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

    #[test]
    fn place_rows_put_installed_countries_first_and_mark_updates() -> io::Result<()> {
        let old = Pack::from_line(&line("IT", "EU", "Italien", 'b'))?;
        let inventory = Inventory {
            available: catalogue(&[("FR", "Frankreich"), ("IT", "Italien")])?,
            installed: BTreeMap::from([("IT".into(), old)]),
            ..Inventory::default()
        };
        let listed = rows(&inventory);
        let seen: Vec<_> = listed
            .iter()
            .map(|row| {
                (
                    row.name.as_str(),
                    row.detail.as_str(),
                    row.can_load,
                    row.can_remove,
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("Italien", "Update verfügbar · unter 0,1 MB", true, true),
                ("Frankreich", "Nicht geladen · unter 0,1 MB", true, false),
            ]
        );
        Ok(())
    }

    #[test]
    fn place_area_keys_round_trip_and_reject_anything_else() {
        let france = Area::Country("FR".into());
        assert_eq!(france.key(), "country:FR");
        assert_eq!(Area::from_key(&france.key()), Some(france));
        for key in [
            "",
            "FR",
            "country:",
            "country:fr",
            "country:CH",
            "country:../",
        ] {
            assert_eq!(Area::from_key(key), None, "{key}");
        }
    }
}
