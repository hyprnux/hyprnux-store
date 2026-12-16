//! `--check-updates`: the update check with no window, as the scheduled
//! timer runs it. [`run`] reads the settings first: `updates.mode = off`
//! leaves before NetworkManager, `pacman-conf` or the network, and
//! removes an old `updates.json` (the badge goes at this scheduled check,
//! not the moment Off is chosen; no state folder is made, a check holding
//! the folder's `flock` is left alone, a failed removal is silent); `notify` and `install-apps` go further (the
//! apps' install is `--auto-update`'s, `src/autoupdate/`). It then
//! takes the state folder's `flock` (another check holding it is `busy`:
//! nothing written), reads NetworkManager once (`net` feature) and decides
//! whether the network is used: offline, a captive portal, or a metered
//! link with `updates.onMetered` off keep it closed and the list is made
//! from the system's databases alone. The pacman check runs once
//! (`check_once`: one `pacman-conf` run, the private copy, the index), and
//! the list is written to `updates.json` ([`file`]); a check that cannot
//! make a whole list (the order unknown, a repository unread or partly
//! read) is `failed` and keeps the previous one, less the entries updated
//! since ([`UpdatesFile::still_waiting`]), and `db.lck` writes nothing.
//! Before that write, still under the `flock`, the notification goes out
//! when `updates.notify` is on, the check did not fail and the list holds
//! an update not told yet (`notify.rs`, `net` feature); its id is recorded
//! only once a server took it, in the same write as the list. Nothing is sent when the state
//! seam refuses: it could not be recorded, and would come back every run.
//! With `--await-open` the notification carries « Open », and [`run`]
//! hands back the wait for it ([`Checked::watch`], `action.rs`), which the
//! caller runs once `run` returned: the file written and the lock let go.
//! Without it, no action and nothing to wait for.
//!
//! With the network (`net` feature), the same pacman check also fetches the
//! AppStream data into the user's cache when its repository has a newer
//! one (`appstream_fetch`); without the network it only says why not.
//!
//! Then, with the AUR shown (`sources.aur.browse`, or `sources.aur.enabled`
//! unless `browse` is locked off; and only then), the AUR's metadata
//! archive is fetched into the cache when the one kept is a day old
//! (`aur::fetch`), over the same route; whether pacman is there or not.
//! NetworkManager is read once for both. That stage
//! ([`aur_archive_stage`]) is the one the window runs when the setting
//! turns on or no archive is kept (`aur::check`).
//!
//! Last, with the AUR shown and `sources.aur.enabled` on, the
//! community apps' stage (`community_stage`): the installed packages no
//! repository offers, from the index the pacman check built, compared with
//! the archive just kept, read locally ([`community`]). Their updates join
//! the list; development versions are only counted. No fetch, no command,
//! and nothing is ever installed from here.
//!
//! It prints JSON: the state, how many updates are listed, what was done
//! to the state file and to the notification and, per repository, what
//! the refresh did, what the AppStream fetch did, what the AUR archive's
//! fetch did and what the community apps' stage found. Fixed
//! words, numbers and repository names only: never a package name, a
//! server (it may carry credentials), a URL or a text a program printed.

#[cfg(feature = "net")]
pub mod action;
pub mod community;
#[cfg(feature = "net")]
pub mod db_refresh;
pub mod file;
#[cfg(feature = "net")]
pub mod notify;
pub mod ready;
pub mod store_installs;

#[cfg(test)]
mod rewrite_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod units_tests;
#[cfg(test)]
mod vectors_tests;

#[cfg(feature = "net")]
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use super::{Sources, System};
use crate::backend::pacman::backend::{CheckOutcome, CopyCheck, UpdateCheck as PacmanCheck};
use crate::backend::pacman::index::IndexError;
#[cfg(feature = "net")]
use crate::backend::pacman::refresh::{RefreshReport, RepoFailure, RepoOutcome, RepoRefresh};
use crate::backend::registry::RegistryError;
use crate::backend::traits::Detection;
use crate::backend::types::AvailableUpdate;
#[cfg(feature = "net")]
use crate::backend::types::CancelToken;
#[cfg(feature = "net")]
use crate::cache_dir::CacheDir;
use crate::config::UpdateMode;
#[cfg(feature = "net")]
use crate::i18n::I18n;
use crate::ident::SourceId;
#[cfg(feature = "net")]
use crate::net::status::{Connectivity, Metered, NetSnapshot, NetStatus};
#[cfg(feature = "net")]
use crate::net::{Net, NetKind};
use crate::state_dir::{StateDir, StateDirError};
use file::{CheckState, Found, RepoEntry, UpdatesFile, WriteError};

