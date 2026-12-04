//! The runner of a pacman plan's one root step: it starts the root helper
//! through pkexec, talks the helper protocol with it ([`client`], with no
//! I/O), and confirms only the outcome that is exactly the reviewed plan.
//!
//! One step, in order:
//!
//! 1. While pacman's `db.lck` exists, it waits for it to go
//!    ([`lock::wait_for_lock`]): inotify and the cancel descriptor in one
//!    `poll`, with no timeout. A lock that appears after pkexec started is
//!    the helper's `refused` (`locked`): [`HelperFailure::Busy`], never
//!    tried again on its own.
//! 2. It starts the helper ([`start_helper`]), then follows its events with
//!    the [`Client`]; it does what the client says, and hands back what came
//!    of the actions that answer.
//! 3. The step ends with what the helper's `result` said ([`StepEnd`]), or
//!    a typed failure ([`HelperFailure`], [`StoreError::HelperPlanDiffers`]).
//!
//! A keyring offer is asked of the person when the job's context carries
//! the action's answers ([`JobContext::answers`], the window's actions):
//! the runner then waits on the answer, the action's cancel and the helper
//! at once, as the AUR runner does, and only a click consents. A context
//! without answers (headless) ends on the offer.

pub mod admin;
pub mod client;
#[cfg(feature = "window-gate")]
pub mod gate;
pub mod lock;

use std::collections::VecDeque;
#[cfg(test)]
use std::ffi::OsString;
use std::os::fd::BorrowedFd;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use client::{Action, Client, Event, Providers, Wheel};

use super::aur_runner::answers::{Answers, Reply};
use super::aur_runner::AskId;
use super::job::JobContext;
use super::{Progress, StepEnd, StepRunner, StoreError};
use crate::backend::pacman::backend::PacmanBackend;
use crate::backend::pacman::questions::PlanProvider;
use crate::backend::transaction::Step;
use crate::elevation::{Elevation, ElevationError, Launch};
use crate::helper::aur::protocol::AurReason;
use crate::helper::protocol::{Assumed, PlanPackage};
use crate::helper::Family;
use crate::i18n::keys::{self, Key};
use crate::planner::helper_client::request_line;
use crate::process::{start_helper, ExecError, HelperEvent, HelperProcess, Interrupt, Written};

/// Why a run of the root helper ended without the change, in a fixed word
/// the app shows a text for ([`Self::text_key`]). Each says, with the
/// journal's `changed`, whether anything was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperFailure {
    /// pkexec could not be started, or ended with neither the helper's
    /// `hello` nor one of its own codes.
    Launch,
    /// pkexec refused (127): not authorized, a failed authentication, no
    /// agent. Offers Retry.
    AuthFailed,
    /// pkexec refused (127) and the account is not in `wheel` (the group
    /// database says so).
    NotAdmin,
    /// The helper speaks another protocol: the store was updated while it
    /// ran.
    VersionMismatch,
    /// The helper and the app do not understand each other, before
    /// anything changed.
    Protocol,
    /// The helper refused the request (`request`, `scope`).
    Request,
    /// The administrator's policy refuses it (`policy`).
    Policy,
    /// The administrator's lock file exists and cannot be used
    /// (`locks_unusable`): the helper refuses every verb, never reading
    /// another file in its place.
    LocksUnusable,
    /// The plan touches a protected package.
    Protected,
    /// Another package manager holds pacman's lock (`locked`).
    Busy,
    /// pacman would ask a question the plan did not answer.
    Question,
    /// pacman's output could not be read safely (`question`, reason
    /// `unreadable`): too long, a control character, or not the lines it
    /// must show. No choice is known to be needed; the store stops rather
    /// than guess.
    UnreadableOutput,
    /// A signing key is missing.
    KeyNeeded,
    /// The keyring must be updated first, and it was not: the run had no
    /// window to ask (headless), or the keyring's update stopped before it
    /// changed anything (`keyring_fallback`). Nothing was changed. Offers
    /// Retry.
    KeyringNeeded,
    /// The keyring was updated, then the run stopped before its own change
    /// (`keyring_changed`, or any end after the keyring's install). Offers
    /// Retry.
    KeyringUpdated,
    /// Whether the keyring's install changed the keys is not known
    /// (`keyring_uncertain`). Offers Retry.
    KeyringUncertain,
    /// The system's key files failed the keyring repair's checks
    /// (`keyring_files`): nothing was changed. No Retry: the files would
    /// fail again.
    KeyringFiles,
    /// The helper stopped on its own (its deadline), before any change.
    Stopped,
    /// The helper's installation cannot be trusted.
    UnsafeInstall,
    /// The plan takes an app from a third-party source whose packages are
    /// not required to be signed (`unsafe_install`, reason
    /// `unsigned_repository`): the store does not install from it.
    UnsignedSource,
    /// The helper is not installed: its entry point, or a folder on the way
    /// to it, is missing. Nothing was started.
    NotInstalled,
    /// AUR building (`hyprnux-store-aurbuild`, an optional package) is not
    /// installed: an AUR entry point is missing. Nothing was started, and
    /// the store never installs it by itself.
    AurNotInstalled,
    /// pacman failed before its commit (`failed`).
    Failed,
    /// A check stopped an AUR build before anything was installed
    /// (`build_check`): its words by what the check was about. The exact
    /// reason and code are the refusal's line, in Advanced.
    BuildStopped(BuildStop),
    /// The AUR build itself failed (`build_failed`): nothing was installed.
    BuildFailed,
    /// The commit started and did not finish: part of it was done.
    Incomplete,
    /// Nobody can say how the commit ended: the protocol broke after
    /// `confirm`.
    Unsettled,
}

