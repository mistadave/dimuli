//! The place data screen: what is on the device, the running action, the open question and the
//! hint for the user.

use std::collections::BTreeSet;

use super::{AppState, Screen};
use crate::place_packages::{Action, Area, Inventory, Outcome};
use crate::texts;

/// A download of this size or more is confirmed first.
const CONFIRM_DOWNLOAD_BYTES: usize = 10_000_000;

/// What a button of a row asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PackRequest {
    Load,
    Update,
    Remove,
}

#[derive(Clone)]
enum Target {
    Area(Area, PackRequest),
    AllUpdates,
}

/// A confirmation the user has not answered yet.
pub(crate) struct Question {
    /// Asks about deleting instead of loading.
    pub(crate) removes: bool,
    pub(crate) text: String,
    target: Target,
}

#[derive(Default)]
pub(crate) struct PlacePacks {
    pub(crate) inventory: Inventory,
    /// Only one action at a time, also across leaving and reopening the screen.
    pub(crate) running: Option<Action>,
    /// Whether packs can be downloaded at all.
    pub(crate) online: bool,
    pub(crate) notice: String,
    /// The last refresh of the list failed, so it can be tried again.
    pub(crate) retry: bool,
    /// Open continents, kept while the app runs.
    pub(crate) expanded: BTreeSet<&'static str>,
    pub(crate) question: Option<Question>,
}

impl AppState {
    /// Opens the place data screen. Only from the settings while nothing is busy; `false`
    /// (nothing changed) otherwise.
    pub(crate) fn open_place_packs(&mut self) -> bool {
        if self.busy.is_some() || self.screen != Screen::Settings {
            return false;
        }
        self.screen = Screen::PlacePacks;
        let packs = &mut self.place_packs;
        packs.question = None;
        if packs.running.is_none() {
            // Assumed until the platform turns out to have no download.
            packs.online = true;
            packs.retry = false;
            packs.notice.clear();
        }
        true
    }

    /// Claims the only action slot; `false` while another action runs.
    pub(crate) fn begin_place_action(&mut self, action: Action) -> bool {
        let packs = &mut self.place_packs;
        if packs.running.is_some() {
            return false;
        }
        packs.retry = false;
        packs.notice.clear();
        if action != Action::Read {
            packs.notice.push_str(texts::PLACES_BUSY);
        }
        packs.running = Some(action);
        true
    }

    /// The claimed action cannot download or has nowhere to store: nothing is offered for
    /// loading any more.
    pub(crate) fn place_packs_unavailable(&mut self, notice: &str) {
        let packs = &mut self.place_packs;
        packs.running = None;
        packs.online = false;
        packs.notice = notice.to_owned();
    }

    /// The worker of the claimed action did not start.
    pub(crate) fn place_action_not_started(&mut self) {
        self.place_packs.running = None;
        self.place_packs.notice = texts::PLACES_NOT_OPENED.to_owned();
    }

    /// Takes over what an action left behind and returns the action that follows it.
    pub(crate) fn finish_place_action(&mut self, outcome: Outcome) -> Option<Action> {
        let Outcome {
            result,
            inventory,
            changed,
        } = outcome;
        let packs = &mut self.place_packs;
        let action = packs.running.take();
        let mut failed = false;
        if let Err(error) = result {
            log::error!("cannot manage place packs: {error}");
            failed = true;
        }
        match inventory {
            Ok(inventory) => packs.inventory = inventory,
            Err(error) => {
                log::error!("cannot read the place packs: {error}");
                failed = true;
            }
        }
        packs.retry = failed && action == Some(Action::Refresh);
        let notice = if packs.retry && packs.inventory.has_list() {
            texts::PLACES_REFRESH_FAILED
        } else if packs.retry {
            texts::PLACES_LIST_FAILED
        } else if failed {
            texts::PLACES_FAILED
        } else if !packs.online {
            texts::PLACES_OFFLINE
        } else if packs.inventory.offers_nothing() {
            texts::PLACES_NONE_AVAILABLE
        } else {
            ""
        };
        packs.notice = notice.to_owned();
        let next = (action == Some(Action::Read) && packs.online).then_some(Action::Refresh);
        if changed {
            self.place_packs_changed();
        }
        next
    }

