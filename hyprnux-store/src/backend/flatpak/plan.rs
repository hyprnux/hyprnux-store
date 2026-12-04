//! The plans of one remote's installs, removals and updates, read step by
//! step from Flatpak (the cancel token checked between reads), each built
//! into a [`Transaction`](crate::backend::transaction::Transaction) by
//! `transaction::flatpak_step` only. Used by
//! [`FlatpakRemoteBackend`](super::FlatpakRemoteBackend).
//!
//! A plan only reads: its runs are the read forms of
//! [`FlatpakArgv`] (`remote-ls`, `remote-info`, `info`, `list`), all
//! `--user`. The runs that change something (`install`, `uninstall`,
//! `update`) are only values inside the plan's steps, started later by the
//! runner once the person confirmed the plan.
//!
//! What the person confirms is what runs:
//! - an update is pinned (`--commit=`) to the commit whose permissions were
//!   read for the plan, and a commit the store did not read the metadata of
//!   is never pinned;
//! - an install holds that commit too, as a value: `flatpak install` takes
//!   no `--commit`, so the runner reads the review again, downloads, checks
//!   the commit downloaded is that one and only then deploys it
//!   (`planner::flatpak_runner`);
//! - a removal names the person's own ref, by installation, remote and
//!   branch, so a copy of the same app in the system installation is never
//!   touched;
//! - an unreadable answer is an error, never a plan: a list of refs with a
//!   line that is no ref never makes an app "not found" (the line may have
//!   been it).
//!
//! For everyone the reads are the same, of the person's
//! Flathub; only the steps change: an install's run is the system's, from
//! the system's Flathub, and a removal names the system's own ref, read on
//! disk ([`super::system_read`]), so the person's copy is never touched.
//!
//! The updates of the system's apps are read and planned
//! as the person's are, with the same parsers and the same rules, each
//! read in the system installation (`--system`, Flatpak's own reads of
//! the system's Flathub) and the installed apps read on disk: the list of
//! the updates names that one remote ([`FlatpakArgv::ListUpdatesOf`]), and
//! each update step is the system's run of the same pinned update.

use super::installed::parse_user_apps;
use super::remote_backend::FlatpakRemoteBackend;
use super::{CommitPrefix, UserApp};
use crate::autoupdate::flatpak::{
    parse_commit, parse_remote_listing, parse_updates, Followed, Metadata, ParseError, Pending,
    RemoteListing,
};
use crate::backend::traits::{Backend, UpdateScope};
use crate::backend::transaction::{
    flatpak_step, ChangeAction, FlatpakStep, PackageChange, Transaction, Warning,
};
use crate::backend::types::{AvailableUpdate, BackendError, CancelToken, Origin, PackageKind};
use crate::flatpak_argv::FlatpakArgv;
use crate::ident::{
    FlatpakInstallation, FlatpakKind, FlatpakRef, PackageName, RemoteName, Sha256Hex, SourceId,
};
use crate::process::Exec;

/// The architecture the store installs for.
pub(super) const ARCH: &str = "x86_64";

/// The most apps one request names.
const TARGETS_MAX: usize = 32;

fn refused(why: &str) -> BackendError {
    BackendError::Refused(why.to_string())
}

fn malformed(what: &str, why: impl std::fmt::Display) -> BackendError {
    BackendError::Malformed {
        what: what.to_string(),
        why: why.to_string(),
    }
}

/// The names `targets` holds, once each, when every one is the id of a
/// Flatpak app: the ref it would be on any branch must parse as an app's,
/// and name that id and nothing else.
fn app_targets(targets: &[PackageName]) -> Result<Vec<&PackageName>, BackendError> {
    if targets.is_empty() || targets.len() > TARGETS_MAX {
        return Err(refused("not a request for a few Flatpak apps"));
    }
    let mut names: Vec<&PackageName> = Vec::new();
    for name in targets {
        let probe = format!("app/{}/{ARCH}/stable", name.as_str());
        match probe.parse::<FlatpakRef>() {
            Ok(reference)
                if reference.kind() == FlatpakKind::App && reference.id() == name.as_str() => {}
            _ => return Err(refused("not the id of a Flatpak app")),
        }
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

/// The store's name of the app `reference` is: its id.
pub(super) fn name_of(reference: &FlatpakRef) -> Result<PackageName, BackendError> {
    reference
        .id()
        .parse()
        .map_err(|why| malformed("an app id", why))
}

/// A commit as a plan shows it: its first 12 hex digits.
fn short(commit: Sha256Hex) -> String {
    commit.to_hex().chars().take(12).collect()
}

/// The version of an installed app as a review shows it: what Flatpak says
/// of it, else its branch.
fn version_of(app: &UserApp) -> String {
    app.version
        .clone()
        .unwrap_or_else(|| app.reference.branch().to_string())
}

/// The reads of one plan: each through the backend's runner, the cancel
/// token checked before it. Only the read forms of
/// [`FlatpakArgv`] are built here.
struct Reads<'a> {
    exec: &'a Exec,
    origin: &'a RemoteName,
    cancel: &'a CancelToken,
    /// The system installation, when these are the reads of its apps'
    /// updates: each run is then its system run, and the
    /// installed apps are read on disk under this root.
    system: Option<&'a crate::backend::SystemRoot>,
}

impl Reads<'_> {
    /// The stdout of `run`, which must have exited with 0, in the reads'
    /// installation: a form with no system run is refused for the system's,
    /// and nothing runs. What went wrong is said in fixed words: Flatpak's
    /// own text is never carried.
    fn stdout(&self, run: &FlatpakArgv) -> Result<Vec<u8>, BackendError> {
        self.cancel.check()?;
        let scope = match self.system {
            Some(_) => FlatpakInstallation::System,
            None => FlatpakInstallation::User,
        };
        let run = run
            .clone()
            .in_scope(scope)
            .ok_or_else(|| refused("this read has no form for everyone"))?;
        match self.exec.flatpak(&run) {
            Ok(output) if output.status.is_success() => Ok(output.stdout),
            Ok(_) => Err(refused("flatpak exited with an error")),
            Err(_) => Err(refused("flatpak could not be run")),
        }
    }

    /// The refs the remote offers, and whether it still follows each, with
    /// the lines of the answer that were no ref of it.
    fn refs(&self) -> Result<RemoteListing, BackendError> {
        let out = self.stdout(&FlatpakArgv::ListRemote {
            origin: self.origin.clone(),
        })?;
        parse_remote_listing(&out).map_err(|why| malformed("the remote's list of apps", why))
    }

    /// The commit the remote offers for `reference`.
    fn commit(&self, reference: &FlatpakRef) -> Result<Sha256Hex, BackendError> {
        let out = self.stdout(&FlatpakArgv::RemoteCommit {
            origin: self.origin.clone(),
            reference: reference.clone(),
        })?;
        parse_commit(&out).map_err(|why| malformed("the remote's commit", why))
    }

    /// The metadata of that very `commit`: what a plan pins and shows.
    fn metadata(
        &self,
        reference: &FlatpakRef,
        commit: Sha256Hex,
    ) -> Result<Metadata, BackendError> {
        let out = self.stdout(&FlatpakArgv::RemoteMetadata {
            origin: self.origin.clone(),
            reference: reference.clone(),
            commit,
        })?;
        Metadata::parse(&out).map_err(|why| malformed("the app's metadata", why))
    }

    /// The metadata of the app as installed.
    fn installed_metadata(&self, reference: &FlatpakRef) -> Result<Metadata, BackendError> {
        let out = self.stdout(&FlatpakArgv::InstalledMetadata {
            reference: reference.clone(),
        })?;
        Metadata::parse(&out).map_err(|why| malformed("the installed app's metadata", why))
    }

    /// The person's apps, from every remote; the system's from this remote,
    /// read on disk now, for the system's reads.
    fn installed(&self) -> Result<Vec<UserApp>, BackendError> {
        if let Some(root) = self.system {
            self.cancel.check()?;
            return Ok(system_apps(root, self.origin));
        }
        let out = self.stdout(&FlatpakArgv::ListInstalledApps)?;
        parse_user_apps(&out).map_err(|why| malformed("the installed apps", why))
    }

    /// The apps of the installation with an update, from this remote: the
    /// person's list of every remote's, the system's of this one alone.
    fn pending(&self) -> Result<Vec<Pending>, BackendError> {
        let run = match self.system {
            Some(_) => FlatpakArgv::ListUpdatesOf {
                origin: self.origin.clone(),
            },
            None => FlatpakArgv::ListUpdates,
        };
        let out = self.stdout(&run)?;
        let all = parse_updates(&out).map_err(|why| malformed("the list of updates", why))?;
        Ok(all
            .into_iter()
            .filter(|pending| pending.origin == *self.origin)
            .collect())
    }
}

