//! The place data screen: what is on the device, the running action, the open question and the
//! hint for the user.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::{AppState, Screen};
use crate::place_packages::{Action, Area, Control, Inventory, Outcome, Report};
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
    /// What the last download left open.
    Retry,
}

/// A confirmation the user has not answered yet.
pub(crate) struct Question {
    /// Asks about deleting instead of loading.
    pub(crate) removes: bool,
    pub(crate) text: String,
    target: Target,
}

/// How far the display of a job is; it only ever grows.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Shown {
    countries: usize,
    /// Bytes that arrived.
    loaded: usize,
    /// Bytes the job is through with, including skipped packs.
    done: usize,
}

/// The running download.
pub(crate) struct Job {
    /// The area, the country or the updates.
    label: String,
    /// The countries to load.
    codes: Vec<String>,
    /// Their size according to the catalogue.
    bytes: usize,
    control: Arc<Control>,
    shown: Shown,
}

impl Job {
    pub(crate) fn text(&self) -> String {
        texts::place_progress(
            &self.label,
            self.shown.countries,
            self.codes.len(),
            self.shown.loaded,
            self.bytes,
        )
    }

    /// The part of the bar that is filled, 0 to 1.
    pub(crate) fn fraction(&self) -> f32 {
        (self.shown.done as f64 / self.bytes.max(1) as f64) as f32
    }

    pub(crate) fn cancelling(&self) -> bool {
        self.control.is_cancelled()
    }
}

/// What a finished download says on the screen.
pub(crate) struct Finished {
    pub(crate) text: String,
    label: String,
    codes: Vec<String>,
}