impl HelperFailure {
    /// The text the app shows for it.
    pub fn text_key(self) -> Key {
        match self {
            Self::Launch => keys::ACTION_FAILURE_LAUNCH,
            Self::AuthFailed => keys::ACTION_FAILURE_AUTH_FAILED,
            Self::NotAdmin => keys::ACTION_FAILURE_NOT_ADMIN,
            Self::VersionMismatch => keys::ACTION_FAILURE_VERSION_MISMATCH,
            Self::Protocol => keys::ACTION_FAILURE_PROTOCOL,
            Self::Request => keys::ACTION_FAILURE_REQUEST,
            Self::Policy => keys::ACTION_FAILURE_POLICY,
            Self::LocksUnusable => keys::ACTION_FAILURE_LOCKS_UNUSABLE,
            Self::Protected => keys::ACTION_FAILURE_PROTECTED,
            Self::Busy => keys::ACTION_FAILURE_BUSY,
            Self::Question => keys::ACTION_FAILURE_QUESTION,
            Self::UnreadableOutput => keys::ACTION_FAILURE_UNREADABLE_OUTPUT,
            Self::KeyNeeded => keys::ACTION_FAILURE_KEY_NEEDED,
            Self::KeyringNeeded => keys::ACTION_FAILURE_KEYRING_NEEDED,
            Self::KeyringUpdated => keys::ACTION_FAILURE_KEYRING_UPDATED,
            Self::KeyringUncertain => keys::ACTION_FAILURE_KEYRING_UNCERTAIN,
            Self::KeyringFiles => keys::ACTION_FAILURE_KEYRING_FILES,
            Self::Stopped => keys::ACTION_FAILURE_STOPPED,
            Self::UnsafeInstall => keys::ACTION_FAILURE_UNSAFE_INSTALL,
            Self::UnsignedSource => keys::ACTION_FAILURE_UNSIGNED_SOURCE,
            Self::NotInstalled => keys::ACTION_FAILURE_NOT_INSTALLED,
            Self::AurNotInstalled => keys::ACTION_FAILURE_AUR_NOT_INSTALLED,
            Self::Failed => keys::ACTION_FAILURE_FAILED,
            Self::BuildStopped(stop) => stop.text_key(),
            Self::BuildFailed => keys::ACTION_FAILURE_BUILD_FAILED,
            Self::Incomplete => keys::ACTION_FAILURE_INCOMPLETE,
            Self::Unsettled => keys::ACTION_FAILURE_UNSETTLED,
        }
    }

    /// Whether the app offers Retry ([`keys::ACTION_RETRY`]) beside the
    /// text: after a refused authentication, and after the keyring's update
    /// (a new review, then the same run, which may offer the keys again).
    pub fn offers_retry(self) -> bool {
        matches!(
            self,
            Self::AuthFailed | Self::KeyringNeeded | Self::KeyringUpdated | Self::KeyringUncertain
        )
    }

