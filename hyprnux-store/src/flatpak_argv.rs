//! Flatpak as the user: the automatic updates' reads and update, and the
//! store's own reads, installs, removals and addition of Flathub, each an
//! argv made from typed values only ([`FlatpakArgv`]), and [`check`], which
//! holds an argv to one of these shapes again before `process.rs` starts
//! it. Built with `net` only: the root helper's entry points, built
//! without it, hold none of this.
//!
//! Every run is the person's own: Flatpak runs as them, never as root, and
//! the store never asks for a password itself. A run names its installation
//! with one word, right after Flatpak's verb: `--user`, the person's own,
//! or `--system`, the computer's, which Flatpak's own helper writes under
//! its polkit rules. Only the forms of an install, a removal,
//! their reads of the remote, the addition of Flathub and, for
//! the reviewed update of an app for everyone with its two reads (the
//! updates of ONE named remote, [`FlatpakArgv::ListUpdatesOf`], and the
//! installed app's metadata) have a system run ([`SystemRun`]): the list
//! of every remote's updates and the AppStream refresh are never one, and
//! the automatic updates refuse any system run of theirs, so nothing that
//! runs without someone in front of the window and nothing that reaches
//! Flathub for the catalog touches the system installation.
//! `--installation` is never a word of any run. Every name comes after a `--`. The ref of a metadata
//! read, of an install, of a removal and of an update is an app's
//! (`app/…`), never a runtime's. A remote whose name ends like one of
//! Flatpak's files ([`names_a_file`]) is never named.
//!
//! An update pins the commit the permissions were read from (`--commit=`).
//! `flatpak install` has no such option (app/flatpak-builtins-install.c,
//! its `options[]`, lines 66-90 in Flatpak 1.18.4): the plan's install
//! ([`FlatpakArgv::Install`]) keeps that commit as a value, and its runner
//! makes it two runs, the download alone ([`FlatpakArgv::InstallPull`],
//! `--no-deploy`) then, once the commit downloaded is read and found to be
//! that one, its deployment alone ([`FlatpakArgv::InstallDeploy`],
//! `--no-pull`). The plan's install is never one run: [`check`] refuses
//! its argv. Each takes one ref and runs under `systemd-inhibit`, so the
//! computer does not sleep or shut down in the middle of it; each says its
//! own fixed reason there: an install is "Installing apps", an update
//! "Updating apps". No option of Flatpak's that loosens a check
//! (`--no-gpg-verify`, `--gpg-import`, `--force`, `--no-related` and the
//! like) is in any shape, and no shape takes an address: Flathub is added
//! from the store's own checked file only, in either installation.

use std::time::Duration;

use hyprnux_flathub_file::{FLATHUB_FILE, FLATHUB_REMOTE_NAME};

use crate::ident::{FlatpakInstallation, FlatpakKind, FlatpakRef, RemoteName, Sha256Hex};
use crate::process::{Limits, Program};

/// What the inhibitor blocks while an install or an update runs.
pub const INHIBIT_WHAT: &str = "sleep:shutdown";
pub const INHIBIT_MODE: &str = "block";
pub const INHIBIT_WHO: &str = "Hyprnux Store";
/// What the inhibitor says it is for, one fixed text per intention and chosen
/// by the form in [`FlatpakArgv::argv`], never built from a name or any other
/// value: an update's here, an install's below. A removal does not run under
/// the inhibitor, so it has none.
pub const INHIBIT_WHY: &str = "Updating apps";
pub const INHIBIT_WHY_INSTALL: &str = "Installing apps";

/// The reads: the remote's index can be slow to come, the answers small.
const READ_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(120),
    stdout_max: 1024 * 1024,
    stderr_max: 16 * 1024,
};
/// A remote's whole list of refs: a few thousand lines on Flathub.
const LIST_REMOTE_LIMITS: Limits = Limits {
    stdout_max: 8 * 1024 * 1024,
    ..READ_LIMITS
};
/// The person's remotes: a few lines each, and a few remotes.
const REMOTES_LIMITS: Limits = Limits {
    stdout_max: 256 * 1024,
    ..READ_LIMITS
};
/// One app's update or install: its download and deploy, bounded.
const UPDATE_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(30 * 60),
    stdout_max: 4 * 1024 * 1024,
    stderr_max: 64 * 1024,
};
/// One app's removal.
const UNINSTALL_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(10 * 60),
    stdout_max: 1024 * 1024,
    stderr_max: 64 * 1024,
};
/// A remote's AppStream refresh: one download, then a deploy.
const APPSTREAM_LIMITS: Limits = Limits {
    timeout: Duration::from_secs(5 * 60),
    stdout_max: 1024 * 1024,
    stderr_max: 64 * 1024,
};

