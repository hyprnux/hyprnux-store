//! The app's half of one run of the root helper, with no I/O: a state
//! machine that takes what happened ([`Event`]) and says what to do
//! ([`Action`]). [`PacmanRunner`](super::PacmanRunner) does it, with the
//! process and the job's context, and hands back what came of the actions
//! that answer (a failed report, the cancel check, the written `confirm`).
//! Everything here is tested without a process (`pacman_runner/tests.rs`).
//!
//! # The order before `confirm`, strict
//!
//! On an `outcome` whose id is the accepted one and which is exactly the
//! reviewed plan ([`ExpectedOutcome::matches`]), the client asks, one answer
//! at a time:
//!
//! 1. the cancel check ([`Action::CheckCancel`]): a cancel already asked
//!    sends `cancel`, and nothing changed;
//! 2. the report of the point of no return, then the `confirm` line, in one
//!    batch ([`Action::Report`]`(Cancellable(false))`, [`Action::Confirm`]):
//!    the runner stops a batch at a report that fails, so a crossing the
//!    journal could not record never writes `confirm`
//!    ([`Event::ReportFailed`] sends `cancel` instead).
//!
//! With the `window-gate` feature only, a third answer comes first: the
//! person's go on the gate ([`Action::Gate`]).
//!
//! The helper's own words go out too, for the headless stream
//! (`docs/headless-install.md` section 5): each `phase` as it came
//! ([`HelperReport::Phase`]) before its fold into the planner's [`Phase`],
//! the matched `outcome` with its hash ([`HelperReport::Outcome`]) before
//! anything above, and [`HelperReport::Confirmed`] once `confirm` is
//! written. A recorder that refuses the outcome's report stops the run as
//! a failed report does: `cancel`, and nothing changed.
//!
//! Any other plan is cancelled ([`StoreError::HelperPlanDiffers`]).
//!
//! # The keyring offer
//!
//! A `keyring_offer` is consented only by the person's click, and only in a
//! run that can ask ([`Client::with_keyring_ask`]: the window's, never the
//! headless one, whose run ends with [`HelperFailure::KeyringNeeded`]). The
//! client hashes the offer's exact line, asks ([`Action::Ask`]) and reads
//! the helper meanwhile ([`Client::asking`]); only a [`Reply::Confirm`]
//! writes `keyring_consent`, with that hash, once. A cancel, a closed
//! window or the helper's own deadline end the run with nothing changed.
//! Nothing of the offer but its hash and its transaction id is used. The
//! keyring's install that follows is the helper's own crossing
//! ([`Progress::KeyringInstall`]); an end after it says what the keys
//! became ([`HelperFailure::KeyringUpdated`],
//! [`HelperFailure::KeyringUncertain`]).
//!
//! A `keyring_repair_offer` (the keyring is current, a key is still
//! missing: the helper reloads the system's keys from the installed key
//! packages) is asked and consented the same way, with the same button;
//! it counts as the run's one offer. Its repair is the crossing; a
//! `changed`, `locked`, `unsafe_install` or `keyring_files` after it was
//! found before the keys were touched, and ends as it would anywhere: a
//! key file that failed the checks is [`HelperFailure::KeyringFiles`].

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use sha2::{Digest, Sha256};

#[cfg(feature = "window-gate")]
use super::gate::GateAnswer;
use super::{BuildStop, HelperFailure};
use crate::backend::pacman::helper_run::ExpectedOutcome;
use crate::backend::pacman::questions::{ignored_replaced, PlanProvider};
use crate::helper::aur::protocol::{AurRefusal, AurRefusalCode};
use crate::helper::exit::Exit;
use crate::helper::protocol::{
    self, ClientMessage, CommitResult, HashAnswer, HelperMessage, LineStream, NoFields, Outcome,
    Phase as HelperPhase, PlanPackage, Reason, Refusal, RefusalCode, ResultStatus,
};
use crate::hex::hex;
use crate::ident::TransactionId;
use crate::planner::aur_runner::answers::Reply;
use crate::planner::aur_runner::AskId;
use crate::planner::helper_client::{hello_line, read_hello, ClientError};
use crate::planner::{
    HelperReport, PasswordStep, Phase, Problems, Progress, StepEnd, StepNote, StoreError,
};
use crate::process::{clean_line, Broken, ExitKind, Interrupt, HELPER_STDERR_KEPT};

/// What pacman printed on stderr before it skipped an ignored dependency
/// ([`ignored_replaced`]): only then are the providers read.
const IGNORED_WARNING: &[u8] = b"warning: ignoring package ";

