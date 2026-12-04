//! The app's half of one run of an AUR entry point (`aur.1`), with no I/O:
//! the same shape as the pacman runner's [`Client`](crate::planner::pacman_runner::Client),
//! an [`Event`] in, the [`Action`]s to do out. [`super::AurRunner`] does
//! them. Everything here is tested without a process (`aur_runner/tests.rs`).
//!
//! Each run stops at one question, asked of the person ([`Action::Ask`]):
//!
//! - **The build** (`build`): its `build_plan`, checked against the request
//!   (same nodes, same bases, same network and arch choice), then the
//!   person's answer. A confirm sends `confirm` with the sha256 of the
//!   plan's line, and the build goes on, still cancellable: a build
//!   changes nothing on the system, so there is no point of no return. It
//!   ends with `built`.
//! - **The install** (`install_aur`): its `outcome`, checked against the
//!   request (the verb, the files), then the person's answer, then the
//!   strict order of the pacman runner before `confirm`: the cancel check,
//!   then the report of the point of no return and `confirm` in one batch.
//! - **The install of a package built here** (`install_local`): the
//!   request, then the package's bytes ([`Action::WritePackage`]), then its
//!   `outcome`, checked against what the person confirmed before the
//!   password (the name, the version, whether it has install scripts, the
//!   one `-U` of root's copy). Nothing is asked again: the cancel check, the
//!   point of no return and `confirm` follow at once.
//!
//! A cancel, the person's or the action's, before `confirm` sends `cancel`
//! and ends [`StoreError::Cancelled`]: nothing changed. The helper is
//! still read while the person answers: when it stops on its own (its
//! deadline, its end), the run ends at once as it says, or
//! [`HelperFailure::Stopped`], and no answer is sent.

use sha2::{Digest, Sha256};

use super::answers::Reply;
use super::{AskId, AurProgress};
use crate::helper::aur::protocol::{
    AurClientHello, AurClientMessage, AurHelperMessage, AurOutcome, AurPlanLine, AurRefusal,
    AurRefusalCode, BuildPlan, Built, RequestBuild, LOCAL_PACKAGE_FILE, LOCAL_VERB,
};
use crate::helper::exit::Exit;
use crate::helper::protocol::{self, HashAnswer, HelperMessage, NoFields};
use crate::hex::hex;
use crate::ident::{PackageName, PackageVersion, TransactionId};
use crate::planner::pacman_runner::client::{aur_refusal_error, commit_end};
use crate::planner::pacman_runner::HelperFailure;
use crate::planner::{PasswordStep, Progress, StepEnd, StoreError};
use crate::process::{clean_line, Broken, ExitKind, Interrupt};

/// What happened, as the runner tells the client.
#[derive(Debug)]
pub enum Event {
    /// The process started (pkexec, asking for the password).
    Started,
    /// One stdout line of the helper, its newline taken off, as printed.
    Line(Vec<u8>),
    /// One stderr line, cleaned, for Advanced.
    Stderr(String),
    /// stdout broke a bound: the protocol is over.
    Broken(Broken),
    /// The cancel descriptor became readable (only while
    /// [`Client::wants_cancel`]).
    CancelRequested,
    /// The process ended, both pipes read: the last event.
    Exited(ExitKind),
    /// What [`Action::Interrupt`] did.
    Interrupted(Interrupt),
    /// What [`Action::CheckCancel`] found.
    CancelChecked { cancelled: bool },
    /// A report failed, or the wait of [`Action::Ask`] did: the rest of its
    /// batch was not done.
    ReportFailed(StoreError),
    /// [`Action::Confirm`] was written (or the helper was gone).
    Confirmed,
    /// A line or the recipe could not be written: the descriptors failed.
    WriteFailed,
    /// What came of [`Action::Ask`].
    Answered(Reply),
    /// [`Action::WritePackage`] stopped before the last byte, for this
    /// reason (the action's cancel, a file that is not the one confirmed):
    /// nothing was asked of root.
    PackageStopped(StoreError),
}

