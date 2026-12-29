//! User-visible texts produced by Rust code (German). Texts of the `.slint` files live in `ui/texts.slint`.
//! Messages say what happened and what the user can do, without technical details.

use crate::place_packages::{Report, Stop};
use collage_core::suggest::{Criterion, Date, Holiday, Season, SuggestionTitle, days_in_month};

pub(crate) const LOADING: &str = "Bilder werden geladen …";
pub(crate) const RESTARTED: &str = "Die App wurde vom System geschlossen. Die Collage konnte nicht erhalten bleiben. Wähle die Bilder bitte erneut aus.";
pub(crate) const NO_IMAGES_LOADED: &str =
    "Die Bilder konnten nicht geladen werden. Bitte wähle andere Dateien aus.";
pub(crate) const GENERIC_ERROR: &str =
    "Das hat leider nicht geklappt. Bitte versuche es noch einmal.";
pub(crate) const SAVING: &str = "Collage wird gespeichert …";
pub(crate) const EXPORTING: &str = "Collage wird erstellt …";
pub(crate) const EXPORT_SOURCE_UNREADABLE: &str = "Ein Bild der Collage konnte nicht gelesen werden. Bitte prüfe, ob die Datei noch vorhanden ist, oder starte mit neuen Bildern.";
pub(crate) const NO_IMAGE_ARGUMENTS: &str = "Keine Bilder angegeben. Starte die App mit Dateipfaden, z. B.: cargo run -p dimuli-app -- a.jpg b.png";
pub(crate) const SAVE_FAILED: &str =
    "Die Collage konnte nicht als Bild gespeichert werden. Bitte versuche es noch einmal.";
// Only used by the Android platform (and its host tests) until the desktop needs them.
pub(crate) const PICK_FAILED: &str =
    "Die Bildauswahl konnte nicht geöffnet werden. Bitte versuche es noch einmal.";
#[cfg(any(target_os = "android", test))]
pub(crate) const SHARE_FAILED: &str =
    "Die Collage konnte nicht geteilt werden. Bitte versuche es noch einmal.";
pub(crate) const SHARE_UNAVAILABLE: &str = "Teilen ist auf diesem Gerät nicht verfügbar. Speichere sie stattdessen als Bild in der Galerie.";
pub(crate) const SETTINGS_SAVE_FAILED: &str = "Die Einstellungen konnten nicht gespeichert werden. \
     Sie gelten nur, bis die App geschlossen wird.";
pub(crate) const STORE_DELETE_FAILED: &str = "Die gespeicherten Daten konnten nicht gelöscht werden. \
     dimuli versucht es beim nächsten Start erneut.";
pub(crate) const SAVED: &str = "Collage als Bild in der Galerie gespeichert.";

// Place data screen.
pub(crate) const PLACES_ALL_AREAS: &str = "Alle Gebiete";
pub(crate) const PLACES_WORLD: &str = "Ganze Welt";
pub(crate) const PLACES_ALL_UPDATES: &str = "Alle Updates";
pub(crate) const PLACES_UPDATES: &str = "Updates";
const PLACES_CANCELLED: &str = "Der Download wurde abgebrochen.";
const PLACES_CONNECTION_LOST: &str = "Die Verbindung wurde unterbrochen.";
const PLACES_RATE_LIMITED: &str = "Zu viele Anfragen. Versuche es später noch einmal.";
const PLACES_NO_SPACE: &str =
    "Die Daten konnten nicht gespeichert werden. Prüfe den freien Speicherplatz.";
/// From this many failed countries on, only the first ones are named.
const PLACES_SHORTENED_FROM: usize = 4;
pub(crate) const PLACES_AFRICA: &str = "Afrika";
pub(crate) const PLACES_ASIA: &str = "Asien";
pub(crate) const PLACES_EUROPE: &str = "Europa";
pub(crate) const PLACES_NORTH_AMERICA: &str = "Nordamerika";
pub(crate) const PLACES_OCEANIA: &str = "Ozeanien";
pub(crate) const PLACES_SOUTH_AMERICA: &str = "Südamerika";
pub(crate) const PLACES_NO_STORAGE: &str = "Kein App-Speicher für Ortsdaten verfügbar.";
pub(crate) const PLACES_OFFLINE: &str = "Ortsdaten können hier nicht geladen werden.";
pub(crate) const PLACES_BUSY: &str = "Ortsdaten werden bearbeitet …";
pub(crate) const PLACES_NOT_OPENED: &str = "Ortsdaten konnten nicht geöffnet werden.";
pub(crate) const PLACES_FAILED: &str =
    "Vorgang fehlgeschlagen. Bereits installierte Ortsdaten bleiben verfügbar.";
pub(crate) const PLACES_REFRESH_FAILED: &str =
    "Paketliste konnte nicht aktualisiert werden. Es gilt die zuletzt geladene Liste.";
