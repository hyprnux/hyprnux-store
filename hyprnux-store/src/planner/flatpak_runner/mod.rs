//! The runner of a confirmed Flatpak plan: each step one Flatpak run as the
//! person, through the process runner (`Exec::flatpak`, which holds the
//! argv to its shape again). No helper, no password, no root. Its stderr is
//! logged, bounded, and never shown.
//!
//! A step is run in this order, and never otherwise: the step must be a
//! Flatpak one (any other is refused before anything starts), a cancel is
//! honoured ([`JobContext::check_cancel`]), the point of no return is
//! reported ([`Progress::Cancellable`]`(false)`, and the run stops if that
//! report fails), then the run starts. The progress is indeterminate and a
//! run is not interrupted once it started: Flatpak's own commit is not
//! something to cut short. When the step has ended, its point of no return is
//! released ([`Progress::Cancellable`]`(true)`), so a plan of several apps
//! can be cancelled again between them (the job checks the cancel before each
//! step); a step that fails ends the job and releases nothing.
//!
//! # An install
//!
//! `flatpak install` takes no `--commit` (Flatpak 1.18.4,
//! app/flatpak-builtins-install.c:66-90), so the plan's install
//! ([`FlatpakArgv::Install`], which holds the commit whose permissions the
//! review showed) is never one run. It is, in this order:
//!
//! 1. **The review read again**: the remote's
//!    refs and options, the commit it offers now and that commit's metadata.
//!    A ref the remote no longer follows (`eol=`, `eol-rebase=`), another
//!    commit, or other permissions than the review showed: nothing starts,
//!    and the plan is made again for the person to review
//!    ([`StoreError::PlanChanged`]).
//! 2. **The download alone** ([`FlatpakArgv::InstallPull`], `--no-deploy`),
//!    past the point of no return.
//! 3. **The commit downloaded, read** from the person's installation:
//!    `repo/refs/remotes/<remote>/app/<id>/<arch>/<branch>`, each folder
//!    opened under the last without following a link, the file too, all of
//!    them the person's and closed to others; the file exactly 64 lowercase
//!    hex digits and at most one line break. Another commit: nothing is
//!    deployed, and the plan is made again. A file that is not there (a
//!    remote with a collection id keeps its refs elsewhere) or cannot be
//!    read: nothing is deployed, and there is no other place it is looked
//!    for.
//! 4. **The deployment alone** ([`FlatpakArgv::InstallDeploy`],
//!    `--no-pull`): Flatpak deploys the commit the ref names
//!    (common/flatpak-transaction.c:3823-3831), the one just read.
//! 5. **The net**: the commit deployed is read back
//!    (`app/<id>/<arch>/<branch>/active`, one link read by hand). If another
//!    pull moved the ref between 3 and 4, the app is installed in another
//!    version than the reviewed one: its metadata is read, bounded, and the
//!    step ends with a [`NotAsReviewed`] note that says whether it asks for
//!    more than the review showed. The app is never removed by the store:
//!    the note offers the person to remove it.
//!
//! # For everyone
//!
//! An install or a removal of the system installation (`--system`,
//! [`FlatpakArgv::System`]) runs the same steps as the person's, with
//! these differences:
//!
//! - **Who:** nothing starts unless the account is an administrator's
//!   ([`crate::admin`], polkit's own `wheel` rule) and the runner was given
//!   [`ForEveryone`]; a refusal is the fixed phrase [`EVERYONE_REFUSED`],
//!   before any run. Polkit decides again: a run it refuses (Flatpak's
//!   « not allowed for user », « Authorization error ») ends with the same
//!   phrase. No run asks for a password (`--noninteractive`): Arch's rule
//!   lets `wheel` through without one, and nothing here changes polkit.
//! - **Flathub:** when the system has no Flathub, the first run adds it,
//!   from the store's checked file only (`hyprnux_flathub_file::check`,
//!   then [`FlatpakArgv::AddFlathub`] for everyone, then the system's
//!   remotes read again, which must now hold Flathub, enabled and
//!   checked). A system remote of that name that is not Flathub is never
//!   used, never repaired.
//! - **The download read:** under `/var/lib/flatpak`, reached from the
//!   root's base (`/`) one folder at a time without following a link,
//!   **every** folder from the base down, and the file, root's and closed
//!   to others' writes ([`SystemRoot::trust`]): no part of the path is a
//!   place an account can write. It is read just before the deployment,
//!   nothing between them.
//! - **The net:** the commit deployed must be the reviewed one. Any other
//!   is said in Basic and offered for removal, even one that asks for
//!   nothing more: any active account may update a system app without a
//!   password (polkit's `app-update`), so another commit is not taken for
//!   a harmless newer one.
//!
//! What a failed run says is a fixed phrase ([`StoreError::Backend`] with
//! [`BackendError::Refused`]): never the command, an argument, the output or
//! the error text of the run, which can name paths and are the remote's
//! words. They go to the log only, bounded ([`log_text`]).

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::Arc;