/// One run of Flatpak as the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatpakArgv {
    /// The person's apps with an update, one per line: `ref` and `origin`,
    /// tab-separated.
    ListUpdates,
    /// The apps with an update from `origin` alone, in the same two
    /// columns: what the system installation's apps are listed with
    ///, so only the remote named, the system's Flathub, is
    /// asked.
    ListUpdatesOf { origin: RemoteName },
    /// Every ref `origin` offers, with its options (`eol=`, `eol-rebase=`).
    ListRemote { origin: RemoteName },
    /// The commit `origin` offers for the app `reference`.
    RemoteCommit {
        origin: RemoteName,
        reference: FlatpakRef,
    },
    /// The metadata (permissions) of that commit.
    RemoteMetadata {
        origin: RemoteName,
        reference: FlatpakRef,
        commit: Sha256Hex,
    },
    /// The metadata of the app as installed.
    InstalledMetadata { reference: FlatpakRef },
    /// The update of the app to exactly `commit`, under the inhibitor.
    Update {
        reference: FlatpakRef,
        commit: Sha256Hex,
    },
    /// The person's remotes, disabled ones too, as JSON: name, title, URL
    /// and options.
    Remotes,
    /// The person's apps, as JSON: id, arch, branch, origin, version and
    /// active commit.
    ListInstalledApps,
    /// The install of the app `reference` from `origin`, as the plan has
    /// it: `commit` is the one whose permissions the review showed. Not a
    /// run of its own, since `flatpak install` takes no `--commit`: its
    /// runner makes it [`Self::InstallPull`], a read of the commit
    /// downloaded, then [`Self::InstallDeploy`]. Its argv is the one
    /// command Advanced shows for it, which [`check`] refuses: no runner
    /// starts it whole.
    Install {
        origin: RemoteName,
        reference: FlatpakRef,
        commit: Sha256Hex,
    },
    /// The download of the app `reference` from `origin` into the person's
    /// installation, not deployed (`--no-deploy`), under the inhibitor.
    InstallPull {
        origin: RemoteName,
        reference: FlatpakRef,
    },
    /// The deployment of what [`Self::InstallPull`] downloaded, with no
    /// download (`--no-pull`), under the inhibitor.
    InstallDeploy {
        origin: RemoteName,
        reference: FlatpakRef,
    },
    /// The removal of the app `reference`.
    Uninstall { reference: FlatpakRef },
    /// The refresh of `origin`'s AppStream data.
    UpdateAppstream { origin: RemoteName },
    /// Flathub added to the person's installation from the store's checked
    /// file (`hyprnux_flathub_file::FLATHUB_FILE`), under its name.
    AddFlathub,
    /// One of the forms above in the system installation: its argv is the
    /// form's own with `--system` in the place of `--user`, and nothing
    /// else changed. Only the forms [`SystemRun::of`] takes have one.
    System(SystemRun),
}

/// A run of the system installation: one of [`FlatpakArgv`]'s forms that
/// has a system run, held whole. Its field is private: [`SystemRun::of`] is
/// the one way to one, so the list of every remote's updates, an AppStream
/// refresh, a read of the person's own remotes or apps is never a system
/// run, and neither is a system run again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemRun(Box<FlatpakArgv>);