#[derive(Default)]
pub(crate) struct PlacePacks {
    pub(crate) inventory: Inventory,
    /// Only one action at a time, also across leaving and reopening the screen.
    pub(crate) running: Option<Action>,
    /// Watches and cancels the running action.
    control: Arc<Control>,
    /// Set while the running action downloads countries.
    pub(crate) job: Option<Job>,
    /// Stays until the next action or until the screen is opened again.
    pub(crate) report: Option<Finished>,
    /// Names the download that the last request leads to.
    next_label: Option<String>,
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
        packs.report = None;
        if packs.running.is_none() {
            // Assumed until the platform turns out to have no download.
            packs.online = true;
            packs.retry = false;
            packs.notice.clear();
        }
        true
    }

    /// Claims the only action slot and returns what watches and cancels the action; `None` while
    /// another action runs.
    pub(crate) fn begin_place_action(&mut self, action: Action) -> Option<Arc<Control>> {
        let packs = &mut self.place_packs;
        if packs.running.is_some() {
            return None;
        }
        packs.retry = false;
        packs.report = None;
        packs.notice.clear();
        packs.control = Arc::default();
        let label = packs.next_label.take().unwrap_or_default();
        if let Action::Install(codes) = &action {
            let (codes, bytes) = packs.inventory.pending(codes);
            packs.job = (!codes.is_empty()).then(|| Job {
                label,
                codes,
                bytes,
                control: packs.control.clone(),
                shown: Shown::default(),
            });
        }
        // A download shows its progress instead.
        if action != Action::Read && packs.job.is_none() {
            packs.notice.push_str(texts::PLACES_BUSY);
        }
        packs.running = Some(action);
        Some(packs.control.clone())
    }

    /// Asks the running action to stop. Countries that are finished stay.
    pub(crate) fn cancel_place_action(&mut self) {
        self.place_packs.control.cancel();
    }

    /// Takes over how far the running download is; `true` if the display changes.
    pub(crate) fn update_place_progress(&mut self) -> bool {
        let PlacePacks { job, inventory, .. } = &mut self.place_packs;
        let Some(job) = job else {
            return false;
        };
        let now = job.control.snapshot();
        for code in now.finished.iter().skip(job.shown.countries) {
            inventory.mark_installed(code);
        }
        let loaded = now.finished_bytes.saturating_add(now.received);
        let done = loaded.saturating_add(now.skipped_bytes);
        let shown = Shown {
            countries: job.shown.countries.max(now.finished.len()),
            loaded: job.shown.loaded.max(loaded.min(job.bytes)),
            done: job.shown.done.max(done.min(job.bytes)),
        };
        let changed = shown != job.shown;
        job.shown = shown;
        changed
    }

    /// The countries the "try again" button would load; none without a report.
    pub(crate) fn place_retry_codes(&self) -> Vec<String> {
        let packs = &self.place_packs;
        packs
            .report
            .as_ref()
            .map_or_else(Vec::new, |report| packs.inventory.pending(&report.codes).0)
    }

    /// The action of the "try again" button; see [`AppState::place_pack_action`].
    pub(crate) fn place_retry(&mut self) -> Option<Action> {
        self.place_request(Target::Retry, false)
    }

    /// The claimed action cannot download or has nowhere to store: nothing is offered for
    /// loading any more.
    pub(crate) fn place_packs_unavailable(&mut self, notice: &str) {
        let packs = &mut self.place_packs;
        packs.running = None;
        packs.job = None;
        packs.online = false;
        packs.notice = notice.to_owned();
    }

    /// The worker of the claimed action did not start.
    pub(crate) fn place_action_not_started(&mut self) {
        self.place_packs.running = None;
        self.place_packs.job = None;
        self.place_packs.notice = texts::PLACES_NOT_OPENED.to_owned();
    }

    /// Takes over what an action left behind and returns the action that follows it. `control` is
    /// the one [`AppState::begin_place_action`] returned for it.
    pub(crate) fn finish_place_action(
        &mut self,
        control: &Arc<Control>,
        outcome: Outcome,
        report: Option<Report>,
    ) -> Option<Action> {
        let Outcome {
            result,
            inventory,
            changed,
        } = outcome;
        // The worker of an earlier window reports to whoever is there now.
        if !Arc::ptr_eq(control, &self.place_packs.control) {
            return self.place_packs_changed_elsewhere(changed);
        }
        let packs = &mut self.place_packs;
        let action = packs.running.take();
        let job = packs.job.take();
        let report = report.filter(|report| report.requested > 0);
        let mut failed = false;
        if let Err(error) = result {
            log::error!("cannot manage place packs: {error}");
            // A report says more than the general notice.
            failed = report.is_none();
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
        let elsewhere = self.screen != Screen::PlacePacks;
        if let (Some(job), Some(report)) = (job, report) {
            let text = texts::place_report(&report);
            if !elsewhere {
                self.place_packs.report = Some(Finished {
                    text,
                    label: job.label,
                    codes: job.codes,
                });
            } else if report.loaded == report.requested {
                self.show_success(text);
            } else {
                self.show_notice(text);
            }
        } else if elsewhere && failed && matches!(action, Some(Action::Install(_))) {
            self.show_notice(texts::PLACES_FAILED);
        }
        let packs = &self.place_packs;
        let next = (action == Some(Action::Read) && packs.online).then_some(Action::Refresh);
        if changed {
            self.place_packs_changed();
        }
        next
    }

    /// A result of an action this state did not start. Only the fact that the packs changed
    /// counts: a running action reads them after it, and an open idle screen reads them again.
    fn place_packs_changed_elsewhere(&mut self, changed: bool) -> Option<Action> {
        if !changed {
            return None;
        }
        self.place_packs_changed();
        (self.screen == Screen::PlacePacks && self.place_packs.running.is_none())
            .then_some(Action::Read)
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
        let request = target.request();
        if request != PackRequest::Remove && !packs.online {
            return None;
        }
        let inventory = &packs.inventory;
        let (codes, bytes, label, group_removal) = match &target {
            // Single countries are updated; groups only all at once.
            Target::Area(Area::World | Area::Continent(_), PackRequest::Update) => return None,
            Target::Area(area, request) => {
                let (codes, bytes) = selection(inventory, area, *request);
                let group = !matches!(area, Area::Country(_));
                (codes, bytes, inventory.area_name(area), group)
            }
            Target::AllUpdates => {
                let (codes, bytes) = selection(inventory, &Area::World, PackRequest::Update);
                (codes, bytes, texts::PLACES_UPDATES.to_owned(), false)
            }
            Target::Retry => {
                let report = packs.report.as_ref()?;
                let (codes, bytes) = inventory.pending(&report.codes);
                (codes, bytes, report.label.clone(), false)
            }
        };
        if codes.is_empty() {
            return None;
        }
        // Deleting more than one country and large downloads are confirmed first.
        let removes = request == PackRequest::Remove;
        let ask = if removes {
            group_removal
        } else {
            bytes >= CONFIRM_DOWNLOAD_BYTES
        };
        if ask && !confirmed {
            let name = match target {
                Target::AllUpdates => texts::PLACES_ALL_UPDATES,
                _ => &label,
            };
            packs.question = Some(Question {
                removes,
                text: texts::place_question(name, codes.len(), bytes),
                target,
            });
            return None;
        }
        Some(if removes {
            Action::Remove(codes)
        } else {
            packs.next_label = Some(label);
            Action::Install(codes)
        })
    }
}