use hyprnux_flathub_file::{FileRoot, FLATHUB_REMOTE_NAME};
use hyprnux_policy::{effective_uid, owned_and_not_writable};
use rustix::fs::{FileType, Mode, OFlags, Stat};
use rustix::io::Errno;

use super::action::Intent;
use super::engine::plan_again;
use super::job::JobContext;
use super::{Progress, StepEnd, StepNote, StepRunner, StoreError};
use crate::admin::Accounts;
use crate::autoupdate::flatpak::{parse_commit, parse_remote, Followed, Metadata};
use crate::backend::flatpak::{system_read, FlatpakUserDir, PermissionSummary};
use crate::backend::traits::Backend;
use crate::backend::transaction::{FlatpakStep, Step};
use crate::backend::types::BackendError;
use crate::backend::SystemRoot;
use crate::flatpak_argv::FlatpakArgv;
use crate::i18n::keys::{self, Key};
use crate::ident::{FlatpakInstallation, FlatpakKind, FlatpakRef, RemoteName, Sha256Hex};
use crate::process::{Exec, ExecError};

/// A run that ended with a code other than 0, or by a signal.
const ENDED_WITH_AN_ERROR: &str = "flatpak ended with an error";
/// A run killed at its deadline.
const TOOK_TOO_LONG: &str = "flatpak took too long";
/// A run killed past its output cap: its output was dropped.
const OUTPUT_CUT: &str = "flatpak printed more than the store reads";
/// The program is not there.
const NOT_INSTALLED: &str = "flatpak is not installed";
/// The program could not be started, or its pipes could not be read.
const NOT_STARTED: &str = "flatpak could not be started";
/// The process runner did not start it (a test, QA or no-run seam).
const NOT_ALLOWED: &str = "no runner may start Flatpak here";
/// A read of the review again gave an answer the store cannot read.
const NOT_READ: &str = "flatpak's answer could not be read";
/// No installation folder to read the download from: no install starts.
const NO_INSTALLATION: &str = "the Flatpak installation folder is not known";
/// The commit downloaded could not be read: nothing was deployed.
const DOWNLOAD_UNREAD: &str = "the download could not be checked";
/// A run for everyone this account may not ask for, or polkit refused: the
/// end says so in its own sentence ([`EVERYONE_REFUSED_TEXT`]).
pub const EVERYONE_REFUSED: &str = "only an administrator account changes the apps of everyone";
/// The system's Flathub is not one the store uses, or could not be added.
const NO_SYSTEM_FLATHUB: &str = "the system has no Flathub the store may use";
/// The store's Flathub file was refused: nothing was added.
const FLATHUB_FILE_REFUSED: &str = "the Flathub file was refused";
/// A step whose form has no run for everyone.
const NO_SYSTEM_RUN: &str = "this run has no form for everyone";

/// What Flatpak's system helper prints when polkit says no (Flatpak
/// 1.18.4, system-helper.c:2160 and 2172): the run ends with
/// [`EVERYONE_REFUSED`]. Read from the log copy only; never shown.
const POLKIT_REFUSALS: [&str; 2] = ["not allowed for user", "Authorization error"];

/// The characters of a run's error text the log keeps.
const LOG_CHARS_MAX: usize = 2048;

/// The most a ref file is read: 64 digits and a line break, and one byte
/// more to tell a longer file.
const REF_FILE_MAX: usize = 65;
/// The most a deployed app's metadata is read, in bytes.
const METADATA_MAX: usize = 256 * 1024;
/// The digits of a commit.
const COMMIT_DIGITS: usize = 64;

/// What the activity says when an install stopped because the app is no
/// longer the one reviewed (the plan made again, to review).
pub const CHANGED_SINCE_REVIEW: Key = keys::ACTION_FLATPAK_CHANGED_SINCE_REVIEW;
/// The button of a [`NotAsReviewed`] note that offers the removal.
pub const REMOVE: Key = keys::ACTION_FLATPAK_REMOVE;
/// What Advanced says of a [`NotAsReviewed`] note: both commits.
pub const COMMITS: Key = keys::ACTION_FLATPAK_ADVANCED_COMMITS;
/// What the end says when a run for everyone was refused
/// ([`EVERYONE_REFUSED`]).
pub const EVERYONE_REFUSED_TEXT: Key = keys::ACTION_FLATPAK_EVERYONE_REFUSED;