impl SystemRun {
    /// `run` in the system installation, when its form has a system run:
    /// the reads of a remote an install reads again (its refs, the commit
    /// it offers, that commit's metadata), the install and its two runs,
    /// the removal, the addition of Flathub and the update
    /// a person reviewed, with the list of ONE remote's updates and the
    /// installed app's metadata it is planned from. `None` for every other.
    pub fn of(run: FlatpakArgv) -> Option<Self> {
        match run {
            FlatpakArgv::ListUpdatesOf { .. }
            | FlatpakArgv::InstalledMetadata { .. }
            | FlatpakArgv::Update { .. }
            | FlatpakArgv::ListRemote { .. }
            | FlatpakArgv::RemoteCommit { .. }
            | FlatpakArgv::RemoteMetadata { .. }
            | FlatpakArgv::Install { .. }
            | FlatpakArgv::InstallPull { .. }
            | FlatpakArgv::InstallDeploy { .. }
            | FlatpakArgv::Uninstall { .. }
            | FlatpakArgv::AddFlathub => Some(Self(Box::new(run))),
            // The list of every remote's updates (it would ask each remote
            // of the system's) and the catalog's AppStream refresh have no
            // system run; the person's own remotes and apps are read in the
            // person's installation, the system's on disk.
            FlatpakArgv::ListUpdates
            | FlatpakArgv::UpdateAppstream { .. }
            | FlatpakArgv::Remotes
            | FlatpakArgv::ListInstalledApps
            | FlatpakArgv::System(_) => None,
        }
    }

    /// The same run in the person's installation: the form whose argv this
    /// one's is, but for its installation's word.
    pub fn user(&self) -> &FlatpakArgv {
        &self.0
    }
}

impl FlatpakArgv {
    /// The program started: Flatpak, or `systemd-inhibit` for an install
    /// and an update.
    pub fn program(&self) -> Program {
        match self {
            Self::Update { .. }
            | Self::Install { .. }
            | Self::InstallPull { .. }
            | Self::InstallDeploy { .. } => Program::SystemdInhibit,
            Self::ListUpdates
            | Self::ListUpdatesOf { .. }
            | Self::ListRemote { .. }
            | Self::RemoteCommit { .. }
            | Self::RemoteMetadata { .. }
            | Self::InstalledMetadata { .. }
            | Self::Remotes
            | Self::ListInstalledApps
            | Self::Uninstall { .. }
            | Self::UpdateAppstream { .. }
            | Self::AddFlathub => Program::Flatpak,
            Self::System(run) => run.user().program(),
        }
    }

    pub fn limits(&self) -> Limits {
        match self {
            Self::ListRemote { .. } => LIST_REMOTE_LIMITS,
            Self::Update { .. }
            | Self::Install { .. }
            | Self::InstallPull { .. }
            | Self::InstallDeploy { .. } => UPDATE_LIMITS,
            Self::Remotes => REMOTES_LIMITS,
            Self::Uninstall { .. } => UNINSTALL_LIMITS,
            Self::UpdateAppstream { .. } => APPSTREAM_LIMITS,
            Self::ListUpdates
            | Self::ListUpdatesOf { .. }
            | Self::RemoteCommit { .. }
            | Self::RemoteMetadata { .. }
            | Self::InstalledMetadata { .. }
            | Self::ListInstalledApps
            | Self::AddFlathub => READ_LIMITS,
            Self::System(run) => run.user().limits(),
        }
    }

    /// The installation the run reads or changes.
    pub fn scope(&self) -> FlatpakInstallation {
        match self {
            Self::System(_) => FlatpakInstallation::System,
            _ => FlatpakInstallation::User,
        }
    }

    /// This run in the installation `scope`: itself for the person's own
    /// (a system run stays one: `None`), its [`SystemRun`] for the
    /// system's (`None` for a form that has none).
    pub fn in_scope(self, scope: FlatpakInstallation) -> Option<Self> {
        match scope {
            FlatpakInstallation::User => (!matches!(self, Self::System(_))).then_some(self),
            FlatpakInstallation::System => SystemRun::of(self).map(Self::System),
        }
    }

    /// The form, whatever its installation: a system run's own user form,
    /// any other run itself. What a caller matches on; [`Self::scope`] says
    /// where it runs.
    pub fn unscoped(&self) -> &Self {
        match self {
            Self::System(run) => run.user(),
            run => run,
        }
    }

    /// The two runs a plan's install is ([`Self::InstallPull`] then
    /// [`Self::InstallDeploy`]), in its own installation; `None` for any
    /// other run.
    pub fn install_runs(&self) -> Option<[Self; 2]> {
        let Self::Install {
            origin, reference, ..
        } = self.unscoped()
        else {
            return None;
        };
        let scope = self.scope();
        let pull = Self::InstallPull {
            origin: origin.clone(),
            reference: reference.clone(),
        };
        let deploy = Self::InstallDeploy {
            origin: origin.clone(),
            reference: reference.clone(),
        };
        Some([pull.in_scope(scope)?, deploy.in_scope(scope)?])
    }