/// One of the remote's apps with an update the remote still follows.
struct Due {
    reference: FlatpakRef,
    /// What the installed app is, as the review shows it.
    from: String,
    /// The first digits of the commit deployed now, when Flatpak says them.
    active: Option<CommitPrefix>,
}

impl Due {
    /// `commit` is the one deployed now, as far as `flatpak list` tells:
    /// it prints only the first 12 digits of the deployed commit
    /// ([`CommitPrefix`]), so two commits with the same 12 digits are taken
    /// for the same one. Such a match only leaves the app out of a plan
    /// (no update offered this time); it never pins or runs anything, and
    /// no match (`None` included) plans the update as usual.
    fn deployed_is(&self, commit: Sha256Hex) -> bool {
        self.active.is_some_and(|active| active.starts(commit))
    }
}

/// Choose the branch of `name` in `listing`: the only one the remote offers
/// for this architecture, or `stable` among several; otherwise the plan is
/// refused. A ref the remote no longer follows is refused too. An app that
/// is nowhere in a list that held lines which were no ref is not "not
/// found": the answer is unreadable (the line left out may have been it).
fn branch_of(listing: &RemoteListing, name: &PackageName) -> Result<FlatpakRef, BackendError> {
    let refs = &listing.refs;
    let found: Vec<&FlatpakRef> = refs
        .keys()
        .filter(|reference| {
            reference.kind() == FlatpakKind::App
                && reference.arch() == ARCH
                && reference.id() == name.as_str()
        })
        .collect();
    let chosen = match found.as_slice() {
        [] if listing.left_out > 0 => {
            return Err(malformed("the remote's list of apps", ParseError::BadLine))
        }
        [] => return Err(BackendError::NotFound(name.clone())),
        [one] => *one,
        many => many
            .iter()
            .copied()
            .find(|reference| reference.branch() == "stable")
            .ok_or_else(|| refused("the app has several branches and none is stable"))?,
    };
    if refs.get(chosen) != Some(&Followed::Yes) {
        return Err(refused("the remote no longer follows the app"));
    }
    Ok(chosen.clone())
}

/// The system's apps from `origin`, read on disk now, as the person's are
/// listed: what a removal for everyone names. Their version is their
/// branch (the system's are not listed by a run).
fn system_apps(root: &crate::backend::SystemRoot, origin: &RemoteName) -> Vec<UserApp> {
    super::system_read::read(root)
        .apps
        .into_iter()
        .filter(|app| app.origin == *origin && app.reference.kind() == FlatpakKind::App)
        .map(|app| UserApp {
            reference: app.reference,
            origin: app.origin,
            version: None,
            active: None,
        })
        .collect()
}

impl FlatpakRemoteBackend {
    /// `run` in this backend's installation: the system's for everyone. A
    /// form with no run for everyone is refused, and no plan is made.
    fn scoped(&self, run: FlatpakArgv) -> Result<FlatpakArgv, BackendError> {
        run.in_scope(self.installation())
            .ok_or_else(|| refused("this change has no form for everyone"))
    }

    fn reads<'a>(&'a self, cancel: &'a CancelToken) -> Reads<'a> {
        Reads {
            exec: self.inner.exec.as_ref(),
            origin: &self.remote,
            cancel,
            system: self.system_reads.then(|| self.inner.root()),
        }
    }

    /// The person's apps from this remote, read now.
    pub(super) fn apps_here(&self, cancel: &CancelToken) -> Result<Vec<UserApp>, BackendError> {
        cancel.check()?;
        let apps = self.reads(cancel).installed()?;
        Ok(apps
            .into_iter()
            .filter(|app| app.origin == self.remote && app.reference.kind() == FlatpakKind::App)
            .collect())
    }

    /// The apps of this remote with an update it still follows, and that are
    /// installed: the list of updates, the remote's own refs and the
    /// installed apps, each read once. An app the remote ended (`eol=`,
    /// `eol-rebase=`) is left out: a rebase is never followed.
    fn due(&self, reads: &Reads<'_>) -> Result<Vec<Due>, BackendError> {
        let pending = reads.pending()?;
        if pending.is_empty() {
            return Ok(Vec::new());
        }
        let refs = reads.refs()?.refs;
        let installed = reads.installed()?;
        Ok(pending
            .into_iter()
            .filter(|pending| refs.get(&pending.reference) == Some(&Followed::Yes))
            .filter_map(|pending| {
                let app = installed
                    .iter()
                    .find(|app| app.reference == pending.reference && app.origin == self.remote)?;
                Some(Due {
                    from: app
                        .active
                        .map_or_else(|| version_of(app), |active| active.to_string()),
                    active: app.active,
                    reference: pending.reference,
                })
            })
            .collect())
    }

    /// The plan that installs `targets` from this remote: each app on its
    /// chosen branch, with the commit whose permissions were read, which
    /// the runner holds the download to.
    pub(super) fn install_plan(
        &self,
        targets: &[PackageName],
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        cancel.check()?;
        let names = app_targets(targets)?;
        // Before any read of what the plan is made from.
        let fingerprint = self.fingerprint()?;
        let reads = self.reads(cancel);
        let listing = reads.refs()?;
        let (mut changes, mut steps) = (Vec::new(), Vec::new());
        for name in names {
            let reference = branch_of(&listing, name)?;
            let commit = reads.commit(&reference)?;
            let metadata = reads.metadata(&reference, commit)?;
            changes.push(PackageChange {
                name: name.clone(),
                action: ChangeAction::Add {
                    version: short(commit),
                },
                provides_for: None,
                download_bytes: None,
                installed_bytes: None,
                origin: None,
            });
            let install = FlatpakArgv::Install {
                origin: self.everyone.clone().unwrap_or_else(|| self.remote.clone()),
                reference,
                commit,
            };
            steps.push(flatpak_step(FlatpakStep {
                run: self.scoped(install)?,
                permissions: Some(metadata.permissions()),
                permissions_added: false,
            }));
        }
        Ok(Transaction::new(
            SourceId::Flatpak,
            fingerprint,
            changes,
            Vec::new(),
            Vec::new(),
            steps,
        ))
    }

