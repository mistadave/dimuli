//! The place data screen: what is on the device, the running action and the hint for the user.

use super::{AppState, Screen};
use crate::place_packages::{Action, Area, Inventory, Outcome, rows};
use crate::texts;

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

    /// The action of a row button, or `None` if the row no longer offers it.
    pub(crate) fn place_pack_action(&self, key: &str, remove: bool) -> Option<Action> {
        let packs = &self.place_packs;
        let area = Area::from_key(key)?;
        let row = rows(&packs.inventory)
            .into_iter()
            .find(|row| row.area == area)?;
        let Area::Country(code) = area;
        if remove {
            row.can_remove.then(|| Action::Remove(vec![code]))
        } else {
            (row.can_load && packs.online).then(|| Action::Install(vec![code]))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;

    use collage_core::suggest::GeoPoint;

    use super::super::BackOutcome;
    use super::*;
    use crate::place_packages::tests::{Root, pack_line, paris};
    use crate::place_packages::{self, Row, directory_fetch};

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

    fn listed(state: &AppState) -> Vec<Row> {
        rows(&state.place_packs.inventory)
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

        let key = listed(&state)
            .first()
            .map(|row| row.area.key())
            .expect("a row for France");
        let action = state.place_pack_action(&key, false).expect("loadable");
        assert_eq!(action, Action::Install(vec!["FR".into()]));
        assert_eq!(act(&mut state, &root, &server, action), None);

        let row = listed(&state).into_iter().next().expect("France");
        assert_eq!(row.area, Area::Country("FR".into()));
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
        assert!(state.place_pack_action("country:FR", false).is_some());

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
        assert_eq!(state.place_pack_action("country:IT", false), None);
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
        assert_eq!(state.place_pack_action("country:IT", false), None);
        assert!(state.place_pack_action("country:IT", true).is_some());
        let load = state.place_pack_action("country:FR", false).expect("FR");
        act(&mut state, &root, &server, load);
        assert!(listed(&state).iter().any(|row| {
            row.area.key() == "country:FR" && row.detail.starts_with(texts::PLACES_INSTALLED)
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
        assert_eq!(state.place_pack_action("country:IT", false), None);
        let remove = state.place_pack_action("country:FR", true).expect("FR");
        act(&mut state, &root, &server, remove);
        assert_eq!(state.place_packs.notice, texts::PLACES_OFFLINE);
        assert!(listed(&state).iter().all(|row| !row.can_remove));
        Ok(())
    }
}