/// What a run for everyone needs besides the person's own: who may ask for
/// one, the root its installation is read under (`/`), and the Flathub file
/// its Flathub is added from.
#[derive(Debug, Clone)]
pub struct ForEveryone {
    pub accounts: Accounts,
    pub root: SystemRoot,
    pub file_root: FileRoot,
}

/// How the owner and mode of each folder and file read are seen: `fstat`
/// as it is. A test sees some of them as another owner's or with other
/// mode bits, by their path under the place the walk starts from
/// (`var/lib/flatpak/repo`, `""` for the start itself), to hold every level
/// to the rule without root.
#[derive(Debug, Clone, Default)]
pub struct Inspect {
    #[cfg(test)]
    altered: Vec<(String, Altered)>,
}

/// What a test makes a folder or file look like.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub enum Altered {
    Owner(u32),
    /// The mode bits or'ed in.
    Mode(u32),
}

impl Inspect {
    /// `here` (under the start) seen as `altered`.
    #[cfg(test)]
    pub fn altered(mut self, here: &str, altered: Altered) -> Self {
        self.altered.push((here.to_string(), altered));
        self
    }

    fn stat(&self, fd: &OwnedFd, here: &str) -> Result<Stat, Unread> {
        #[allow(unused_mut)]
        let mut stat = rustix::fs::fstat(fd)?;
        #[cfg(test)]
        for (path, altered) in &self.altered {
            if path == here {
                match altered {
                    Altered::Owner(uid) => stat.st_uid = *uid,
                    Altered::Mode(bits) => stat.st_mode |= *bits,
                }
            }
        }
        #[cfg(not(test))]
        let _ = here;
        Ok(stat)
    }
}

/// Runs Flatpak steps, and refuses any other.
pub struct FlatpakRunner {
    exec: Arc<Exec>,
    /// The person's installation, where an install's download is read
    /// before it is deployed. `None`: every install is refused.
    user_dir: Option<FlatpakUserDir>,
    /// What planned the action, and what it asked for: the plan made again
    /// when the app changed since the review.
    planner: Arc<dyn Backend>,
    intent: Intent,
    /// What a run for everyone needs. `None`: every one is refused.
    everyone: Option<ForEveryone>,
    inspect: Inspect,
}

impl fmt::Debug for FlatpakRunner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlatpakRunner")
            .field("exec", &self.exec)
            .field("user_dir", &self.user_dir)
            .field("planner", &self.planner.source())
            .field("intent", &self.intent)
            .field("everyone", &self.everyone)
            .finish()
    }
}

impl FlatpakRunner {
    pub fn new(
        exec: Arc<Exec>,
        user_dir: Option<FlatpakUserDir>,
        planner: Arc<dyn Backend>,
        intent: Intent,
    ) -> Self {
        Self {
            exec,
            user_dir,
            planner,
            intent,
            everyone: None,
            inspect: Inspect::default(),
        }
    }

    /// The same runner, which may run for everyone with `everyone`.
    pub fn for_everyone(mut self, everyone: Option<ForEveryone>) -> Self {
        self.everyone = everyone;
        self
    }

    /// The same runner, which sees owners and modes through `inspect`.
    #[cfg(test)]
    pub fn inspecting(mut self, inspect: Inspect) -> Self {
        self.inspect = inspect;
        self
    }
}