    /// The whole argv, the program first.
    pub fn argv(&self) -> Vec<String> {
        let flatpak = Program::Flatpak.path().to_string();
        let words = |list: &[&str]| list.iter().map(|w| (*w).to_string()).collect::<Vec<_>>();
        match self {
            Self::ListUpdates => {
                let mut argv = vec![flatpak];
                argv.extend(words(&[
                    "remote-ls",
                    "--user",
                    "--updates",
                    "--app",
                    "--columns=ref,origin",
                ]));
                argv
            }
            Self::ListUpdatesOf { origin } => {
                let mut argv = vec![flatpak];
                argv.extend(words(&[
                    "remote-ls",
                    "--user",
                    "--updates",
                    "--app",
                    "--columns=ref,origin",
                    "--",
                ]));
                argv.push(origin.to_string());
                argv
            }
            Self::ListRemote { origin } => {
                let mut argv = vec![flatpak];
                argv.extend(words(&[
                    "remote-ls",
                    "--user",
                    "--columns=ref,options",
                    "--",
                ]));
                argv.push(origin.to_string());
                argv
            }
            Self::RemoteCommit { origin, reference } => {
                let mut argv = vec![flatpak];
                argv.extend(words(&["remote-info", "--user", "--show-commit", "--"]));
                argv.extend([origin.to_string(), reference.to_string()]);
                argv
            }
            Self::RemoteMetadata {
                origin,
                reference,
                commit,
            } => {
                let mut argv = vec![flatpak];
                argv.extend(words(&["remote-info", "--user"]));
                argv.push(format!("--commit={}", commit.to_hex()));
                argv.extend(words(&["--show-metadata", "--"]));
                argv.extend([origin.to_string(), reference.to_string()]);
                argv
            }
            Self::InstalledMetadata { reference } => {
                let mut argv = vec![flatpak];
                argv.extend(words(&["info", "--user", "--show-metadata", "--"]));
                argv.push(reference.to_string());
                argv
            }
            Self::Update { reference, commit } => under_inhibitor(
                INHIBIT_WHY,
                "update",
                Some(format!("--commit={}", commit.to_hex())),
                &[reference.to_string()],
            ),
            // What a person would type for the same install: Advanced's
            // line, never started ([`check`] refuses it).
            Self::Install {
                origin, reference, ..
            } => under_inhibitor(
                INHIBIT_WHY_INSTALL,
                "install",
                None,
                &[origin.to_string(), reference.to_string()],
            ),
            Self::InstallPull { origin, reference } => under_inhibitor(
                INHIBIT_WHY_INSTALL,
                "install",
                Some("--no-deploy".to_string()),
                &[origin.to_string(), reference.to_string()],
            ),
            Self::InstallDeploy { origin, reference } => under_inhibitor(
                INHIBIT_WHY_INSTALL,
                "install",
                Some("--no-pull".to_string()),
                &[origin.to_string(), reference.to_string()],
            ),
            Self::Remotes => {
                let mut argv = vec![flatpak];
                argv.extend(words(&[
                    "remotes",
                    "--user",
                    "--show-disabled",
                    "--columns=name,title,url,options",
                    "--json",
                ]));
                argv
            }
            Self::ListInstalledApps => {
                let mut argv = vec![flatpak];
                argv.extend(words(&[
                    "list",
                    "--user",
                    "--app",
                    "--columns=application,arch,branch,origin,version,active",
                    "--json",
                ]));
                argv
            }
            Self::Uninstall { reference } => {
                let mut argv = vec![flatpak];
                argv.extend(words(&[
                    "uninstall",
                    "--user",
                    "--noninteractive",
                    "--assumeyes",
                    "--",
                ]));
                argv.push(reference.to_string());
                argv
            }
            Self::UpdateAppstream { origin } => {
                let mut argv = vec![flatpak];
                argv.extend(words(&[
                    "update",
                    "--user",
                    "--appstream",
                    "--noninteractive",
                    "--",
                ]));
                argv.push(origin.to_string());
                argv
            }
            Self::AddFlathub => {
                // The one `--from`: the store's own checked file, under its
                // own name, never an address.
                let mut argv = vec![flatpak];
                argv.extend(words(&[
                    "remote-add",
                    "--user",
                    "--if-not-exists",
                    "--from",
                    "--",
                    FLATHUB_REMOTE_NAME,
                    FLATHUB_FILE,
                ]));
                argv
            }
            // The form's own argv, its one installation word swapped: no
            // other word moves, so `read_back` reads it at the same places.
            Self::System(run) => {
                let mut argv = run.user().argv();
                let at = scope_index(&argv);
                debug_assert_eq!(argv[at], "--user", "{argv:?}");
                argv[at] = "--system".to_string();
                argv
            }
        }
    }