    /// Every failure, in declaration order, each group of a stopped build.
    pub const ALL: [HelperFailure; 33] = [
        Self::Launch,
        Self::AuthFailed,
        Self::NotAdmin,
        Self::VersionMismatch,
        Self::Protocol,
        Self::Request,
        Self::Policy,
        Self::LocksUnusable,
        Self::Protected,
        Self::Busy,
        Self::Question,
        Self::UnreadableOutput,
        Self::KeyNeeded,
        Self::KeyringNeeded,
        Self::KeyringUpdated,
        Self::KeyringUncertain,
        Self::KeyringFiles,
        Self::Stopped,
        Self::UnsafeInstall,
        Self::UnsignedSource,
        Self::NotInstalled,
        Self::AurNotInstalled,
        Self::Failed,
        Self::BuildStopped(BuildStop::Mismatch),
        Self::BuildStopped(BuildStop::Unsafe),
        Self::BuildStopped(BuildStop::Machine),
        Self::BuildStopped(BuildStop::SystemOutdated),
        Self::BuildStopped(BuildStop::Network),
        Self::BuildStopped(BuildStop::Sandbox),
        Self::BuildStopped(BuildStop::Other),
        Self::BuildFailed,
        Self::Incomplete,
        Self::Unsettled,
    ];
}

/// What stopped an AUR build (`build_check`), in groups the person can act
/// on; each says the build stopped before anything was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildStop {
    /// It no longer matches what the person read.
    Mismatch,
    /// It is made in a way the store does not build safely.
    Unsafe,
    /// This computer is busy with another build, or short on space or
    /// memory.
    Machine,
    /// Repository updates are waiting: the system first.
    SystemOutdated,
    /// The build's network could not be set up or cut as planned.
    Network,
    /// The safety check could not run apart from the rest of the computer.
    Sandbox,
    /// Any other check, or none named.
    Other,
}

impl BuildStop {
    /// The group of a `build_check` reason. Exhaustive: a new reason must
    /// pick one; a reason of another code reads as [`Self::Other`].
    pub fn of(reason: Option<AurReason>) -> Self {
        use AurReason as R;
        let Some(reason) = reason else {
            return Self::Other;
        };
        match reason {
            R::RecipeChanged
            | R::SourcesMismatch
            | R::NotInRecipe
            | R::InstallScriptUnreviewed
            | R::UnreviewedDependency => Self::Mismatch,
            R::RecipeLayout
            | R::BaseUnusable
            | R::BaseMismatch
            | R::Architecture
            | R::UnpinnedSource
            | R::UnsupportedSource
            | R::GitFragment
            | R::SignedSource
            | R::TooManySources
            | R::InstallScriptNotText
            | R::LocalSignatureRequired => Self::Unsafe,
            R::Busy | R::DiskSpace | R::TooSmall => Self::Machine,
            R::SystemOutdated => Self::SystemOutdated,
            R::NetworkSetup | R::NetworkCut => Self::Network,
            R::CheckerSandbox => Self::Sandbox,
            R::Checker | R::OtherUser | R::Expired | R::NotImplemented => Self::Other,
            // Not `build_check`'s.
            R::BadMessage
            | R::UnexpectedMessage
            | R::LineTooLong
            | R::TooManyLines
            | R::WrongVerb
            | R::WrongBody
            | R::NodeCount
            | R::BadBase
            | R::DuplicateBase
            | R::BadDep
            | R::Cycle
            | R::TooDeep
            | R::Unreachable
            | R::FileCount
            | R::BadFileName
            | R::DuplicateFile
            | R::FileTooLarge
            | R::RecipeTooLarge
            | R::BadSha256
            | R::MissingFile
            | R::BadBuildId
            | R::BadName
            | R::BadVersion
            | R::BadSize
            | R::Unavailable
            | R::NotAssumed
            | R::Contradiction
            | R::SourceOff
            | R::ProtectedList
            | R::RunFolder
            | R::BuildAccount
            | R::FetchFailed
            | R::GitFetchFailed
            | R::SourceTooLarge
            | R::SourceChecksum
            | R::GitPinMismatch
            | R::NetworkSuspected
            | R::StepFailed
            | R::Export
            | R::PackageShort
            | R::PackageChecksum
            | R::PackageUnreadable
            | R::PackageMismatch
            | R::InstallScriptMismatch
            | R::Journal => Self::Other,
        }
    }

    fn text_key(self) -> Key {
        match self {
            Self::Mismatch => keys::ACTION_FAILURE_BUILD_STOPPED_MISMATCH,
            Self::Unsafe => keys::ACTION_FAILURE_BUILD_STOPPED_UNSAFE,
            Self::Machine => keys::ACTION_FAILURE_BUILD_STOPPED_MACHINE,
            Self::SystemOutdated => keys::ACTION_FAILURE_BUILD_STOPPED_SYSTEM_OUTDATED,
            Self::Network => keys::ACTION_FAILURE_BUILD_STOPPED_NETWORK,
            Self::Sandbox => keys::ACTION_FAILURE_BUILD_STOPPED_SANDBOX,
            Self::Other => keys::ACTION_FAILURE_BUILD_STOPPED_OTHER,
        }
    }
}