/// What to do. A batch is done in order; the runner stops it at the first
/// action that answers with an event (and at a report that fails), and
/// hands that event back.
#[derive(Debug)]
pub enum Action {
    /// Write this line (its newline included) to the helper's stdin.
    Write(Vec<u8>),
    /// Write the job's recipe bytes, as they are, after the request.
    WriteRecipe,
    /// Write the package's bytes, as they are, after the request; answers
    /// nothing once every byte is written, [`Event::PackageStopped`] or
    /// [`Event::WriteFailed`] otherwise.
    WritePackage,
    /// Write this `confirm` line, the point of no return; answers
    /// [`Event::Confirmed`] (or [`Event::WriteFailed`]).
    Confirm(Vec<u8>),
    /// Report this to the job's context; a failure answers
    /// [`Event::ReportFailed`].
    Report(Progress),
    /// The helper said `hello`: pkexec is gone, no signal from now on.
    Authorized,
    /// Interrupt pkexec while it asks for the password; answers
    /// [`Event::Interrupted`].
    Interrupt,
    /// Close the helper's stdin: before `confirm`, a cancel.
    CloseStdin,
    /// Look whether a cancel was asked; answers [`Event::CancelChecked`].
    CheckCancel,
    /// Open `ask`, report `report` (the question), and wait for the
    /// person's answer or the action's cancel; answers [`Event::Answered`]
    /// (or [`Event::ReportFailed`]). The helper is read meanwhile
    /// ([`Client::asking`]).
    Ask { ask: AskId, report: Progress },
    /// The run is over.
    Finish(Result<RunEnd, StoreError>),
}

/// What a run that went through gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEnd {
    /// The build's `built`.
    Built(Box<Built>),
    /// The install's `result`.
    Installed(StepEnd),
}

/// Which entry point the run talks to, and what its plan must match.
#[derive(Debug)]
pub enum Run {
    /// `build`, for this request.
    Build(RequestBuild),
    /// `install_aur` of these package files.
    Install { files: Vec<String> },
    /// `install_local` of the package the person confirmed.
    Local(LocalExpect),
}

/// What an `install_local` outcome must say: the person's confirmed
/// package, and the one command root may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalExpect {
    pub id: TransactionId,
    pub name: PackageName,
    pub version: PackageVersion,
    pub has_install: bool,
    /// The `-U` of root's copy, as [`AurOutcome::commit_argv`] spells it.
    pub commit_argv: Vec<String>,
}

#[derive(Debug)]
enum State {
    Start,
    /// pkexec asks for the password: no `hello` yet. `cancelled`: a cancel
    /// was acted on.
    Password {
        cancelled: bool,
    },
    /// The request is written; the helper works toward its plan.
    Working,
    /// The plan matched; the person's answer is awaited.
    Asking {
        hash: String,
    },
    /// The install's plan was confirmed by the person: the cancel check is
    /// awaited.
    Checking {
        hash: String,
    },
    /// The crossing is reported and `confirm` is being written.
    Confirming,
    /// The build's `confirm` is written: it builds, still cancellable.
    Building,
    /// The install's `confirm` is written: the helper commits.
    Committing,
    /// The `result` came: the exit that goes with it is awaited.
    Exiting {
        code: u8,
    },
    /// The end is known: the process's end is awaited, and checked against
    /// `exit` when given.
    Ending {
        exit: Option<u8>,
    },
    /// The protocol broke where nothing can be said of the system: read to
    /// the end, then [`HelperFailure::Unsettled`].
    Draining,
    Finished,
}

/// One run of an AUR entry point, as the app follows it.
pub struct Client {
    run: Run,
    /// The `request` line, written after the helper's `hello`.
    request: Vec<u8>,
    ask: AskId,
    state: State,
    accepted: Option<TransactionId>,
    /// The helper reported its own point of no return.
    helper_critical: bool,
    /// The install's `confirm` was written (or may have been).
    confirmed: bool,
    end: Option<Result<RunEnd, StoreError>>,
}

impl Client {
    /// A run of `run` that writes `request` after the helper's `hello` (and
    /// the recipe after it, for a build), and asks `ask` at its plan.
    pub fn new(run: Run, request: Vec<u8>, ask: AskId) -> Self {
        Self {
            run,
            request,
            ask,
            state: State::Start,
            accepted: None,
            helper_critical: false,
            confirmed: false,
            end: None,
        }
    }