impl Target {
    fn request(&self) -> PackRequest {
        match self {
            Target::Area(_, request) => *request,
            Target::AllUpdates => PackRequest::Update,
            Target::Retry => PackRequest::Load,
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::time::Instant;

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
        let control = state.begin_place_action(action.clone()).expect("idle");
        let fetch = directory_fetch(server.0.clone());
        let (outcome, report) = place_packages::run_controlled(
            &root.0,
            place_packages::ROOT,
            &action,
            Some(&fetch),
            &control,
        );
        state.finish_place_action(&control, outcome, report)
    }

    /// The actions of opening the screen.
    fn load_list(state: &mut AppState, root: &Root, server: &Root) {
        let next = act(state, root, server, Action::Read);
        assert_eq!(next, Some(Action::Refresh));
        assert_eq!(act(state, root, server, Action::Refresh), None);
    }

    /// The country rows of the list with Europe open.
    fn listed(state: &AppState) -> Vec<Row> {
        let inventory = &state.place_packs.inventory;
        let mut all = rows(inventory);
        inventory.unfold(&mut all, &BTreeSet::from(["EU"]));
        all.into_iter()
            .filter(|row| matches!(row.area, Some(Area::Country(_))))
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
        let mut lookup = crate::place_data::Lookup::new(Some(&root.0));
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
        assert!(state.begin_place_action(install.clone()).is_some());
        state.request_back();
        assert!(state.open_place_packs());
        assert_eq!(state.place_packs.notice, texts::PLACES_BUSY);
        assert!(state.begin_place_action(Action::Read).is_none());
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
                ("AT".to_owned(), true, false),
                ("FR".to_owned(), true, true),
                // Gone from the catalogue, so below no continent.
                ("IT".to_owned(), false, true),
            ]
        );
        let broken: Vec<_> = listed(&state)
            .iter()
            .filter(|row| row.detail.starts_with(texts::PLACES_BROKEN))
            .map(key)
            .collect();
        assert_eq!(broken, ["country:FR", "country:IT"]);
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

        assert!(state.begin_place_action(Action::Refresh).is_some());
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
        assert!(state.begin_place_action(Action::Read).is_some());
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

    /// Starts the download behind `action` and returns its control.
    fn start(state: &mut AppState, action: Option<Action>) -> Arc<Control> {
        state
            .begin_place_action(action.expect("an action"))
            .expect("idle")
    }

    /// Runs a started download against `server`.
    fn download(state: &mut AppState, root: &Root, server: &Root, control: &Arc<Control>) {
        let action = state.place_packs.running.clone().expect("a running action");
        let fetch = directory_fetch(server.0.clone());
        let (outcome, report) = place_packages::run_controlled(
            &root.0,
            place_packages::ROOT,
            &action,
            Some(&fetch),
            control,
        );
        state.finish_place_action(control, outcome, report);
    }

    fn job(state: &AppState) -> &Job {
        state.place_packs.job.as_ref().expect("a job")
    }

    #[test]
    fn place_progress_text_names_area_countries_and_amount() -> io::Result<()> {
        let lines = [
            sized_line("AT", "EU", 'a', 4_000_000),
            sized_line("FR", "EU", 'a', 5_900_000),
        ];
        let (mut state, _root, _server) = with_list("progress-text", &lines, &[])?;
        let action = state.place_pack_action("continent:EU", PackRequest::Load);
        let control = start(&mut state, action);
        assert_eq!(job(&state).text(), "Europa: 0 von 2 Ländern, 0 von 9,9 MB");
        assert_eq!(state.place_packs.notice, "");
        control.start_pack(4_000_000, Instant::now());
        control.finish_pack("AT", 4_000_000);
        control.start_pack(5_900_000, Instant::now());
        assert_eq!(control.progress(1_090_000, Instant::now()), Ok(()));
        assert!(state.update_place_progress());
        assert!(!state.update_place_progress());
        // Rounded down.
        assert_eq!(job(&state).text(), "Europa: 1 von 2 Ländern, 5 von 9,9 MB");
        assert!(listed(&state).iter().any(|row| {
            key(row) == "country:AT" && row.detail.starts_with(texts::PLACES_INSTALLED)
        }));

        let (mut state, _root, _server) = with_list("progress-one", &lines, &[])?;
        let action = state.place_pack_action("country:FR", PackRequest::Load);
        start(&mut state, action);
        assert_eq!(job(&state).text(), "FR: 0 von 1 Land, 0 von 5,9 MB");
        Ok(())
    }