/// Runs a pacman plan's root step through the root helper.
pub struct PacmanRunner {
    backend: Arc<PacmanBackend>,
    elevation: Elevation,
    /// Test builds: `fake-pkexec`'s inputs for each launch.
    #[cfg(test)]
    fakes: Vec<(&'static str, OsString)>,
    /// Test builds: where [`Elevation::Pkexec`] looks for the entry point,
    /// and the stand-in that runs it in pkexec's place, if any
    /// ([`Self::with_pkexec_under`]).
    #[cfg(test)]
    pkexec_seam: Option<PkexecSeam>,
}

/// Test builds: [`PacmanRunner::with_pkexec_under`]'s sandbox root and
/// stand-in (its program and the sandbox it gets).
#[cfg(test)]
struct PkexecSeam {
    root: crate::helper::root::HelperRoot,
    stand_in: Option<(std::path::PathBuf, std::path::PathBuf)>,
}

impl PacmanRunner {
    /// The runner of `backend`'s plans, starting the helper with
    /// `elevation` (the real pkexec, or a test stand-in).
    pub fn new(backend: Arc<PacmanBackend>, elevation: Elevation) -> Self {
        Self {
            backend,
            elevation,
            #[cfg(test)]
            fakes: Vec::new(),
            #[cfg(test)]
            pkexec_seam: None,
        }
    }

    /// Test builds: the real pkexec's own launch, its entry point checked
    /// under `root` instead of `/`, then, with `stand_in` (a program and its
    /// sandbox), run by that stand-in in pkexec's place. Without one, the
    /// launch reaches the execution seam as the real pkexec, which a test
    /// build refuses. Any elevation but [`Elevation::Pkexec`] refuses.
    #[cfg(test)]
    pub fn with_pkexec_under(
        mut self,
        root: crate::helper::root::HelperRoot,
        stand_in: Option<(std::path::PathBuf, std::path::PathBuf)>,
    ) -> Self {
        self.pkexec_seam = Some(PkexecSeam { root, stand_in });
        self
    }

    /// Debug test builds: hands `fake-pkexec` an input
    /// ([`Launch::with_fake`]); only the end-to-end tests use it.
    #[cfg(all(test, debug_assertions))]
    pub fn with_fake(mut self, name: &'static str, value: impl Into<OsString>) -> Self {
        self.fakes.push((name, value.into()));
        self
    }