/// Where an install reads its download and what it deployed.
enum Place<'a> {
    /// The person's installation folder.
    User(&'a Path),
    /// The system's, under the root's base.
    System(&'a ForEveryone),
}

impl StepRunner for FlatpakRunner {
    fn run(&self, step: &Step, context: &JobContext) -> Result<StepEnd, StoreError> {
        let Some(flatpak) = step.flatpak() else {
            return Err(StoreError::Refused(
                "the Flatpak runner runs only Flatpak steps".into(),
            ));
        };
        let run = flatpak.run();
        let scope = run.scope();
        // Before anything else, and before any run: a run for everyone that
        // this account may not ask for is never started.
        if scope == FlatpakInstallation::System {
            self.everyone()?;
        }
        if let FlatpakArgv::Install {
            origin,
            reference,
            commit,
        } = run.unscoped()
        {
            return self.install(flatpak, scope, origin, reference, *commit, context);
        }
        // A cancel that came before is honoured here, so the report below is
        // never made for a run the person already stopped.
        context.check_cancel()?;
        // Before the run, never after: and a report the journal could not
        // record stops the step here, before anything started.
        context.progress(Progress::Cancellable(false))?;
        self.start(run)?;
        released(context)?;
        Ok(StepEnd::default())
    }
}

impl FlatpakRunner {
    /// The install of `reference` from `origin` at the `reviewed` commit,
    /// in the five parts the module docs list.
    fn install(
        &self,
        step: &FlatpakStep,
        scope: FlatpakInstallation,
        origin: &RemoteName,
        reference: &FlatpakRef,
        reviewed: Sha256Hex,
        context: &JobContext,
    ) -> Result<StepEnd, StoreError> {
        // Without the folder to read the download from, nothing starts.
        let place = match scope {
            FlatpakInstallation::User => match &self.user_dir {
                Some(user_dir) => Place::User(user_dir.path()),
                None => return Err(StoreError::Refused(NO_INSTALLATION.into())),
            },
            FlatpakInstallation::System => Place::System(self.everyone()?),
        };
        context.check_cancel()?;
        if let Place::System(everyone) = &place {
            self.system_flathub(everyone, origin, context)?;
        }
        let Some(shown) = self.as_reviewed(step, scope, origin, reference, reviewed, context)?
        else {
            return Err(self.changed(context));
        };
        context.check_cancel()?;
        context.progress(Progress::Cancellable(false))?;
        self.start(&in_scope(
            FlatpakArgv::InstallPull {
                origin: origin.clone(),
                reference: reference.clone(),
            },
            scope,
        )?)?;
        // Just before the deployment, with nothing between them: the
        // system's ref is the one any account's update moves.
        match self.pulled_commit(&place, origin, reference) {
            Ok(pulled) if pulled == reviewed => {}
            Ok(_) => {
                eprintln!("hyprnux-store: flatpak downloaded another commit than the reviewed one");
                return Err(self.changed(context));
            }
            Err(why) => {
                eprintln!("hyprnux-store: the commit flatpak downloaded was not read: {why:?}");
                return Err(refused(DOWNLOAD_UNREAD));
            }
        }
        self.start(&in_scope(
            FlatpakArgv::InstallDeploy {
                origin: origin.clone(),
                reference: reference.clone(),
            },
            scope,
        )?)?;
        let notes = self
            .deployed(&place, reference, reviewed, &shown)
            .map(|note| StepNote::FlatpakNotAsReviewed(Box::new(note)))
            .into_iter()
            .collect();
        released(context)?;
        Ok(StepEnd {
            notes,
            ..StepEnd::default()
        })
    }

    /// The review read again: the remote's metadata of the reviewed commit
    /// when the remote still follows `reference`, still offers that commit
    /// and its permissions are the ones the review showed; `None` when any
    /// of that changed. A read that fails is a refusal.
    fn as_reviewed(
        &self,
        step: &FlatpakStep,
        scope: FlatpakInstallation,
        origin: &RemoteName,
        reference: &FlatpakRef,
        reviewed: Sha256Hex,
        context: &JobContext,
    ) -> Result<Option<Metadata>, StoreError> {
        let listed = self.read(&in_scope(
            FlatpakArgv::ListRemote {
                origin: origin.clone(),
            },
            scope,
        )?)?;
        let refs = parse_remote(&listed).map_err(|_| refused(NOT_READ))?;
        if refs.get(reference) != Some(&Followed::Yes) {
            return Ok(None);
        }
        context.check_cancel()?;
        let offered = self.read(&in_scope(
            FlatpakArgv::RemoteCommit {
                origin: origin.clone(),
                reference: reference.clone(),
            },
            scope,
        )?)?;
        if parse_commit(&offered).map_err(|_| refused(NOT_READ))? != reviewed {
            return Ok(None);
        }
        context.check_cancel()?;
        let metadata = self.read(&in_scope(
            FlatpakArgv::RemoteMetadata {
                origin: origin.clone(),
                reference: reference.clone(),
                commit: reviewed,
            },
            scope,
        )?)?;
        let metadata = Metadata::parse(&metadata).map_err(|_| refused(NOT_READ))?;
        // A step that showed no permissions installs nothing unseen.
        if step.permissions() != Some(&metadata.permissions()) {
            return Ok(None);
        }
        Ok(Some(metadata))
    }

    /// What runs for everyone need, when this account may ask for them:
    /// otherwise [`EVERYONE_REFUSED`], and nothing runs.
    fn everyone(&self) -> Result<&ForEveryone, StoreError> {
        match &self.everyone {
            Some(everyone) if everyone.accounts.is_admin() => Ok(everyone),
            _ => {
                eprintln!(
                    "hyprnux-store: a Flatpak run for everyone was refused before it started"
                );
                Err(refused(EVERYONE_REFUSED))
            }
        }
    }

    /// The system's Flathub under `origin`, enabled and checked; added from
    /// the store's checked file first when the system has no remote of that
    /// name. Read again after the add: what is there must be Flathub.
    fn system_flathub(
        &self,
        everyone: &ForEveryone,
        origin: &RemoteName,
        context: &JobContext,
    ) -> Result<(), StoreError> {
        let usable = |remotes: &[crate::backend::flatpak::SystemRemote]| {
            remotes
                .iter()
                .find(|remote| remote.name == *origin)
                .map(|remote| remote.is_flathub && remote.verified && !remote.disabled)
        };
        match usable(&system_read::read(&everyone.root).remotes) {
            Some(true) => return Ok(()),
            // A remote of that name that is not Flathub, or is off: never
            // repaired, never used.
            Some(false) => return Err(refused(NO_SYSTEM_FLATHUB)),
            // Only Flathub's own name is ever added.
            None if origin.as_str() != FLATHUB_REMOTE_NAME => return Err(self.changed(context)),
            None => {}
        }
        if let Err(why) = hyprnux_flathub_file::check(&everyone.file_root) {
            eprintln!("hyprnux-store: the Flathub file was refused: {why:?}");
            return Err(refused(FLATHUB_FILE_REFUSED));
        }
        context.check_cancel()?;
        context.progress(Progress::Cancellable(false))?;
        self.start(&in_scope(
            FlatpakArgv::AddFlathub,
            FlatpakInstallation::System,
        )?)?;
        match usable(&system_read::read(&everyone.root).remotes) {
            Some(true) => Ok(()),
            _ => Err(refused(NO_SYSTEM_FLATHUB)),
        }
    }

    /// The failure of an install whose app changed since the review: the
    /// plan made again, for the person to review
    /// ([`StoreError::PlanChanged`]); a plan that cannot be made is a plan
    /// out of date.
    fn changed(&self, context: &JobContext) -> StoreError {
        match plan_again(&self.intent, &self.planner, context.cancel_token()) {
            Ok(plan) => StoreError::PlanChanged(Box::new(plan)),
            Err(StoreError::Cancelled | StoreError::Backend(BackendError::Cancelled)) => {
                StoreError::Cancelled
            }
            Err(_) => StoreError::StalePlan,
        }
    }

    /// The stdout of a read, which must have ended with 0.
    fn read(&self, run: &FlatpakArgv) -> Result<Vec<u8>, StoreError> {
        let output = self.exec.flatpak(run).map_err(|why| not_run(&why))?;
        if output.status.is_success() {
            return Ok(output.stdout);
        }
        let text = log_text(&output.stderr, output.stderr_truncated);
        eprintln!(
            "hyprnux-store: a flatpak read ended with {:?}: {text}",
            output.status,
        );
        Err(polkit_said_no(run, &text).unwrap_or_else(|| refused(NOT_READ)))
    }

    /// Runs `run` to its end; anything but an exit with 0 is a refusal.
    fn start(&self, run: &FlatpakArgv) -> Result<(), StoreError> {
        let output = self.exec.flatpak(run).map_err(|why| not_run(&why))?;
        if output.status.is_success() {
            return Ok(());
        }
        let text = log_text(&output.stderr, output.stderr_truncated);
        eprintln!(
            "hyprnux-store: flatpak ended with {:?}: {text}",
            output.status,
        );
        Err(polkit_said_no(run, &text).unwrap_or_else(|| refused(ENDED_WITH_AN_ERROR)))
    }

    /// The commit the download left for `reference` from `origin` in
    /// `place` ([`pulled_commit`]).
    fn pulled_commit(
        &self,
        place: &Place<'_>,
        origin: &RemoteName,
        reference: &FlatpakRef,
    ) -> Result<Sha256Hex, Unread> {
        let (walk, start) = self.open_place(place)?;
        pulled_commit(&walk, start, origin, reference)
    }

    /// What was deployed when it is not the reviewed commit ([`deployed`]).
    fn deployed(
        &self,
        place: &Place<'_>,
        reference: &FlatpakRef,
        reviewed: Sha256Hex,
        shown: &Metadata,
    ) -> Option<NotAsReviewed> {
        let installation = match place {
            Place::User(_) => FlatpakInstallation::User,
            Place::System(_) => FlatpakInstallation::System,
        };
        let opened = self.open_place(place);
        deployed(opened, installation, reference, reviewed, shown)
    }

    /// The installation folder of `place`, opened and checked, with the
    /// rule every folder and file below it is held to.
    fn open_place(&self, place: &Place<'_>) -> Result<(Walk<'_>, Folder), Unread> {
        match place {
            Place::User(path) => {
                let walk = Walk {
                    owner: effective_uid(),
                    inspect: &self.inspect,
                };
                let start = walk.open_root(path)?;
                Ok((walk, start))
            }
            Place::System(everyone) => {
                let trust = everyone.root.trust().ok_or(Unread::NotOwned)?;
                let walk = Walk {
                    owner: trust.owner(),
                    inspect: &self.inspect,
                };
                // The base itself is held to the rule, then every folder
                // down to the installation.
                let base = walk.open_root(trust.base())?;
                let start = walk.folders(base, &["var", "lib", "flatpak"])?;
                Ok((walk, start))
            }
        }
    }
}

/// Says the point of no return the step crossed is behind: the next step of
/// the plan (another app) can be cancelled again.
fn released(context: &JobContext) -> Result<(), StoreError> {
    context.progress(Progress::Cancellable(true))
}

/// `run` in the installation `scope`; a form with no run for everyone is
/// refused, before anything starts.
fn in_scope(run: FlatpakArgv, scope: FlatpakInstallation) -> Result<FlatpakArgv, StoreError> {
    run.in_scope(scope)
        .ok_or_else(|| StoreError::Refused(NO_SYSTEM_RUN.into()))
}

/// [`EVERYONE_REFUSED`] for a run for everyone whose error `text` is
/// polkit's refusal; `None` otherwise.
fn polkit_said_no(run: &FlatpakArgv, text: &str) -> Option<StoreError> {
    (run.scope() == FlatpakInstallation::System
        && POLKIT_REFUSALS.iter().any(|said| text.contains(said)))
    .then(|| refused(EVERYONE_REFUSED))
}

/// An app installed in another version than the reviewed one: Flatpak
/// deployed a commit a later download brought between the store's check
/// and the deployment. The store never removes it; the activity says so and
/// offers the removal ([`Self::offers_removal`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAsReviewed {
    pub reference: FlatpakRef,
    /// The commit whose permissions the review showed.
    pub reviewed: Sha256Hex,
    pub deployed: Deployed,
    /// The installation it went to: one for everyone offers the removal of
    /// any other commit.
    pub installation: FlatpakInstallation,
}