/// What happened, as the runner tells the client.
#[derive(Debug)]
pub enum Event {
    /// The process started (pkexec, asking for the password).
    Started,
    /// One stdout line of the helper, its newline taken off, as printed.
    Line(Vec<u8>),
    /// One stderr line, cleaned: pkexec's or the helper's, for Advanced.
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
    /// What [`Action::CheckCancel`] found: whether a cancel was asked.
    CancelChecked { cancelled: bool },
    /// A report failed (the journal could not record a crossing): the rest
    /// of its batch was not done.
    ReportFailed(StoreError),
    /// [`Action::Confirm`] was written (or the helper was gone).
    Confirmed,
    /// A line could not be written: the descriptors failed.
    WriteFailed,
    /// Whether the account is in `wheel`, asked after a 127
    /// ([`Action::AskWheel`]).
    Wheel(Wheel),
    /// What the window gate said ([`Action::Gate`]).
    #[cfg(feature = "window-gate")]
    Gate(GateAnswer),
    /// What came of [`Action::Ask`]: the person's answer to the keyring
    /// offer, or the action's cancel.
    Answered(Reply),
}

/// What to do. A batch is done in order; the runner stops it at the first
/// action that answers with an event (and at a report that fails), and
/// hands that event back.
#[derive(Debug)]
pub enum Action {
    /// Write this line (its newline included) to the helper's stdin.
    Write(Vec<u8>),
    /// Write this `confirm` line; answers [`Event::Confirmed`] (or
    /// [`Event::WriteFailed`]).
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
    /// Ask whether the account is in `wheel`; answers [`Event::Wheel`].
    AskWheel,
    /// Write the outcome, its sha256 and the plan's fingerprint on stderr
    /// and wait for the person's go; answers [`Event::Gate`].
    #[cfg(feature = "window-gate")]
    Gate { outcome: Vec<u8>, hash: String },
    /// Open the question `ask`, then report it: the run waits for the
    /// person's answer or the action's cancel, and reads the helper
    /// meanwhile ([`Client::asking`]); answers [`Event::Answered`] (or
    /// [`Event::ReportFailed`]).
    Ask { ask: AskId, report: Progress },
    /// The run is over: the step's result.
    Finish(Result<StepEnd, StoreError>),
}

/// Whether the account is an administrator, by the group database's
/// `wheel` (polkit's rule on Arch). It only picks a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wheel {
    Member,
    NotMember,
    /// The group database could not be read.
    Unknown,
}

/// The names each package of a plan provides, read without a process: the
/// runner's own reader over the private copy.
pub trait Providers: Send + Sync {
    fn providers(&self, plan: &[PlanPackage]) -> Vec<PlanProvider>;
}

/// Where the run is.
#[derive(Debug)]
enum State {
    /// Before the process started.
    Start,
    /// pkexec asks for the password: no `hello` yet. `cancelled`: a cancel
    /// was acted on (pkexec interrupted, or stdin closed).
    Password {
        cancelled: bool,
    },
    /// pkexec ended with 127: which text to show is being asked.
    AskingWheel,
    /// The request is written; the helper plans (its id once accepted).
    Planning,
    /// The helper offered the keyring's update: the person's answer is
    /// awaited. `hash` is the sha256 of the offer's exact line.
    KeyringAsking {
        hash: String,
    },
    /// The outcome matched: the person's go is awaited.
    #[cfg(feature = "window-gate")]
    Gating {
        hash: String,
    },
    /// The outcome matched: the cancel check is awaited.
    Checking {
        hash: String,
    },
    /// The crossing is reported and `confirm` is being written.
    Confirming,
    /// `confirm` is written: the helper commits.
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

/// Where the keyring pre-step is in this run: one offer at most, consented
/// once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keyring {
    /// No offer came.
    None,
    /// The offer came and the person is asked.
    Asked,
    /// `keyring_consent` is written: the helper downloads the keyring.
    Consented,
    /// The helper crossed into the keyring's install.
    Installing,
    /// The helper released the install: the keys were updated, and it
    /// plans the run again.
    Installed,
}

/// The next keyring question's id: each run's own, so an answer to an
/// earlier one never answers it.
static KEYRING_ASKS: AtomicU32 = AtomicU32::new(0);