    /// How to start `family`'s entry point: the run's own
    /// ([`HelperRun::family`](crate::backend::pacman::helper_run::HelperRun::family)),
    /// so a removal goes to `hyprnux-store-helper-remove` and its `pkexec`
    /// action, through the same seam as an install.
    fn launch(&self, family: Family) -> Result<Launch, StoreError> {
        #[cfg(test)]
        let launched = match &self.pkexec_seam {
            Some(seam) => self.pkexec_under(seam, family),
            None => self.elevation.launch(family),
        };
        #[cfg(not(test))]
        let launched = self.elevation.launch(family);
        let launch = launched.map_err(launch_refused)?;
        #[cfg(test)]
        let launch = self.fakes.iter().fold(launch, |launch, (name, value)| {
            launch.with_fake(name, value.clone())
        });
        Ok(launch)
    }
}

#[cfg(test)]
impl PacmanRunner {
    /// [`Self::with_pkexec_under`]'s launch: only for the real pkexec.
    fn pkexec_under(&self, seam: &PkexecSeam, family: Family) -> Result<Launch, ElevationError> {
        if self.elevation != Elevation::Pkexec {
            return Err(ElevationError::Refused);
        }
        let launch = crate::elevation::pkexec_launch_under(&seam.root, family)?;
        match &seam.stand_in {
            Some((program, sandbox)) => launch.through_stand_in(program.clone(), sandbox.clone()),
            None => Ok(launch),
        }
    }
}

/// What the app says when the helper could not be launched: a helper that
/// is not installed says so ([`HelperFailure::NotInstalled`]), one that is
/// there but cannot be trusted is [`HelperFailure::UnsafeInstall`]; a
/// refusing elevation is a plain refusal. Nothing was started, whichever it
/// is.
pub(in crate::planner) fn launch_refused(why: ElevationError) -> StoreError {
    if why.is_not_installed() {
        return StoreError::Helper(HelperFailure::NotInstalled);
    }
    match why {
        ElevationError::Refused => StoreError::Refused(why.to_string()),
        #[cfg(any(test, debug_assertions))]
        ElevationError::StandIn(..) => StoreError::Refused(why.to_string()),
        ElevationError::Folder(_)
        | ElevationError::Missing(_)
        | ElevationError::Symlink(_)
        | ElevationError::NotARegularFile(_)
        | ElevationError::Untrusted(..)
        | ElevationError::Io(..) => StoreError::Helper(HelperFailure::UnsafeInstall),
    }
}

impl StepRunner for PacmanRunner {
    fn run(&self, step: &Step, context: &JobContext) -> Result<StepEnd, StoreError> {
        let Some(run) = step.helper_run() else {
            return Err(StoreError::Refused(format!(
                "the pacman runner does not run `{}`",
                step.display_for_reading()
            )));
        };
        let family = run.family();
        let expected = run.expected().clone();
        let request = request_line(
            family,
            expected.targets().to_vec(),
            Assumed {
                pacman_enabled: Some(true),
            },
            run.remove_mode(),
        )
        .map_err(|why| StoreError::Refused(why.to_string()))?;
        lock::wait_for_lock(&self.backend.root().pacman_lock(), context)?;
        let launch = self.launch(family)?;
        let process = start_helper(&launch).map_err(|why| match why {
            ExecError::Refused(why) => StoreError::Refused(why),
            _ => StoreError::Helper(HelperFailure::Launch),
        })?;
        let providers = Arc::new(BackendProviders(Arc::clone(&self.backend)));
        let client = Client::new(request, expected, providers);
        let client = if context.answers().is_some() {
            client.with_keyring_ask()
        } else {
            client
        };
        drive(process, client, context, &BackendSides(&self.backend))
    }
}

/// The providers of a plan, read by the backend from its private copy.
struct BackendProviders(Arc<PacmanBackend>);

impl Providers for BackendProviders {
    fn providers(&self, plan: &[PlanPackage]) -> Vec<PlanProvider> {
        self.0.plan_providers(plan)
    }
}

/// What the runner asks of the system beside the process.
trait Sides {
    /// Whether the account is in `wheel` ([`admin::wheel`]).
    fn wheel(&self) -> Wheel;
    /// The window gate's answer ([`gate`]).
    #[cfg(feature = "window-gate")]
    fn gate(&self, outcome: &[u8], hash: &str, cancel: Option<BorrowedFd<'_>>) -> gate::GateAnswer;
}

struct BackendSides<'a>(&'a PacmanBackend);

impl Sides for BackendSides<'_> {
    fn wheel(&self) -> Wheel {
        admin::wheel(self.0.exec())
    }

    #[cfg(feature = "window-gate")]
    fn gate(&self, outcome: &[u8], hash: &str, cancel: Option<BorrowedFd<'_>>) -> gate::GateAnswer {
        use crate::backend::traits::Backend;
        let fingerprint = self.0.fingerprint().ok().map(|print| print.to_hex());
        gate::announce(outcome, hash, fingerprint.as_deref());
        gate::wait(self.0.runtime(), cancel)
    }
}

