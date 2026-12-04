//! The planner: the layer between the UI and the backends. Free of iced,
//! like `backend/`.
//!
//! The cycle is **plan, review, confirm, execute**:
//!
//! 1. A backend plans ([`Installer`](crate::backend::traits::Installer),
//!    [`Updater`](crate::backend::traits::Updater)) and returns a
//!    [`Transaction`]; nothing changes.
//! 2. The UI shows it for review: the changes, the warnings and, in
//!    Advanced, each step's command.
//! 3. On the click, [`confirm`] checks that the plan still matches the
//!    backend (same source, same database fingerprint) and returns a
//!    [`ConfirmedTransaction`], the only value [`execute`] takes. A stale
//!    plan is refused: the UI plans again and shows the new one.
//! 4. [`execute`] runs the steps in order through a [`StepRunner`], as a
//!    [`job`] ([`spawn_execute`]), reporting [`Progress`]. It takes the
//!    confirmed plan by value and the plan cannot be cloned, so one
//!    confirmation runs once. A backend never executes anything.

pub mod action;
pub mod aur_runner;
pub mod engine;
#[cfg(feature = "net")]
pub mod flatpak_runner;
pub mod helper_client;
pub mod job;
pub mod journal;
pub mod local_runner;
pub mod pacman_runner;
#[cfg(test)]
pub(crate) mod test_runner;

use crate::backend::pacman::questions::IgnoredReplaced;
use crate::backend::traits::{Backend, NotOffered};
use crate::backend::transaction::{Step, StepCommand, Transaction};
use crate::backend::types::BackendError;
use crate::helper::protocol::{Outcome, PacnewPath};
use crate::ident::{PackageName, TransactionId};
use job::{JobContext, JobHandle};
pub use pacman_runner::HelperFailure;

/// Where a job is, in words the UI can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    Downloading,
    Applying,
    Finishing,
}

/// Where a step that needs the administrator's password is, as far as the
/// store can tell without seeing the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordStep {
    /// The runner started the privilege prompt: the person is being asked.
    Asked,
    /// The root helper answered: the password was given.
    Given,
}

/// One progress report. Without a measure the bar is indeterminate, never
/// an invented percentage. No report names a step's command: the plan
/// carries the commands, and Basic's "See details" reads them from the
/// [`Transaction`]. [`Line`](Self::Line) is the running command's output,
/// for Advanced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Phase(Phase),
    /// A step started: `done` steps of `total` are finished, and `done` is
    /// the started step's index in the plan's
    /// [`steps`](Transaction::steps), where Advanced reads its command.
    Step {
        done: usize,
        total: usize,
    },
    /// Bytes downloaded, against the planned total when known.
    Bytes {
        done: u64,
        total: Option<u64>,
    },
    /// One line of the running command's output, for Advanced.
    Line(String),
    /// Later lines were dropped: the job passed
    /// [`LINE_BYTES_MAX`](job::LINE_BYTES_MAX). Sent once.
    OutputTruncated,
    /// Whether Cancel may be offered from now on. A runner reports `false`
    /// before the write that can change the system (see [`StepRunner`]).
    Cancellable(bool),
    /// A step that runs as root is asking for the password, or has got it.
    /// Every step of a plan reports it: a plan with two root steps asks
    /// twice.
    Password(PasswordStep),
    /// The root helper accepted the plan and named its transaction, the
    /// folder its result is read from if the store closes meanwhile.
    Accepted(TransactionId),
    /// The point of no return a runner reports next is the keyring's
    /// install, which its release ends and the update goes on after, not
    /// the commit. Sent once, just before that `Cancellable(false)`: the
    /// question to close the window says so, and a plan that changes after
    /// it is still one to review.
    KeyringInstall,
    /// The root helper offers to update the keyring first, or, `repair`,
    /// to reload the system's keys from the installed key packages: the run
    /// waits on the person's « Update keys » (or Cancel), answered by
    /// `ask`.
    KeyringOffer {
        ask: aur_runner::AskId,
        repair: bool,
    },
    /// Before it asks for the password, a root step waits for another
    /// package manager to release its lock (Cancel stays offered).
    WaitingForLock,
    /// An AUR build or its install: its phases, its questions and what it
    /// built.
    Aur(aur_runner::AurProgress),
    /// An AUR install built under the person's own account: its phases
    /// and its questions.
    Local(local_runner::LocalProgress),
    /// What the root helper said, in its own words, for the headless
    /// stream (`docs/headless-install.md` section 5). The window and the
    /// journal read the other reports and leave this one.
    Helper(HelperReport),
}