/// What was deployed in place of the reviewed commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deployed {
    /// Another commit, which asks for nothing the reviewed one did not.
    Other(Sha256Hex),
    /// Another commit, which asks for more: what it may reach.
    AsksForMore {
        commit: Sha256Hex,
        permissions: PermissionSummary,
    },
    /// The installed version could not be read: its commit, when the link
    /// to it was read.
    Unread { commit: Option<Sha256Hex> },
}

impl NotAsReviewed {
    /// What the activity says of it. A version that asks for more is
    /// followed by what it may reach.
    pub fn text(&self) -> Key {
        match self.deployed {
            Deployed::Other(_) if self.installation == FlatpakInstallation::System => {
                keys::ACTION_FLATPAK_INSTALLED_MISMATCH
            }
            Deployed::Other(_) => keys::ACTION_FLATPAK_ADVANCED_INSTALLED_NEWER,
            Deployed::AsksForMore { .. } => keys::ACTION_FLATPAK_INSTALLED_ASKS_MORE,
            Deployed::Unread { .. } => keys::ACTION_FLATPAK_INSTALLED_UNREAD,
        }
    }

    /// Whether the activity offers to remove the app ([`REMOVE`]): when it
    /// asks for more than the review showed, or that could not be read; for
    /// everyone, whenever it is not the reviewed commit.
    pub fn offers_removal(&self) -> bool {
        self.installation == FlatpakInstallation::System
            || !matches!(self.deployed, Deployed::Other(_))
    }