    /// The run `argv` is, read back from the places its typed values sit.
    /// Only a guess: [`check`] then requires that run's own argv to be
    /// `argv`, part for part.
    fn read_back(argv: &[String]) -> Option<Self> {
        let at = |i: usize| argv.get(i).map(String::as_str);
        let origin = |i: usize| at(i)?.parse::<RemoteName>().ok();
        let reference = |i: usize| at(i)?.parse::<FlatpakRef>().ok();
        let commit = |i: usize| at(i)?.strip_prefix("--commit=")?.parse::<Sha256Hex>().ok();
        // A system run is read back as its user form, the one word put
        // back, then held to the forms that have one.
        let word = scope_index(argv);
        if at(word) == Some("--system") {
            let mut user = argv.to_vec();
            user[word] = "--user".to_string();
            return SystemRun::of(Self::read_back(&user)?).map(Self::System);
        }
        if at(0) == Some(Program::SystemdInhibit.path()) {
            // The inhibitor, its four options and `--` (indexes 0 to 5),
            // then Flatpak's path (6), its verb (7), `--user`,
            // `--noninteractive`, `--assumeyes`, the form's own option (11:
            // `--commit=`, `--no-deploy` or `--no-pull`) and `--`. An
            // install with none of them, the plan's own, is never read back.
            return match (at(7)?, at(11)?, argv.len()) {
                ("update", _, 14) => Some(Self::Update {
                    reference: reference(13)?,
                    commit: commit(11)?,
                }),
                ("install", "--no-deploy", 15) => Some(Self::InstallPull {
                    origin: origin(13)?,
                    reference: reference(14)?,
                }),
                ("install", "--no-pull", 15) => Some(Self::InstallDeploy {
                    origin: origin(13)?,
                    reference: reference(14)?,
                }),
                _ => None,
            };
        }
        match (at(1)?, argv.len()) {
            ("remote-ls", 6) if at(4) == Some("--") => {
                Some(Self::ListRemote { origin: origin(5)? })
            }
            ("remote-ls", 6) => Some(Self::ListUpdates),
            ("remote-ls", 8) if at(6) == Some("--") => {
                Some(Self::ListUpdatesOf { origin: origin(7)? })
            }
            ("remote-info", 7) => Some(Self::RemoteCommit {
                origin: origin(5)?,
                reference: reference(6)?,
            }),
            ("remote-info", 8) => Some(Self::RemoteMetadata {
                origin: origin(6)?,
                reference: reference(7)?,
                commit: commit(3)?,
            }),
            ("info", 6) => Some(Self::InstalledMetadata {
                reference: reference(5)?,
            }),
            ("remotes", 6) => Some(Self::Remotes),
            ("list", 6) => Some(Self::ListInstalledApps),
            ("uninstall", 7) => Some(Self::Uninstall {
                reference: reference(6)?,
            }),
            ("update", 7) => Some(Self::UpdateAppstream { origin: origin(6)? }),
            ("remote-add", 8) => Some(Self::AddFlathub),
            _ => None,
        }
    }

    /// The app ref the run names, if any.
    fn reference(&self) -> Option<&FlatpakRef> {
        match self {
            Self::ListUpdates
            | Self::ListUpdatesOf { .. }
            | Self::ListRemote { .. }
            | Self::Remotes
            | Self::ListInstalledApps
            | Self::UpdateAppstream { .. }
            | Self::AddFlathub => None,
            Self::RemoteCommit { reference, .. }
            | Self::RemoteMetadata { reference, .. }
            | Self::InstalledMetadata { reference }
            | Self::Update { reference, .. }
            | Self::Install { reference, .. }
            | Self::InstallPull { reference, .. }
            | Self::InstallDeploy { reference, .. }
            | Self::Uninstall { reference } => Some(reference),
            Self::System(run) => run.user().reference(),
        }
    }