pub(crate) const PLACES_LIST_FAILED: &str = "Paketliste konnte nicht geladen werden.";
pub(crate) const PLACES_NONE_AVAILABLE: &str = "Zurzeit sind keine Ortsdaten verfügbar.";
pub(crate) const PLACES_INSTALLED: &str = "Installiert";
pub(crate) const PLACES_NOT_LOADED: &str = "Nicht geladen";
pub(crate) const PLACES_PARTIAL: &str = "Teilweise installiert";
pub(crate) const PLACES_UPDATE: &str = "Update verfügbar";
pub(crate) const PLACES_BROKEN: &str = "Beschädigt";

/// The second line of a country row: its state and, if known, its size.
pub(crate) fn place_detail(state: &str, bytes: Option<usize>) -> String {
    match bytes {
        Some(bytes) => format!("{state} · {}", place_size(bytes)),
        None => state.to_owned(),
    }
}

fn countries(count: usize) -> String {
    format!("{count} {}", if count == 1 { "Land" } else { "Länder" })
}

/// The second line of a continent or the world. Sizes without any country are left out.
pub(crate) fn place_area_detail(
    installed: usize,
    total: usize,
    missing: Option<usize>,
    updates: Option<usize>,
) -> String {
    let of = if total == 1 { "Land" } else { "Ländern" };
    let state = if installed == 0 {
        PLACES_NOT_LOADED
    } else if installed < total {
        PLACES_PARTIAL
    } else {
        PLACES_INSTALLED
    };
    let mut detail = format!("{state} · {installed} von {total} {of}");
    for (label, bytes) in [("fehlend", missing), ("Updates", updates)] {
        if let Some(bytes) = bytes {
            detail = format!("{detail} · {label} {}", place_size(bytes));
        }
    }
    detail
}

/// The running download: its area, then countries and megabytes so far. Amounts are rounded
/// down so that they never run ahead.
pub(crate) fn place_progress(
    label: &str,
    loaded: usize,
    total: usize,
    loaded_bytes: usize,
    total_bytes: usize,
) -> String {
    let of = if total == 1 { "Land" } else { "Ländern" };
    let size = place_size(total_bytes);
    // Too small to count up.
    let amount = if total_bytes < 100_000 {
        size
    } else {
        let number = size.trim_end_matches(" MB");
        let done = if loaded_bytes >= total_bytes {
            number.to_owned()
        } else {
            // The same precision as the total.
            let tenths = loaded_bytes / 100_000;
            if number.contains(',') && !tenths.is_multiple_of(10) {
                format!("{},{}", tenths / 10, tenths % 10)
            } else {
                (tenths / 10).to_string()
            }
        };
        format!("{done} von {size}")
    };
    format!("{label}: {loaded} von {total} {of}, {amount}")
}

/// The report of a job that loaded everything it had to.
fn place_success(loaded: usize, updated: usize) -> String {
    let installed = loaded.saturating_sub(updated);
    let changes = match (installed, updated) {
        (_, 0) => format!("installiert: {}", countries(installed)),
        (0, _) => format!("aktualisiert: {}", countries(updated)),
        _ => format!(
            "installiert: {}, aktualisiert: {}",
            countries(installed),
            countries(updated)
        ),
    };
    format!("Ortsdaten {changes}.")
}

/// What a finished download did.
pub(crate) fn place_report(report: &Report) -> String {
    let complete = report.loaded > 0 && report.loaded == report.requested;
    if complete && report.failed.is_empty() && report.stop.is_none() {
        return place_success(report.loaded, report.updated);
    }
    let mut text = format!(
        "Ortsdaten: {} von {} geladen",
        report.loaded, report.requested
    );
    let names: Vec<&str> = report.failed.iter().map(|f| f.name.as_str()).collect();
    if !names.is_empty() {
        let shown = if names.len() < PLACES_SHORTENED_FROM {
            names.len().saturating_sub(1)
        } else {
            PLACES_SHORTENED_FROM - 1
        };
        let (first, rest) = names.split_at_checked(shown).unwrap_or((&names, &[]));
        let last = match rest {
            [only] if names.len() < PLACES_SHORTENED_FROM => (*only).to_owned(),
            [_] => "1 weiteres".to_owned(),
            _ => format!("{} weitere", rest.len()),
        };
        let listed = if first.is_empty() {
            last
        } else {
            format!("{} und {last}", first.join(", "))
        };
        text = format!("{text}, {listed} fehlgeschlagen");
    }
    text.push('.');
    if let Some(stop) = report.stop {
        text.push(' ');
        text.push_str(match stop {
            Stop::Cancelled => PLACES_CANCELLED,
            Stop::ConnectionLost => PLACES_CONNECTION_LOST,
            Stop::RateLimited => PLACES_RATE_LIMITED,
            Stop::Storage => PLACES_NO_SPACE,
        });
    }
    text
}