/// One run of the root helper, as the app follows it.
pub struct Client {
    /// The `request` line, written after the helper's `hello`.
    request: Vec<u8>,
    expected: ExpectedOutcome,
    providers: Arc<dyn Providers>,
    state: State,
    accepted: Option<TransactionId>,
    /// The helper's relayed stderr lines (pacman's), bounded, for the
    /// providers note.
    stderr: Vec<u8>,
    /// The helper reported its own point of no return.
    helper_critical: bool,
    /// `confirm` was written (or may have been).
    confirmed: bool,
    /// The question a keyring offer is asked with; `None`: the run cannot
    /// ask (headless), and an offer ends it.
    keyring_ask: Option<AskId>,
    keyring: Keyring,
    /// The run's one keyring offer was a repair of the keys.
    repair: bool,
    notes: Vec<StepNote>,
    end: Option<Result<StepEnd, StoreError>>,
}

impl Client {
    /// A run that will write `request` after the helper's `hello` and
    /// confirm only an `outcome` that is `expected`.
    pub fn new(request: Vec<u8>, expected: ExpectedOutcome, providers: Arc<dyn Providers>) -> Self {
        Self {
            request,
            expected,
            providers,
            state: State::Start,
            accepted: None,
            stderr: Vec::new(),
            helper_critical: false,
            confirmed: false,
            keyring_ask: None,
            keyring: Keyring::None,
            repair: false,
            notes: Vec::new(),
            end: None,
        }
    }

    /// The run can ask the person about a keyring offer: the window's,
    /// whose runner watches the action's answers.
    pub fn with_keyring_ask(mut self) -> Self {
        let id = KEYRING_ASKS.fetch_add(1, Ordering::Relaxed);
        // Apart from an AUR run's questions (0 and 1).
        self.keyring_ask = Some(AskId(id | 1 << 31));
        self
    }

    /// Whether the run waits on the person's answer to a keyring offer:
    /// the runner then watches the answers and the action's cancel with
    /// the helper.
    pub fn asking(&self) -> bool {
        matches!(self.state, State::KeyringAsking { .. })
    }

    /// Whether the runner should wake on the cancel descriptor: only while
    /// a cancel can still be acted on (pkexec not interrupted yet, or the
    /// request not cancelled yet, before the outcome).
    pub fn wants_cancel(&self) -> bool {
        matches!(
            self.state,
            State::Password { cancelled: false } | State::Planning
        )
    }