    #[test]
    fn place_progress_never_runs_backwards() -> io::Result<()> {
        let lines = [pack_line("AT", 'a'), pack_line("FR", 'a')];
        let (mut state, _root, _server) = with_list("forwards", &lines, &[])?;
        let action = state.place_pack_action("world", PackRequest::Load);
        let control = start(&mut state, action);
        control.start_pack(23, Instant::now());
        assert_eq!(control.progress(20, Instant::now()), Ok(()));
        state.update_place_progress();
        assert_eq!(job(&state).shown.loaded, 20);

        // The next file starts at zero again.
        control.start_pack(23, Instant::now());
        state.update_place_progress();
        assert_eq!(job(&state).shown.loaded, 20);

        // A skipped pack fills the bar and is no loaded country. What was shown of it stays in the
        // amount, which never runs backwards.
        control.skip_pack(23);
        state.update_place_progress();
        assert!((job(&state).fraction() - 0.5).abs() < 1e-6);
        assert_eq!(job(&state).shown.countries, 0);

        control.finish_pack("FR", 23);
        state.update_place_progress();
        assert!((job(&state).fraction() - 1.0).abs() < 1e-6);
        assert_eq!(job(&state).shown.countries, 1);
        Ok(())
    }

    #[test]
    fn place_download_continues_on_other_screens() -> io::Result<()> {
        let lines = [pack_line("FR", 'a')];
        let (mut state, root, server) = with_list("elsewhere", &lines, &[])?;
        let action = state.place_pack_action("country:FR", PackRequest::Load);
        let control = start(&mut state, action);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.request_back(), BackOutcome::Handled);
        assert_eq!(state.screen, Screen::Start);
        assert!(state.busy.is_none() && !control.is_cancelled());
        assert!(state.open_settings());
        assert!(state.open_place_packs());
        assert!(!job(&state).cancelling());
        download(&mut state, &root, &server, &control);
        assert!(state.place_packs.job.is_none());
        assert_eq!(state.place_packs.inventory.installed().count(), 1);
        Ok(())
    }

    #[test]
    fn place_finished_download_is_announced_elsewhere() -> io::Result<()> {
        // Only France has its file on the server.
        let lines = [pack_line("AT", 'a'), pack_line("FR", 'a')];
        for (name, key, text, succeeds) in [
            (
                "announce",
                "country:FR",
                "Ortsdaten installiert: 1 Land.",
                true,
            ),
            (
                "announce-failed",
                "country:AT",
                "Ortsdaten: 0 von 1 geladen, AT fehlgeschlagen.",
                false,
            ),
        ] {
            let server = server(&format!("{name}-server"), &lines)?;
            let root = device(&format!("{name}-device"))?;
            let mut state = opened();
            load_list(&mut state, &root, &server);
            let action = state.place_pack_action(key, PackRequest::Load);
            let control = start(&mut state, action);
            state.request_back();
            download(&mut state, &root, &server, &control);
            let message = state.message.as_ref().expect("a message");
            assert_eq!(message.text, text);
            assert_eq!(state.success_seq().is_some(), succeeds);
            assert!(state.place_packs.report.is_none());
        }

        let (mut state, root, server) = with_list("announce-here", &lines, &[])?;
        let action = state.place_pack_action("country:FR", PackRequest::Load);
        let control = start(&mut state, action);
        download(&mut state, &root, &server, &control);
        assert!(state.message.is_none());
        let report = state.place_packs.report.as_ref().expect("a report");
        assert_eq!(report.text, "Ortsdaten installiert: 1 Land.");
        assert!(state.place_retry_codes().is_empty());
        assert_eq!(state.place_retry(), None);
        // Opening the screen again drops the report.
        state.request_back();
        assert!(state.open_place_packs());
        assert!(state.place_packs.report.is_none());
        Ok(())
    }

    #[test]
    fn place_retry_loads_only_what_is_missing() -> io::Result<()> {
        let lines = [pack_line("AT", 'a'), pack_line("FR", 'a')];
        // Only France has its file on the server.
        let server = server("retry-server", &lines)?;
        let root = device("retry-device")?;
        let mut state = opened();
        load_list(&mut state, &root, &server);
        let action = state.place_pack_action("continent:EU", PackRequest::Load);
        let control = start(&mut state, action);
        download(&mut state, &root, &server, &control);
        assert_eq!(state.place_packs.notice, "");
        assert_eq!(
            state.place_packs.report.as_ref().map(|r| r.text.as_str()),
            Some("Ortsdaten: 1 von 2 geladen, AT fehlgeschlagen.")
        );
        assert_eq!(state.place_retry_codes(), ["AT"]);

        let action = state.place_retry();
        assert_eq!(action, install(&["AT"]));
        fs::write(server.0.join(format!("AT-{}.dat", "a".repeat(64))), paris())?;
        let control = start(&mut state, action);
        assert!(state.place_packs.report.is_none());
        assert!(job(&state).text().starts_with("Europa: 0 von 1 Land"));
        download(&mut state, &root, &server, &control);
        assert!(state.place_retry_codes().is_empty());
        Ok(())
    }

    #[test]
    fn place_retry_asks_from_ten_megabytes() -> io::Result<()> {
        let lines = [sized_line("FR", "EU", 'a', 10_000_000)];
        let (mut state, root, server) = with_list("retry-size", &lines, &[])?;
        state.place_pack_action("country:FR", PackRequest::Load);
        let action = state.confirm_place_question();
        let control = start(&mut state, action);
        download(&mut state, &root, &server, &control);
        assert_eq!(state.place_retry(), None);
        let question = state.place_packs.question.as_ref().expect("a question");
        assert_eq!(question.text, "FR: 1 Land, 10 MB");
        assert_eq!(state.confirm_place_question(), install(&["FR"]));
        Ok(())
    }

    #[test]
    fn place_result_of_an_earlier_window_is_not_taken_over() -> io::Result<()> {
        let lines = [pack_line("AT", 'a'), pack_line("FR", 'a')];
        let (mut old, root, server) = with_list("old-window", &lines, &[])?;
        let action = old.place_pack_action("country:FR", PackRequest::Load);
        let old_control = start(&mut old, action);
        let fetch = directory_fetch(server.0.clone());
        let run_old = || {
            place_packages::run_controlled(
                &root.0,
                place_packages::ROOT,
                &Action::Install(vec!["FR".into()]),
                Some(&fetch),
                &old_control,
            )
        };

        // The new window has its own download.
        let mut new = opened();
        load_list(&mut new, &root, &server);
        let action = new.place_pack_action("country:AT", PackRequest::Load);
        let new_control = start(&mut new, action);
        let (outcome, report) = run_old();
        assert!(outcome.changed);
        assert_eq!(new.finish_place_action(&old_control, outcome, report), None);
        assert_eq!(
            new.place_packs.running,
            Some(Action::Install(vec!["AT".into()]))
        );
        assert_eq!(job(&new).text(), "AT: 0 von 1 Land, unter 0,1 MB");
        assert!(new.place_packs.report.is_none() && new.message.is_none());
        download(&mut new, &root, &server, &new_control);
        assert_eq!(new.place_packs.inventory.installed().count(), 2);

        // An idle screen reads the changed packs again; other screens do so when opened.
        let action = new.place_pack_action("country:FR", PackRequest::Remove);
        let control = start(&mut new, action);
        download(&mut new, &root, &server, &control);
        for (on_screen, next) in [(true, Some(Action::Read)), (false, None)] {
            if !on_screen {
                new.request_back();
            }
            let (mut outcome, report) = run_old();
            outcome.changed = true;
            assert_eq!(new.finish_place_action(&old_control, outcome, report), next);
        }
        Ok(())
    }

    #[test]
    fn place_cancel_reaches_any_running_action() {
        let mut state = opened();
        let control = start(&mut state, Some(Action::Refresh));
        state.cancel_place_action();
        assert!(control.is_cancelled());
    }
}