    /// The remote the run names, if any.
    fn origin(&self) -> Option<&RemoteName> {
        match self {
            Self::ListUpdates
            | Self::InstalledMetadata { .. }
            | Self::Update { .. }
            | Self::Remotes
            | Self::ListInstalledApps
            | Self::Uninstall { .. }
            | Self::AddFlathub => None,
            Self::ListRemote { origin }
            | Self::ListUpdatesOf { origin }
            | Self::RemoteCommit { origin, .. }
            | Self::RemoteMetadata { origin, .. }
            | Self::Install { origin, .. }
            | Self::InstallPull { origin, .. }
            | Self::InstallDeploy { origin, .. }
            | Self::UpdateAppstream { origin } => Some(origin),
            Self::System(run) => run.user().origin(),
        }
    }
}

/// Where an argv says its installation: right after Flatpak's verb, at 2,
/// or at 8 under the inhibitor (its four options and `--`, Flatpak's path
/// and verb before it).
fn scope_index(argv: &[String]) -> usize {
    if argv.first().map(String::as_str) == Some(Program::SystemdInhibit.path()) {
        8
    } else {
        2
    }
}

/// The endings that make Flatpak read a name as a file: `flatpak install`
/// takes a first name ending in `.flatpakref` as `--from` and one ending in
/// `.flatpak` as `--bundle`, even after `--`
/// (app/flatpak-builtins-install.c:356-366), and `.flatpakrepo` is a
/// remote's own file.
const FILE_ENDINGS: [&str; 3] = [".flatpakref", ".flatpak", ".flatpakrepo"];

/// Whether `origin` ends like one of Flatpak's files ([`FILE_ENDINGS`]), in
/// any case: such a remote is never named in a run, and the store does not
/// use it.
pub fn names_a_file(origin: &RemoteName) -> bool {
    let name = origin.as_str().to_ascii_lowercase();
    FILE_ENDINGS.iter().any(|ending| name.ends_with(ending))
}

/// An install or an update of `operands`: the inhibitor, its four options
/// (`why` is the form's own fixed reason, a constant above) and `--`, then
/// Flatpak's `verb`, `--user` (a system run swaps it, [`FlatpakArgv::argv`]),
/// no question asked, the form's own `option`
/// when it has one (`--commit=`, `--no-deploy`, `--no-pull`) and `--`
/// before the names.
fn under_inhibitor(
    why: &'static str,
    verb: &str,
    option: Option<String>,
    operands: &[String],
) -> Vec<String> {
    let mut argv = vec![
        Program::SystemdInhibit.path().to_string(),
        format!("--what={INHIBIT_WHAT}"),
        format!("--mode={INHIBIT_MODE}"),
        format!("--who={INHIBIT_WHO}"),
        format!("--why={why}"),
        "--".to_string(),
        Program::Flatpak.path().to_string(),
        verb.to_string(),
        "--user".to_string(),
        "--noninteractive".to_string(),
        "--assumeyes".to_string(),
    ];
    argv.extend(option);
    argv.push("--".to_string());
    argv.extend(operands.iter().cloned());
    argv
}

/// An argv that is none of [`FlatpakArgv`]'s shapes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not one of the store's Flatpak runs")]
pub struct NotAFlatpakRun;

/// Which run `argv` (the program first) is, when it is exactly one of the
/// shapes, part for part, any ref it names is an app's, and any remote it
/// names does not end like a file ([`names_a_file`]). The plan's install
/// ([`FlatpakArgv::Install`]) is no such run, in either installation. A
/// `--system` argv is the system run of its form ([`SystemRun`]), never the
/// person's: the run returned says which, and a form that has no system run
/// is refused with `--system`.
pub fn check(argv: &[String]) -> Result<FlatpakArgv, NotAFlatpakRun> {
    let run = FlatpakArgv::read_back(argv).ok_or(NotAFlatpakRun)?;
    if run.argv() != argv {
        return Err(NotAFlatpakRun);
    }
    if run
        .reference()
        .is_some_and(|reference| reference.kind() != FlatpakKind::App)
    {
        return Err(NotAFlatpakRun);
    }
    if run.origin().is_some_and(names_a_file) {
        return Err(NotAFlatpakRun);
    }
    Ok(run)
}

// By its path: the root helper's binary includes this file by path too, and
// a child module there would resolve beside `src/bin`.
#[cfg(test)]
#[path = "flatpak_argv/tests.rs"]
mod tests;