    /// The plan that removes `targets`: the person's own ref of each, from
    /// this remote. Never a copy in the system installation.
    pub(super) fn remove_plan(
        &self,
        targets: &[PackageName],
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        cancel.check()?;
        let names = app_targets(targets)?;
        let fingerprint = self.fingerprint()?;
        let apps = match &self.everyone {
            None => self.apps_here(cancel)?,
            Some(origin) => system_apps(self.inner.root(), origin),
        };
        let (mut changes, mut steps) = (Vec::new(), Vec::new());
        for name in names {
            let mine: Vec<&UserApp> = apps
                .iter()
                .filter(|app| app.reference.id() == name.as_str())
                .collect();
            let app = match mine.as_slice() {
                [] => return Err(BackendError::NotFound(name.clone())),
                [one] => *one,
                _ => return Err(refused("the app is installed on several branches")),
            };
            changes.push(PackageChange {
                name: name.clone(),
                action: ChangeAction::Remove {
                    version: version_of(app),
                },
                provides_for: None,
                download_bytes: None,
                installed_bytes: None,
                origin: None,
            });
            steps.push(flatpak_step(FlatpakStep {
                run: self.scoped(FlatpakArgv::Uninstall {
                    reference: app.reference.clone(),
                })?,
                permissions: None,
                permissions_added: false,
            }));
        }
        Ok(Transaction::new(
            SourceId::Flatpak,
            fingerprint,
            changes,
            Vec::new(),
            Vec::new(),
            steps,
        ))
    }

    /// The apps of this remote that wait for an update, with the version
    /// they are at and the commit the remote offers.
    pub(super) fn updates_here(
        &self,
        cancel: &CancelToken,
    ) -> Result<Vec<AvailableUpdate>, BackendError> {
        cancel.check()?;
        let reads = self.reads(cancel);
        let mut updates = Vec::new();
        for due in self.due(&reads)? {
            let commit = reads.commit(&due.reference)?;
            if due.deployed_is(commit) {
                continue;
            }
            updates.push(AvailableUpdate {
                name: name_of(&due.reference)?,
                source: SourceId::Flatpak,
                from: due.from,
                to: short(commit),
                kind: PackageKind::App,
                origin: Origin::None,
            });
        }
        Ok(updates)
    }

    /// The plan that updates this remote's apps, each pinned to the commit
    /// whose permissions were read and compared with the installed app's.
    ///
    /// [`UpdateScope::All`] leaves out an app whose update asks for more
    /// than the installed one had: it waits for the person's own review
    /// ([`UpdateScope::Only`]), where its step says so
    /// (`permissions_added`, and a warning). An app the remote ended is left
    /// out of both.
    pub(super) fn update_plan(
        &self,
        scope: &UpdateScope,
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        cancel.check()?;
        let asked = match scope {
            UpdateScope::All => None,
            UpdateScope::Only(names) => Some(app_targets(names)?),
        };
        let fingerprint = self.fingerprint()?;
        let reads = self.reads(cancel);
        let due = self.due(&reads)?;
        let chosen: Vec<&Due> = match &asked {
            None => due.iter().collect(),
            Some(names) => {
                let mut chosen = Vec::new();
                for name in names {
                    let mine: Vec<&Due> = due
                        .iter()
                        .filter(|due| due.reference.id() == name.as_str())
                        .collect();
                    match mine.as_slice() {
                        [] => return Err(BackendError::NotFound((*name).clone())),
                        [one] => chosen.push(*one),
                        _ => return Err(refused("the app is installed on several branches")),
                    }
                }
                chosen
            }
        };
        let (mut changes, mut warnings, mut steps) = (Vec::new(), Vec::new(), Vec::new());
        for due in chosen {
            let commit = reads.commit(&due.reference)?;
            // Already what is deployed: nothing to do for it.
            if due.deployed_is(commit) {
                continue;
            }
            let new = reads.metadata(&due.reference, commit)?;
            let installed = reads.installed_metadata(&due.reference)?;
            let added = new.added_permissions(&installed);
            if added && asked.is_none() {
                continue;
            }
            let name = name_of(&due.reference)?;
            if added {
                warnings.push(Warning::NewPermissions(name.clone()));
            }
            changes.push(PackageChange {
                name,
                action: ChangeAction::Upgrade {
                    from: due.from.clone(),
                    to: short(commit),
                },
                provides_for: None,
                download_bytes: None,
                installed_bytes: None,
                origin: None,
            });
            steps.push(flatpak_step(FlatpakStep {
                run: self.scoped(FlatpakArgv::Update {
                    reference: due.reference.clone(),
                    commit,
                })?,
                permissions: Some(new.permissions()),
                permissions_added: added,
            }));
        }
        Ok(Transaction::new(
            SourceId::Flatpak,
            fingerprint,
            changes,
            Vec::new(),
            warnings,
            steps,
        ))
    }
}

/// What the tests of the plans share: the answers Flatpak gives, and a
/// backend over a fixture runner that holds them.
///
/// Every output below is written BY HAND in the shape Flatpak prints. The
/// real outputs are recorded on the bench later: until then
/// these are the stand-ins, and no test starts a real Flatpak.
#[cfg(test)]
pub(super) mod bench {
    use std::ffi::OsString;
    use std::sync::Arc;

    use crate::backend::flatpak::{
        FlathubState, FlatpakBackend, FlatpakRemoteBackend, SystemApp, SystemFlatpak, SystemRemote,
        UserRemote,
    };
    use crate::backend::SystemRoot;
    use crate::flatpak_argv::FlatpakArgv;
    use crate::ident::{FlatpakRef, PackageName, RemoteName, Sha256Hex};
    use crate::process::{Exec, ExitKind, FixtureAnswer, FixtureExec, Program};
    use crate::test_support::Scratch;

    pub const MAPS: &str = "app/org.gnome.Maps/x86_64/stable";
    pub const WEATHER: &str = "app/org.gnome.Weather/x86_64/stable";
    pub const OLD_COMMIT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    pub const NEW_COMMIT: &str = "89abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567";