    /// Whether the change can no longer be told from the client's side:
    /// `confirm` was written (or may have been), or the helper announced
    /// its own point of no return. A run that ends there is
    /// [`HelperFailure::Unsettled`], never [`HelperFailure::Protocol`].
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
            Event::Wheel(wheel) => self.wheel(wheel),
            #[cfg(feature = "window-gate")]
            Event::Gate(answer) => self.gate(answer),
            Event::Answered(reply) => self.answered(reply),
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
            State::Planning => self.stop(Err(StoreError::Cancelled)),
            // Past the outcome the cancel check decides, and after
            // `confirm` the run is not cancellable: nothing is done.
            _ => Vec::new(),
        }
    }

    fn interrupted(&mut self, interrupt: Interrupt) -> Vec<Action> {
        match self.state {
            State::Password { .. } => {
                self.state = State::Password { cancelled: true };
                match interrupt {
                    // pkexec ends on it, or ended already: its end is
                    // awaited.
                    Interrupt::Sent | Interrupt::Gone => Vec::new(),
                    // pkexec is root already: the helper reads the closed
                    // stdin as a cancel before any request.
                    Interrupt::TooLate => vec![Action::CloseStdin],
                }
            }
            _ => Vec::new(),
        }
    }

    fn line(&mut self, line: Vec<u8>) -> Vec<Action> {
        match self.state {
            State::Password { cancelled } => self.first_line(&line, cancelled),
            State::Planning => match protocol::parse::<HelperMessage>(&line) {
                Ok(message) => self.planning(line, message),
                Err(_) => self.violation(),
            },
            State::KeyringAsking { .. } => match protocol::parse::<HelperMessage>(&line) {
                Ok(message) => self.keyring_asked(message),
                Err(_) => self.violation(),
            },
            State::Committing => match protocol::parse::<HelperMessage>(&line) {
                Ok(message) => self.committing(message),
                Err(_) => self.violation(),
            },
            State::Exiting { .. } => match protocol::parse::<HelperMessage>(&line) {
                Ok(HelperMessage::Line(relayed)) => self.relayed(relayed.stream, &relayed.text),
                _ => self.violation(),
            },
            // The end is known: what the helper still relays is shown, and
            // a keyring's install it went on with (a cancel written as it
            // crossed) is passed on; anything else is not read.
            State::Ending { .. } | State::Draining => {
                match protocol::parse::<HelperMessage>(&line) {
                    Ok(HelperMessage::Line(relayed)) => {
                        vec![Action::Report(Progress::Line(clean_line(
                            relayed.text.as_bytes(),
                        )))]
                    }
                    Ok(HelperMessage::Cancellable(cancellable)) => {
                        let actions = self.keyring_crossing(cancellable.value);
                        if self.keyring == Keyring::Installed {
                            self.cancelled_after_keyring(HelperFailure::KeyringUpdated);
                        }
                        actions.unwrap_or_default()
                    }
                    Ok(HelperMessage::Refused(refusal))
                        if matches!(self.keyring, Keyring::Installing | Keyring::Installed) =>
                    {
                        // A repair that stopped before the keys: the
                        // cancel stands.
                        if !self.repair_untouched(refusal.code) {
                            let failure = self.after_keyring(refusal.code);
                            self.cancelled_after_keyring(failure);
                        }
                        Vec::new()
                    }
                    _ => Vec::new(),
                }
            }
            _ => self.violation(),
        }
    }

    /// The helper's first line: its `hello`, after which the request is
    /// written, and only then.
    fn first_line(&mut self, line: &[u8], cancelled: bool) -> Vec<Action> {
        // A line on stdout is the helper's: pkexec is gone.
        let mut actions = vec![Action::Authorized];
        match read_hello(line) {
            Ok(_) if cancelled => {
                actions.push(Action::CloseStdin);
                self.end_with(Err(StoreError::Cancelled), None);
            }
            Ok(_) => {
                self.state = State::Planning;
                actions.extend([
                    Action::Report(Progress::Password(PasswordStep::Given)),
                    Action::Report(Progress::Phase(Phase::Preparing)),
                    Action::Write(hello_line()),
                    Action::Write(self.request.clone()),
                ]);
            }
            Err(error) if error.needs_restart() => {
                actions.push(Action::CloseStdin);
                self.end_with(
                    Err(StoreError::Helper(HelperFailure::VersionMismatch)),
                    None,
                );
            }
            Err(ClientError::Refused(refusal)) => actions.extend(self.refusal(refusal)),
            Err(ClientError::Mismatch { .. } | ClientError::BadLine) => {
                actions.push(Action::CloseStdin);
                self.end_with(Err(StoreError::Helper(HelperFailure::Protocol)), None);
            }
        }
        actions
    }

    fn planning(&mut self, line: Vec<u8>, message: HelperMessage) -> Vec<Action> {
        match message {
            HelperMessage::Accepted(accepted) if self.accepted.is_none() => {
                self.accepted = Some(accepted.id.clone());
                vec![Action::Report(Progress::Accepted(accepted.id))]
            }
            HelperMessage::Phase(phase) => phase_reports(phase.phase),
            HelperMessage::Line(relayed) => self.relayed(relayed.stream, &relayed.text),
            // The keyring's install the person consented to, and its
            // release: the run goes on.
            HelperMessage::Cancellable(cancellable)
                if matches!(self.keyring, Keyring::Consented | Keyring::Installing) =>
            {
                self.keyring_crossing(cancellable.value)
                    .unwrap_or_else(|| self.violation())
            }
            HelperMessage::Cancellable(cancellable) if cancellable.value => {
                vec![Action::Report(Progress::Cancellable(true))]
            }
            // The helper is the authority on what can change the system:
            // passed on, though no `confirm` was written, and then nobody
            // can say what it did. The only crossing it makes before the
            // confirm is the keyring's install, here one nobody consented
            // to.
            HelperMessage::Cancellable(_) => {
                self.helper_critical = true;
                self.state = State::Draining;
                vec![
                    Action::Report(Progress::KeyringInstall),
                    Action::Report(Progress::Cancellable(false)),
                    Action::CloseStdin,
                ]
            }
            HelperMessage::KeyringOffer(offer) => self.keyring_offer(line, &offer.id, false),
            HelperMessage::KeyringRepairOffer(offer) => self.keyring_offer(line, &offer.id, true),
            HelperMessage::Outcome(outcome) if self.accepted.is_some() => {
                self.outcome(line, outcome)
            }
            HelperMessage::Refused(refusal) => self.refusal(refusal),
            // Not asked for (the helper's own deadline): nothing changed,
            // unless the keys were updated first.
            HelperMessage::Cancelled(NoFields {}) => {
                let failure = match self.keyring {
                    Keyring::Installed => HelperFailure::KeyringUpdated,
                    _ if self.helper_critical => HelperFailure::Incomplete,
                    _ => HelperFailure::Stopped,
                };
                self.end_with(
                    Err(StoreError::Helper(failure)),
                    Some(Exit::Cancelled.code()),
                );
                Vec::new()
            }
            HelperMessage::Hello(_)
            | HelperMessage::Accepted(_)
            | HelperMessage::Outcome(_)
            | HelperMessage::Result(_) => self.violation(),
        }
    }

    /// A `keyring_offer` or, `repair`, a `keyring_repair_offer` of the
    /// transaction `id`, `line` its exact bytes. Without a way to ask, the
    /// run ends ([`HelperFailure::KeyringNeeded`]); else the person is
    /// asked, once per run (either kind) and only for the accepted
    /// transaction. Only the line's hash is kept.
    fn keyring_offer(&mut self, line: Vec<u8>, id: &TransactionId, repair: bool) -> Vec<Action> {
        let hash = hex(&Sha256::digest(&line));
        let what = if repair {
            "keyring repair offer"
        } else {
            "keyring offer"
        };
        let shown = Action::Report(Progress::Line(format!("{what} sha256 {hash}")));
        let Some(ask) = self.keyring_ask else {
            let mut actions = vec![shown];
            actions.extend(self.stop(Err(StoreError::Helper(HelperFailure::KeyringNeeded))));
            return actions;
        };
        if self.keyring != Keyring::None || self.accepted.as_ref() != Some(id) {
            return self.violation();
        }
        self.keyring = Keyring::Asked;
        self.repair = repair;
        self.state = State::KeyringAsking { hash };
        vec![
            shown,
            Action::Ask {
                ask,
                report: Progress::KeyringOffer { ask, repair },
            },
        ]
    }

    /// The helper while the person is asked: it waits for the answer, and
    /// may stop on its own (its deadline, a signal).
    fn keyring_asked(&mut self, message: HelperMessage) -> Vec<Action> {
        match message {
            HelperMessage::Line(relayed) => self.relayed(relayed.stream, &relayed.text),
            HelperMessage::Refused(refusal) => self.refusal(refusal),
            HelperMessage::Cancelled(NoFields {}) => {
                self.end_with(
                    Err(StoreError::Helper(HelperFailure::Stopped)),
                    Some(Exit::Cancelled.code()),
                );
                Vec::new()
            }
            _ => self.violation(),
        }
    }

    /// The person's answer to the keyring offer: only a confirm writes
    /// `keyring_consent`, with the hash of the offer asked about.
    fn answered(&mut self, reply: Reply) -> Vec<Action> {
        let State::KeyringAsking { hash } = &self.state else {
            return self.violation();
        };
        match reply {
            Reply::Confirm => {
                let consent = protocol::to_line(&ClientMessage::KeyringConsent(HashAnswer {
                    hash: hash.clone(),
                }));
                self.keyring = Keyring::Consented;
                self.state = State::Planning;
                vec![Action::Write(consent)]
            }
            Reply::Cancel | Reply::Cancelled => self.stop(Err(StoreError::Cancelled)),
        }
    }

    /// The consented keyring's install crossing (`false`) or released
    /// (`true`); `None` when it is not that.
    fn keyring_crossing(&mut self, value: bool) -> Option<Vec<Action>> {
        match (self.keyring, value) {
            (Keyring::Consented, false) => {
                self.helper_critical = true;
                self.keyring = Keyring::Installing;
                Some(vec![
                    Action::Report(Progress::KeyringInstall),
                    Action::Report(Progress::Cancellable(false)),
                ])
            }
            (Keyring::Installing, true) => {
                self.keyring = Keyring::Installed;
                Some(vec![Action::Report(Progress::Cancellable(true))])
            }
            _ => None,
        }
    }

    /// A refusal after the keyring's install started, before any
    /// `confirm`: what the keys became.
    fn after_keyring(&self, code: RefusalCode) -> HelperFailure {
        match (self.keyring, code) {
            // The install did not change the keyring.
            (Keyring::Installing, RefusalCode::KeyringFallback) => HelperFailure::KeyringNeeded,
            (Keyring::Installing, RefusalCode::KeyringUncertain) => HelperFailure::KeyringUncertain,
            (Keyring::Installing, RefusalCode::KeyringChanged) | (Keyring::Installed, _) => {
                HelperFailure::KeyringUpdated
            }
            _ => HelperFailure::Incomplete,
        }
    }

    /// A refusal of the repair's runner found before it touched the keys
    /// (`db.lck` there, a file or the plan read again): nothing changed,
    /// and it ends as it would anywhere.
    fn repair_untouched(&self, code: RefusalCode) -> bool {
        self.repair
            && self.keyring == Keyring::Installing
            && matches!(
                code,
                RefusalCode::Changed
                    | RefusalCode::Locked
                    | RefusalCode::UnsafeInstall
                    | RefusalCode::KeyringFiles
            )
    }

    /// The run was cancelled and the helper went on with the keyring's
    /// install: its end says what the keys became.
    fn cancelled_after_keyring(&mut self, failure: HelperFailure) {
        if matches!(self.state, State::Ending { exit: None })
            && matches!(self.end, Some(Err(StoreError::Cancelled)))
        {
            self.end = Some(Err(StoreError::Helper(failure)));
        }
    }

    fn relayed(&mut self, stream: LineStream, text: &str) -> Vec<Action> {
        if stream == LineStream::Stderr {
            let kept = self.stderr.len() + text.len() + 1;
            if kept as u64 <= HELPER_STDERR_KEPT {
                self.stderr.extend_from_slice(text.as_bytes());
                self.stderr.push(b'\n');
            }
        }
        vec![Action::Report(Progress::Line(clean_line(text.as_bytes())))]
    }

    /// The helper's `outcome`, `line` its exact bytes: the reviewed plan,
    /// or a cancel.
    fn outcome(&mut self, line: Vec<u8>, outcome: Outcome) -> Vec<Action> {
        let same = self.accepted.as_ref() == Some(&outcome.id) && self.expected.matches(&outcome);
        if !same {
            return self.stop(Err(StoreError::HelperPlanDiffers(Box::new(outcome))));
        }
        if self
            .stderr
            .windows(IGNORED_WARNING.len())
            .any(|window| window == IGNORED_WARNING)
        {
            let providers = self.providers.providers(&outcome.plan);
            self.notes = ignored_replaced(&self.stderr, &providers)
                .into_iter()
                .map(StepNote::IgnoredReplaced)
                .collect();
        }
        let hash = hex(&Sha256::digest(&line));
        // First, so that a recorder that refuses it stops the run here.
        let matched = Action::Report(Progress::Helper(HelperReport::Outcome {
            outcome: Box::new(outcome),
            hash: hash.clone(),
        }));
        let shown = Action::Report(Progress::Line(format!("outcome sha256 {hash}")));
        #[cfg(feature = "window-gate")]
        {
            self.state = State::Gating { hash: hash.clone() };
            vec![
                matched,
                shown,
                Action::Gate {
                    outcome: line,
                    hash,
                },
            ]
        }
        #[cfg(not(feature = "window-gate"))]
        {
            self.state = State::Checking { hash };
            vec![matched, shown, Action::CheckCancel]
        }
    }

    #[cfg(feature = "window-gate")]
    fn gate(&mut self, answer: GateAnswer) -> Vec<Action> {
        let State::Gating { hash } = &self.state else {
            return self.violation();
        };
        match answer {
            GateAnswer::Go => {
                self.state = State::Checking { hash: hash.clone() };
                vec![Action::CheckCancel]
            }
            GateAnswer::Stop | GateAnswer::Cancelled => self.stop(Err(StoreError::Cancelled)),
            GateAnswer::Refused(why) => {
                self.stop(Err(StoreError::Refused(format!("the window gate: {why}"))))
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
        let confirm = protocol::to_line(&ClientMessage::Confirm(HashAnswer { hash: hash.clone() }));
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
                vec![Action::Report(Progress::Helper(HelperReport::Confirmed))]
            }
            _ => self.violation(),
        }
    }

    fn committing(&mut self, message: HelperMessage) -> Vec<Action> {
        match message {
            HelperMessage::Phase(phase) => phase_reports(phase.phase),
            HelperMessage::Line(relayed) => self.relayed(relayed.stream, &relayed.text),
            // The app crossed before `confirm`: nothing more to report.
            HelperMessage::Cancellable(cancellable) if !cancellable.value => {
                self.helper_critical = true;
                Vec::new()
            }
            HelperMessage::Result(result) => {
                self.result(result);
                Vec::new()
            }
            HelperMessage::Refused(refusal) => self.refusal(refusal),
            HelperMessage::Hello(_)
            | HelperMessage::Accepted(_)
            | HelperMessage::Cancellable(_)
            | HelperMessage::KeyringOffer(_)
            | HelperMessage::KeyringRepairOffer(_)
            | HelperMessage::Outcome(_)
            | HelperMessage::Cancelled(_) => self.violation(),
        }
    }

    fn result(&mut self, result: CommitResult) {
        let notes = std::mem::take(&mut self.notes);
        let (exit, end) = commit_end(result, notes);
        self.end = Some(end);
        self.state = State::Exiting { code: exit.code() };
    }

    /// A `refused`: its failure, or [`HelperFailure::Incomplete`] once the
    /// helper crossed its own point of no return; its exit is checked.
    fn refusal(&mut self, refusal: Refusal) -> Vec<Action> {
        let shown = Action::Report(Progress::Line(clean_line(&protocol::to_line(
            &HelperMessage::Refused(refusal.clone()),
        ))));
        let end = match self.keyring {
            _ if self.repair_untouched(refusal.code) => refusal_error(&refusal),
            Keyring::Installing | Keyring::Installed if !self.confirmed => {
                StoreError::Helper(self.after_keyring(refusal.code))
            }
            _ if self.helper_critical => StoreError::Helper(HelperFailure::Incomplete),
            _ => refusal_error(&refusal),
        };
        self.end_with(Err(end), Some(Exit::for_refusal(refusal.code).code()));
        vec![shown]
    }

    fn wheel(&mut self, wheel: Wheel) -> Vec<Action> {
        if !matches!(self.state, State::AskingWheel) {
            return self.violation();
        }
        let failure = match wheel {
            Wheel::NotMember => HelperFailure::NotAdmin,
            Wheel::Member | Wheel::Unknown => HelperFailure::AuthFailed,
        };
        self.finish(Err(StoreError::Helper(failure)))
    }

    fn report_failed(&mut self, error: StoreError) -> Vec<Action> {
        match self.state {
            // The helper's own crossing into the keyring's install, past
            // already: it goes on whatever is written.
            State::Planning if self.keyring == Keyring::Installing => Vec::new(),
            // The crossing was not recorded: `confirm` is not written.
            State::Confirming
            | State::Checking { .. }
            | State::Planning
            | State::KeyringAsking { .. }
            | State::Password { .. } => self.stop(Err(error)),
            #[cfg(feature = "window-gate")]
            State::Gating { .. } => self.stop(Err(error)),
            // The helper's own crossing, past already: nobody can say.
            _ => Vec::new(),
        }
    }

    fn write_failed(&mut self) -> Vec<Action> {
        if matches!(self.state, State::Confirming) {
            // Some of `confirm` may have been written.
            self.confirmed = true;
        }
        self.violation()
    }

    fn exited(&mut self, exit: ExitKind) -> Vec<Action> {
        let end = match std::mem::replace(&mut self.state, State::Finished) {
            State::Start | State::Password { cancelled: false } => match exit {
                // pkexec's own codes: the helper never exits with them, and
                // no `hello` came.
                ExitKind::Code(126) => Err(StoreError::PasswordDismissed),
                ExitKind::Code(127) => {
                    self.state = State::AskingWheel;
                    return vec![Action::AskWheel];
                }
                _ => Err(StoreError::Helper(HelperFailure::Launch)),
            },
            State::Password { cancelled: true } => Err(StoreError::Cancelled),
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
        self.finish(end)
    }

    fn take_end(&mut self) -> Result<StepEnd, StoreError> {
        self.end
            .take()
            .unwrap_or(Err(StoreError::Helper(HelperFailure::Protocol)))
    }

    /// Before `confirm`: `cancel`, stdin closed, and `end` once the
    /// process ended, whatever its exit (nothing changed).
    fn stop(&mut self, end: Result<StepEnd, StoreError>) -> Vec<Action> {
        self.end_with(end, None);
        vec![Action::Write(cancel_line()), Action::CloseStdin]
    }

    /// The protocol broke: before `confirm` a cancel, after it the rest
    /// read, then [`HelperFailure::Unsettled`].
    fn violation(&mut self) -> Vec<Action> {
        if self.settled_unknown() {
            self.state = State::Draining;
            Vec::new()
        } else if matches!(self.state, State::Ending { .. }) {
            // The end is known already, and nothing was changed.
            Vec::new()
        } else {
            self.stop(Err(StoreError::Helper(HelperFailure::Protocol)))
        }
    }

    fn end_with(&mut self, end: Result<StepEnd, StoreError>, exit: Option<u8>) {
        self.end = Some(end);
        self.state = State::Ending { exit };
    }

    fn finish(&mut self, end: Result<StepEnd, StoreError>) -> Vec<Action> {
        self.state = State::Finished;
        vec![Action::Finish(end)]
    }
}