/// The root helper's own reports, as a run of protocol 1 passes them on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperReport {
    /// A `phase`, before the client folds it into a [`Phase`].
    Phase(crate::helper::protocol::Phase),
    /// The `outcome` that matched the reviewed plan, and the sha256 of its
    /// line, which `confirm` will answer with. A recorder that refuses it
    /// stops the run before `confirm`.
    Outcome {
        outcome: Box<crate::helper::protocol::Outcome>,
        hash: String,
    },
    /// The `confirm` line was written (or may have been).
    Confirmed,
}

/// What a step that ran to its end has to say beside its success.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepEnd {
    /// The change was made, with something to report; `None` when it went
    /// cleanly.
    pub problems: Option<Problems>,
    /// The packages whose installed version changed, appeared or went, for
    /// display only.
    pub changed: Vec<PackageName>,
    /// The store updated itself: the app offers a restart.
    pub store_updated: bool,
    /// What Advanced shows of the run beside its output.
    pub notes: Vec<StepNote>,
    /// The configuration files a clean run kept aside as `.pacnew` (an
    /// update's, as a rule): nothing went wrong, and Details lists them. A
    /// run with problems lists its own in [`Problems`].
    pub pacnew: Vec<PacnewPath>,
}

/// What a change that was made left to report (pacman's
/// `DoneWithProblems`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Problems {
    /// The numbers (`(n/m)`) of the hooks that failed.
    pub hook_failures: Vec<u32>,
    /// The configuration files kept aside as `.pacnew`.
    pub pacnew: Vec<PacnewPath>,
}

/// One note a step leaves for Advanced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepNote {
    /// An ignored dependency that another provider took the place of
    /// ([`IgnoredReplaced`]).
    IgnoredReplaced(IgnoredReplaced),
    /// One of the person's Flatpak apps was installed in another version
    /// than the reviewed one (a later download moved its ref between the
    /// store's check and the deployment): what it is. The store never
    /// removes it; the action's end says so and offers the removal. Boxed,
    /// so the other notes do not take the room of this one.
    #[cfg(feature = "net")]
    FlatpakNotAsReviewed(Box<flatpak_runner::NotAsReviewed>),
}