/// What [`drive`] uses of the helper's process: [`HelperProcess`], or a
/// scripted one in the tests.
trait Helper {
    fn authorized(&mut self);
    fn interrupt(&mut self) -> Interrupt;
    fn write_line(&mut self, line: &[u8]) -> Result<Written, ExecError>;
    fn close_stdin(&mut self);
    /// The next event; [`HelperEvent::CancelRequested`] says one of
    /// `watch` is readable.
    fn next(&mut self, watch: &[BorrowedFd<'_>]) -> Result<HelperEvent, ExecError>;
    /// Waits for the end, nothing more read.
    fn end(self);
}

impl Helper for HelperProcess {
    fn authorized(&mut self) {
        HelperProcess::authorized(self);
    }

    fn interrupt(&mut self) -> Interrupt {
        HelperProcess::interrupt(self)
    }

    fn write_line(&mut self, line: &[u8]) -> Result<Written, ExecError> {
        HelperProcess::write_line(self, line)
    }

    fn close_stdin(&mut self) {
        HelperProcess::close_stdin(self);
    }

    fn next(&mut self, watch: &[BorrowedFd<'_>]) -> Result<HelperEvent, ExecError> {
        HelperProcess::next_watching(self, watch)
    }

    fn end(self) {
        let _ = HelperProcess::end(self);
    }
}

/// Follows the helper to its end: each event to the client, each action
/// done in order. An action that answers ends its batch, and its answer
/// goes to the client; so does a report that fails, and the rest of its
/// batch is not done.
fn drive(
    mut process: impl Helper,
    mut client: Client,
    context: &JobContext,
    sides: &dyn Sides,
) -> Result<StepEnd, StoreError> {
    let mut queue: VecDeque<Action> = client.on(Event::Started).into();
    loop {
        while let Some(action) = queue.pop_front() {
            let answer = match action {
                Action::Finish(end) => return end,
                Action::Write(line) => write(&mut process, &line).err(),
                Action::Confirm(line) => Some(match write(&mut process, &line) {
                    Ok(()) => Event::Confirmed,
                    Err(failed) => failed,
                }),
                Action::Report(progress) => {
                    context.progress(progress).err().map(Event::ReportFailed)
                }
                Action::Authorized => {
                    process.authorized();
                    None
                }
                Action::Interrupt => Some(Event::Interrupted(process.interrupt())),
                Action::CloseStdin => {
                    process.close_stdin();
                    None
                }
                Action::CheckCancel => Some(Event::CancelChecked {
                    cancelled: context.check_cancel().is_err(),
                }),
                Action::AskWheel => Some(Event::Wheel(sides.wheel())),
                #[cfg(feature = "window-gate")]
                Action::Gate { outcome, hash } => Some(Event::Gate(sides.gate(
                    &outcome,
                    &hash,
                    context.cancel_fd(),
                ))),
                Action::Ask { ask, report } => ask_person(context.answers(), ask, report, context),
            };
            if let Some(event) = answer {
                queue.clear();
                queue.extend(client.on(event));
            }
        }
        // While the keyring question is open, its answer and the action's
        // cancel are watched with the helper, which may stop on its own
        // meanwhile.
        let asking = client.asking();
        let answers = context.answers().filter(|_| asking);
        let mut watch = Vec::with_capacity(2);
        watch.extend(answers.map(Answers::wake));
        if asking || client.wants_cancel() {
            watch.extend(context.cancel_fd());
        }
        let event = match process.next(&watch) {
            Ok(HelperEvent::CancelRequested) if asking => {
                match answers.and_then(Answers::take) {
                    Some(reply) => Event::Answered(reply),
                    // An answer given with the cancel is taken first.
                    None if context.check_cancel().is_err() => Event::Answered(Reply::Cancelled),
                    None => continue,
                }
            }
            Ok(HelperEvent::Line(line)) => Event::Line(line),
            Ok(HelperEvent::Stderr(text)) => Event::Stderr(text),
            Ok(HelperEvent::Broken(broken)) => Event::Broken(broken),
            Ok(HelperEvent::CancelRequested) => Event::CancelRequested,
            Ok(HelperEvent::Exited(exit)) => Event::Exited(exit),
            // The descriptors failed: the end is waited for, and nothing
            // more is read from it.
            Err(_) => {
                let settled_unknown = client.settled_unknown();
                process.end();
                return Err(StoreError::Helper(if settled_unknown {
                    HelperFailure::Unsettled
                } else {
                    HelperFailure::Protocol
                }));
            }
        };
        queue.extend(client.on(event));
        if let Some(answers) = answers.filter(|_| !client.asking()) {
            // Answered, or the helper stopped first: a later answer is
            // refused.
            answers.close();
        }
    }
}

/// Opens `ask` before it is reported, so an answer given at once is taken;
/// [`drive`] then waits for it, the action's cancel and the helper at once.
/// A context without answers cannot ask: the question is cancelled.
fn ask_person(
    answers: Option<&Answers>,
    ask: AskId,
    report: Progress,
    context: &JobContext,
) -> Option<Event> {
    let Some(answers) = answers else {
        return Some(Event::Answered(Reply::Cancelled));
    };
    answers.open(ask);
    let error = context.progress(report).err()?;
    answers.close();
    Some(Event::ReportFailed(error))
}

/// Writes one line; a failure closes stdin, so the lines after it are not
/// tried again, and says so to the client.
fn write(process: &mut impl Helper, line: &[u8]) -> Result<(), Event> {
    match process.write_line(line) {
        Ok(_) => Ok(()),
        Err(_) => {
            process.close_stdin();
            Err(Event::WriteFailed)
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, debug_assertions))]
pub(crate) mod e2e_tests;