/// The step's end a `result` says, and the exit that goes with it: shared by
/// protocol 1's runs and `install_aur`'s, whose `result` is the same line.
pub(in crate::planner) fn commit_end(
    result: CommitResult,
    notes: Vec<StepNote>,
) -> (Exit, Result<StepEnd, StoreError>) {
    let CommitResult {
        status,
        changed,
        pacnew,
        hook_failures,
        store_updated,
    } = result;
    match status {
        ResultStatus::Done => (
            Exit::Done,
            Ok(StepEnd {
                problems: None,
                changed,
                store_updated,
                notes,
                pacnew,
            }),
        ),
        ResultStatus::DoneWithProblems => (
            Exit::DoneWithProblems,
            Ok(StepEnd {
                problems: Some(Problems {
                    hook_failures,
                    pacnew,
                }),
                changed,
                store_updated,
                notes,
                pacnew: Vec::new(),
            }),
        ),
        ResultStatus::Incomplete => (
            Exit::Incomplete,
            Err(StoreError::Helper(HelperFailure::Incomplete)),
        ),
    }
}

/// `{"t":"cancel"}`.
fn cancel_line() -> Vec<u8> {
    protocol::to_line(&ClientMessage::Cancel(NoFields {}))
}

/// A helper's `phase`: as it said it, then in the app's words.
fn phase_reports(phase: HelperPhase) -> Vec<Action> {
    vec![
        Action::Report(Progress::Helper(HelperReport::Phase(phase))),
        Action::Report(Progress::Phase(phase_of(phase))),
    ]
}

