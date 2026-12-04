//! `--auto-update`: the apps' updates the scheduled run installs by itself,
//! with `updates.mode = install-apps` only. Flatpak as the user only
//! (`--user`): the system's packages and the system's Flatpak apps are never
//! touched here, they stay for the person (`--check-updates` tells them).
//! No root, no pkexec, no pacman.
//!
//! [`run`], in order, each step leaving at its first « no »:
//!
//! 1. The settings: `updates.mode` must be `install-apps` and Flatpak on
//!    (`sources.flatpak.enabled`); otherwise nothing else is read.
//! 2. NetworkManager, read once: full connectivity, and a link that is not
//!    metered (or metered with `updates.onMetered` on). An unknown state is
//!    a « no ».
//! 3. Flatpak's list of the person's apps with an update. Without Flatpak
//!    installed the run stops there as `flatpak-missing`: nothing to do,
//!    exit 0, so the user unit never goes « failed » on a machine without
//!    it. Any other list that cannot be read is `list-failed`, exit 1.
//! 4. UPower, read once: on the battery, or unknown, nothing installs and
//!    every update waits for the person.
//! 5. Each app, vetted ([`vet`]): still followed by its remote (not end of
//!    life, not rebased), the commit the remote offers, the metadata of that
//!    commit and of the installed app; its runtime followed by the same
//!    remote; and no added permission ([`Metadata::added_permissions`]).
//!    Anything not read as expected is a « no »: the app waits.
//! 6. Each vetted app updated, one at a time, pinned to the commit its
//!    permissions were read from, under `systemd-inhibit` (sleep and
//!    shutdown blocked), through the process seam (`flatpak_argv`).
//! 7. One notification (`updates.notify` on): what was updated, what failed,
//!    what waits for the person.
//!
//! It prints JSON: fixed words, and the refs of the apps (a ref is an id
//! checked by `ident`, never a text Flatpak printed). Nothing is written:
//! systemd starts one run at a time, and Flatpak holds its own lock over
//! its installation.

use std::collections::BTreeMap;

use serde::Serialize;

use super::flatpak::{self, Followed, Metadata, Pending};
use super::power::Power;
use crate::bus::Bus;
use crate::config::{ConfigSource, UpdateMode};
use crate::flatpak_argv::FlatpakArgv;
use crate::i18n::{keys, I18n};
use crate::ident::{FlatpakInstallation, FlatpakRef, RemoteName, Sha256Hex};
use crate::net::status::{Connectivity, Metered, NetSnapshot};
use crate::process::{Exec, ExecError, Program};
use crate::sources::updates::notify;

/// `--auto-update` refuses root: it updates the person's own apps.
pub fn refuse_root(euid: u32) -> Result<(), &'static str> {
    if euid == 0 {
        Err("--auto-update updates the apps of the user who runs it, never as root")
    } else {
        Ok(())
    }
}

/// Where [`run`] reads and acts: the real ones in `main.rs`, fakes in tests.
pub struct Seams<'a> {
    pub config: &'a ConfigSource,
    /// NetworkManager, read once.
    pub network: &'a dyn Fn() -> NetSnapshot,
    /// UPower, read once.
    pub power: &'a dyn Fn() -> Power,
    /// Flatpak's runs.
    pub exec: &'a Exec,
    /// The session bus, for the notification.
    pub notify: &'a Bus,
    /// The language, resolved only when a notification is due.
    pub i18n: fn() -> I18n,
}

/// One app that waits for the person, and why (a fixed word).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Waiting {
    pub reference: FlatpakRef,
    pub why: &'static str,
}

/// What [`run`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// `done`, or where it stopped: `not-asked` (another mode),
    /// `flatpak-off`, `offline`, `portal`, `limited`, `network-unknown`,
    /// `metered`, `flatpak-missing` (Flatpak is not installed: nothing to
    /// do, not a failure), `list-failed`.
    pub state: &'static str,
    /// `mains`, `battery`, `unknown`, or `not-read`.
    pub power: &'static str,
    pub updated: Vec<FlatpakRef>,
    pub failed: Vec<FlatpakRef>,
    pub waiting: Vec<Waiting>,
    /// `sent`, `no-server`, `refuse`, `off` (`updates.notify` off) or
    /// `nothing` (nothing to tell).
    pub notification: &'static str,
}

impl Report {
    fn stopped(state: &'static str) -> Self {
        Self {
            state,
            power: "not-read",
            updated: Vec::new(),
            failed: Vec::new(),
            waiting: Vec::new(),
            notification: "nothing",
        }
    }

    /// Pretty JSON and a newline.
    pub fn render(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).expect("the report serializes");
        text.push('\n');
        text
    }

    /// Whether the run failed: the list was not read, or an update failed.
    pub fn failed(&self) -> bool {
        self.state == "list-failed" || !self.failed.is_empty()
    }
}

/// Whether the network lets updates download, or the word for why not.
fn network_word(snapshot: NetSnapshot, on_metered: bool) -> Option<&'static str> {
    match snapshot.connectivity {
        Connectivity::Full => {}
        Connectivity::None => return Some("offline"),
        Connectivity::Portal => return Some("portal"),
        Connectivity::Limited => return Some("limited"),
        Connectivity::Unknown => return Some("network-unknown"),
    }
    match snapshot.metered {
        Metered::No => None,
        Metered::Yes if on_metered => None,
        Metered::Yes | Metered::Unknown => Some("metered"),
    }
}

/// A run's stdout when it exited 0. A run of the system installation is
/// never started here (the reviewed update of an app for
/// everyone has a system run, the automatic updates never make one).
fn stdout_of(exec: &Exec, run: &FlatpakArgv) -> Option<Vec<u8>> {
    if run.scope() != FlatpakInstallation::User {
        return None;
    }
    match exec.flatpak(run) {
        Ok(output) if output.status.is_success() => Some(output.stdout),
        _ => None,
    }
}