    /// Whether the runner should wake on the cancel descriptor: while a
    /// cancel can still be acted on by the client itself (the question's
    /// own wait watches it too).
    pub fn wants_cancel(&self) -> bool {
        matches!(
            self.state,
            State::Password { cancelled: false } | State::Working | State::Building
        )
    }

    /// Whether the person's answer is awaited: the runner watches it, the
    /// action's cancel and the helper at once.
    pub fn asking(&self) -> bool {
        matches!(self.state, State::Asking { .. })
    }

    /// Whether the change can no longer be told from the client's side:
    /// the install's `confirm` was written, or the helper announced its own
    /// point of no return. A build never changes the system.
    pub fn settled_unknown(&self) -> bool {
        self.confirmed || self.helper_critical
    }

    /// What to do about `event`.
    pub fn on(&mut self, event: Event) -> Vec<Action> {
        if matches!(self.state, State::Finished) {
            return Vec::new();
        }
        match event {
            Event::Stderr(text) => vec![Action::Report(Progress::Line(text))],
            Event::Exited(exit) => self.exited(exit),
            Event::ReportFailed(error) => self.report_failed(error),
            Event::WriteFailed => self.write_failed(),
            Event::Broken(broken) => {
                let shown = format!("the helper's output broke its bounds: {broken:?}");
                let mut actions = vec![Action::Report(Progress::Line(shown))];
                actions.extend(self.violation());
                actions
            }
            Event::Line(line) => self.line(line),
            Event::Started => self.started(),
            Event::CancelRequested => self.cancel_requested(),
            Event::Interrupted(interrupt) => self.interrupted(interrupt),
            Event::CancelChecked { cancelled } => self.cancel_checked(cancelled),
            Event::Confirmed => self.on_confirmed(),
            Event::Answered(reply) => self.answered(reply),
            Event::PackageStopped(error) => self.package_stopped(error),
        }
    }

    fn started(&mut self) -> Vec<Action> {
        match self.state {
            State::Start => {
                self.state = State::Password { cancelled: false };
                vec![Action::Report(Progress::Password(PasswordStep::Asked))]
            }
            _ => self.violation(),
        }
    }

    fn cancel_requested(&mut self) -> Vec<Action> {
        match self.state {
            State::Password { cancelled: false } => vec![Action::Interrupt],
            State::Working | State::Building => self.stop(Err(StoreError::Cancelled)),
            _ => Vec::new(),
        }
    }

    fn interrupted(&mut self, interrupt: Interrupt) -> Vec<Action> {
        match self.state {
            State::Password { .. } => {
                self.state = State::Password { cancelled: true };
                match interrupt {
                    Interrupt::Sent | Interrupt::Gone => Vec::new(),
                    // The helper reads the closed stdin as a cancel.
                    Interrupt::TooLate => vec![Action::CloseStdin],
                }
            }
            _ => Vec::new(),
        }
    }

    fn line(&mut self, line: Vec<u8>) -> Vec<Action> {
        if let State::Password { cancelled } = self.state {
            return self.first_line(&line, cancelled);
        }
        let Ok(message) = protocol::parse::<AurHelperMessage>(&line) else {
            return match self.state {
                // The end is known: what is not read is dropped.
                State::Ending { .. } | State::Draining => Vec::new(),
                _ => self.violation(),
            };
        };
        if let AurHelperMessage::Line(relayed) = &message {
            // Shown wherever it comes, as the pacman runner does.
            return vec![Action::Report(Progress::Line(clean_line(
                relayed.text.as_bytes(),
            )))];
        }
        match self.state {
            State::Working => self.working(line, message),
            State::Asking { .. } => self.asked(message),
            State::Building => self.building(message),
            State::Committing => self.committing(message),
            State::Ending { .. } | State::Draining => Vec::new(),
            _ => self.violation(),
        }
    }