    /// `flatpak remote-ls --user --columns=ref,options -- flathub` in the
    /// shape Flatpak 1.18.4 prints it (Flathub, 2026-11-06): one ref per
    /// line, no tab, since the empty options are trimmed off, and no ended
    /// app (org.old.App), which Flatpak leaves out without `--all`. An app on
    /// a branch only, two branches, an arch that is not ours, and a runtime.
    pub const REMOTE_REFS: &str = "\
app/org.gnome.Maps/x86_64/stable
app/org.gnome.Weather/x86_64/stable
app/org.mozilla.firefox/x86_64/stable
app/org.videolan.VLC/x86_64/stable
app/org.videolan.VLC/x86_64/beta
app/org.example.Nightly/x86_64/beta
app/org.example.Nightly/x86_64/nightly
app/org.example.Lonely/x86_64/beta
app/org.other.Arch/aarch64/stable
runtime/org.gnome.Platform/x86_64/47
";

    /// `flatpak remotes --user --show-disabled --columns=name,title,url,options
    /// --json`, written by hand.
    pub const REMOTES_JSON: &str = r#"[{"name":"flathub","title":"Flathub","url":"https://dl.flathub.org/repo/","options":""}]"#;

    /// `flatpak list --user --app --columns=application,arch,branch,origin,version,active
    /// --json`, written by hand in the exact shape Flatpak prints: each key
    /// the column's title, lower case, spaces as `_` (flatpak 1.18.4,
    /// `app/flatpak-table-printer.c:740-747`; titles in
    /// `app/flatpak-builtins-list.c:58-74`), each value a string, the active
    /// commit cut to 12 digits (`app/flatpak-builtins-list.c:298-301`),
    /// `json_to_string` pretty-printed and a newline. `@MAPS_ACTIVE@` is
    /// Maps' deployed commit.
    const INSTALLED_JSON: &str = r#"[
  {
    "application_id" : "org.gnome.Maps",
    "arch" : "x86_64",
    "branch" : "stable",
    "origin" : "flathub",
    "version" : "47.1",
    "active_commit" : "@MAPS_ACTIVE@"
  },
  {
    "application_id" : "org.gnome.Weather",
    "arch" : "x86_64",
    "branch" : "stable",
    "origin" : "gnome-nightly",
    "version" : "48.alpha",
    "active_commit" : "0123456789ab"
  },
  {
    "application_id" : "org.old.App",
    "arch" : "x86_64",
    "branch" : "stable",
    "origin" : "flathub",
    "version" : "1.0",
    "active_commit" : "0123456789ab"
  },
  {
    "application_id" : "org.example.Two",
    "arch" : "x86_64",
    "branch" : "stable",
    "origin" : "flathub",
    "version" : "2.0",
    "active_commit" : "0123456789ab"
  },
  {
    "application_id" : "org.example.Two",
    "arch" : "x86_64",
    "branch" : "beta",
    "origin" : "flathub",
    "version" : "2.1-beta",
    "active_commit" : "0123456789ab"
  },
  {
    "application_id" : "org.videolan.VLC",
    "arch" : "x86_64",
    "branch" : "stable",
    "origin" : "flathub",
    "version" : "3.0.21",
    "active_commit" : "0123456789ab"
  }
]
"#;

    /// `INSTALLED_JSON` with Maps deployed at `maps_active`, a whole
    /// commit, of which Flatpak prints the first 12 digits.
    pub fn installed_json(maps_active: &str) -> String {
        INSTALLED_JSON.replace("@MAPS_ACTIVE@", &maps_active[..12])
    }

    /// `flatpak info --user --show-metadata` of Maps, written by hand in
    /// Flathub's shape: the home folder is denied.
    pub const INSTALLED_METADATA: &str = "\
[Application]
name=org.gnome.Maps
runtime=org.gnome.Platform/x86_64/47
sdk=org.gnome.Sdk/x86_64/47
command=gnome-maps

[Context]
shared=network;ipc;
sockets=x11;wayland;fallback-x11;
devices=dri;
filesystems=!home;xdg-download;

[Session Bus Policy]
org.freedesktop.Notifications=talk