    /// Opens or closes the continent of a row.
    pub(crate) fn toggle_place_group(&mut self, key: &str) {
        if let Some(Area::Continent(id)) = Area::from_key(key) {
            let expanded = &mut self.place_packs.expanded;
            if !expanded.remove(id) {
                expanded.insert(id);
            }
        }
    }

    /// The action of a row button. `None` if the row does not offer it, or if it needs a
    /// confirmation first, which is then open.
    pub(crate) fn place_pack_action(&mut self, key: &str, request: PackRequest) -> Option<Action> {
        self.place_request(Target::Area(Area::from_key(key)?, request), false)
    }

    /// The action of the button above the list; see [`AppState::place_pack_action`].
    pub(crate) fn place_update_all(&mut self) -> Option<Action> {
        self.place_request(Target::AllUpdates, false)
    }

    /// The action of the open question, taken from what is there now. Answers only once.
    pub(crate) fn confirm_place_question(&mut self) -> Option<Action> {
        let question = self.place_packs.question.take()?;
        self.place_request(question.target, true)
    }

    pub(crate) fn cancel_place_question(&mut self) {
        self.place_packs.question = None;
    }

    fn place_request(&mut self, target: Target, confirmed: bool) -> Option<Action> {
        let on_screen = self.screen == Screen::PlacePacks;
        let packs = &mut self.place_packs;
        if !on_screen || packs.running.is_some() {
            return None;
        }
        let (area, request) = target.parts();
        // Single countries are updated; groups only all at once.
        let group_update = matches!(target, Target::Area(Area::World | Area::Continent(_), _))
            && request == PackRequest::Update;
        if group_update || (request != PackRequest::Remove && !packs.online) {
            return None;
        }
        let (codes, bytes) = selection(&packs.inventory, &area, request);
        if codes.is_empty() {
            return None;
        }
        if !confirmed && needs_confirmation(&area, request, bytes) {
            packs.question = Some(question(&packs.inventory, target, codes.len(), bytes));
            return None;
        }
        Some(if request == PackRequest::Remove {
            Action::Remove(codes)
        } else {
            Action::Install(codes)
        })
    }
}

impl Target {
    fn parts(&self) -> (Area, PackRequest) {
        match self {
            Target::Area(area, request) => (area.clone(), *request),
            Target::AllUpdates => (Area::World, PackRequest::Update),
        }
    }
}

/// The countries of `area` that `request` applies to, and the size of their data in bytes.
fn selection(inventory: &Inventory, area: &Area, request: PackRequest) -> (Vec<String>, usize) {
    let all = inventory.codes_in(area);
    let (codes, amount) = match request {
        PackRequest::Load => (
            inventory.missing_codes(&all),
            inventory.missing_amount(&all),
        ),
        PackRequest::Update => (inventory.update_codes(&all), inventory.update_amount(&all)),
        PackRequest::Remove => (
            inventory.present_codes(&all),
            inventory.installed_amount(&all),
        ),
    };
    (codes, amount.bytes)
}

/// Deleting more than one country and large downloads are confirmed first.
fn needs_confirmation(area: &Area, request: PackRequest, bytes: usize) -> bool {
    if request == PackRequest::Remove {
        !matches!(area, Area::Country(_))
    } else {
        bytes >= CONFIRM_DOWNLOAD_BYTES
    }
}