    /// The helper's first line: its `hello` (`aur.1`), after which the
    /// request (and a build's recipe) is written, and only then.
    fn first_line(&mut self, line: &[u8], cancelled: bool) -> Vec<Action> {
        // A line on stdout is the helper's: pkexec is gone.
        let mut actions = vec![Action::Authorized];
        match protocol::parse::<AurHelperMessage>(line) {
            Ok(AurHelperMessage::Hello(_)) if cancelled => {
                actions.push(Action::CloseStdin);
                self.end_with(Err(StoreError::Cancelled), None);
            }
            Ok(AurHelperMessage::Hello(_)) => {
                self.state = State::Working;
                actions.extend([
                    Action::Report(Progress::Password(PasswordStep::Given)),
                    Action::Write(protocol::to_line(&AurClientMessage::Hello(
                        AurClientHello::current(),
                    ))),
                    Action::Write(self.request.clone()),
                ]);
                match self.run {
                    Run::Build(_) => actions.push(Action::WriteRecipe),
                    Run::Local(_) => actions.push(Action::WritePackage),
                    Run::Install { .. } => {}
                }
            }
            Ok(AurHelperMessage::Refused(refusal)) if refusal.code == AurRefusalCode::Protocol => {
                actions.push(Action::CloseStdin);
                self.end_with(
                    Err(StoreError::Helper(HelperFailure::VersionMismatch)),
                    None,
                );
            }
            Ok(AurHelperMessage::Refused(refusal)) => actions.extend(self.refusal(refusal)),
            // Protocol 1's `hello`: a helper of another version.
            _ if matches!(
                protocol::parse::<HelperMessage>(line),
                Ok(HelperMessage::Hello(_))
            ) =>
            {
                actions.push(Action::CloseStdin);
                self.end_with(
                    Err(StoreError::Helper(HelperFailure::VersionMismatch)),
                    None,
                );
            }
            _ => {
                actions.push(Action::CloseStdin);
                self.end_with(Err(StoreError::Helper(HelperFailure::Protocol)), None);
            }
        }
        actions
    }

    /// Before the plan: the shared reports, then the plan and its question.
    fn working(&mut self, line: Vec<u8>, message: AurHelperMessage) -> Vec<Action> {
        let install = matches!(self.run, Run::Install { .. } | Run::Local(_));
        match message {
            AurHelperMessage::Accepted(accepted) if self.accepted.is_none() => {
                self.accepted = Some(accepted.id.clone());
                vec![Action::Report(Progress::Accepted(accepted.id))]
            }
            AurHelperMessage::Phase(phase) => {
                vec![Action::Report(Progress::Aur(AurProgress::Phase(phase)))]
            }
            AurHelperMessage::Cancellable(cancellable) if cancellable.value => {
                vec![Action::Report(Progress::Cancellable(true))]
            }
            // The install's helper crossed on its own before any `confirm`:
            // it is the authority, and nobody can say what it did.
            AurHelperMessage::Cancellable(_) if install => {
                self.helper_critical = true;
                self.state = State::Draining;
                vec![
                    Action::Report(Progress::Cancellable(false)),
                    Action::CloseStdin,
                ]
            }
            AurHelperMessage::BuildPlan(plan) if self.accepted.is_some() => {
                let matches = match &self.run {
                    Run::Build(request) => {
                        self.accepted.as_ref() == Some(&plan.id) && plan_matches(&plan, request)
                    }
                    Run::Install { .. } | Run::Local(_) => false,
                };
                if !matches {
                    return self.violation();
                }
                self.ask(&line, |ask| AurProgress::ConfirmBuild {
                    ask,
                    plan: Box::new(plan),
                })
            }
            AurHelperMessage::Outcome(outcome) if self.accepted.is_some() => {
                let matches = match &self.run {
                    Run::Install { files } => {
                        self.accepted.as_ref() == Some(&outcome.id)
                            && outcome_matches(&outcome, files)
                    }
                    // Packages from the repositories were never shown to
                    // the person, who confirmed this one alone: refused in
                    // words of their own, before `confirm`.
                    Run::Local(_) if adds_repository_packages(&outcome) => {
                        return self.stop(Err(StoreError::Refused(LOCAL_UNSHOWN_PACKAGES.into())));
                    }
                    Run::Local(expect) => local_outcome_matches(&outcome, expect),
                    Run::Build(_) => false,
                };
                if !matches {
                    return self.violation();
                }
                if matches!(self.run, Run::Local(_)) {
                    // Confirmed before the password: the strict order of
                    // the crossing, with no second question.
                    let hash = hex(&Sha256::digest(&line));
                    let shown = Action::Report(Progress::Line(format!("plan sha256 {hash}")));
                    self.state = State::Checking { hash };
                    return vec![shown, Action::CheckCancel];
                }
                self.ask(&line, |ask| AurProgress::ConfirmInstall {
                    ask,
                    outcome: Box::new(outcome),
                })
            }
            AurHelperMessage::Refused(refusal) => self.refusal(refusal),
            // Not asked for (the helper's own deadline): nothing changed.
            AurHelperMessage::Cancelled(NoFields {}) => self.stopped_by_helper(),
            AurHelperMessage::Hello(_)
            | AurHelperMessage::Accepted(_)
            | AurHelperMessage::Line(_)
            | AurHelperMessage::Cancellable(_)
            | AurHelperMessage::BuildPlan(_)
            | AurHelperMessage::Outcome(_)
            | AurHelperMessage::Built(_)
            | AurHelperMessage::Result(_) => self.violation(),
        }
    }