[Environment]
GTK_USE_PORTAL=1
";

    /// The same app, whose new commit asks for the home folder.
    pub fn metadata_with_home() -> String {
        let new = INSTALLED_METADATA.replace(
            "filesystems=!home;xdg-download;",
            "filesystems=home;xdg-download;",
        );
        assert_ne!(new, INSTALLED_METADATA);
        new
    }

    pub fn app_ref(text: &str) -> FlatpakRef {
        text.parse().unwrap()
    }

    pub fn flathub() -> RemoteName {
        "flathub".parse().unwrap()
    }

    pub fn package(text: &str) -> PackageName {
        text.parse().unwrap()
    }

    pub fn hex(text: &str) -> Sha256Hex {
        text.parse().unwrap()
    }

    /// One run, its exit code and its stdout.
    pub type Answer = (FlatpakArgv, i32, String);

    pub fn ok(run: FlatpakArgv, stdout: &str) -> Answer {
        (run, 0, stdout.to_string())
    }

    pub fn failing(run: FlatpakArgv, code: i32) -> Answer {
        (run, code, String::new())
    }

    /// The fixture runner answering `answers`, then the two reads a backend
    /// may do on its own (its remotes, its installed apps) when `answers`
    /// holds no other for them. A run with no answer is refused.
    pub fn fixture(mut answers: Vec<Answer>) -> FixtureExec {
        answers.push(ok(FlatpakArgv::Remotes, REMOTES_JSON));
        answers.push(ok(
            FlatpakArgv::ListInstalledApps,
            &installed_json(OLD_COMMIT),
        ));
        answers
            .into_iter()
            .fold(FixtureExec::new(), |fixture, (run, code, stdout)| {
                fixture.answering_query(
                    run.argv().into_iter().map(OsString::from).collect(),
                    FixtureAnswer::Output {
                        status: ExitKind::Code(code),
                        stdout: stdout.into_bytes(),
                        stderr: Vec::new(),
                    },
                )
            })
    }

    pub fn user_remote(name: &str, url: &str, disabled: bool, verified: bool) -> UserRemote {
        UserRemote {
            name: name.parse().unwrap(),
            title: None,
            url: url.to_string(),
            disabled,
            verified,
        }
    }

    /// A backend over `fixture`, in a sandbox root, with the person's
    /// `remotes` and the system's `system_apps`.
    pub fn backend_over(
        fixture: &Arc<FixtureExec>,
        scratch: &Scratch,
        remotes: Vec<UserRemote>,
        system_apps: &[SystemApp],
    ) -> Arc<FlatpakBackend> {
        backend_with_system(fixture, scratch, remotes, Vec::new(), system_apps)
    }

    /// [`backend_over`], with the system's own `system_remotes` too.
    pub fn backend_with_system(
        fixture: &Arc<FixtureExec>,
        scratch: &Scratch,
        remotes: Vec<UserRemote>,
        system_remotes: Vec<SystemRemote>,
        system_apps: &[SystemApp],
    ) -> Arc<FlatpakBackend> {
        Arc::new(FlatpakBackend {
            exec: Arc::new(Exec::Fixture(Arc::clone(fixture))),
            root: SystemRoot::sandbox(scratch.path()).unwrap(),
            user_dir: None,
            remotes,
            system: SystemFlatpak {
                remotes: system_remotes,
                apps: system_apps.to_vec(),
                skipped: Vec::new(),
            },
            flathub: FlathubState::User {
                name: flathub(),
                also_system: !system_apps.is_empty(),
            },
        })
    }

    /// Flathub as the person's remote, and the backend of it.
    pub struct Bench {
        pub fixture: Arc<FixtureExec>,
        pub inner: Arc<FlatpakBackend>,
        pub backend: Arc<FlatpakRemoteBackend>,
        _scratch: Scratch,
    }

    pub fn bench_for(answers: Vec<Answer>, system_apps: &[SystemApp]) -> Bench {
        bench_of(fixture(answers), system_apps)
    }

    pub fn bench_of(fixture: FixtureExec, system_apps: &[SystemApp]) -> Bench {
        let fixture = fixture.into_shared();
        let scratch = Scratch::new("flatpak-plan");
        let remotes = vec![user_remote(
            "flathub",
            hyprnux_flathub_file::FLATHUB_URL,
            false,
            true,
        )];
        let inner = backend_over(&fixture, &scratch, remotes, system_apps);
        let backend = inner.for_remote(flathub()).unwrap();
        Bench {
            fixture,
            inner,
            backend,
            _scratch: scratch,
        }
    }

    impl Bench {
        /// Every argv the runner was asked, in order.
        pub fn asked(&self) -> Vec<Vec<String>> {
            self.fixture
                .queries()
                .into_iter()
                .map(|argv| {
                    argv.into_iter()
                        .map(|word| word.to_string_lossy().into_owned())
                        .collect()
                })
                .collect()
        }

        /// Whether any run asked was a read of `subcommand` (`remote-info`,
        /// `info`, ...).
        pub fn asked_any(&self, subcommand: &str) -> bool {
            self.asked().iter().any(|argv| argv[1] == subcommand)
        }

        /// What every plan holds to: the runs it started are reads of the
        /// person's installation, never a change, never the system's.
        pub fn assert_only_user_reads(&self) {
            for argv in self.asked() {
                assert_eq!(argv[0], Program::Flatpak.path(), "{argv:?}");
                assert!(
                    ["remote-ls", "remote-info", "info", "list", "remotes"]
                        .contains(&argv[1].as_str()),
                    "a plan started a run that is not a read: {argv:?}"
                );
                assert!(argv.iter().any(|word| word == "--user"), "{argv:?}");
                assert!(
                    !argv
                        .iter()
                        .any(|word| word == "--system" || word.starts_with("--installation")),
                    "{argv:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::bench::*;
    use super::*;
    use crate::backend::flatpak::SystemApp;
    use crate::backend::traits::{Installer, Remover, Updater};
    use crate::backend::transaction::{Privilege, StepCommand};
    use crate::flatpak_argv::{
        INHIBIT_MODE, INHIBIT_WHAT, INHIBIT_WHO, INHIBIT_WHY, INHIBIT_WHY_INSTALL,
    };
    use crate::helper::protocol::RemoveMode;

    /// The first 12 hex digits of a commit, as a plan shows it.
    fn twelve(commit: &str) -> String {
        commit.chars().take(12).collect()
    }

    /// The line Advanced shows for a run under the inhibitor, which says
    /// `why` it holds the sleep off.
    fn inhibited(why: &str, tail: &str) -> String {
        format!(
            "/usr/bin/systemd-inhibit --what={INHIBIT_WHAT} --mode={INHIBIT_MODE} \
             --who={INHIBIT_WHO} --why={why} -- /usr/bin/flatpak {tail}"
        )
    }

    fn flatpak_steps(tx: &Transaction) -> Vec<&FlatpakStep> {
        tx.steps()
            .iter()
            .map(|step| match step.command() {
                StepCommand::Flatpak(step) => step,
                other => panic!("not a Flatpak step: {other:?}"),
            })
            .collect()
    }

    /// The reads that make an install plan of `reference`.
    fn install_answers(reference: &str, metadata: &str) -> Vec<Answer> {
        vec![
            ok(FlatpakArgv::ListRemote { origin: flathub() }, REMOTE_REFS),
            ok(
                FlatpakArgv::RemoteCommit {
                    origin: flathub(),
                    reference: app_ref(reference),
                },
                &format!("{NEW_COMMIT}\n"),
            ),
            ok(
                FlatpakArgv::RemoteMetadata {
                    origin: flathub(),
                    reference: app_ref(reference),
                    commit: hex(NEW_COMMIT),
                },
                metadata,
            ),
        ]
    }

    /// The reads that make an update plan of Maps, the Weather app of
    /// another remote and an app the remote ended being listed too.
    fn update_answers(maps_active: &str, new_metadata: &str) -> Vec<Answer> {
        vec![
            ok(
                FlatpakArgv::ListUpdates,
                &format!(
                    "{MAPS}\tflathub\n{WEATHER}\tgnome-nightly\napp/org.old.App/x86_64/stable\tflathub\n"
                ),
            ),
            ok(FlatpakArgv::ListRemote { origin: flathub() }, REMOTE_REFS),
            ok(FlatpakArgv::ListInstalledApps, &installed_json(maps_active)),
            ok(
                FlatpakArgv::RemoteCommit {
                    origin: flathub(),
                    reference: app_ref(MAPS),
                },
                &format!("{NEW_COMMIT}\n"),
            ),
            ok(
                FlatpakArgv::RemoteMetadata {
                    origin: flathub(),
                    reference: app_ref(MAPS),
                    commit: hex(NEW_COMMIT),
                },
                new_metadata,
            ),
            ok(
                FlatpakArgv::InstalledMetadata {
                    reference: app_ref(MAPS),
                },
                INSTALLED_METADATA,
            ),
        ]
    }

    #[test]
    fn an_install_is_one_step_holding_the_commit_whose_permissions_are_shown() {
        let bench = bench_for(install_answers(MAPS, INSTALLED_METADATA), &[]);
        let tx = bench
            .backend
            .plan_install(&[package("org.gnome.Maps")], &CancelToken::new())
            .unwrap();
        assert_eq!(tx.source(), SourceId::Flatpak);
        let [step] = flatpak_steps(&tx)[..] else {
            panic!("one step: {tx:?}")
        };
        assert_eq!(
            step.run,
            FlatpakArgv::Install {
                origin: flathub(),
                reference: app_ref(MAPS),
                commit: hex(NEW_COMMIT),
            }
        );
        // The golden line: the user's installation, the operands after
        // `--`, under the inhibitor, and no `--commit`, which `flatpak
        // install` does not take: the step holds the commit as a value.
        assert_eq!(
            tx.steps()[0].display_for_reading(),
            inhibited(
                INHIBIT_WHY_INSTALL,
                &format!("install --user --noninteractive --assumeyes -- flathub {MAPS}")
            )
        );
        assert!(!tx.steps()[0].display_for_reading().contains("--commit"));
        assert_eq!(tx.steps()[0].program(), "/usr/bin/systemd-inhibit");
        assert_eq!(tx.steps()[0].privilege(), Privilege::User);
        // The permissions shown are the metadata of that commit.
        let shown = step.permissions.as_ref().expect("an install shows them");
        assert!(shown.network && !shown.unrestricted_home);
        assert!(shown.sockets.iter().any(|socket| socket == "wayland"));
        assert!(!step.permissions_added);
        assert_eq!(tx.changes().len(), 1);
        assert_eq!(tx.changes()[0].name, package("org.gnome.Maps"));
        assert_eq!(
            tx.changes()[0].action,
            ChangeAction::Add {
                version: twelve(NEW_COMMIT)
            }
        );
        // Stamped with the installation's fingerprint.
        assert_eq!(tx.fingerprint(), bench.backend.fingerprint().unwrap());
        bench.assert_only_user_reads();
    }

    #[test]
    fn a_branch_is_the_only_one_or_stable_among_several() {
        for (id, chosen) in [
            // The remote offers it on `beta` only.
            ("org.example.Lonely", "app/org.example.Lonely/x86_64/beta"),
            // `beta` and `stable`: stable.
            ("org.videolan.VLC", "app/org.videolan.VLC/x86_64/stable"),
        ] {
            let bench = bench_for(install_answers(chosen, INSTALLED_METADATA), &[]);
            let tx = bench
                .backend
                .plan_install(&[package(id)], &CancelToken::new())
                .unwrap();
            let [step] = flatpak_steps(&tx)[..] else {
                panic!("one step for {id}")
            };
            let FlatpakArgv::Install { reference, .. } = &step.run else {
                panic!("an install for {id}")
            };
            assert_eq!(reference.as_str(), chosen);
        }
    }

    #[test]
    fn no_branch_to_choose_is_a_refusal_and_an_app_the_remote_lacks_is_not_found() {
        // `beta` and `nightly`, no `stable`.
        let refused = ["org.example.Nightly"];
        for id in refused {
            let bench = bench_for(
                vec![ok(
                    FlatpakArgv::ListRemote { origin: flathub() },
                    REMOTE_REFS,
                )],
                &[],
            );
            let err = bench
                .backend
                .plan_install(&[package(id)], &CancelToken::new())
                .unwrap_err();
            assert!(matches!(err, BackendError::Refused(_)), "{id}: {err:?}");
            // Nothing past the list of refs was read.
            assert!(!bench.asked_any("remote-info"), "{id}");
            bench.assert_only_user_reads();
        }
        // The remote ended org.old.App: Flatpak no longer lists it.
        for id in ["org.nowhere.App", "org.other.Arch", "org.old.App"] {
            let bench = bench_for(
                vec![ok(
                    FlatpakArgv::ListRemote { origin: flathub() },
                    REMOTE_REFS,
                )],
                &[],
            );
            let err = bench
                .backend
                .plan_install(&[package(id)], &CancelToken::new())
                .unwrap_err();
            assert!(
                matches!(&err, BackendError::NotFound(name) if name.as_str() == id),
                "{id}: {err:?}"
            );
        }
    }

    /// The options column prints the remote's own text, so a line of the list
    /// can be no ref. The plan goes on when the app sits on a line of its
    /// own, and an app that is nowhere is unreadable, never "not found": the
    /// line left out may have been it.
    #[test]
    fn a_line_that_is_no_ref_makes_an_absent_app_unreadable_and_never_not_found() {
        let stray = format!("{REMOTE_REFS}continued from the line above\n");
        let mut answers = install_answers(MAPS, INSTALLED_METADATA);
        answers[0] = ok(FlatpakArgv::ListRemote { origin: flathub() }, &stray);
        let bench = bench_for(answers, &[]);
        let tx = bench
            .backend
            .plan_install(&[package("org.gnome.Maps")], &CancelToken::new())
            .unwrap();
        assert_eq!(tx.changes().len(), 1);
        bench.assert_only_user_reads();

        let bench = bench_for(
            vec![ok(FlatpakArgv::ListRemote { origin: flathub() }, &stray)],
            &[],
        );
        let err = bench
            .backend
            .plan_install(&[package("org.nowhere.App")], &CancelToken::new())
            .unwrap_err();
        assert!(matches!(err, BackendError::Malformed { .. }), "{err:?}");
        bench.assert_only_user_reads();
    }

    /// A ref forged in an end-of-life text (a tab and only blanks
    /// after it) is no ref the remote follows. Maps, whose own line is not
    /// printed (the remote ended it), is unreadable, never planned, and
    /// nothing past the list of refs is read.
    #[test]
    fn a_ref_forged_in_an_end_of_life_text_is_not_a_followed_app() {
        let forged = format!("app/org.old.App/x86_64/stable\teol=Moved on.\n{MAPS}\t \nand on\n");
        let bench = bench_for(
            vec![ok(FlatpakArgv::ListRemote { origin: flathub() }, &forged)],
            &[],
        );
        let err = bench
            .backend
            .plan_install(&[package("org.gnome.Maps")], &CancelToken::new())
            .unwrap_err();
        assert!(matches!(err, BackendError::Malformed { .. }), "{err:?}");
        assert!(!bench.asked_any("remote-info"));
        bench.assert_only_user_reads();
    }

    #[test]
    fn an_id_that_is_not_a_flatpak_app_is_refused_before_any_run() {
        // A `/` cannot even be made into a `PackageName`; these are names a
        // `PackageName` takes that no Flatpak app has.
        for id in [
            "vlc",
            "org.foo",
            "org.foo.bar+baz",
            "org.foo.bar@x",
            "org.foo.1bar",
        ] {
            let bench = bench_for(Vec::new(), &[]);
            let cancel = CancelToken::new();
            let targets = [package(id)];
            for err in [
                bench.backend.plan_install(&targets, &cancel).unwrap_err(),
                bench
                    .backend
                    .plan_remove(&targets, RemoveMode::WithOrphans, &cancel)
                    .unwrap_err(),
                bench
                    .backend
                    .plan_update(&UpdateScope::Only(targets.to_vec()), &cancel)
                    .unwrap_err(),
            ] {
                assert!(matches!(err, BackendError::Refused(_)), "{id}: {err:?}");
            }
            assert_eq!(bench.fixture.runs(), 0, "{id}: no run, not even a read");
        }
        // Nothing asked for is a refusal too.
        let bench = bench_for(Vec::new(), &[]);
        let err = bench
            .backend
            .plan_install(&[], &CancelToken::new())
            .unwrap_err();
        assert!(matches!(err, BackendError::Refused(_)));
        assert_eq!(bench.fixture.runs(), 0);
    }

    #[test]
    fn the_commit_pinned_is_the_one_whose_metadata_was_read_and_none_is_pinned_unread() {
        let maps = app_ref(MAPS);
        let list = ok(FlatpakArgv::ListRemote { origin: flathub() }, REMOTE_REFS);
        let commit_run = |commit: &str| {
            ok(
                FlatpakArgv::RemoteCommit {
                    origin: flathub(),
                    reference: maps.clone(),
                },
                &format!("{commit}\n"),
            )
        };
        let metadata_run = |commit: &str| {
            ok(
                FlatpakArgv::RemoteMetadata {
                    origin: flathub(),
                    reference: maps.clone(),
                    commit: hex(commit),
                },
                INSTALLED_METADATA,
            )
        };
        // The remote's commit is OLD: OLD's metadata is read, OLD is pinned.
        let bench = bench_for(
            vec![
                list.clone(),
                commit_run(OLD_COMMIT),
                metadata_run(OLD_COMMIT),
            ],
            &[],
        );
        let tx = bench
            .backend
            .plan_install(&[package("org.gnome.Maps")], &CancelToken::new())
            .unwrap();
        let [step] = flatpak_steps(&tx)[..] else {
            panic!("one step")
        };
        assert!(
            matches!(&step.run, FlatpakArgv::Install { commit, .. } if *commit == hex(OLD_COMMIT))
        );
        assert!(bench
            .asked()
            .iter()
            .any(|argv| argv.contains(&format!("--commit={OLD_COMMIT}"))));
        // The remote's commit is NEW but only OLD's metadata can be read:
        // no plan, and nothing pins what was not read.
        let bench = bench_for(
            vec![list, commit_run(NEW_COMMIT), metadata_run(OLD_COMMIT)],
            &[],
        );
        let err = bench
            .backend
            .plan_install(&[package("org.gnome.Maps")], &CancelToken::new())
            .unwrap_err();
        assert!(matches!(err, BackendError::Refused(_)), "{err:?}");
        bench.assert_only_user_reads();
    }

    #[test]
    fn an_unreadable_answer_is_an_error_and_never_a_plan() {
        let maps = app_ref(MAPS);
        let list = ok(FlatpakArgv::ListRemote { origin: flathub() }, REMOTE_REFS);
        let commit_run = FlatpakArgv::RemoteCommit {
            origin: flathub(),
            reference: maps.clone(),
        };
        let metadata_run = FlatpakArgv::RemoteMetadata {
            origin: flathub(),
            reference: maps,
            commit: hex(NEW_COMMIT),
        };
        let commit_ok = ok(commit_run.clone(), &format!("{NEW_COMMIT}\n"));
        // (what went wrong, the answers, whether the answer was unreadable
        // rather than refused)
        let cases: Vec<(&str, Vec<Answer>, bool)> = vec![
            (
                "a commit that is not one",
                vec![list.clone(), ok(commit_run.clone(), "not a commit\n")],
                true,
            ),
            (
                "the commit read fails",
                vec![list.clone(), failing(commit_run, 1)],
                false,
            ),
            (
                "no answer to the metadata",
                vec![list.clone(), commit_ok.clone()],
                false,
            ),
            (
                "the metadata read fails",
                vec![
                    list.clone(),
                    commit_ok.clone(),
                    failing(metadata_run.clone(), 1),
                ],
                false,
            ),
            (
                "metadata out of shape",
                vec![list.clone(), commit_ok, ok(metadata_run, "network=true\n")],
                true,
            ),
            (
                "a list of refs out of shape",
                vec![ok(
                    FlatpakArgv::ListRemote { origin: flathub() },
                    "not a ref\t\n",
                )],
                true,
            ),
            (
                "the list of refs fails",
                vec![failing(FlatpakArgv::ListRemote { origin: flathub() }, 1)],
                false,
            ),
        ];
        for (what, answers, unreadable) in cases {
            let bench = bench_for(answers, &[]);
            let err = bench
                .backend
                .plan_install(&[package("org.gnome.Maps")], &CancelToken::new())
                .unwrap_err();
            if unreadable {
                assert!(
                    matches!(err, BackendError::Malformed { .. }),
                    "{what}: {err:?}"
                );
            } else {
                assert!(matches!(err, BackendError::Refused(_)), "{what}: {err:?}");
            }
            // Whatever failed, the plan ran no change.
            bench.assert_only_user_reads();
        }
    }

    #[test]
    fn a_cancelled_plan_stops_between_its_reads() {
        let cancel = CancelToken::new();
        // Already cancelled: not one run.
        let bench = bench_for(install_answers(MAPS, INSTALLED_METADATA), &[]);
        cancel.cancel();
        let err = bench
            .backend
            .plan_install(&[package("org.gnome.Maps")], &cancel)
            .unwrap_err();
        assert!(matches!(err, BackendError::Cancelled));
        assert_eq!(bench.fixture.runs(), 0);

        for err in [
            bench
                .backend
                .plan_remove(
                    &[package("org.gnome.Maps")],
                    RemoveMode::WithOrphans,
                    &cancel,
                )
                .unwrap_err(),
            bench
                .backend
                .plan_update(&UpdateScope::All, &cancel)
                .unwrap_err(),
            bench.backend.check_updates(&cancel).unwrap_err(),
        ] {
            assert!(matches!(err, BackendError::Cancelled), "{err:?}");
        }
        assert_eq!(bench.fixture.runs(), 0);

        // Cancelled between two reads of a plan: the next read does not
        // start. (A fixture runner calls no hook for a Flatpak run, so the
        // reads are driven one by one.)
        let cancel = CancelToken::new();
        let origin = flathub();
        let reads = Reads {
            exec: bench.inner.exec.as_ref(),
            origin: &origin,
            cancel: &cancel,
            system: None,
        };
        assert!(reads.refs().is_ok());
        assert_eq!(bench.fixture.runs(), 1);
        cancel.cancel();
        let err = reads.commit(&app_ref(MAPS)).unwrap_err();
        assert!(matches!(err, BackendError::Cancelled), "{err:?}");
        assert_eq!(
            bench.fixture.runs(),
            1,
            "the read after the cancel never started"
        );
    }

    #[test]
    fn a_removal_is_one_step_on_the_users_ref_even_with_a_system_copy() {
        // Maps is installed for the person (flathub) and for the whole
        // computer: the plan has the person's, and no other.
        let system_copy = SystemApp {
            reference: app_ref(MAPS),
            origin: flathub(),
        };
        let bench = bench_for(Vec::new(), &[system_copy]);
        let tx = bench
            .backend
            .plan_remove(
                &[package("org.gnome.Maps")],
                RemoveMode::WithOrphans,
                &CancelToken::new(),
            )
            .unwrap();
        let [step] = flatpak_steps(&tx)[..] else {
            panic!("one step: {tx:?}")
        };
        assert_eq!(
            step.run,
            FlatpakArgv::Uninstall {
                reference: app_ref(MAPS)
            }
        );
        let line = tx.steps()[0].display_for_reading();
        assert_eq!(
            line,
            format!("/usr/bin/flatpak uninstall --user --noninteractive --assumeyes -- {MAPS}")
        );
        assert!(!line.contains("--system"));
        assert_eq!(tx.steps()[0].program(), "/usr/bin/flatpak");
        assert_eq!(tx.steps()[0].privilege(), Privilege::User);
        assert_eq!(step.permissions, None);
        assert_eq!(
            tx.changes()[0].action,
            ChangeAction::Remove {
                version: "47.1".to_string()
            }
        );
        assert_eq!(tx.changes().len(), 1);
        bench.assert_only_user_reads();
    }

    #[test]
    fn an_app_only_the_system_has_or_another_remote_has_is_not_found() {
        let system_only = SystemApp {
            reference: app_ref(MAPS),
            origin: flathub(),
        };
        // Flatpak lists nothing for the person: it prints no output at all.
        let bench = bench_for(vec![ok(FlatpakArgv::ListInstalledApps, "")], &[system_only]);
        let err = bench
            .backend
            .plan_remove(
                &[package("org.gnome.Maps")],
                RemoveMode::WithOrphans,
                &CancelToken::new(),
            )
            .unwrap_err();
        assert!(
            matches!(&err, BackendError::NotFound(name) if name.as_str() == "org.gnome.Maps"),
            "{err:?}"
        );
        // Weather is the person's, from `gnome-nightly`: not this remote's.
        let bench = bench_for(Vec::new(), &[]);
        let err = bench
            .backend
            .plan_remove(
                &[package("org.gnome.Weather")],
                RemoveMode::WithOrphans,
                &CancelToken::new(),
            )
            .unwrap_err();
        assert!(matches!(err, BackendError::NotFound(_)), "{err:?}");
        bench.assert_only_user_reads();
    }

    #[test]
    fn an_app_installed_on_two_branches_is_refused_for_removal() {
        let bench = bench_for(Vec::new(), &[]);
        let err = bench
            .backend
            .plan_remove(
                &[package("org.example.Two")],
                RemoveMode::WithOrphans,
                &CancelToken::new(),
            )
            .unwrap_err();
        assert!(matches!(err, BackendError::Refused(_)), "{err:?}");
    }

    #[test]
    fn an_update_is_pinned_to_the_commit_read_and_leaves_other_remotes_and_ended_apps_alone() {
        let bench = bench_for(update_answers(OLD_COMMIT, INSTALLED_METADATA), &[]);
        let tx = bench
            .backend
            .plan_update(&UpdateScope::All, &CancelToken::new())
            .unwrap();
        let [step] = flatpak_steps(&tx)[..] else {
            panic!("one step: {tx:?}")
        };
        assert_eq!(
            step.run,
            FlatpakArgv::Update {
                reference: app_ref(MAPS),
                commit: hex(NEW_COMMIT),
            }
        );
        assert_eq!(
            tx.steps()[0].display_for_reading(),
            inhibited(
                INHIBIT_WHY,
                &format!(
                    "update --user --noninteractive --assumeyes --commit={NEW_COMMIT} -- {MAPS}"
                )
            )
        );
        assert!(!step.permissions_added);
        assert!(step.permissions.is_some());
        assert!(tx.warnings().is_empty());
        assert_eq!(
            tx.changes()[0].action,
            ChangeAction::Upgrade {
                from: twelve(OLD_COMMIT),
                to: twelve(NEW_COMMIT),
            }
        );
        assert_eq!(tx.changes().len(), 1);
        // The app of another remote and the ended app were not even read.
        for argv in bench.asked() {
            if ["remote-info", "info"].contains(&argv[1].as_str()) {
                assert!(
                    !argv
                        .iter()
                        .any(|word| word.contains("Weather") || word.contains("org.old.App")),
                    "{argv:?}"
                );
            }
        }
        bench.assert_only_user_reads();
    }

    #[test]
    fn an_update_that_adds_the_home_folder_waits_for_its_own_review() {
        let bench = bench_for(update_answers(OLD_COMMIT, &metadata_with_home()), &[]);
        let cancel = CancelToken::new();
        // `All` leaves it out: nothing to run, and it is not applied alone.
        let all = bench
            .backend
            .plan_update(&UpdateScope::All, &cancel)
            .unwrap();
        assert!(all.is_empty(), "{all:?}");
        // Asked on its own it is planned, saying what it adds.
        let only = bench
            .backend
            .plan_update(&UpdateScope::Only(vec![package("org.gnome.Maps")]), &cancel)
            .unwrap();
        let [step] = flatpak_steps(&only)[..] else {
            panic!("one step: {only:?}")
        };
        assert!(step.permissions_added);
        assert!(step.permissions.as_ref().unwrap().unrestricted_home);
        assert_eq!(
            only.warnings(),
            [Warning::NewPermissions(package("org.gnome.Maps"))]
        );
        assert!(
            matches!(&step.run, FlatpakArgv::Update { commit, .. } if *commit == hex(NEW_COMMIT))
        );
        bench.assert_only_user_reads();
    }

    #[test]
    fn an_update_asked_for_by_name_needs_an_update_of_this_remote_the_remote_follows() {
        let bench = bench_for(update_answers(OLD_COMMIT, INSTALLED_METADATA), &[]);
        let cancel = CancelToken::new();
        // Weather's update is `gnome-nightly`'s; org.old.App's remote no longer lists it.
        for id in ["org.gnome.Weather", "org.old.App", "org.videolan.VLC"] {
            let err = bench
                .backend
                .plan_update(&UpdateScope::Only(vec![package(id)]), &cancel)
                .unwrap_err();
            assert!(
                matches!(&err, BackendError::NotFound(name) if name.as_str() == id),
                "{id}: {err:?}"
            );
        }
        let err = bench
            .backend
            .plan_update(&UpdateScope::Only(Vec::new()), &cancel)
            .unwrap_err();
        assert!(matches!(err, BackendError::Refused(_)));
    }

    #[test]
    fn an_app_already_at_the_commit_is_left_out_of_the_update() {
        // Maps' deployed commit is the one the remote offers: `flatpak list`
        // prints only its first 12 digits, and they are enough.
        let bench = bench_for(update_answers(NEW_COMMIT, INSTALLED_METADATA), &[]);
        let tx = bench
            .backend
            .plan_update(&UpdateScope::All, &CancelToken::new())
            .unwrap();
        assert!(tx.is_empty(), "{tx:?}");
        assert!(!bench.asked_any("info"), "its metadata was not read");
        let list = bench.backend.check_updates(&CancelToken::new()).unwrap();
        assert!(list.is_empty());
    }

    #[test]
    fn the_updates_waiting_are_this_remotes_followed_apps_with_their_commits() {
        let bench = bench_for(update_answers(OLD_COMMIT, INSTALLED_METADATA), &[]);
        let list = bench.backend.check_updates(&CancelToken::new()).unwrap();
        assert_eq!(
            list,
            [AvailableUpdate {
                name: package("org.gnome.Maps"),
                source: SourceId::Flatpak,
                from: twelve(OLD_COMMIT),
                to: twelve(NEW_COMMIT),
                kind: PackageKind::App,
                origin: Origin::None,
            }]
        );
        bench.assert_only_user_reads();
    }

    #[test]
    fn every_run_a_plan_starts_is_a_read_of_the_users_installation() {
        // One bench for each plan, then the sum of what they asked.
        let install = bench_for(install_answers(MAPS, INSTALLED_METADATA), &[]);
        install
            .backend
            .plan_install(&[package("org.gnome.Maps")], &CancelToken::new())
            .unwrap();
        let remove = bench_for(Vec::new(), &[]);
        remove
            .backend
            .plan_remove(
                &[package("org.gnome.Maps")],
                RemoveMode::WithOrphans,
                &CancelToken::new(),
            )
            .unwrap();
        let update = bench_for(update_answers(OLD_COMMIT, INSTALLED_METADATA), &[]);
        update
            .backend
            .plan_update(&UpdateScope::All, &CancelToken::new())
            .unwrap();
        for bench in [&install, &remove, &update] {
            assert!(!bench.asked().is_empty());
            bench.assert_only_user_reads();
        }
    }
}