/// The button that updates every outdated country.
pub(crate) fn place_update_all(count: usize, bytes: usize) -> String {
    format!(
        "Alle aktualisieren ({}, {})",
        countries(count),
        place_size(bytes)
    )
}

/// What a confirmation is about. Deleting only damaged data has no known size.
pub(crate) fn place_question(area: &str, count: usize, bytes: usize) -> String {
    let question = format!("{area}: {}", countries(count));
    if bytes == 0 {
        question
    } else {
        format!("{question}, {}", place_size(bytes))
    }
}

/// Megabytes of 1 000 000 bytes, with one decimal below 10 MB.
pub(crate) fn place_size(bytes: usize) -> String {
    if bytes < 100_000 {
        return "unter 0,1 MB".to_owned();
    }
    let tenths = bytes.saturating_add(50_000) / 100_000;
    match (tenths / 10, tenths % 10) {
        (whole, 0) if whole < 10 => format!("{whole} MB"),
        (whole, tenth) if whole < 10 => format!("{whole},{tenth} MB"),
        _ => format!("{} MB", bytes.saturating_add(500_000) / 1_000_000),
    }
}

// Reasons why a criterion of the catalogue has no suggestions (used by the catalogue screen).
pub(crate) const LOCATION_NOT_ALLOWED: &str = "Ortsdaten nicht erlaubt";
pub(crate) const NO_LOCATION_DATA: &str = "Keine Ortsdaten";
pub(crate) const NO_FAVORITES: &str = "Keine Favoriten";
pub(crate) const NO_FACE_DATA: &str = "Keine Gesichtsdaten";
pub(crate) const NO_SCENE_DATA: &str = "Keine Motivdaten";
pub(crate) const STILL_ANALYSING: &str = "Wird analysiert …";
pub(crate) const NO_MATCH: &str = "Keine passenden Fotos";

const MONTHS: [&str; 12] = [
    "Januar",
    "Februar",
    "März",
    "April",
    "Mai",
    "Juni",
    "Juli",
    "August",
    "September",
    "Oktober",
    "November",
    "Dezember",
];
/// For spans on the narrow suggestion cards.
const SHORT_MONTHS: [&str; 12] = [
    "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.", "Dez.",
];
/// Monday first, like [`Date::weekday`].
const WEEKDAYS: [&str; 7] = [
    "Montag",
    "Dienstag",
    "Mittwoch",
    "Donnerstag",
    "Freitag",
    "Samstag",
    "Sonntag",
];
/// The 12 hue bins of the colour analysis, centred on red, orange, and so on.
const HUES: [&str; 12] = [
    "Rottöne",
    "Orangetöne",
    "Gelbtöne",
    "Gelbgrüne Töne",
    "Grüntöne",
    "Smaragdtöne",
    "Türkistöne",
    "Hellblaue Töne",
    "Blautöne",
    "Violetttöne",
    "Magentatöne",
    "Rosatöne",
];

fn month_name(month: u8) -> &'static str {
    usize::from(month)
        .checked_sub(1)
        .and_then(|i| MONTHS.get(i))
        .copied()
        .unwrap_or("")
}

fn weekday_name(date: Date) -> &'static str {
    WEEKDAYS
        .get(usize::from(date.weekday()))
        .copied()
        .unwrap_or("")
}

fn holiday_name(holiday: Holiday) -> &'static str {
    match holiday {
        Holiday::NewYear => "Neujahr",
        Holiday::Easter => "Ostern",
        Holiday::Ascension => "Auffahrt",
        Holiday::Pentecost => "Pfingsten",
        Holiday::NationalDay => "1. August",
        Holiday::Christmas => "Weihnachten",
        Holiday::NewYearsEve => "Silvester",
    }
}

/// "12. Juli", optionally followed by the year.
fn day_month(date: Date, with_year: bool) -> String {
    if with_year {
        format!("{}. {} {}", date.day, month_name(date.month), date.year)
    } else {
        format!("{}. {}", date.day, month_name(date.month))
    }
}

/// A span of days: "12.–19. Juli 2026" within a month, otherwise "28. Juni – 3. Juli 2026"; a year change
/// names both years. A span of one day is just that day.
fn day_span(first: Date, last: Date, with_year: bool) -> String {
    if first == last {
        return day_month(first, with_year);
    }
    if first.year == last.year && first.month == last.month {
        let tail = if with_year {
            format!("{} {}", month_name(last.month), last.year)
        } else {
            month_name(last.month).to_owned()
        };
        return format!("{}.–{}. {tail}", first.day, last.day);
    }
    let first_with_year = with_year && first.year != last.year;
    format!(
        "{} – {}",
        day_month(first, first_with_year),
        day_month(last, with_year)
    )
}

fn month_year(year: i32, month: u8) -> String {
    format!("{} {year}", month_name(month))
}

/// The time of a motif group: "Juli 2026" for a whole calendar month, otherwise the days.
fn motif_span(first: Date, last: Date) -> String {
    let whole_month = first.day == 1
        && (first.year, first.month) == (last.year, last.month)
        && last.day == days_in_month(last.year, last.month);
    if whole_month {
        month_year(first.year, first.month)
    } else {
        day_span(first, last, true)
    }
}