/// The helper's phases in the app's words.
fn phase_of(phase: HelperPhase) -> Phase {
    match phase {
        HelperPhase::Syncing | HelperPhase::Checking => Phase::Preparing,
        HelperPhase::Downloading => Phase::Downloading,
        HelperPhase::Committing => Phase::Applying,
        HelperPhase::Finishing => Phase::Finishing,
    }
}

/// The failure a refusal is: its code, and its reason where that tells two
/// failures apart (output that could not be read is no question; a source
/// that is not signed is not the assistant's own installation).
pub(crate) fn refusal_error(refusal: &Refusal) -> StoreError {
    code_error(refusal.code, refusal.detail.reason)
}

/// The failure of a protocol 1 code and its reason. Exhaustive: a new code
/// must pick one.
fn code_error(code: RefusalCode, reason: Option<Reason>) -> StoreError {
    let failure = match code {
        RefusalCode::Protocol | RefusalCode::Hash => HelperFailure::Protocol,
        RefusalCode::Request | RefusalCode::Scope => HelperFailure::Request,
        RefusalCode::Policy => HelperFailure::Policy,
        RefusalCode::LocksUnusable => HelperFailure::LocksUnusable,
        RefusalCode::Protected => HelperFailure::Protected,
        RefusalCode::Locked => HelperFailure::Busy,
        RefusalCode::Question if reason == Some(Reason::Unreadable) => {
            HelperFailure::UnreadableOutput
        }
        RefusalCode::Question => HelperFailure::Question,
        RefusalCode::Key => HelperFailure::KeyNeeded,
        RefusalCode::KeyringFallback => HelperFailure::KeyringNeeded,
        RefusalCode::KeyringChanged => HelperFailure::KeyringUpdated,
        RefusalCode::KeyringUncertain => HelperFailure::KeyringUncertain,
        RefusalCode::KeyringFiles => HelperFailure::KeyringFiles,
        RefusalCode::Changed => return StoreError::StalePlan,
        RefusalCode::Timeout => HelperFailure::Stopped,
        RefusalCode::UnsafeInstall if reason == Some(Reason::UnsignedRepository) => {
            HelperFailure::UnsignedSource
        }
        RefusalCode::UnsafeInstall => HelperFailure::UnsafeInstall,
        RefusalCode::BuildCheck => HelperFailure::BuildStopped(BuildStop::Other),
        RefusalCode::Failed => HelperFailure::Failed,
    };
    StoreError::Helper(failure)
}

/// The failure an AUR entry point's refusal is: a code protocol 1 shares
/// ends alike, a stopped build says by its reason's group what stopped it,
/// and a failed build is its own.
pub fn aur_refusal_error(refusal: &AurRefusal) -> StoreError {
    match (refusal.code, refusal.code.shared()) {
        (AurRefusalCode::BuildCheck, _) => StoreError::Helper(HelperFailure::BuildStopped(
            BuildStop::of(refusal.detail.reason),
        )),
        (AurRefusalCode::BuildFailed, _) => StoreError::Helper(HelperFailure::BuildFailed),
        // An AUR refusal carries no protocol 1 reason.
        (_, Some(code)) => code_error(code, None),
        // Only `build_failed` has no protocol 1 code.
        (_, None) => StoreError::Helper(HelperFailure::BuildFailed),
    }
}