/// Why the check stopped before its report.
#[derive(Debug, thiserror::Error)]
pub enum UpdatesError {
    #[error("the sources cannot be listed: {0}")]
    Registry(#[from] RegistryError),
    #[error("the report cannot be written: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the state folder cannot be used: {0}")]
    State(#[from] StateDirError),
    #[error("{0}")]
    Write(#[from] WriteError),
}

/// `--check-updates` refuses root: the copy, the state folder and the
/// session are a user's, and a root run would write under `/root` and
/// `/run/user/0`.
pub fn refuse_root(euid: u32) -> Result<(), &'static str> {
    if euid == 0 {
        Err("--check-updates runs as the user whose updates it lists, never as root")
    } else {
        Ok(())
    }
}

/// Where the check learns the state of the network and gets its seam.
#[cfg(feature = "net")]
pub trait Network {
    /// NetworkManager's state, read once.
    fn read(&self) -> NetSnapshot;
    /// The seam the refresh goes through, given that state.
    fn net(&self, snapshot: NetSnapshot) -> Net;
}

/// The real one: the system bus, read once with no subscription, and the
/// real network seam, which a test turns into a panic, like the bus.
#[cfg(feature = "net")]
pub struct SystemNetwork;

#[cfg(feature = "net")]
impl Network for SystemNetwork {
    fn read(&self) -> NetSnapshot {
        crate::bus::nm::read_once(&crate::bus::Bus::system())
    }

    fn net(&self, snapshot: NetSnapshot) -> Net {
        let status = NetStatus::new();
        status.set_connectivity(snapshot.connectivity);
        status.set_metered(snapshot.metered);
        Net::real(Arc::new(status))
    }
}

/// Where the notification goes, in which language, and whether it offers
/// « Open » (`--await-open`).
#[cfg(feature = "net")]
pub struct Notifier {
    /// The session bus ([`Bus::session`](crate::bus::Bus::session)), or a
    /// test's private one.
    pub bus: crate::bus::Bus,
    /// The language, resolved only when a notification is due.
    pub i18n: fn() -> I18n,
    /// The caller waits for the answer: the notification carries « Open ».
    /// Off, no subscription and no action.
    pub await_open: bool,
}

/// What [`run`] gives back.
pub struct Checked {
    /// The JSON report and a newline.
    pub report: String,
    /// The wait for the notification's « Open », when it went out with it:
    /// to run after [`run`] returned, the lock let go.
    #[cfg(feature = "net")]
    pub watch: Option<action::Watch>,
}

impl Checked {
    fn report(report: String) -> Self {
        Self {
            report,
            #[cfg(feature = "net")]
            watch: None,
        }
    }
}

/// Whether the check may use the network: offline and a captive portal
/// never do, a metered link only when the settings allow it; an unknown
/// state tries (no NetworkManager reads as unknown).
#[cfg(feature = "net")]
pub(crate) fn route(snapshot: NetSnapshot, on_metered: bool) -> CheckState {
    match (snapshot.connectivity, snapshot.metered) {
        (Connectivity::None, _) => CheckState::Offline,
        (Connectivity::Portal, _) => CheckState::Portal,
        (_, Metered::Yes) if !on_metered => CheckState::Metered,
        _ => CheckState::Ok,
    }
}

/// The report's `network` when no seam was used: `not-built` without the
/// `net` feature.
const NO_NETWORK: &str = if cfg!(feature = "net") {
    "not-used"
} else {
    "not-built"
};

/// The report's `notify` when nothing was tried: `not-built` without the
/// `net` feature.
const NOT_TRIED: &str = if cfg!(feature = "net") {
    "not-tried"
} else {
    "not-built"
};

/// Off: removes the old `updates.json`, so the badge goes at this check
/// and the window cannot raise it again (it never makes a missing file).
/// Only an existing state folder is opened (a fresh install makes none),
/// and only under the folder's `flock`: a check holding it is left alone.
/// Best effort: any error leaves the file, and the Off report is the same.
fn forget_updates_file(state: &StateDir) {
    let Ok(Some(folder)) = state.open_existing() else {
        return;
    };
    let Ok(Some(_lock)) = folder.try_lock() else {
        return;
    };
    let _ = UpdatesFile::remove(&folder);
}

/// Runs the check on `system`, with the state folder `state` (and, with
/// `net`, the cache folder `cache`), and returns the report (a JSON object
/// and a newline) and, with `net`, the wait for the notification's « Open ».
pub fn run(
    system: &System,
    state: &StateDir,
    #[cfg(feature = "net")] cache: &CacheDir,
    #[cfg(feature = "net")] network: &dyn Network,
    #[cfg(feature = "net")] notifier: &Notifier,
) -> Result<Checked, UpdatesError> {
    // First, before anything else is read, run or asked.
    let config = system.config.load();
    let settings = config.config.updates;
    match settings.mode {
        UpdateMode::Off => {
            forget_updates_file(state);
            return render(&Skipped::new("setting-off")).map(Checked::report);
        }
        UpdateMode::Notify | UpdateMode::InstallApps => {}
    }
    let folder = state.open()?;
    let lock = match &folder {
        Some(folder) => match folder.try_lock()? {
            Some(lock) => Some(lock),
            None => return render(&Report::busy(None)).map(Checked::report),
        },
        None => None,
    };
    let previous = folder.as_ref().and_then(UpdatesFile::read);
    let sources = Sources::detect(&system.probe, &config, None)?;

    #[cfg(feature = "net")]
    let mut network_word = NO_NETWORK;
    #[cfg(not(feature = "net"))]
    let network_word = NO_NETWORK;
    // NetworkManager, read at most once, when something may be fetched.
    #[cfg(feature = "net")]
    let read_once = std::cell::OnceCell::new();
    #[cfg(feature = "net")]
    let read_network = || *read_once.get_or_init(|| network.read());
    let (found, pacman, foreign) = match sources.pacman() {
        Some(pacman) => {
            #[cfg(feature = "net")]
            let (outcome, route) = {
                let snapshot = read_network();
                let route = route(snapshot, settings.on_metered);
                let net = (route == CheckState::Ok).then(|| network.net(snapshot));
                if let Some(net) = &net {
                    network_word = net_word(net);
                }
                let outcome = pacman.check_once(net.as_ref(), &CancelToken::new(), Some(cache));
                (outcome, route)
            };
            #[cfg(not(feature = "net"))]
            let (outcome, route) = (pacman.check_once(), CheckState::Ok);
            match outcome {
                Ok(CheckOutcome::Busy) => {
                    return render(&Report::busy(Some(PacmanReport::Busy))).map(Checked::report);
                }
                Ok(CheckOutcome::Done(mut check)) => {
                    let report = copy_report(&check);
                    let foreign = check.foreign.take();
                    // Only a list that is all that waits is written, by the
                    // rule the window's own list follows (`complete`): a
                    // repository unread or partly read fails the check, and
                    // the last whole list stays, never a part of one. So
                    // does a repository the round left behind while the
                    // network served: its list is not today's.
                    let cause = match (&check.updates, check.complete) {
                        (None, _) => Some("order"),
                        (Some(_), false) => Some("incomplete"),
                        (Some(_), true) if left_behind(&check.copy) => Some("not-refreshed"),
                        (Some(_), true) => None,
                    };
                    let found = Found {
                        state: if cause.is_none() {
                            route
                        } else {
                            CheckState::Failed
                        },
                        cause,
                        copy_as_of: as_of_unix(&check.copy),
                        repos: repo_entries(&check.copy),
                        updates: check.updates.filter(|_| cause.is_none()),
                    };
                    (found, Some(PacmanReport::Ready(Box::new(report))), foreign)
                }
                Err(why) => (
                    Found::failed(failure_word(&why)),
                    Some(PacmanReport::Failed {
                        why: failure_word(&why),
                    }),
                    None,
                ),
            }
        }
        // pacman broken (its runtime folder, say): no list can be made.
        None if matches!(
            sources.registry().detection(SourceId::Pacman),
            Some(Detection::Broken(_))
        ) =>
        {
            (Found::failed("detection"), None, None)
        }
        // Off, or not on this system: nothing of pacman to update.
        None => (
            Found {
                state: CheckState::Ok,
                cause: None,
                copy_as_of: None,
                repos: Vec::new(),
                updates: Some(Vec::new()),
            },
            None,
            None,
        ),
    };

    #[cfg(feature = "net")]
    let mut found = found;

    #[cfg(feature = "net")]
    let cells = crate::net::consent::ConsentCells::new();
    #[cfg(feature = "net")]
    let aur = {
        cells.update(&config, None);
        let (outcome, used) = aur_archive_stage(
            cache,
            cells.aur_browse().as_ref(),
            settings.on_metered,
            network,
            read_network,
            unix_now,
        );
        if let Some(word) = used {
            network_word = word;
        }
        Some(AurJson {
            outcome: outcome.word(),
            cause: outcome.cause(),
        })
    };
    #[cfg(not(feature = "net"))]
    let aur = None;

    #[cfg(feature = "net")]
    let community = {
        let on = cells.aur_browse().is_some() && cells.aur_enabled().is_some();
        let (outcome, updates) = community_stage(cache, on, foreign.as_deref());
        if let (Some(list), Some(updates)) = (found.updates.as_mut(), updates) {
            list.extend(updates);
        }
        Some(outcome)
    };
    #[cfg(not(feature = "net"))]
    let community = {
        drop(foreign);
        None
    };

    let now = unix_now();
    let launchers = ready::LocalLaunchers::new(system.probe.root());
    // No list: the last one stays, less what was updated since.
    let previous = match (&found.updates, previous) {
        (None, Some(previous)) => Some(
            previous.still_waiting(&ready::LocalInstalled::new(system.probe.root()), &launchers),
        ),
        (_, previous) => previous,
    };
    let mut next = UpdatesFile::next(previous.as_ref(), found, now, &launchers);
    #[cfg(feature = "net")]
    let (notify_word, watch) =
        notify_if_due(&mut next, settings.notify, folder.is_some(), notifier, now)?;
    #[cfg(not(feature = "net"))]
    let notify_word = NOT_TRIED;
    let state_file = match &folder {
        Some(folder) => {
            next.write(folder)?;
            "written"
        }
        None => {
            // Encoded all the same, so the counts are the ones a write gives.
            next.encode()?;
            "refuse"
        }
    };
    drop(lock);
    let report = render(&Report {
        state: next.state.word(),
        cause: next.cause.clone(),
        count: Some(next.updates.len()),
        skipped_entries: next.skipped,
        truncated: next.truncated,
        state_file,
        network: network_word,
        notify: notify_word,
        pacman,
        aur,
        community,
    })?;
    Ok(Checked {
        report,
        #[cfg(feature = "net")]
        watch,
    })
}

/// The AUR archive's stage of the check, which the window's own check
/// (`aur::check`) runs too: with no `browse` proof (the AUR not shown) NetworkManager is not
/// even read (`read`), the network is used only on the route the pacman
/// check takes ([`route`]), then the one fetch, its clock read once the
/// archive's lock is taken. Gives the fetch's outcome and, when a seam was
/// made, its word for the report.
#[cfg(feature = "net")]
pub(crate) fn aur_archive_stage(
    cache: &CacheDir,
    browse: Option<&crate::net::consent::AurBrowse>,
    on_metered: bool,
    network: &dyn Network,
    read: impl FnOnce() -> NetSnapshot,
    clock: impl FnOnce() -> u64,
) -> (crate::aur::fetch::Outcome, Option<&'static str>) {
    let net = browse.and_then(|_| {
        let snapshot = read();
        (route(snapshot, on_metered) == CheckState::Ok).then(|| network.net(snapshot))
    });
    let used = net.as_ref().map(net_word);
    let outcome = crate::aur::fetch::fetch_at(cache, browse, net.as_ref(), clock);
    (outcome, used)
}

/// The community apps' stage of the check, after the archive's: with both
/// AUR settings on (`on`), the installed packages no repository offers
/// (`foreign`, `None` when the index could not tell) are compared with the
/// archive kept in `cache`, read locally ([`community::find`]). Gives what
/// the report says and the updates to list; development versions are
/// counted, never listed. Nothing is fetched or run.
#[cfg(feature = "net")]
fn community_stage(
    cache: &CacheDir,
    on: bool,
    foreign: Option<&[crate::backend::types::InstalledPackage]>,
) -> (CommunityJson, Option<Vec<AvailableUpdate>>) {
    let report = |outcome, count, unverifiable| CommunityJson {
        outcome,
        count,
        unverifiable,
    };
    if !on {
        return (report("off", 0, 0), None);
    }
    let archive = match crate::aur::AurSource::of(cache.clone()).read(None) {
        crate::aur::Change::Read(_, Ok(archive)) => archive,
        _ => return (report("no-archive", 0, 0), None),
    };
    let Some(foreign) = foreign else {
        return (report("unknown", 0, 0), None);
    };
    let published: std::collections::HashMap<_, _> = archive
        .packages
        .into_iter()
        .map(|package| {
            let published = community::Published {
                version: package.version,
                base: package.base,
                first_submitted: package.first_submitted,
            };
            (package.name, published)
        })
        .collect();
    // Only the versions are compared here: who installed what is the
    // window's.
    let foreign: Vec<_> = foreign
        .iter()
        .cloned()
        .map(crate::backend::pacman::index::ForeignPackage::bare)
        .collect();
    let found = community::find(
        &foreign,
        |name| published.get(name).cloned(),
        &store_installs::StoreInstalls::default(),
    );
    let updates: Vec<AvailableUpdate> = found.updates.into_iter().map(|line| line.update).collect();
    (
        report("listed", updates.len(), found.unverifiable.len()),
        Some(updates),
    )
}

/// What [`rewrite_after_update`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rewrite {
    /// The file now says what still waits.
    Written,
    /// There is no readable file: a check writes the first one.
    NoFile,
    /// A check holds the folder: it writes the file itself.
    Busy,
    /// The state seam refuses: nothing is written.
    Refused,
}

/// After an update made in the store: `updates.json` says what still waits
/// (`apps` and `system`, as the Updates screen sorts them) with fresh
/// `ready` counts, and keeps the last check's other fields
/// ([`UpdatesFile::after_update`]). A plain local write of the user's own
/// state file under the folder's `flock`: no command, no unit, no network.
/// A file that is absent is not made (a check does), and a check that holds
/// the lock is not waited for (it writes the file itself). Blocks: run it
/// off the UI thread.
pub fn rewrite_after_update(
    state: &StateDir,
    apps: &[AvailableUpdate],
    system: &[AvailableUpdate],
) -> Result<Rewrite, UpdatesError> {
    let Some(folder) = state.open()? else {
        return Ok(Rewrite::Refused);
    };
    let Some(_lock) = folder.try_lock()? else {
        return Ok(Rewrite::Busy);
    };
    let Some(previous) = UpdatesFile::read(&folder) else {
        return Ok(Rewrite::NoFile);
    };
    previous.after_update(apps, system).write(&folder)?;
    Ok(Rewrite::Written)
}

/// Sends the notification when it is due (module docs) and records it in
/// `next`, which is written afterwards: the report's word for what it did,
/// and the wait for its « Open » when it carries one.
#[cfg(feature = "net")]
fn notify_if_due(
    next: &mut UpdatesFile,
    enabled: bool,
    recorded: bool,
    notifier: &Notifier,
    now: u64,
) -> Result<(&'static str, Option<action::Watch>), UpdatesError> {
    if !enabled {
        return Ok(("off", None));
    }
    // A failed check found nothing: the list it keeps is the last one's,
    // and the window, which would open on « not known », tells no count.
    if next.state == CheckState::Failed {
        return Ok(("nothing-new", None));
    }
    // The list as it will be written: the count is its entries, all held to
    // the file's rules.
    next.encode()?;
    if !notify::is_due(next, now) {
        return Ok(("nothing-new", None));
    }
    if !recorded {
        return Ok(("refuse", None));
    }
    let content = notify::Content::new(&(notifier.i18n)(), next.updates.len());
    let (outcome, watch) = notify::send(
        &notifier.bus,
        &content,
        notify::Previous::of(next),
        notifier.await_open,
    );
    let word = match outcome {
        notify::Outcome::Sent(sent) => {
            next.notified_at = Some(now);
            next.notification_id = Some(sent.id);
            next.notification_server = sent.server;
            "sent"
        }
        notify::Outcome::NoServer => "no-server",
        notify::Outcome::Refuse => "refuse",
    };
    Ok((word, watch))
}

/// Why the check gave no list, a fixed word: what went wrong with the copy
/// when it is the copy (`not-private`, `io`...).
fn failure_word(why: &IndexError) -> &'static str {
    match why {
        IndexError::Copy(copy) => copy.kind(),
        other => other.kind(),
    }
}