/// A span of months with short names, so that it fits on a card: "Juli 2026", "Mai – Juli 2026" within a
/// year, "Apr. 2025 – Dez. 2026" across years.
fn month_span(first: Date, last: Date) -> String {
    let short = |month: u8| {
        usize::from(month)
            .checked_sub(1)
            .and_then(|i| SHORT_MONTHS.get(i))
            .copied()
            .unwrap_or("")
    };
    let end = format!("{} {}", short(last.month), last.year);
    if first.year != last.year {
        format!("{} {} – {end}", short(first.month), first.year)
    } else if first.month != last.month {
        format!("{} – {end}", short(first.month))
    } else {
        end
    }
}

fn plural(n: u16, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The title of a card in the list of one criterion, whose heading already names the criterion.
pub(crate) fn criterion_card_title(title: &SuggestionTitle) -> String {
    match title {
        SuggestionTitle::Selfies { first, last } => month_span(*first, *last),
        SuggestionTitle::GroupPhotos { year, month }
        | SuggestionTitle::Landscapes { year, month } => month_year(*year, *month),
        SuggestionTitle::Place { first, .. } => month_year(first.year, first.month),
        SuggestionTitle::Motif { first, last, .. } => motif_span(*first, *last),
        SuggestionTitle::Mountains {
            altitude_m,
            first,
            last,
        } => format!("{} · {altitude_m} m", motif_span(*first, *last)),
        other => suggestion_title(other),
    }
}

/// The German title of a suggestion card.
pub(crate) fn suggestion_title(title: &SuggestionTitle) -> String {
    match title {
        SuggestionTitle::NamedPlace { name, original } => match original.as_ref() {
            SuggestionTitle::Place { first, .. } => {
                format!("{name} · {}", month_year(first.year, first.month))
            }
            SuggestionTitle::Trip { days, first } => format!(
                "{name} · {} · {}",
                plural(*days, "Tag", "Tage"),
                month_year(first.year, first.month)
            ),
            SuggestionTitle::Revisits { visits } => {
                format!("{name} · {}", plural(*visits, "Besuch", "Besuche"))
            }
            original => suggestion_title(original),
        },
        SuggestionTitle::Day(date) => {
            format!("{}, {}", weekday_name(*date), day_month(*date, true))
        }
        SuggestionTitle::Range { first, last } => day_span(*first, *last, true),
        SuggestionTitle::Place { first, .. } => {
            format!("Gleicher Ort · {}", month_year(first.year, first.month))
        }
        SuggestionTitle::YearsAgo { years, .. } => {
            format!("Heute vor {}", plural(*years, "Jahr", "Jahren"))
        }
        SuggestionTitle::Trip { days, first } => format!(
            "Reise · {} · {}",
            plural(*days, "Tag", "Tage"),
            month_year(first.year, first.month)
        ),
        SuggestionTitle::Revisits { visits } => {
            format!(
                "Immer wieder hier · {}",
                plural(*visits, "Besuch", "Besuche")
            )
        }
        SuggestionTitle::Weekend { saturday } => {
            format!(
                "Wochenende {}",
                day_span(*saturday, saturday.add_days(1), false)
            )
        }
        SuggestionTitle::Month { year, month } => month_year(*year, *month),
        SuggestionTitle::Season { season, year } => match season {
            Season::Winter => format!(
                "Winter {}/{:02}",
                year.saturating_sub(1),
                year.rem_euclid(100)
            ),
            Season::Spring => format!("Frühling {year}"),
            Season::Summer => format!("Sommer {year}"),
            Season::Autumn => format!("Herbst {year}"),
        },
        SuggestionTitle::YearReview { year } => format!("Jahresrückblick {year}"),
        SuggestionTitle::Holiday { holiday, year } => {
            format!("{} {year}", holiday_name(*holiday))
        }
        SuggestionTitle::Mountains { altitude_m, .. } => format!("In den Bergen · {altitude_m} m"),
        SuggestionTitle::Motif {
            criterion,
            first,
            last,
        } => format!(
            "{} · {}",
            criterion_name(*criterion),
            motif_span(*first, *last)
        ),
        SuggestionTitle::Favorites => "Deine Favoriten".to_owned(),
        SuggestionTitle::Album { name } => name.to_string(),
        SuggestionTitle::Selfies { first, last } => {
            format!("Selfies · {}", month_span(*first, *last))
        }
        SuggestionTitle::HueTheme { bin } => HUES
            .get(usize::from(*bin))
            .copied()
            .unwrap_or("Farbtöne")
            .to_owned(),
        SuggestionTitle::BlackWhite => "Schwarzweiss".to_owned(),
        SuggestionTitle::Orientation {
            portrait,
            first,
            last,
        } => format!(
            "{} · {}",
            if *portrait {
                "Hochformat"
            } else {
                "Querformat"
            },
            day_span(*first, *last, false)
        ),
        SuggestionTitle::GroupPhotos { year, month } => {
            format!("Gruppenfotos · {}", month_year(*year, *month))
        }
        SuggestionTitle::Landscapes { year, month } => {
            format!("Landschaften · {}", month_year(*year, *month))
        }
    }
}

/// "1 Bild" / "n Bilder".
/// The line shown while the photos outside the window are analysed in the background.
pub(crate) fn older_progress(done: u32, total: u32) -> String {
    format!("Ältere Fotos werden geprüft: {done} von {total}")
}

/// The line shown while the gallery is scanned; without numbers until the total is known.
pub(crate) fn scan_progress(progress: Option<(u32, u32)>) -> String {
    match progress {
        Some((done, total)) => format!("Fotos werden analysiert … {done} von {total}"),
        None => "Fotos werden analysiert …".to_owned(),
    }
}

pub(crate) fn photo_count(n: usize) -> String {
    if n == 1 {
        "1 Bild".to_owned()
    } else {
        format!("{n} Bilder")
    }
}

/// Where the large preview stands in its list, counted from one.
pub(crate) fn preview_position(number: usize, total: usize) -> String {
    format!("{number} von {total}")
}

/// "1 Vorschlag" / "n Vorschläge": the count of a catalogue row.
pub(crate) fn suggestion_count(n: usize) -> String {
    if n == 1 {
        "1 Vorschlag".to_owned()
    } else {
        format!("{n} Vorschläge")
    }
}

/// The catalogue name of a criterion.
pub(crate) fn criterion_name(criterion: Criterion) -> &'static str {
    match criterion {
        Criterion::SameDay => "Gleicher Tag",
        Criterion::Event => "Ereignisse",
        Criterion::SamePlace => "Gleicher Ort",
        Criterion::OnThisDay => "An diesem Tag",
        Criterion::Trip => "Reisen",
        Criterion::Revisits => "Immer wieder hier",
        Criterion::Weekend => "Wochenenden",
        Criterion::Period => "Monat und Jahreszeit",
        Criterion::Holiday => "Feiertage",
        Criterion::Mountains => "In den Bergen",
        Criterion::GoldenHour => "Abendstimmung",
        Criterion::Favorites => "Favoriten",
        Criterion::Album => "Alben",
        Criterion::Selfies => "Selfies",
        Criterion::Colors => "Farbthema und Schwarzweiss",
        Criterion::Orientation => "Gleiche Ausrichtung",
        Criterion::GroupPhotos => "Gruppenfotos",
        Criterion::Landscapes => "Landschaften",
        Criterion::Beach => "Am Strand",
        Criterion::City => "In der Stadt",
        Criterion::Water => "Seen & Flüsse",
        Criterion::Forest => "Wald & Natur",
        Criterion::Animals => "Tiere",
        Criterion::Food => "Essen & Getränke",
    }
}