    /// The plan's line `line` matched: its sha256 shown, then the question.
    fn ask(&mut self, line: &[u8], question: impl FnOnce(AskId) -> AurProgress) -> Vec<Action> {
        let hash = hex(&Sha256::digest(line));
        let shown = Action::Report(Progress::Line(format!("plan sha256 {hash}")));
        self.state = State::Asking { hash };
        vec![
            shown,
            Action::Ask {
                ask: self.ask,
                report: Progress::Aur(question(self.ask)),
            },
        ]
    }

    /// While the person reads the question, the helper only stops: its
    /// deadline's refusal or its `cancelled`; anything else breaks the
    /// protocol.
    fn asked(&mut self, message: AurHelperMessage) -> Vec<Action> {
        match message {
            AurHelperMessage::Refused(refusal) => self.refusal(refusal),
            AurHelperMessage::Cancelled(NoFields {}) => self.stopped_by_helper(),
            _ => self.violation(),
        }
    }

    fn answered(&mut self, reply: Reply) -> Vec<Action> {
        let State::Asking { hash } = &self.state else {
            return self.violation();
        };
        let hash = hash.clone();
        match (reply, &self.run) {
            (Reply::Cancel | Reply::Cancelled, _) => self.stop(Err(StoreError::Cancelled)),
            // A build changes nothing: its `confirm` is no crossing.
            (Reply::Confirm, Run::Build(_)) => {
                self.state = State::Building;
                vec![Action::Write(confirm_line(hash))]
            }
            (Reply::Confirm, Run::Install { .. } | Run::Local(_)) => {
                self.state = State::Checking { hash };
                vec![Action::CheckCancel]
            }
        }
    }

    fn cancel_checked(&mut self, cancelled: bool) -> Vec<Action> {
        let State::Checking { hash } = &self.state else {
            return self.violation();
        };
        if cancelled {
            return self.stop(Err(StoreError::Cancelled));
        }
        let confirm = confirm_line(hash.clone());
        self.state = State::Confirming;
        vec![
            Action::Report(Progress::Cancellable(false)),
            Action::Confirm(confirm),
        ]
    }

    fn on_confirmed(&mut self) -> Vec<Action> {
        match self.state {
            State::Confirming => {
                self.confirmed = true;
                self.state = State::Committing;
                Vec::new()
            }
            _ => self.violation(),
        }
    }

    /// The build after `confirm`: its phases, then `built`.
    fn building(&mut self, message: AurHelperMessage) -> Vec<Action> {
        match message {
            AurHelperMessage::Phase(phase) => {
                vec![Action::Report(Progress::Aur(AurProgress::Phase(phase)))]
            }
            AurHelperMessage::Cancellable(cancellable) if cancellable.value => {
                vec![Action::Report(Progress::Cancellable(true))]
            }
            AurHelperMessage::Built(built) if self.accepted.as_ref() == Some(&built.id) => {
                let report = Progress::Aur(AurProgress::Built(Box::new(built.clone())));
                self.end_with(Ok(RunEnd::Built(Box::new(built))), Some(Exit::Done.code()));
                vec![Action::Report(report)]
            }
            AurHelperMessage::Refused(refusal) => self.refusal(refusal),
            AurHelperMessage::Cancelled(NoFields {}) => self.stopped_by_helper(),
            _ => self.violation(),
        }
    }