/// The refs a remote offers, read once per run.
type Remotes = BTreeMap<RemoteName, Option<BTreeMap<FlatpakRef, Followed>>>;

/// Whether `pending` may update by itself: the commit to pin, or the word
/// for why it waits.
fn vet(exec: &Exec, remotes: &mut Remotes, pending: &Pending) -> Result<Sha256Hex, &'static str> {
    let origin = &pending.origin;
    let remote = remotes
        .entry(origin.clone())
        .or_insert_with(|| {
            let run = FlatpakArgv::ListRemote {
                origin: origin.clone(),
            };
            stdout_of(exec, &run).and_then(|out| flatpak::parse_remote(&out).ok())
        })
        .as_ref()
        .ok_or("remote-unread")?;
    match remote.get(&pending.reference) {
        Some(Followed::Yes) => {}
        Some(Followed::EndOfLife) => return Err("end-of-life"),
        None => return Err("not-listed"),
    }
    let commit = stdout_of(
        exec,
        &FlatpakArgv::RemoteCommit {
            origin: origin.clone(),
            reference: pending.reference.clone(),
        },
    )
    .and_then(|out| flatpak::parse_commit(&out).ok())
    .ok_or("commit-unread")?;
    let new = stdout_of(
        exec,
        &FlatpakArgv::RemoteMetadata {
            origin: origin.clone(),
            reference: pending.reference.clone(),
            commit,
        },
    )
    .and_then(|out| Metadata::parse(&out).ok())
    .ok_or("metadata-unread")?;
    let installed = stdout_of(
        exec,
        &FlatpakArgv::InstalledMetadata {
            reference: pending.reference.clone(),
        },
    )
    .and_then(|out| Metadata::parse(&out).ok())
    .ok_or("metadata-unread")?;
    // The runtime the new commit runs on, followed by the same remote: a
    // runtime at its end of life, or one the remote does not list, waits.
    let runtime = new.runtime().ok_or("runtime-unknown")?;
    match remote.get(&runtime) {
        Some(Followed::Yes) => {}
        Some(Followed::EndOfLife) => return Err("end-of-life"),
        None => return Err("runtime-not-listed"),
    }
    if new.added_permissions(&installed) {
        return Err("permissions");
    }
    Ok(commit)
}

/// The automatic update of the person's Flatpak apps (module docs).
pub fn run(seams: &Seams<'_>) -> Report {
    let config = seams.config.load().config;
    if config.updates.mode != UpdateMode::InstallApps {
        return Report::stopped("not-asked");
    }
    if !config.sources.flatpak.enabled {
        return Report::stopped("flatpak-off");
    }
    if let Some(why) = network_word((seams.network)(), config.updates.on_metered) {
        return Report::stopped(why);
    }
    let out = match seams.exec.flatpak(&FlatpakArgv::ListUpdates) {
        Ok(output) if output.status.is_success() => output.stdout,
        // Flatpak is not installed: nothing to update, not a failure.
        Err(ExecError::Missing(Program::Flatpak)) => return Report::stopped("flatpak-missing"),
        _ => return Report::stopped("list-failed"),
    };
    let Ok(list) = flatpak::parse_updates(&out) else {
        return Report::stopped("list-failed");
    };
    if list.is_empty() {
        return Report::stopped("done");
    }
    let power = (seams.power)();
    let mut report = Report::stopped("done");
    report.power = power.word();
    if power != Power::Mains {
        report.waiting = list
            .into_iter()
            .map(|pending| Waiting {
                reference: pending.reference,
                why: if power == Power::Battery {
                    "battery"
                } else {
                    "power-unknown"
                },
            })
            .collect();
    } else {
        let mut remotes = Remotes::new();
        for pending in list {
            match vet(seams.exec, &mut remotes, &pending) {
                Ok(commit) => {
                    let run = FlatpakArgv::Update {
                        reference: pending.reference.clone(),
                        commit,
                    };
                    if stdout_of(seams.exec, &run).is_some() {
                        report.updated.push(pending.reference);
                    } else {
                        report.failed.push(pending.reference);
                    }
                }
                Err(why) => report.waiting.push(Waiting {
                    reference: pending.reference,
                    why,
                }),
            }
        }
    }
    report.notification = if !config.updates.notify {
        "off"
    } else {
        match content(&(seams.i18n)(), &report) {
            None => "nothing",
            Some(content) => match notify::send(seams.notify, &content, None, false).0 {
                notify::Outcome::Sent(_) => "sent",
                notify::Outcome::NoServer => "no-server",
                notify::Outcome::Refuse => "refuse",
            },
        }
    };
    report
}

/// The notification's texts: the summary tells the first of updated,
/// failed and waiting that is not empty; the body the others, a line each.
/// Counts only, never an app's name.
fn content(i18n: &I18n, report: &Report) -> Option<notify::Content> {
    let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let lines: Vec<String> = [
        (keys::NOTIFY_AUTO_UPDATED, report.updated.len()),
        (keys::NOTIFY_AUTO_FAILED, report.failed.len()),
        (keys::NOTIFY_AUTO_WAITING, report.waiting.len()),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
    .map(|(key, n)| i18n.t_count(key, count(n)))
    .collect();
    let (summary, rest) = lines.split_first()?;
    Some(notify::Content {
        app_name: i18n.t(keys::APP_TITLE),
        summary: summary.clone(),
        body: notify::escape_markup(&rest.join("\n")),
        open: i18n.t(keys::NOTIFY_UPDATES_OPEN),
    })
}

#[cfg(test)]
mod tests;