#[cfg(feature = "net")]
fn net_word(net: &Net) -> &'static str {
    match net.kind() {
        NetKind::Real => "real",
        #[cfg(test)]
        NetKind::Fixture => "fixture",
        NetKind::Refuse => "refuse",
    }
}

fn render(report: &impl Serialize) -> Result<String, UpdatesError> {
    let mut text = serde_json::to_string_pretty(report)?;
    text.push('\n');
    Ok(text)
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

impl Found {
    fn failed(cause: &'static str) -> Self {
        Self {
            state: CheckState::Failed,
            cause: Some(cause),
            copy_as_of: None,
            repos: Vec::new(),
            updates: None,
        }
    }
}

/// The settings keep this check off.
#[derive(Serialize)]
struct Skipped {
    skipped: &'static str,
}

impl Skipped {
    fn new(why: &'static str) -> Self {
        Self { skipped: why }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    /// `ok`, `offline`, `portal`, `metered`, `busy` or `failed`.
    state: &'static str,
    /// For `failed`: what could not be read, a fixed word.
    #[serde(skip_serializing_if = "Option::is_none")]
    cause: Option<String>,
    /// How many updates the file lists; `null` when nothing was written.
    count: Option<usize>,
    skipped_entries: u32,
    truncated: bool,
    /// `written`, `refuse` (the refusing seam: nothing written) or
    /// `unchanged`.
    #[serde(rename = "state-file")]
    state_file: &'static str,
    /// `real`, `fixture`, `refuse` (the refusing seam), `not-used` (offline, a
    /// portal, a metered link, or nothing to fetch) or `not-built` (a build
    /// without the `net` feature): nothing is fetched but on `real`.
    network: &'static str,
    /// `sent`, `off` (`updates.notify`), `nothing-new` (a failed check
    /// too), `no-server`, `refuse` (a refusing bus or state seam: nothing
    /// sent), `not-tried` (busy) or `not-built` (a build without the `net`
    /// feature).
    notify: &'static str,
    /// `null` when pacman is not present.
    pacman: Option<PacmanReport>,
    /// What the AUR archive's fetch did; `null` when busy, or in a build
    /// with no `net` feature.
    aur: Option<AurJson>,
    /// What the community apps' stage found; `null` when busy, or in a
    /// build with no `net` feature.
    community: Option<CommunityJson>,
}

#[derive(Serialize)]
struct CommunityJson {
    /// `off` (the AUR not shown, or `sources.aur.enabled` off), `no-archive`,
    /// `unknown` (the installed packages could not be told apart) or
    /// `listed`.
    outcome: &'static str,
    /// The community updates listed.
    count: usize,
    /// The development versions installed, counted and never listed.
    unverifiable: usize,
}

#[derive(Serialize)]
struct AurJson {
    /// `off` (the AUR not shown), `recent`, `replaced`, `not-modified`,
    /// `no-network`, `refuse` or `failed`.
    outcome: &'static str,
    /// For `failed`: the fetch error's word (`status`, `policy`...), the
    /// archive's (`too-large`, `gzip`, `json`...) or `cache`.
    #[serde(skip_serializing_if = "Option::is_none")]
    cause: Option<&'static str>,
}

impl Report {
    fn busy(pacman: Option<PacmanReport>) -> Self {
        Self {
            state: CheckState::Busy.word(),
            cause: None,
            count: None,
            skipped_entries: 0,
            truncated: false,
            state_file: "unchanged",
            network: NO_NETWORK,
            notify: NOT_TRIED,
            pacman,
            aur: None,
            community: None,
        }
    }
}

#[derive(Serialize)]
#[serde(
    tag = "copy",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum PacmanReport {
    Ready(Box<CopyReport>),
    Failed {
        why: &'static str,
    },
    /// pacman held `db.lck`.
    Busy,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CopyReport {
    /// Why `pacman-conf`'s order could not be read (nothing was fetched).
    order_error: Option<&'static str>,
    /// The oldest database of the copy, as a UTC date and in seconds.
    as_of: Option<String>,
    as_of_unix: Option<u64>,
    /// `null` without the network, or when the order was not read.
    refresh: Option<RefreshJson>,
    /// What the AppStream fetch did; `null` when the order was not read or
    /// a build has no `net` feature.
    appstream: Option<AppstreamJson>,
}

#[derive(Serialize)]
struct AppstreamJson {
    /// `replaced`, `current`, `system-newer`, `older`, `no-network`,
    /// `absent`, `source`, `refuse` or `failed`.
    outcome: &'static str,
    /// For `failed`: `database`, `network`, `checksum`, `signature`,
    /// `untrusted-key`, `revoked-key`, `archive`, `bound`, `unknown-member`
    /// or `io`.
    #[serde(skip_serializing_if = "Option::is_none")]
    cause: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RefreshJson {
    /// What stopped the round, as the error's fixed word.
    stopped: Option<&'static str>,
    repos: Vec<RepoJson>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RepoJson {
    repo: String,
    outcome: &'static str,
    /// For `replaced`: whether its signature came with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    signed: Option<bool>,
    /// For `failed`: `database`, `signature` or `copy`, and the cause.
    #[serde(skip_serializing_if = "Option::is_none")]
    stage: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cause: Option<&'static str>,
}

fn as_of_unix(check: &CopyCheck) -> Option<u64> {
    check.as_of.and_then(|as_of| {
        as_of
            .as_of()
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|since| since.as_secs())
    })
}

fn copy_report(check: &PacmanCheck) -> CopyReport {
    let copy = &check.copy;
    CopyReport {
        order_error: copy.order_error,
        as_of: copy.as_of.map(|as_of| as_of.iso_date()),
        as_of_unix: as_of_unix(copy),
        #[cfg(feature = "net")]
        refresh: copy.refresh.as_ref().map(refresh_json),
        #[cfg(not(feature = "net"))]
        refresh: None,
        #[cfg(feature = "net")]
        appstream: check.appstream.map(|outcome| AppstreamJson {
            outcome: outcome.word(),
            cause: outcome.cause().map(|cause| cause.word()),
        }),
        #[cfg(not(feature = "net"))]
        appstream: None,
    }
}

/// Whether the refresh left a repository behind
/// ([`RefreshReport::left_behind`]); no round (no network), nothing left.
#[cfg(feature = "net")]
fn left_behind(check: &CopyCheck) -> bool {
    check
        .refresh
        .as_ref()
        .is_some_and(RefreshReport::left_behind)
}

/// Without the network nothing was refreshed, so nothing was left behind.
#[cfg(not(feature = "net"))]
fn left_behind(_: &CopyCheck) -> bool {
    false
}

/// What the refresh did, per repository, for the file.
#[cfg(feature = "net")]
fn repo_entries(check: &CopyCheck) -> Vec<RepoEntry> {
    let Some(report) = &check.refresh else {
        return Vec::new();
    };
    report
        .repos
        .iter()
        .map(|repo| {
            let (stage, cause) = failure(repo);
            RepoEntry {
                repo: repo.repo.as_str().to_string(),
                outcome: repo.outcome.word().to_string(),
                stage: stage.map(str::to_string),
                cause: cause.map(str::to_string),
            }
        })
        .collect()
}

/// Without the network nothing was refreshed.
#[cfg(not(feature = "net"))]
fn repo_entries(_: &CopyCheck) -> Vec<RepoEntry> {
    Vec::new()
}

/// For a failed repository: the stage and the cause, fixed words
/// ([`FetchError::word`](crate::net::error::FetchError::word), never its
/// `Debug` form, which carries data).
#[cfg(feature = "net")]
fn failure(repo: &RepoRefresh) -> (Option<&'static str>, Option<&'static str>) {
    match &repo.outcome {
        RepoOutcome::Failed(RepoFailure::Database(why)) => (Some("database"), Some(why.word())),
        RepoOutcome::Failed(RepoFailure::Signature(why)) => (Some("signature"), Some(why.word())),
        RepoOutcome::Failed(RepoFailure::Verify(fault)) => (Some("verify"), Some(fault.word())),
        RepoOutcome::Failed(RepoFailure::Copy(kind)) => (Some("copy"), Some(*kind)),
        _ => (None, None),
    }
}

#[cfg(feature = "net")]
fn refresh_json(report: &RefreshReport) -> RefreshJson {
    RefreshJson {
        stopped: report.stopped.as_ref().map(|why| why.word()),
        repos: report
            .repos
            .iter()
            .map(|repo| {
                let (stage, cause) = failure(repo);
                RepoJson {
                    repo: repo.repo.as_str().to_string(),
                    outcome: repo.outcome.word(),
                    signed: match repo.outcome {
                        RepoOutcome::Replaced { signed } | RepoOutcome::Fetched { signed } => {
                            Some(signed)
                        }
                        _ => None,
                    },
                    stage,
                    cause,
                }
            })
            .collect(),
    }
}