/// Why a job failed, as the app receives it.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Backend(#[from] BackendError),
    #[error(transparent)]
    NotOffered(#[from] NotOffered),
    /// The databases changed since the plan was made.
    #[error("the plan is out of date")]
    StalePlan,
    /// A seam refused to act (a test or QA run, or no runner yet).
    #[error("refused: {0}")]
    Refused(String),
    #[error("cancelled")]
    Cancelled,
    /// The person closed the password dialog: nothing was changed, and it
    /// is a choice, not a failure.
    #[error("the password was not given")]
    PasswordDismissed,
    /// The plan read again at the head of the queue is not the one that
    /// was reviewed: the plan to review again. Boxed, so the error stays
    /// small.
    #[error("the plan changed since it was reviewed")]
    PlanChanged(Box<Transaction>),
    #[error("the job ended without a result")]
    JobLost,
    #[error("could not set up a worker thread")]
    Thread(#[source] std::io::Error),
    /// The journal could not record that a root step is about to cross its
    /// point of no return, so the step stopped before it: nothing was
    /// changed by it.
    #[error("the store could not record the action")]
    NotRecorded,
    /// The root helper's run ended without the change: why, in a fixed
    /// word.
    #[error("the root helper's run failed: {0:?}")]
    Helper(HelperFailure),
    /// The root helper announced another plan than the reviewed one: it was
    /// cancelled before anything changed. The engine turns it into
    /// [`PlanChanged`](Self::PlanChanged) with the helper's plan
    /// ([`Installer::adopt_helper_plan`](crate::backend::traits::Installer::adopt_helper_plan)).
    /// Boxed, so the error stays small.
    #[error("the root helper announced another plan")]
    HelperPlanDiffers(Box<Outcome>),
}

/// A plan a person confirmed and the planner checked against its backend.
/// Only [`confirm`] makes one, so [`execute`] never runs an unchecked plan.
/// Not `Clone`: [`execute`] consumes it, so a double click or a relaunched
/// job cannot run one confirmation twice.
#[derive(Debug, PartialEq, Eq)]
pub struct ConfirmedTransaction(Transaction);

/// Fails to compile if [`ConfirmedTransaction`] ever becomes `Clone` (or
/// `Copy`): both impls below would then apply to it, and naming `check`
/// through the trait would be ambiguous. The pattern of
/// `static_assertions::assert_not_impl_any!`.
const _: fn() = || {
    trait AmbiguousIfClone<A> {
        fn check() {}
    }
    impl<T: ?Sized> AmbiguousIfClone<()> for T {}
    struct IfClone;
    impl<T: Clone> AmbiguousIfClone<IfClone> for T {}
    let _ = <ConfirmedTransaction as AmbiguousIfClone<_>>::check;
};

impl ConfirmedTransaction {
    pub fn transaction(&self) -> &Transaction {
        &self.0
    }
}

/// Checks a reviewed plan on the confirming click: it must come from
/// `backend` and from the state the backend is in now.
pub fn confirm(
    transaction: Transaction,
    backend: &dyn Backend,
) -> Result<ConfirmedTransaction, StoreError> {
    if transaction.source() != backend.source() {
        return Err(StoreError::Refused(format!(
            "a {} plan cannot run on {}",
            transaction.source(),
            backend.source()
        )));
    }
    if backend.fingerprint()? != transaction.fingerprint() {
        return Err(StoreError::StalePlan);
    }
    Ok(ConfirmedTransaction(transaction))
}

/// Runs one step. The real runner is the execution seam (a later piece);
/// until then [`Refuse`] is the only one a release build has.
///
/// # What a runner owes the app
///
/// - **It waits in `poll`, never on a timer.** On a child, a pipe or the
///   helper's socket, it polls those descriptors and
///   [`JobContext::cancel_fd`] together, so a cancel wakes it. No `sleep`,
///   no `try_wait` loop. Woken by the cancel descriptor it stops what it
///   started and returns [`StoreError::Cancelled`] (or
///   [`StoreError::PasswordDismissed`] if the dialog closes first).
/// - **It reports [`Progress::Cancellable`]`(false)` before it writes the
///   line or makes the call that can change the system** (for pacman, the
///   `confirm` the root helper waits for), never after, and **it stops on
///   that report's error**: `context.progress(Progress::Cancellable(false))?`.
///   `progress` records the crossing in the action's journal and hands the
///   report to the app before it returns, so the app knows the step is past
///   its point of no return no later than the write. When the journal
///   cannot record a root step's crossing, `progress` returns
///   [`StoreError::NotRecorded`] and forwards nothing: the runner returns
///   it at once and writes nothing more, so the step ends before its point
///   of no return. An action that ends without that report changed
///   nothing, and the app says so.
/// - **It calls [`JobContext::check_cancel`]`?` (or looks at the cancel
///   descriptor) immediately before that report**, and reports only if it
///   passes. Once the report is made the cancel is ignored, so a cancel that
///   came earlier (during the download, or between the last wait and the
///   report) would else be taken as too late when nothing has changed yet.
///   A cancel that arrives between the check and the report is the one
///   race left: the app takes it as too late (`Cancelling` then
///   `Cancellable(false)`).
/// - **It ignores cancellation after that report.** The context no longer
///   gives out [`JobContext::cancel_fd`] and [`JobContext::check_cancel`]
///   no longer fails: the step runs to its end. `Cancellable(true)` (the
///   keyring step's release) makes both honest again.
/// - **It reports the password prompt**: [`Progress::Password`] `Asked` when
///   a step that runs as root starts the prompt, `Given` when the helper
///   answers. A step that runs as the user reports neither.
/// - **It names no command** in any report: the plan carries them.
/// - **It returns what the step left to report** ([`StepEnd`]): a change
///   made with problems, and the notes for Advanced.
pub trait StepRunner: Send + Sync {
    fn run(&self, step: &Step, context: &JobContext) -> Result<StepEnd, StoreError>;
}

/// The runner that spawns nothing: every step is refused.
#[derive(Debug, Clone, Copy, Default)]
pub struct Refuse;

impl StepRunner for Refuse {
    fn run(&self, step: &Step, _: &JobContext) -> Result<StepEnd, StoreError> {
        Err(StoreError::Refused(format!(
            "no runner may run `{}` here",
            step.display_for_reading()
        )))
    }
}

/// Runs a confirmed plan's steps in order, on the job's thread. Cancel is
/// checked before each step, unless a step already crossed a point of no
/// return; once a step runs, only the runner decides (pacman's commit is
/// never cancellable). What each step left to report, in order.
pub fn execute(
    confirmed: ConfirmedTransaction,
    runner: &dyn StepRunner,
    context: &JobContext,
) -> Result<Vec<StepEnd>, StoreError> {
    let steps = confirmed.transaction().steps();
    context.progress(Progress::Phase(Phase::Preparing))?;
    let mut ends = Vec::with_capacity(steps.len());
    for (done, step) in steps.iter().enumerate() {
        context.check_cancel()?;
        context.progress(Progress::Step {
            done,
            total: steps.len(),
        })?;
        ends.push(runner.run(step, context)?);
    }
    context.progress(Progress::Phase(Phase::Finishing))?;
    Ok(ends)
}

/// Runs [`execute`] as a job: the entry point the app calls on the click.
pub fn spawn_execute(
    confirmed: ConfirmedTransaction,
    runner: impl StepRunner + 'static,
) -> Result<JobHandle<Vec<StepEnd>>, StoreError> {
    job::spawn(move |context| execute(confirmed, &runner, context))
}

/// Applies [`SimStep`](crate::backend::sim::SimStep)s to their backend's
/// memory; refuses every other step. It keeps the [`StepRunner`] contract
/// the real runner will, minus the waiting: a root step reports the
/// password prompt (asked, and given at once, as nobody is there to ask),
/// and every step checks for a cancel, then reports its point of no return,
/// and applies only if the report went through.
#[cfg(any(test, debug_assertions))]
pub struct SimRunner(pub std::sync::Arc<crate::backend::sim::SimBackend>);

#[cfg(any(test, debug_assertions))]
impl StepRunner for SimRunner {
    fn run(&self, step: &Step, context: &JobContext) -> Result<StepEnd, StoreError> {
        match step.command() {
            StepCommand::Sim(sim) => {
                if step.privilege() == crate::backend::transaction::Privilege::Root {
                    context.progress(Progress::Password(PasswordStep::Asked))?;
                    context.progress(Progress::Password(PasswordStep::Given))?;
                }
                if sim.download_bytes > 0 {
                    context.progress(Progress::Phase(Phase::Downloading))?;
                    context.progress(Progress::Bytes {
                        done: sim.download_bytes,
                        total: Some(sim.download_bytes),
                    })?;
                }
                context.check_cancel()?;
                // Not recorded: nothing is applied.
                context.progress(Progress::Cancellable(false))?;
                context.progress(Progress::Phase(Phase::Applying))?;
                self.0.apply(sim)?;
                Ok(StepEnd::default())
            }
            _ => Refuse.run(step, context),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use super::*;
    use crate::backend::pacman::argv::PACMAN;
    use crate::backend::sim::fixtures::{
        multi_step_plan, name, pacman_like, pacman_step, two_step_plan,
    };
    use crate::backend::sim::SIM_PROGRAM;
    use crate::backend::sim::{SimBackend, SimCapabilities, SIM_PACKAGE_BYTES};
    use crate::backend::traits::{Installer, UpdateScope, Updater};
    use crate::backend::transaction::Privilege;
    use crate::backend::types::CancelToken;
    use crate::ident::{SourceId, TransactionId};
    use crate::test_support::{rewrite_in_place, write_with_time, Scratch};

    fn sim() -> Arc<SimBackend> {
        Arc::new(pacman_like(SimCapabilities::ALL))
    }

    /// Every text a report holds. An exhaustive match, so a new variant
    /// must say what it carries.
    fn texts(progress: &Progress) -> Vec<String> {
        match progress {
            Progress::Phase(phase) => vec![format!("{phase:?}")],
            Progress::Step { done, total } => vec![done.to_string(), total.to_string()],
            Progress::Bytes { done, total } => vec![done.to_string(), format!("{total:?}")],
            Progress::Line(line) => vec![line.clone()],
            Progress::OutputTruncated => Vec::new(),
            Progress::Cancellable(can) => vec![can.to_string()],
            Progress::Password(step) => vec![format!("{step:?}")],
            Progress::Accepted(id) => vec![id.to_string()],
            Progress::WaitingForLock | Progress::KeyringInstall => Vec::new(),
            Progress::KeyringOffer { ask, repair } => vec![format!("{ask:?}"), repair.to_string()],
            Progress::Aur(aur) => vec![format!("{aur:?}")],
            Progress::Local(local) => vec![format!("{local:?}")],
            Progress::Helper(helper) => vec![format!("{helper:?}")],
        }
    }

    /// No report holds a step's command, any line of its details or a
    /// program path: Basic shows progress, Advanced reads the commands from
    /// the plan.
    fn assert_no_command_text(progress: &[Progress], plan: &Transaction) {
        let mut commands = vec![SIM_PROGRAM.to_string(), PACMAN.to_string()];
        for step in plan.steps() {
            commands.push(step.display_for_reading());
            commands.extend(step.details());
            commands.push(step.program().to_string());
        }
        for report in progress {
            for text in texts(report).iter().chain([&format!("{report:?}")]) {
                for command in &commands {
                    assert!(
                        !text.contains(command.as_str()),
                        "{report:?} names {command}"
                    );
                }
            }
        }
    }

    #[test]
    fn plan_confirm_execute_installs_through_a_job() {
        let backend = sim();
        let as_dyn: &dyn Backend = backend.as_ref();
        let plan = as_dyn
            .require_installer()
            .unwrap()
            .plan_install(&[name("vlc")], &CancelToken::new())
            .unwrap();
        let reviewed = plan.clone();
        let confirmed = confirm(plan, backend.as_ref()).unwrap();
        let job = spawn_execute(confirmed, SimRunner(Arc::clone(&backend))).unwrap();
        let (progress, result) = job.wait();
        result.unwrap();
        assert_eq!(
            progress,
            vec![
                Progress::Phase(Phase::Preparing),
                Progress::Step { done: 0, total: 1 },
                // Pacman's step runs as root: the password comes first.
                Progress::Password(PasswordStep::Asked),
                Progress::Password(PasswordStep::Given),
                Progress::Phase(Phase::Downloading),
                Progress::Bytes {
                    done: SIM_PACKAGE_BYTES,
                    total: Some(SIM_PACKAGE_BYTES)
                },
                Progress::Cancellable(false),
                Progress::Phase(Phase::Applying),
                Progress::Phase(Phase::Finishing),
            ]
        );
        assert!(backend
            .installed()
            .unwrap()
            .iter()
            .any(|package| package.name == name("vlc")));
        assert_no_command_text(&progress, &reviewed);
    }

    /// Several steps, the last a pacman helper run with the keyring
    /// pre-step: the sim steps run, the pacman one is refused, and no report
    /// along the way names any of their commands.
    #[test]
    fn progress_names_no_command_over_a_multi_step_plan() {
        let backend = sim();
        let plan = multi_step_plan(&backend);
        assert_eq!(plan.steps()[2].details().len(), 4);
        let reviewed = plan.clone();
        let confirmed = confirm(plan, backend.as_ref()).unwrap();
        let job = spawn_execute(confirmed, SimRunner(Arc::clone(&backend))).unwrap();
        let (progress, result) = job.wait();
        assert!(matches!(result, Err(StoreError::Refused(_))));
        assert!(progress.contains(&Progress::Step { done: 2, total: 3 }));
        assert!(progress.contains(&Progress::Phase(Phase::Downloading)));
        assert_no_command_text(&progress, &reviewed);
        // The sim steps before it did run.
        let installed = backend.installed().unwrap();
        assert!(installed.iter().any(|package| package.name == name("vlc")));
        assert!(installed
            .iter()
            .any(|package| package.name == name("gimp") && package.version == "3.0.4-2"));
    }

    /// A step that runs as root reports the password prompt before it
    /// downloads or applies anything, in order: asked, given, then the
    /// download, then the point of no return, then the change. A step that
    /// runs as the user reports no password at all.
    #[test]
    fn a_root_step_reports_the_password_in_order_and_a_user_step_does_not() {
        let run = |privilege| {
            let backend = sim();
            let plan = two_step_plan(&backend, privilege);
            let reviewed = plan.clone();
            let confirmed = confirm(plan, backend.as_ref()).unwrap();
            let (progress, result) = spawn_execute(confirmed, SimRunner(Arc::clone(&backend)))
                .unwrap()
                .wait();
            result.unwrap();
            assert_no_command_text(&progress, &reviewed);
            progress
        };
        let asked = Progress::Password(PasswordStep::Asked);
        let given = Progress::Password(PasswordStep::Given);

        let root = run(Privilege::Root);
        assert_eq!(
            root,
            vec![
                Progress::Phase(Phase::Preparing),
                Progress::Step { done: 0, total: 2 },
                asked.clone(),
                given.clone(),
                Progress::Phase(Phase::Downloading),
                Progress::Bytes {
                    done: SIM_PACKAGE_BYTES,
                    total: Some(SIM_PACKAGE_BYTES)
                },
                Progress::Cancellable(false),
                Progress::Phase(Phase::Applying),
                Progress::Step { done: 1, total: 2 },
                // A second root step asks again.
                asked,
                given,
                Progress::Cancellable(false),
                Progress::Phase(Phase::Applying),
                Progress::Phase(Phase::Finishing),
            ]
        );
        let user = run(Privilege::User);
        assert!(!user
            .iter()
            .any(|report| matches!(report, Progress::Password(_))));
    }

    /// The report that the point of no return is crossed comes before the
    /// change it guards: a sink that looks at the backend when the report
    /// arrives sees it unchanged, and changed once the step ended. Reports
    /// are forwarded before `progress` returns, so the app cannot learn of
    /// the change before it learns of the crossing.
    #[test]
    fn the_point_of_no_return_is_reported_before_the_change() {
        let backend = sim();
        let confirmed = confirm(
            backend
                .plan_install(&[name("vlc")], &CancelToken::new())
                .unwrap(),
            backend.as_ref(),
        )
        .unwrap();
        let installed = |backend: &SimBackend| {
            backend
                .installed()
                .unwrap()
                .iter()
                .any(|package| package.name == name("vlc"))
        };
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let context = {
            let backend = Arc::clone(&backend);
            let seen = Arc::clone(&seen);
            JobContext::with_sink(Arc::new(move |report| {
                if report == Progress::Cancellable(false) {
                    seen.lock().unwrap().push(installed(&backend));
                }
            }))
        };
        execute(confirmed, &SimRunner(Arc::clone(&backend)), &context).unwrap();
        assert_eq!(*seen.lock().unwrap(), vec![false]);
        assert!(installed(&backend));
    }

    /// The reports the root helper's runner will make name no command
    /// either: the helper's transaction id is not one.
    #[test]
    fn the_password_and_accepted_reports_name_no_command() {
        let plan = multi_step_plan(&sim());
        let id: TransactionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
        let reports = [
            Progress::Password(PasswordStep::Asked),
            Progress::Password(PasswordStep::Given),
            Progress::Accepted(id.clone()),
        ];
        assert_no_command_text(&reports, &plan);
        assert_eq!(texts(&reports[2]), vec![id.to_string()]);
        // The checker would see a command if one were carried.
        let caught = std::panic::catch_unwind(|| {
            let leak = Progress::Line(plan.steps()[0].display_for_reading());
            assert_no_command_text(&[leak], &plan)
        });
        assert!(caught.is_err());
    }

    /// A cancel that arrives after a step reported its point of no return
    /// does not stop `execute` between steps; before it, it does.
    #[test]
    fn a_cancel_after_a_step_crossed_its_point_of_no_return_is_ignored_between_steps() {
        let backend = sim();
        let confirmed =
            confirm(two_step_plan(&backend, Privilege::User), backend.as_ref()).unwrap();
        // The cancel is asked once the first step reported it crossed.
        let cancel = Arc::new(std::sync::OnceLock::<job::Cancel>::new());
        let context = {
            let cancel = Arc::clone(&cancel);
            JobContext::with_sink(Arc::new(move |report| {
                if report == Progress::Cancellable(false) {
                    cancel.get().unwrap().cancel();
                }
            }))
        };
        cancel.set(context.canceller().clone()).unwrap();
        execute(confirmed, &SimRunner(Arc::clone(&backend)), &context).unwrap();
        let installed = backend.installed().unwrap();
        assert!(installed.iter().any(|package| package.name == name("vlc")));
        assert!(installed
            .iter()
            .any(|package| package.name == name("gimp") && package.version == "3.0.4-2"));
    }

    #[test]
    fn the_checker_sees_a_command_in_any_report() {
        let plan = multi_step_plan(&sim());
        let leaks = [
            Progress::Line(plan.steps()[2].details()[1].clone()),
            Progress::Line(format!("running {SIM_PROGRAM}")),
            Progress::Line(plan.steps()[0].display_for_reading()),
        ];
        for leak in leaks {
            let caught = std::panic::catch_unwind(|| {
                assert_no_command_text(std::slice::from_ref(&leak), &plan)
            });
            assert!(caught.is_err(), "{leak:?}");
        }
    }

    #[test]
    fn a_plan_made_before_a_change_is_stale() {
        let backend = sim();
        let plan = backend
            .plan_update(&UpdateScope::All, &CancelToken::new())
            .unwrap();
        backend.touch();
        assert!(matches!(
            confirm(plan, backend.as_ref()),
            Err(StoreError::StalePlan)
        ));
        // Planned again, it confirms.
        assert!(confirm(
            backend
                .plan_update(&UpdateScope::All, &CancelToken::new())
                .unwrap(),
            backend.as_ref()
        )
        .is_ok());
    }

    /// A database with the same size and the same modification time, but
    /// another file (a rename) or the same one rewritten: the plan is stale.
    #[test]
    fn a_plan_over_a_replaced_or_rewritten_database_is_stale() {
        let scratch = Scratch::new("planner-stale-file");
        let path = scratch.path().join("core.db");
        write_with_time(&path, b"old databas", 1_790_000_000, 5);
        let backend = pacman_like(SimCapabilities::ALL).with_input_file(path.clone());
        let plan = || {
            backend
                .plan_install(&[name("vlc")], &CancelToken::new())
                .unwrap()
        };

        let renamed = plan();
        let next = scratch.path().join("core.db.part");
        write_with_time(&next, b"new databas", 1_790_000_000, 5);
        fs::rename(&next, &path).unwrap();
        assert!(matches!(
            confirm(renamed, &backend),
            Err(StoreError::StalePlan)
        ));

        let rewritten = plan();
        rewrite_in_place(&path, b"old databas", 1_790_000_000, 5);
        assert!(matches!(
            confirm(rewritten, &backend),
            Err(StoreError::StalePlan)
        ));

        // Untouched, a plan confirms; a database gone is an error, not a plan.
        assert!(confirm(plan(), &backend).is_ok());
        let gone = plan();
        fs::remove_file(&path).unwrap();
        assert!(matches!(
            confirm(gone, &backend),
            Err(StoreError::Backend(_))
        ));
    }

    #[test]
    fn a_plan_runs_only_on_its_own_source() {
        let pacman = sim();
        let flatpak = SimBackend::new(SourceId::Flatpak, SimCapabilities::ALL);
        let plan = pacman
            .plan_update(&UpdateScope::All, &CancelToken::new())
            .unwrap();
        assert!(matches!(
            confirm(plan, &flatpak),
            Err(StoreError::Refused(_))
        ));
    }

    #[test]
    fn the_refusing_runner_spawns_nothing_and_stops_the_plan() {
        let backend = sim();
        let confirmed = confirm(
            backend
                .plan_install(&[name("vlc")], &CancelToken::new())
                .unwrap(),
            backend.as_ref(),
        )
        .unwrap();
        let result = execute(confirmed, &Refuse, &JobContext::detached());
        assert!(matches!(result, Err(StoreError::Refused(_))));
        assert_eq!(backend.installed().unwrap().len(), 2);

        // The sim runner refuses a real step the same way.
        let refused = SimRunner(backend).run(&pacman_step(), &JobContext::detached());
        assert!(matches!(refused, Err(StoreError::Refused(why)) if why.contains("-Syu")));
    }

    /// A cancel asked once the download is done and before the point of no
    /// return is reported still stops the step: the runner looks just before
    /// it reports, and nothing was changed.
    #[test]
    fn a_cancel_after_the_download_and_before_the_point_of_no_return_still_cancels() {
        let backend = sim();
        let plan = backend
            .plan_install(&[name("vlc")], &CancelToken::new())
            .unwrap();
        let cancel = Arc::new(std::sync::OnceLock::<job::Cancel>::new());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let context = {
            let cancel = Arc::clone(&cancel);
            let seen = Arc::clone(&seen);
            JobContext::with_sink(Arc::new(move |report| {
                // The download just ended: the cancel comes now.
                if matches!(report, Progress::Bytes { .. }) {
                    cancel.get().unwrap().cancel();
                }
                seen.lock().unwrap().push(report);
            }))
        };
        cancel.set(context.canceller().clone()).unwrap();
        let result = SimRunner(Arc::clone(&backend)).run(&plan.steps()[0], &context);
        assert!(matches!(result, Err(StoreError::Cancelled)));
        assert!(!seen.lock().unwrap().contains(&Progress::Cancellable(false)));
        assert_eq!(backend.installed().unwrap().len(), 2);
    }

    #[test]
    fn a_cancel_before_a_step_runs_nothing() {
        let backend = sim();
        let confirmed = confirm(
            backend
                .plan_install(&[name("vlc")], &CancelToken::new())
                .unwrap(),
            backend.as_ref(),
        )
        .unwrap();
        let context = JobContext::detached();
        context.canceller().cancel();
        let result = execute(confirmed, &SimRunner(Arc::clone(&backend)), &context);
        assert!(matches!(result, Err(StoreError::Cancelled)));
        assert_eq!(backend.installed().unwrap().len(), 2);
    }

    #[test]
    fn an_action_without_its_capability_never_reaches_a_plan() {
        let backend = pacman_like(SimCapabilities::NONE);
        let backend: &dyn Backend = &backend;
        let error: StoreError = backend.require_installer().err().unwrap().into();
        assert!(matches!(error, StoreError::NotOffered(_)));
        assert_eq!(error.to_string(), "the source pacman cannot do Install");
    }
}