fn question(inventory: &Inventory, target: Target, countries: usize, bytes: usize) -> Question {
    let (area, request) = target.parts();
    let name = match target {
        Target::Area(..) => inventory.area_name(&area),
        Target::AllUpdates => texts::PLACES_ALL_UPDATES.to_owned(),
    };
    Question {
        removes: request == PackRequest::Remove,
        text: texts::place_question(&name, countries, bytes),
        target,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;

    use collage_core::suggest::GeoPoint;

    use super::super::BackOutcome;
    use super::*;
    use crate::place_packages::tests::{Root, pack_line, paris, row};
    use crate::place_packages::{self, Row, directory_fetch, rows};

    fn opened() -> AppState {
        let mut state = AppState::new();
        assert!(state.open_settings());
        assert!(state.open_place_packs());
        state
    }

    /// Does what the controller and its worker do for `action`; returns the follow-up.
    fn act(state: &mut AppState, root: &Root, server: &Root, action: Action) -> Option<Action> {
        assert!(state.begin_place_action(action.clone()));
        let fetch = directory_fetch(server.0.clone());
        let outcome = place_packages::run(&root.0, place_packages::ROOT, &action, Some(&fetch));
        state.finish_place_action(outcome)
    }

    /// The actions of opening the screen.
    fn load_list(state: &mut AppState, root: &Root, server: &Root) {
        let next = act(state, root, server, Action::Read);
        assert_eq!(next, Some(Action::Refresh));
        assert_eq!(act(state, root, server, Action::Refresh), None);
    }

    /// The country rows of the list: the installed ones, then those of Europe.
    fn listed(state: &AppState) -> Vec<Row> {
        let inventory = &state.place_packs.inventory;
        let mut all = rows(inventory);
        inventory.unfold(&mut all, &BTreeSet::from(["EU"]));
        let mut seen = BTreeSet::new();
        all.into_iter()
            .filter(|row| matches!(row.area, Some(Area::Country(_))))
            .filter(|row| seen.insert(row.name.clone()))
            .collect()
    }

    fn key(row: &Row) -> String {
        row.area.as_ref().map(Area::key).unwrap_or_default()
    }

    fn server(name: &str, lines: &[String]) -> io::Result<Root> {
        let server = Root::new(name, lines)?;
        fs::write(server.0.join(format!("FR-{}.dat", "a".repeat(64))), paris())?;
        Ok(server)
    }

    /// A device without a stored catalogue.
    fn device(name: &str) -> io::Result<Root> {
        let root = Root::new(name, &[])?;
        fs::remove_file(root.0.join("catalog.tsv"))?;
        Ok(root)
    }

    #[test]
    fn place_pack_path_from_settings_to_installed_country() -> io::Result<()> {
        let server = server("path-server", &[pack_line("FR", 'a')])?;
        let root = device("path-device")?;
        let mut state = opened();
        load_list(&mut state, &root, &server);

        let key = listed(&state).first().map(key).expect("a row for France");
        let action = state
            .place_pack_action(&key, PackRequest::Load)
            .expect("loadable");
        assert_eq!(action, Action::Install(vec!["FR".into()]));
        assert_eq!(act(&mut state, &root, &server, action), None);

        let row = listed(&state).into_iter().next().expect("France");
        assert_eq!(row.area, Some(Area::Country("FR".into())));
        assert!(row.detail.starts_with(texts::PLACES_INSTALLED));
        assert!(row.can_remove && !row.can_load);
        assert_eq!(state.place_packs.notice, "");
        state
            .place_packs
            .inventory
            .installed()
            .next()
            .expect("installed pack")
            .read_directory(&root.0)?;
        let mut lookup = crate::place_data::Lookup::new(None, Some(&root.0));
        let paris = GeoPoint {
            lat: 48.856,
            lon: 2.352,
        };
        assert_eq!(lookup.name_at(paris).as_deref(), Some("Paris"));
        Ok(())
    }

    #[test]
    fn place_packs_open_only_from_the_settings() {
        let mut state = AppState::new();
        assert!(!state.open_place_packs());
        assert_eq!(state.screen, Screen::Start);
    }

    #[test]
    fn place_packs_back_returns_to_settings() {
        let mut state = opened();
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Settings);
    }

    #[test]
    fn place_packs_reopen_does_not_start_a_second_action() {
        let mut state = opened();
        let install = Action::Install(vec!["FR".into()]);
        assert!(state.begin_place_action(install.clone()));
        state.request_back();
        assert!(state.open_place_packs());
        assert_eq!(state.place_packs.notice, texts::PLACES_BUSY);
        assert!(!state.begin_place_action(Action::Read));
        assert_eq!(state.place_packs.running, Some(install));
    }

    #[test]
    fn place_packs_failed_refresh_keeps_the_stored_list() -> io::Result<()> {
        let server = server("stored-server", &[pack_line("FR", 'a')])?;
        let root = device("stored-device")?;
        let mut state = opened();
        load_list(&mut state, &root, &server);
        let before = listed(&state);

        fs::remove_file(server.0.join("catalog.tsv"))?;
        load_list(&mut state, &root, &server);
        assert_eq!(listed(&state), before);
        assert_eq!(state.place_packs.notice, texts::PLACES_REFRESH_FAILED);
        assert!(state.place_packs.retry);
        assert!(
            state
                .place_pack_action("country:FR", PackRequest::Load)
                .is_some()
        );

        let empty = device("stored-new-device")?;
        load_list(&mut state, &empty, &server);
        assert_eq!(state.place_packs.notice, texts::PLACES_LIST_FAILED);
        assert!(state.place_packs.retry);
        Ok(())
    }

    #[test]
    fn place_packs_empty_catalogue_offers_nothing_to_load() -> io::Result<()> {
        let full = server("empty-full", &[pack_line("FR", 'a'), pack_line("IT", 'a')])?;
        let root = device("empty-device")?;
        let mut state = opened();
        load_list(&mut state, &root, &full);
        let install = Action::Install(vec!["FR".into()]);
        act(&mut state, &root, &full, install);

        let empty = server("empty-server", &[])?;
        load_list(&mut state, &root, &empty);
        let rows = listed(&state);
        assert_eq!(rows.len(), 1);
        assert!(rows.iter().all(|row| !row.can_load && row.can_remove));
        assert_eq!(state.place_packs.notice, texts::PLACES_NONE_AVAILABLE);
        assert_eq!(
            state.place_pack_action("country:IT", PackRequest::Load),
            None
        );
        Ok(())
    }

    #[test]
    fn place_packs_broken_country_can_be_loaded_or_removed() -> io::Result<()> {
        let server = server(
            "broken-server",
            &[pack_line("FR", 'a'), pack_line("AT", 'a')],
        )?;
        let root = device("broken-device")?;
        fs::write(root.0.join("FR.current"), b"broken")?;
        fs::write(root.0.join("IT.current"), b"broken")?;
        let mut state = opened();
        load_list(&mut state, &root, &server);

        let seen: Vec<_> = listed(&state)
            .into_iter()
            .map(|row| (row.name, row.can_load, row.can_remove))
            .collect();
        assert_eq!(
            seen,
            [
                ("FR".to_owned(), true, true),
                ("IT".to_owned(), false, true),
                ("AT".to_owned(), true, false),
            ]
        );
        assert!(
            listed(&state)
                .iter()
                .take(2)
                .all(|row| row.detail.starts_with(texts::PLACES_BROKEN))
        );
        assert_eq!(
            state.place_pack_action("country:IT", PackRequest::Load),
            None
        );
        assert!(
            state
                .place_pack_action("country:IT", PackRequest::Remove)
                .is_some()
        );
        let load = state
            .place_pack_action("country:FR", PackRequest::Load)
            .expect("FR");
        act(&mut state, &root, &server, load);
        assert!(listed(&state).iter().any(|row| {
            key(row) == "country:FR" && row.detail.starts_with(texts::PLACES_INSTALLED)
        }));
        Ok(())
    }

    #[test]
    fn place_packs_without_a_download_still_allow_deleting() -> io::Result<()> {
        let server = server(
            "offline-server",
            &[pack_line("FR", 'a'), pack_line("IT", 'a')],
        )?;
        let root = device("offline-device")?;
        let mut state = opened();
        load_list(&mut state, &root, &server);
        act(
            &mut state,
            &root,
            &server,
            Action::Install(vec!["FR".into()]),
        );

        assert!(state.begin_place_action(Action::Refresh));
        state.place_packs_unavailable(texts::PLACES_OFFLINE);
        assert_eq!(
            state.place_pack_action("country:IT", PackRequest::Load),
            None
        );
        let remove = state
            .place_pack_action("country:FR", PackRequest::Remove)
            .expect("FR");
        act(&mut state, &root, &server, remove);
        assert_eq!(state.place_packs.notice, texts::PLACES_OFFLINE);
        assert!(listed(&state).iter().all(|row| !row.can_remove));
        Ok(())
    }

    /// A catalogue line of 23 bytes of data, or of `bytes` to reach the confirmation size.
    fn sized_line(code: &str, group: &str, hash: char, bytes: usize) -> String {
        row(code, group, code, hash).replace("\t8\t", &format!("\t{bytes}\t"))
    }

    /// The screen with a list from `lines` and the countries of `installed` on the device.
    fn with_list(
        name: &str,
        lines: &[String],
        installed: &[&str],
    ) -> io::Result<(AppState, Root, Root)> {
        let server = server(&format!("{name}-server"), lines)?;
        for line in lines {
            let fields: Vec<_> = line.split('\t').collect();
            if let [code, _, _, "23", hash, ..] = fields.as_slice() {
                fs::write(server.0.join(format!("{code}-{hash}.dat")), paris())?;
            }
        }
        let root = device(&format!("{name}-device"))?;
        let mut state = opened();
        load_list(&mut state, &root, &server);
        if !installed.is_empty() {
            let codes = installed.iter().map(|code| (*code).to_owned()).collect();
            act(&mut state, &root, &server, Action::Install(codes));
        }
        Ok((state, root, server))
    }

    /// Replaces the list on the server and fetches it.
    fn publish(
        state: &mut AppState,
        root: &Root,
        server: &Root,
        lines: &[String],
    ) -> io::Result<()> {
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        fs::write(server.0.join("catalog.tsv"), format!("DPC1\n{text}"))?;
        load_list(state, root, server);
        Ok(())
    }

    fn install(codes: &[&str]) -> Option<Action> {
        Some(Action::Install(
            codes.iter().map(|code| (*code).to_owned()).collect(),
        ))
    }

    fn remove(codes: &[&str]) -> Option<Action> {
        Some(Action::Remove(
            codes.iter().map(|code| (*code).to_owned()).collect(),
        ))
    }

    #[test]
    fn place_group_load_takes_only_missing_countries() -> io::Result<()> {
        let old = [
            pack_line("AT", 'a'),
            pack_line("FR", 'a'),
            sized_line("JP", "AS", 'a', 23),
        ];
        let (mut state, root, server) = with_list("group-load", &old, &["FR"])?;
        let new = [
            pack_line("AT", 'a'),
            pack_line("FR", 'b'),
            sized_line("JP", "AS", 'a', 23),
        ];
        publish(&mut state, &root, &server, &new)?;

        assert_eq!(
            state.place_pack_action("continent:EU", PackRequest::Load),
            install(&["AT"])
        );
        assert_eq!(
            state.place_pack_action("world", PackRequest::Load),
            install(&["AT", "JP"])
        );
        for key in ["continent:EU", "world"] {
            assert_eq!(state.place_pack_action(key, PackRequest::Update), None);
        }
        assert_eq!(
            state.place_pack_action("continent:AF", PackRequest::Load),
            None
        );
        assert_eq!(
            state.place_pack_action("continent:AS", PackRequest::Remove),
            None
        );
        Ok(())
    }

    #[test]
    fn place_update_all_leaves_missing_countries_alone() -> io::Result<()> {
        let old = [pack_line("AT", 'a'), pack_line("FR", 'a')];
        let (mut state, root, server) = with_list("update-all", &old, &["FR"])?;
        assert_eq!(state.place_update_all(), None);
        publish(
            &mut state,
            &root,
            &server,
            &[pack_line("AT", 'b'), pack_line("FR", 'b')],
        )?;
        assert_eq!(state.place_update_all(), install(&["FR"]));
        assert_eq!(
            state.place_pack_action("country:FR", PackRequest::Update),
            install(&["FR"])
        );
        assert_eq!(
            state.place_pack_action("country:FR", PackRequest::Load),
            None
        );
        assert_eq!(
            state.place_pack_action("country:AT", PackRequest::Update),
            None
        );
        assert!(state.place_packs.question.is_none());
        Ok(())
    }

    #[test]
    fn place_group_deletion_asks_first() -> io::Result<()> {
        let lines = [pack_line("AT", 'a'), pack_line("FR", 'a')];
        let (mut state, _root, _server) = with_list("group-delete", &lines, &["FR"])?;
        assert_eq!(
            state.place_pack_action("country:FR", PackRequest::Remove),
            remove(&["FR"])
        );
        assert!(state.place_packs.question.is_none());
        for (key, name) in [("continent:EU", "Europa"), ("world", "Ganze Welt")] {
            assert_eq!(state.place_pack_action(key, PackRequest::Remove), None);
            let question = state.place_packs.question.as_ref().expect("a question");
            assert!(question.removes);
            assert_eq!(question.text, format!("{name}: 1 Land, unter 0,1 MB"));
            assert_eq!(state.confirm_place_question(), remove(&["FR"]));
        }
        state.place_pack_action("world", PackRequest::Remove);
        state.cancel_place_question();
        assert_eq!(state.confirm_place_question(), None);
        Ok(())
    }

    #[test]
    fn place_download_asks_from_ten_megabytes() -> io::Result<()> {
        let below = [sized_line("FR", "EU", 'a', 9_999_999)];
        let (mut state, root, server) = with_list("size", &below, &[])?;
        assert_eq!(
            state.place_pack_action("country:FR", PackRequest::Load),
            install(&["FR"])
        );
        assert!(state.place_packs.question.is_none());

        publish(
            &mut state,
            &root,
            &server,
            &[sized_line("FR", "EU", 'a', 10_000_000)],
        )?;
        for key in ["country:FR", "continent:EU", "world"] {
            assert_eq!(state.place_pack_action(key, PackRequest::Load), None);
            let question = state.place_packs.question.as_ref().expect("a question");
            assert!(!question.removes);
            assert!(question.text.ends_with(": 1 Land, 10 MB"), "{key}");
            assert_eq!(state.confirm_place_question(), install(&["FR"]));
        }

        // Two updates that are only large together.
        let old = [pack_line("AT", 'a'), pack_line("IT", 'a')];
        let (mut state, root, server) = with_list("size-updates", &old, &["AT", "IT"])?;
        let new = [
            sized_line("AT", "EU", 'b', 5_000_000),
            sized_line("IT", "EU", 'b', 5_000_000),
        ];
        publish(&mut state, &root, &server, &new)?;
        assert_eq!(state.place_update_all(), None);
        let question = state.place_packs.question.as_ref().expect("a question");
        assert_eq!(question.text, "Alle Updates: 2 Länder, 10 MB");
        assert_eq!(state.confirm_place_question(), install(&["AT", "IT"]));
        Ok(())
    }

    #[test]
    fn place_question_answers_only_once() -> io::Result<()> {
        let lines = [pack_line("FR", 'a')];
        let (mut state, _root, _server) = with_list("once", &lines, &["FR"])?;
        assert_eq!(state.confirm_place_question(), None);
        state.place_pack_action("world", PackRequest::Remove);
        assert_eq!(state.confirm_place_question(), remove(&["FR"]));
        assert_eq!(state.confirm_place_question(), None);

        state.place_pack_action("world", PackRequest::Remove);
        assert!(state.begin_place_action(Action::Read));
        assert_eq!(state.confirm_place_question(), None);
        assert_eq!(
            state.place_pack_action("country:FR", PackRequest::Remove),
            None
        );
        Ok(())
    }

    #[test]
    fn place_back_closes_the_question_before_the_screen() -> io::Result<()> {
        let lines = [pack_line("FR", 'a')];
        let (mut state, _root, _server) = with_list("back", &lines, &["FR"])?;
        state.place_pack_action("world", PackRequest::Remove);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert!(state.place_packs.question.is_none());
        assert_eq!(state.screen, Screen::PlacePacks);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Settings);
        Ok(())
    }
}