    /// The commit deployed, when it was read: Advanced shows it beside the
    /// reviewed one ([`COMMITS`]).
    pub fn deployed_commit(&self) -> Option<Sha256Hex> {
        match self.deployed {
            Deployed::Other(commit) | Deployed::AsksForMore { commit, .. } => Some(commit),
            Deployed::Unread { commit } => commit,
        }
    }
}

/// Why a file of the installation was not read, for the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unread {
    /// A part of the path the store does not build a path from.
    BadName,
    /// Not there.
    Missing,
    /// A link, or not the kind of file expected.
    NotPlain,
    /// Another account's, or open to others' writes.
    NotOwned,
    /// Longer than it may be.
    TooLong,
    /// Not what the file holds.
    BadContent,
    /// Any other error of the system (not shown, so its code is not kept).
    Io,
}

impl From<Errno> for Unread {
    fn from(errno: Errno) -> Self {
        match errno {
            Errno::NOENT => Self::Missing,
            // `O_NOFOLLOW` on a link; `O_DIRECTORY` on a link or a file.
            Errno::LOOP | Errno::NOTDIR => Self::NotPlain,
            _ => Self::Io,
        }
    }
}

/// Whether `name` may be one component of a path the store opens: not
/// empty, no `/`, no NUL, no `..` anywhere, not starting with `.` or `-`.
fn plain_component(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['.', '-'])
        && !name.contains(['/', '\0'])
        && !name.contains("..")
}