/// Notice after some of the chosen files could not be read.
pub(crate) fn images_skipped(count: usize) -> String {
    if count == 1 {
        "Ein Bild konnte nicht gelesen werden und wurde übersprungen. Wähle bei Bedarf ein anderes Bild aus."
            .to_owned()
    } else {
        format!(
            "{count} Bilder konnten nicht gelesen werden und wurden übersprungen. Wähle bei Bedarf andere Bilder aus."
        )
    }
}

/// Notice (or error, if nothing else was usable) after images exceeded the size limits.
pub(crate) fn images_too_large(count: usize) -> String {
    if count == 1 {
        "Ein Bild ist zu groß und wurde übersprungen. Wähle ein kleineres Bild aus.".to_owned()
    } else {
        format!("{count} Bilder sind zu groß und wurden übersprungen. Wähle kleinere Bilder aus.")
    }
}

/// Notice when more images were chosen than fit into a collage.
pub(crate) fn too_many_images(max: usize) -> String {
    format!("Es werden nur die ersten {max} Bilder verwendet.")
}

/// The message for a failed export: names the cause only when the user can act on it.
pub(crate) fn export_error(error: &collage_core::CoreError) -> &'static str {
    use collage_core::CoreError;
    match error {
        CoreError::MissingSource(_)
        | CoreError::ImageDecode { .. }
        | CoreError::ImageTooLarge { .. }
        | CoreError::InvalidImageSize { .. } => EXPORT_SOURCE_UNREADABLE,
        _ => GENERIC_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place_packages::Failed;
    use collage_core::{CoreError, ImageId};

    #[test]
    fn place_size_text_uses_megabytes() {
        for (bytes, text) in [
            (0, "unter 0,1 MB"),
            (99_999, "unter 0,1 MB"),
            (100_000, "0,1 MB"),
            (3_100_000, "3,1 MB"),
            (4_000_000, "4 MB"),
            (9_949_999, "9,9 MB"),
            (9_950_000, "10 MB"),
            (24_000_000, "24 MB"),
            (68_400_000, "68 MB"),
        ] {
            assert_eq!(place_size(bytes), text, "{bytes}");
        }
        assert!(place_size(usize::MAX).ends_with(" MB"));
        assert_eq!(
            place_update_all(1, 4_000_000),
            "Alle aktualisieren (1 Land, 4 MB)"
        );
        assert_eq!(
            place_update_all(3, 4_000_000),
            "Alle aktualisieren (3 Länder, 4 MB)"
        );
    }

    #[test]
    fn place_area_detail_names_the_state_of_an_area() {
        assert_eq!(
            place_area_detail(0, 57, Some(7_000_000), None),
            "Nicht geladen · 0 von 57 Ländern · fehlend 7 MB"
        );
        assert_eq!(
            place_area_detail(1, 18, Some(400_000), None),
            "Teilweise installiert · 1 von 18 Ländern · fehlend 0,4 MB"
        );
        assert_eq!(
            place_area_detail(18, 18, None, None),
            "Installiert · 18 von 18 Ländern"
        );
        assert_eq!(
            place_area_detail(1, 1, None, Some(400_000)),
            "Installiert · 1 von 1 Land · Updates 0,4 MB"
        );
    }

    #[test]
    fn place_report_names_failed_countries() {
        let report = |loaded, names: &[&str], stop| {
            let failed: Vec<_> = names
                .iter()
                .map(|name| Failed {
                    code: String::new(),
                    name: (*name).to_owned(),
                })
                .collect();
            place_report(&Report {
                requested: 48,
                loaded,
                updated: 0,
                failed,
                stop,
            })
        };
        assert_eq!(report(48, &[], None), "Ortsdaten installiert: 48 Länder.");
        assert_eq!(
            report(47, &["Italien"], None),
            "Ortsdaten: 47 von 48 geladen, Italien fehlgeschlagen."
        );
        assert_eq!(
            report(45, &["Italien", "Malta", "Polen"], None),
            "Ortsdaten: 45 von 48 geladen, Italien, Malta und Polen fehlgeschlagen."
        );
        assert_eq!(
            report(44, &["A", "B", "C", "D"], None),
            "Ortsdaten: 44 von 48 geladen, A, B, C und 1 weiteres fehlgeschlagen."
        );
        assert_eq!(
            report(40, &["A", "B", "C", "D", "E", "F", "G", "H"], None),
            "Ortsdaten: 40 von 48 geladen, A, B, C und 5 weitere fehlgeschlagen."
        );
        assert_eq!(
            report(12, &[], Some(Stop::Cancelled)),
            "Ortsdaten: 12 von 48 geladen. Der Download wurde abgebrochen."
        );
        for (stop, sentence) in [
            (Stop::ConnectionLost, PLACES_CONNECTION_LOST),
            (Stop::RateLimited, PLACES_RATE_LIMITED),
            (Stop::Storage, PLACES_NO_SPACE),
        ] {
            assert_eq!(
                report(1, &["Malta"], Some(stop)),
                format!("Ortsdaten: 1 von 48 geladen, Malta fehlgeschlagen. {sentence}")
            );
        }
    }

    #[test]
    fn place_report_says_whether_data_was_installed_or_updated() {
        let report = |requested, loaded, updated, stop| {
            place_report(&Report {
                requested,
                loaded,
                updated,
                failed: Vec::new(),
                stop,
            })
        };
        for (loaded, updated, text) in [
            (1, 0, "Ortsdaten installiert: 1 Land."),
            (16, 0, "Ortsdaten installiert: 16 Länder."),
            (1, 1, "Ortsdaten aktualisiert: 1 Land."),
            (3, 3, "Ortsdaten aktualisiert: 3 Länder."),
            (
                4,
                1,
                "Ortsdaten installiert: 3 Länder, aktualisiert: 1 Land.",
            ),
            (
                3,
                2,
                "Ortsdaten installiert: 1 Land, aktualisiert: 2 Länder.",
            ),
        ] {
            assert_eq!(report(loaded, loaded, updated, None), text);
        }
        // An incomplete job only says how far it got, also with updates in it.
        assert_eq!(report(4, 2, 1, None), "Ortsdaten: 2 von 4 geladen.");
        assert_eq!(
            report(4, 2, 2, Some(Stop::Cancelled)),
            "Ortsdaten: 2 von 4 geladen. Der Download wurde abgebrochen."
        );
    }

    #[test]
    fn place_progress_amounts_keep_the_precision_of_the_total() {
        for (loaded, total, amount) in [
            (0, 8, "unter 0,1 MB"),
            (99_999, 300_000, "0 von 0,3 MB"),
            (8_990_000, 24_000_000, "8 von 24 MB"),
            (3_090_000, 3_100_000, "3 von 3,1 MB"),
            (24_600_000, 24_600_000, "25 von 25 MB"),
        ] {
            assert_eq!(
                place_progress("X", 0, 2, loaded, total),
                format!("X: 0 von 2 Ländern, {amount}")
            );
        }
    }

    #[test]
    fn unreadable_sources_get_a_specific_export_message() {
        assert_eq!(
            export_error(&CoreError::MissingSource(ImageId(0))),
            EXPORT_SOURCE_UNREADABLE
        );
        assert_eq!(export_error(&CoreError::Encode("x".into())), GENERIC_ERROR);
    }

    #[test]
    fn failure_texts_say_what_happened_and_what_to_do() {
        let texts = [
            NO_IMAGES_LOADED.to_owned(),
            RESTARTED.to_owned(),
            GENERIC_ERROR.to_owned(),
            EXPORT_SOURCE_UNREADABLE.to_owned(),
            SAVE_FAILED.to_owned(),
            SETTINGS_SAVE_FAILED.to_owned(),
            STORE_DELETE_FAILED.to_owned(),
            PICK_FAILED.to_owned(),
            SHARE_FAILED.to_owned(),
            SHARE_UNAVAILABLE.to_owned(),
            images_skipped(1),
            images_skipped(3),
            images_too_large(1),
            images_too_large(2),
        ];
        for text in &texts {
            let sentences = text.matches(". ").count() + usize::from(text.ends_with('.'));
            assert!(sentences >= 2, "needs two sentences: {text}");
            for marker in ["Error", "error", "panic", "JNI", "Exception", "{"] {
                assert!(!text.contains(marker), "technical marker in: {text}");
            }
        }
    }

    fn date(year: i32, month: u8, day: u8) -> Date {
        Date::new(year, month, day).expect("valid test date")
    }

    #[test]
    fn landscape_title_and_separate_criterion_names() {
        assert_eq!(
            suggestion_title(&SuggestionTitle::Landscapes {
                year: 2026,
                month: 7
            }),
            "Landschaften · Juli 2026"
        );
        assert_eq!(criterion_name(Criterion::GroupPhotos), "Gruppenfotos");
    }

    #[test]
    fn selfie_titles_name_the_month_span_with_short_months() {
        let t = |first, last| suggestion_title(&SuggestionTitle::Selfies { first, last });
        assert_eq!(
            t(date(2026, 7, 2), date(2026, 7, 28)),
            "Selfies · Juli 2026"
        );
        assert_eq!(
            t(date(2026, 3, 30), date(2026, 9, 1)),
            "Selfies · März – Sept. 2026"
        );
        assert_eq!(
            t(date(2025, 4, 2), date(2026, 12, 5)),
            "Selfies · Apr. 2025 – Dez. 2026"
        );
    }

    #[test]
    fn criterion_list_titles_do_not_repeat_the_criterion_name() {
        let first = date(2025, 4, 2);
        for (title, expected) in [
            (
                SuggestionTitle::Selfies {
                    first,
                    last: date(2026, 12, 5),
                },
                "Apr. 2025 – Dez. 2026",
            ),
            (SuggestionTitle::Selfies { first, last: first }, "Apr. 2025"),
            (
                SuggestionTitle::GroupPhotos {
                    year: 2026,
                    month: 7,
                },
                "Juli 2026",
            ),
            (
                SuggestionTitle::Landscapes {
                    year: 2026,
                    month: 7,
                },
                "Juli 2026",
            ),
            (
                SuggestionTitle::YearReview { year: 2025 },
                "Jahresrückblick 2025",
            ),
        ] {
            assert_eq!(criterion_card_title(&title), expected);
        }
    }

    #[test]
    fn title_texts_match_the_spec_examples() {
        let t = |title: SuggestionTitle| suggestion_title(&title);
        assert_eq!(
            t(SuggestionTitle::Day(date(2026, 12, 12))),
            "Samstag, 12. Dezember 2026"
        );
        assert_eq!(
            t(SuggestionTitle::Range {
                first: date(2026, 7, 12),
                last: date(2026, 7, 19)
            }),
            "12.–19. Juli 2026"
        );
        assert_eq!(
            t(SuggestionTitle::Range {
                first: date(2026, 6, 28),
                last: date(2026, 7, 3)
            }),
            "28. Juni – 3. Juli 2026"
        );
        assert_eq!(
            t(SuggestionTitle::YearsAgo {
                years: 2,
                day: date(2024, 12, 17)
            }),
            "Heute vor 2 Jahren"
        );
        assert_eq!(
            t(SuggestionTitle::YearsAgo {
                years: 1,
                day: date(2025, 12, 17)
            }),
            "Heute vor 1 Jahr"
        );
        assert_eq!(
            t(SuggestionTitle::Trip {
                days: 5,
                first: date(2026, 7, 10)
            }),
            "Reise · 5 Tage · Juli 2026"
        );
        assert_eq!(
            t(SuggestionTitle::Revisits { visits: 4 }),
            "Immer wieder hier · 4 Besuche"
        );
        assert_eq!(
            t(SuggestionTitle::Weekend {
                saturday: date(2026, 12, 5)
            }),
            "Wochenende 5.–6. Dezember"
        );
        assert_eq!(
            t(SuggestionTitle::Month {
                year: 2026,
                month: 11
            }),
            "November 2026"
        );
        assert_eq!(
            t(SuggestionTitle::Season {
                season: Season::Summer,
                year: 2026
            }),
            "Sommer 2026"
        );
        assert_eq!(
            t(SuggestionTitle::Season {
                season: Season::Winter,
                year: 2026
            }),
            "Winter 2025/26"
        );
        assert_eq!(
            t(SuggestionTitle::YearReview { year: 2026 }),
            "Jahresrückblick 2026"
        );
        assert_eq!(
            t(SuggestionTitle::Holiday {
                holiday: Holiday::Christmas,
                year: 2025
            }),
            "Weihnachten 2025"
        );
        let summit = |first, last| SuggestionTitle::Mountains {
            altitude_m: 2350,
            first,
            last,
        };
        let outing = summit(date(2026, 7, 3), date(2026, 7, 5));
        assert_eq!(criterion_card_title(&outing), "3.–5. Juli 2026 · 2350 m");
        assert_eq!(t(outing), "In den Bergen · 2350 m");
        assert_eq!(
            criterion_card_title(&summit(date(2026, 7, 1), date(2026, 7, 31))),
            "Juli 2026 · 2350 m"
        );
        let motif = |first, last| SuggestionTitle::Motif {
            criterion: Criterion::Mountains,
            first,
            last,
        };
        assert_eq!(
            t(motif(date(2026, 7, 3), date(2026, 7, 5))),
            "In den Bergen · 3.–5. Juli 2026"
        );
        assert_eq!(
            t(motif(date(2024, 2, 1), date(2024, 2, 29))),
            "In den Bergen · Februar 2024"
        );
        assert_eq!(
            criterion_card_title(&motif(date(2026, 7, 1), date(2026, 7, 31))),
            "Juli 2026"
        );
        assert_eq!(
            criterion_card_title(&motif(date(2026, 7, 1), date(2026, 7, 1))),
            "1. Juli 2026"
        );
        let evening = SuggestionTitle::Motif {
            criterion: Criterion::GoldenHour,
            first: date(2026, 7, 1),
            last: date(2026, 7, 31),
        };
        assert_eq!(criterion_card_title(&evening), "Juli 2026");
        assert_eq!(t(evening), "Abendstimmung · Juli 2026");
        assert_eq!(t(SuggestionTitle::Favorites), "Deine Favoriten");
        assert_eq!(
            t(SuggestionTitle::Album {
                name: "WhatsApp Images".into()
            }),
            "WhatsApp Images"
        );
        assert_eq!(t(SuggestionTitle::HueTheme { bin: 8 }), "Blautöne");
        assert_eq!(t(SuggestionTitle::BlackWhite), "Schwarzweiss");
        assert_eq!(
            t(SuggestionTitle::Orientation {
                portrait: true,
                first: date(2026, 7, 12),
                last: date(2026, 7, 12)
            }),
            "Hochformat · 12. Juli"
        );
        assert_eq!(
            t(SuggestionTitle::GroupPhotos {
                year: 2026,
                month: 7
            }),
            "Gruppenfotos · Juli 2026"
        );
    }

    #[test]
    fn title_texts_survive_out_of_range_data() {
        assert_eq!(
            suggestion_title(&SuggestionTitle::HueTheme { bin: 200 }),
            "Farbtöne"
        );
        assert_eq!(
            suggestion_title(&SuggestionTitle::Month {
                year: 2026,
                month: 0
            }),
            " 2026"
        );
    }

    #[test]
    fn suggestion_count_text() {
        assert_eq!(suggestion_count(1), "1 Vorschlag");
        assert_eq!(suggestion_count(0), "0 Vorschläge");
        assert_eq!(suggestion_count(4), "4 Vorschläge");
    }

    #[test]
    fn photo_count_text() {
        assert_eq!(photo_count(1), "1 Bild");
        assert_eq!(photo_count(9), "9 Bilder");
    }

    #[test]
    fn criterion_names_cover_all_twenty_four() {
        let names: std::collections::BTreeSet<&str> =
            Criterion::ALL.iter().map(|&c| criterion_name(c)).collect();
        assert_eq!(names.len(), 24);
        assert!(names.contains("Gruppenfotos"));
        assert!(names.contains("Landschaften"));
        assert!(names.iter().all(|n| !n.is_empty()));
    }

    #[test]
    fn weekend_title_across_a_month_boundary() {
        assert_eq!(
            suggestion_title(&SuggestionTitle::Weekend {
                saturday: date(2026, 10, 31)
            }),
            "Wochenende 31. Oktober – 1. November"
        );
    }
}