    /// The install after `confirm`, as the pacman runner's commit.
    fn committing(&mut self, message: AurHelperMessage) -> Vec<Action> {
        match message {
            AurHelperMessage::Phase(phase) => {
                vec![Action::Report(Progress::Aur(AurProgress::Phase(phase)))]
            }
            // The app crossed before `confirm`: nothing more to report.
            AurHelperMessage::Cancellable(cancellable) if !cancellable.value => {
                self.helper_critical = true;
                Vec::new()
            }
            AurHelperMessage::Result(result) => {
                let (exit, end) = commit_end(result, Vec::new());
                self.end = Some(end.map(RunEnd::Installed));
                self.state = State::Exiting { code: exit.code() };
                Vec::new()
            }
            AurHelperMessage::Refused(refusal) => self.refusal(refusal),
            _ => self.violation(),
        }
    }

    /// A `refused`: its failure ([`aur_refusal_error`]), or
    /// [`HelperFailure::Incomplete`] once the helper crossed its own point
    /// of no return; its exit is checked.
    fn refusal(&mut self, refusal: AurRefusal) -> Vec<Action> {
        let shown = Action::Report(Progress::Line(clean_line(&protocol::to_line(
            &AurHelperMessage::Refused(refusal.clone()),
        ))));
        let end = if self.helper_critical {
            StoreError::Helper(HelperFailure::Incomplete)
        } else {
            aur_refusal_error(&refusal)
        };
        self.end_with(Err(end), Some(Exit::for_aur_refusal(refusal.code).code()));
        vec![shown]
    }

    /// A `cancelled` the app did not ask for: the helper's own deadline.
    fn stopped_by_helper(&mut self) -> Vec<Action> {
        self.end_with(
            Err(StoreError::Helper(HelperFailure::Stopped)),
            Some(Exit::Cancelled.code()),
        );
        Vec::new()
    }

    fn report_failed(&mut self, error: StoreError) -> Vec<Action> {
        match self.state {
            // The crossing was not recorded, or the question could not be
            // asked: `confirm` is not written.
            State::Password { .. }
            | State::Working
            | State::Asking { .. }
            | State::Checking { .. }
            | State::Confirming
            | State::Building => self.stop(Err(error)),
            _ => Vec::new(),
        }
    }

    /// Before root has every byte: stdin closed, which root reads as a
    /// short package and refuses; `error` is the end, whatever it says.
    fn package_stopped(&mut self, error: StoreError) -> Vec<Action> {
        match (&self.run, &self.state) {
            (Run::Local(_), State::Working) => {
                self.end_with(Err(error), None);
                vec![Action::CloseStdin]
            }
            _ => self.violation(),
        }
    }

    fn write_failed(&mut self) -> Vec<Action> {
        if matches!((&self.run, &self.state), (Run::Local(_), State::Working)) {
            // Root stopped reading: its refusal or its end says why.
            return vec![Action::CloseStdin];
        }
        if matches!(self.state, State::Confirming) {
            // Some of `confirm` may have been written.
            self.confirmed = true;
        }
        self.violation()
    }

    fn exited(&mut self, exit: ExitKind) -> Vec<Action> {
        let end = match std::mem::replace(&mut self.state, State::Finished) {
            State::Start | State::Password { cancelled: false } => match exit {
                // pkexec's own codes: no `hello` came.
                ExitKind::Code(126) => Err(StoreError::PasswordDismissed),
                ExitKind::Code(127) => Err(StoreError::Helper(HelperFailure::AuthFailed)),
                _ => Err(StoreError::Helper(HelperFailure::Launch)),
            },
            State::Password { cancelled: true } => Err(StoreError::Cancelled),
            // Gone while the person read the question: nothing confirmed.
            State::Asking { .. } => Err(StoreError::Helper(HelperFailure::Stopped)),
            State::Exiting { code } if exit == ExitKind::Code(i32::from(code)) => self.take_end(),
            State::Ending { exit: None } => self.take_end(),
            State::Ending { exit: Some(code) } if exit == ExitKind::Code(i32::from(code)) => {
                self.take_end()
            }
            State::Ending { .. } if !(self.confirmed && self.helper_critical) => {
                Err(StoreError::Helper(HelperFailure::Protocol))
            }
            _ if self.settled_unknown() => Err(StoreError::Helper(HelperFailure::Unsettled)),
            _ => Err(StoreError::Helper(HelperFailure::Protocol)),
        };
        self.state = State::Finished;
        vec![Action::Finish(end)]
    }