/// The parts of an app's ref, each a plain component; `None` for a runtime
/// or a part that is not one.
fn app_parts(reference: &FlatpakRef) -> Option<[&str; 3]> {
    let parts = [reference.id(), reference.arch(), reference.branch()];
    (reference.kind() == FlatpakKind::App && parts.iter().all(|part| plain_component(part)))
        .then_some(parts)
}

/// The flags of every folder: never a link, never kept by a child.
fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// The flags of every file: never a link, never a terminal, never waited
/// on, never kept by a child.
fn file_flags() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC
}

/// A folder the walk opened, and where it is under the place the walk
/// started from (what [`Inspect`] knows it by).
struct Folder {
    fd: OwnedFd,
    here: String,
}

/// The rule every folder and file of an installation is held to: its
/// owner (the person, or the root's), no write for a group or others, and
/// how both are seen.
struct Walk<'a> {
    owner: u32,
    inspect: &'a Inspect,
}

impl Walk<'_> {
    /// `fd` when it is of `kind`, the owner's, and no group or other can
    /// write it.
    fn checked(&self, fd: OwnedFd, kind: FileType, here: &str) -> Result<OwnedFd, Unread> {
        let stat = self.inspect.stat(&fd, here)?;
        if FileType::from_raw_mode(stat.st_mode) != kind {
            return Err(Unread::NotPlain);
        }
        owned_and_not_writable(&stat, self.owner).map_err(|_| Unread::NotOwned)?;
        Ok(fd)
    }

    /// The folder the walk starts from, opened without following a link as
    /// its last component, and checked. For the person's installation the
    /// path above it is the person's own layout (a moved home or data folder
    /// may be reached through a link), as the catalog reads it; for the
    /// system's it is the root's base, `/`.
    fn open_root(&self, path: &Path) -> Result<Folder, Unread> {
        let fd = rustix::fs::open(path, dir_flags(), Mode::empty())?;
        Ok(Folder {
            fd: self.checked(fd, FileType::Directory, "")?,
            here: String::new(),
        })
    }

    /// The folders `names` under `folder`, each opened under the last,
    /// without following a link, and checked.
    fn folders(&self, mut folder: Folder, names: &[&str]) -> Result<Folder, Unread> {
        for name in names {
            if !plain_component(name) {
                return Err(Unread::BadName);
            }
            let next = rustix::fs::openat(&folder.fd, *name, dir_flags(), Mode::empty())?;
            let here = below(&folder.here, name);
            folder = Folder {
                fd: self.checked(next, FileType::Directory, &here)?,
                here,
            };
        }
        Ok(folder)
    }

    /// File `name` of `folder`, at most `max` bytes.
    fn read_file(&self, folder: &Folder, name: &str, max: usize) -> Result<Vec<u8>, Unread> {
        let fd = rustix::fs::openat(&folder.fd, name, file_flags(), Mode::empty())?;
        let fd = self.checked(fd, FileType::RegularFile, &below(&folder.here, name))?;
        let mut bytes = Vec::new();
        File::from(fd)
            .take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Unread::Io)?;
        if bytes.len() > max {
            return Err(Unread::TooLong);
        }
        Ok(bytes)
    }
}

/// `name` under `here`.
fn below(here: &str, name: &str) -> String {
    if here.is_empty() {
        name.to_string()
    } else {
        format!("{here}/{name}")
    }
}

/// A commit as Flatpak writes it in a ref file or names its folder:
/// exactly 64 lowercase hex digits.
fn commit_of(text: &[u8]) -> Option<Sha256Hex> {
    let digits = text.len() == COMMIT_DIGITS
        && text
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte));
    digits
        .then(|| std::str::from_utf8(text).ok()?.parse().ok())
        .flatten()
}

/// The commit the download left for `reference` from `origin`: the file
/// `repo/refs/remotes/<origin>/app/<id>/<arch>/<branch>` of the
/// installation opened at `start`, which must hold the commit and at most
/// one line break. Nowhere else is looked at.
fn pulled_commit(
    walk: &Walk<'_>,
    start: Folder,
    origin: &RemoteName,
    reference: &FlatpakRef,
) -> Result<Sha256Hex, Unread> {
    // Every name checked before any path below the start is opened.
    let [id, arch, branch] = app_parts(reference).ok_or(Unread::BadName)?;
    if !plain_component(origin.as_str()) {
        return Err(Unread::BadName);
    }
    let folder = walk.folders(
        start,
        &["repo", "refs", "remotes", origin.as_str(), "app", id, arch],
    )?;
    let bytes = walk.read_file(&folder, branch, REF_FILE_MAX)?;
    let digits = bytes.strip_suffix(b"\n").unwrap_or(&bytes[..]);
    commit_of(digits).ok_or(Unread::BadContent)
}