    fn take_end(&mut self) -> Result<RunEnd, StoreError> {
        self.end
            .take()
            .unwrap_or(Err(StoreError::Helper(HelperFailure::Protocol)))
    }

    /// Before `confirm` (or during a build): `cancel`, stdin closed, and
    /// `end` once the process ended, whatever its exit.
    fn stop(&mut self, end: Result<RunEnd, StoreError>) -> Vec<Action> {
        self.end_with(end, None);
        vec![
            Action::Write(protocol::to_line(&AurClientMessage::Cancel(NoFields {}))),
            Action::CloseStdin,
        ]
    }

    /// The protocol broke: before the install's `confirm` a cancel, after it
    /// the rest read, then [`HelperFailure::Unsettled`].
    fn violation(&mut self) -> Vec<Action> {
        if self.settled_unknown() {
            self.state = State::Draining;
            Vec::new()
        } else if matches!(self.state, State::Ending { .. }) {
            Vec::new()
        } else {
            self.stop(Err(StoreError::Helper(HelperFailure::Protocol)))
        }
    }

    fn end_with(&mut self, end: Result<RunEnd, StoreError>, exit: Option<u8>) {
        self.end = Some(end);
        self.state = State::Ending { exit };
    }
}

/// `confirm` with `hash`, the sha256 of the plan's line.
fn confirm_line(hash: String) -> Vec<u8> {
    protocol::to_line(&AurClientMessage::Confirm(HashAnswer { hash }))
}

/// Whether the build's plan is the request's: the same nodes in the same
/// order, each the same base with the same network and the same choice
/// to build for another arch.
fn plan_matches(plan: &BuildPlan, request: &RequestBuild) -> bool {
    let nodes = plan.nodes.as_slice();
    nodes.len() == request.nodes.len()
        && nodes.iter().zip(&request.nodes).all(|(planned, asked)| {
            planned.base.as_str() == asked.base
                && planned.network == asked.network
                && planned.ignore_arch == asked.ignore_arch
        })
}

/// Whether the install's outcome is the request's: `install_aur` of
/// exactly the files asked for, in their order.
fn outcome_matches(outcome: &AurOutcome, files: &[String]) -> bool {
    outcome.verb == "install_aur"
        && outcome
            .files
            .as_slice()
            .iter()
            .map(|file| file.as_str())
            .eq(files.iter().map(String::as_str))
}

/// Why an `install_local` whose `-U` would also install packages from the
/// repositories is refused: the person confirmed the one package, and the
/// repository packages its build needed were installed before it.
pub const LOCAL_UNSHOWN_PACKAGES: &str =
    "installing this package would also install packages from the repositories that were not shown before the password";

/// Whether root's `install_local` outcome adds a package from the
/// repositories.
fn adds_repository_packages(outcome: &AurOutcome) -> bool {
    outcome
        .plan
        .iter()
        .any(|line| matches!(line, AurPlanLine::Repo(_)))
}

/// Whether an `install_local` outcome is what the person confirmed: the
/// run's id, `install_local` of root's copy alone, exactly one line of the
/// built package with the confirmed name and version and an install script
/// exactly when one was shown and no other line, nothing removed or
/// replaced, and the one `-U` of the copy.
pub fn local_outcome_matches(outcome: &AurOutcome, expect: &LocalExpect) -> bool {
    let built: Vec<_> = outcome
        .plan
        .iter()
        .map(|line| match line {
            AurPlanLine::Built(built) => Some(built),
            AurPlanLine::Repo(_) => None,
        })
        .collect();
    outcome.id == expect.id
        && outcome.verb == LOCAL_VERB
        && outcome
            .files
            .as_slice()
            .iter()
            .map(|file| file.as_str())
            .eq([LOCAL_PACKAGE_FILE])
        && matches!(built.as_slice(), [Some(built)]
            if built.name == expect.name
                && built.version == expect.version
                && built.file.as_str() == LOCAL_PACKAGE_FILE
                && built.summary.install_script.is_some() == expect.has_install)
        && outcome.replacements.is_empty()
        && outcome.removals.is_empty()
        && outcome.commit_argv == [expect.commit_argv.clone()]
}