/// What Flatpak deployed for `reference` in the `installation` `opened`
/// when it is not the `reviewed` commit, `None` when it is: the folder
/// `active` names, read by hand (one link, whose target must be a commit),
/// and that folder's `metadata`, compared with the `shown` one.
fn deployed(
    opened: Result<(Walk<'_>, Folder), Unread>,
    installation: FlatpakInstallation,
    reference: &FlatpakRef,
    reviewed: Sha256Hex,
    shown: &Metadata,
) -> Option<NotAsReviewed> {
    let note = |deployed| {
        Some(NotAsReviewed {
            reference: reference.clone(),
            reviewed,
            deployed,
            installation,
        })
    };
    let (walk, start) = match opened {
        Ok(opened) => opened,
        Err(why) => {
            eprintln!("hyprnux-store: the installed version was not read: {why:?}");
            return note(Deployed::Unread { commit: None });
        }
    };
    let branch = app_parts(reference)
        .ok_or(Unread::BadName)
        .and_then(|[id, arch, branch]| walk.folders(start, &["app", id, arch, branch]));
    let active = branch.and_then(|folder| {
        let target = rustix::fs::readlinkat(&folder.fd, "active", Vec::new())?;
        let commit = commit_of(target.as_bytes()).ok_or(Unread::BadContent)?;
        Ok((folder, commit))
    });
    let (folder, commit) = match active {
        Ok((_, commit)) if commit == reviewed => return None,
        Ok(found) => found,
        Err(why) => {
            eprintln!("hyprnux-store: the installed version was not read: {why:?}");
            return note(Deployed::Unread { commit: None });
        }
    };
    eprintln!("hyprnux-store: flatpak installed another commit than the reviewed one");
    let metadata = walk
        .folders(folder, &[commit.to_hex().as_str()])
        .and_then(|folder| walk.read_file(&folder, "metadata", METADATA_MAX))
        .and_then(|bytes| Metadata::parse(&bytes).map_err(|_| Unread::BadContent));
    match metadata {
        Ok(metadata) if metadata.added_permissions(shown) => note(Deployed::AsksForMore {
            commit,
            permissions: metadata.permissions(),
        }),
        Ok(_) => note(Deployed::Other(commit)),
        Err(why) => {
            eprintln!("hyprnux-store: the installed version's metadata was not read: {why:?}");
            note(Deployed::Unread {
                commit: Some(commit),
            })
        }
    }
}

/// The failure that tells only what happened, in a fixed phrase.
fn refused(phrase: &'static str) -> StoreError {
    StoreError::Backend(BackendError::Refused(phrase.into()))
}

/// What a run that gave no output ends as: a fixed phrase, the error itself
/// going to the log (its text can hold the argv, which is never shown).
fn not_run(why: &ExecError) -> StoreError {
    eprintln!(
        "hyprnux-store: flatpak did not run to its end: {}",
        log_text(why.to_string().as_bytes(), false)
    );
    match why {
        ExecError::TimedOut(_) => refused(TOOK_TOO_LONG),
        ExecError::StdoutTooLarge(_) | ExecError::StderrTooLarge(_) => refused(OUTPUT_CUT),
        ExecError::Missing(_) => refused(NOT_INSTALLED),
        ExecError::Spawn(_) | ExecError::Io(_) => refused(NOT_STARTED),
        // The seam that starts nothing is not a failure of Flatpak's.
        ExecError::Refused(_) => StoreError::Refused(NOT_ALLOWED.into()),
    }
}

/// What the log keeps of a run's error text: at most [`LOG_CHARS_MAX`]
/// characters, lossily decoded, the control characters (a line break, an
/// escape sequence) and the characters that reorder text turned into spaces,
/// so the text cannot forge a line of the log or hide in it. `cut` says the
/// bytes were already cut short.
fn log_text(bytes: &[u8], cut: bool) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut chars = text.chars();
    let mut kept: String = chars
        .by_ref()
        .take(LOG_CHARS_MAX)
        .map(|c| {
            let reorders = matches!(
                c,
                '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            );
            if c.is_control() || reorders {
                ' '
            } else {
                c
            }
        })
        .collect();
    if cut || chars.next().is_some() {
        kept.push_str(" [cut]");
    }
    kept
}

#[cfg(test)]
mod tests;
