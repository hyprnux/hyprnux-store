//! One headless run (`docs/headless-install.md`): `--install-headless`'s
//! stream ([`install`]) and `--plan`'s one object ([`plan`]).
//!
//! An install, in order: `hello`; the closed list (`request`
//! `not_allowed`); the root lane (`busy`); the backend and the runner;
//! NetworkManager (`offline`); the private copy refreshed as the update
//! check refreshes it, then the plan, both within the plan cap
//! (`timeout`) and cancellable; the rule on the reviewed plan (`rule`),
//! all before any prompt. Then the window's own path: the journal entry,
//! `confirm`, and the plan executed by the runner, whose reports become the
//! stream's lines; the rule again on the helper's outcome, before
//! `confirm`. One terminal line ends it.
//!
//! Inputs (stdin's cancel lines, its EOF, a bad line, a signal) cancel the
//! run until the runner reports `Cancellable(false)`; from then on they are
//! ignored, and the run goes on to its end.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::control::Input;
use super::line::{
    failure_code, render, Code, Line, EXIT_CANCELLED, EXIT_DONE, EXIT_DONE_WITH_PROBLEMS, LINES_MAX,
};
use super::list::{find, Allowed};
use super::rule::{self, Reason};
use crate::backend::pacman::backend::PacmanBackend;
use crate::backend::traits::Installer;
use crate::backend::transaction::{ChangeAction, Transaction};
use crate::backend::types::{BackendError, CancelToken};
use crate::helper::protocol::{PacnewPath, Phase};
use crate::ident::PackageName;
use crate::planner::action::{Intent, Lane};
use crate::planner::engine::{new_action_id, Ended};
use crate::planner::job::{Cancel, JobContext, Recorder};
use crate::planner::journal::{Entry, Journal, Origin};
use crate::planner::{
    confirm, execute, HelperReport, PasswordStep, Progress, StepEnd, StepRunner, StoreError,
};
use crate::private_dir::RuntimeDir;

/// Writes one line of the stream.
pub type Out = Arc<dyn Fn(&[u8]) + Send + Sync>;
type Make<'a, T> = Box<dyn FnOnce() -> Result<T, Code> + 'a>;
type MakeRunner<'a> =
    Box<dyn FnOnce(&Arc<PacmanBackend>) -> Result<Arc<dyn StepRunner>, Code> + 'a>;

/// What an install runs with: the real ones from `main`, a sandbox's in
/// the tests.
pub struct Seams<'a> {
    pub list: &'static [Allowed],
    pub store_version: &'a str,
    /// `None`: `$XDG_RUNTIME_DIR` cannot be used (`internal`).
    pub runtime: Option<RuntimeDir>,
    pub backend: Make<'a, Arc<PacmanBackend>>,
    #[cfg(feature = "net")]
    pub network: &'a dyn crate::sources::updates::Network,
    pub runner: MakeRunner<'a>,
    pub journal: Journal,
    /// Writes one line; its errors are its own (a closed stdout).
    pub out: Out,
    /// The refresh and the plan together, before any prompt.
    pub plan_cap: Duration,
}

/// What `--plan` runs with: no runtime lock, no runner, no network.
pub struct PlanSeams<'a> {
    pub list: &'static [Allowed],
    pub backend: Make<'a, Arc<PacmanBackend>>,
    pub plan_cap: Duration,
}

/// How a run ends: its terminal line.
#[derive(Debug)]
enum End {
    Refused(Code, Option<&'static str>),
    Cancelled,
    Done {
        problems: bool,
        changed: Vec<PackageName>,
        pacnew: Vec<PacnewPath>,
        hook_failures: Vec<u32>,
        store_updated: bool,
    },
}

impl End {
    fn refused(code: Code) -> Self {
        Self::Refused(code, None)
    }

    fn rule(reason: Reason) -> Self {
        Self::Refused(Code::Rule, Some(reason.word()))
    }

    fn nothing_to_do() -> Self {
        Self::Done {
            problems: false,
            changed: Vec::new(),
            pacnew: Vec::new(),
            hook_failures: Vec::new(),
            store_updated: false,
        }
    }

    fn exit(&self) -> u8 {
        match self {
            Self::Refused(code, _) => code.exit(),
            Self::Cancelled => EXIT_CANCELLED,
            Self::Done { problems: true, .. } => EXIT_DONE_WITH_PROBLEMS,
            Self::Done { .. } => EXIT_DONE,
        }
    }
}

/// The stream's writer: at most [`LINES_MAX`] lines, the last kept for the
/// terminal one, which is written once.
struct Stream {
    out: Out,
    written: AtomicUsize,
    ended: AtomicBool,
}

impl Stream {
    fn line(&self, line: &Line) {
        if self.ended.load(Ordering::SeqCst) {
            return;
        }
        let taken = self
            .written
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n + 1 < LINES_MAX).then_some(n + 1)
            });
        if taken.is_ok() {
            (self.out)(&render(line));
        }
    }

    fn end(&self, end: &End) {
        if self.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        let line = match end {
            End::Refused(code, reason) => Line::Refused {
                code: *code,
                reason: *reason,
            },
            End::Cancelled => Line::Cancelled,
            End::Done {
                problems,
                changed,
                pacnew,
                hook_failures,
                store_updated,
            } => Line::Result {
                problems: *problems,
                changed,
                pacnew,
                hook_failures,
                store_updated: *store_updated,
            },
        };
        (self.out)(&render(&line));
    }
}

/// What the run waits on: an input, the plan, or the executed plan.
enum Wake {
    Input(Input),
    Planned(Result<Transaction, BackendError>),
    Ended(Result<Vec<StepEnd>, StoreError>),
}

/// Runs `--install-headless <name>`, writing its stream through
/// `seams.out`; the exit status.
pub fn install(name: &PackageName, seams: Seams, inputs: Receiver<Input>) -> u8 {
    let stream = Arc::new(Stream {
        out: Arc::clone(&seams.out),
        written: AtomicUsize::new(0),
        ended: AtomicBool::new(false),
    });
    stream.line(&Line::Hello {
        store: seams.store_version,
    });
    let end = run_install(name, seams, inputs, &stream);
    stream.end(&end);
    end.exit()
}

fn run_install(
    name: &PackageName,
    seams: Seams,
    inputs: Receiver<Input>,
    stream: &Arc<Stream>,
) -> End {
    // The list first: a name off it reads nothing and makes nothing.
    let Some(allowed) = find(seams.list, name) else {
        return End::Refused(Code::Request, Some("not_allowed"));
    };
    let Some(runtime) = seams.runtime.as_ref() else {
        return End::refused(Code::Internal);
    };
    // Held to the end of the run, the commit's included.
    let _lane = match crate::root_lane::try_take(runtime) {
        Ok(Some(held)) => held,
        Ok(None) => return End::refused(Code::Busy),
        Err(why) => {
            eprintln!("hyprnux-store: the root lane cannot be used: {why}");
            return End::refused(Code::Internal);
        }
    };
    let backend = match (seams.backend)() {
        Ok(backend) => backend,
        Err(code) => return End::refused(code),
    };
    let runner = match (seams.runner)(&backend) {
        Ok(runner) => runner,
        Err(code) => return End::refused(code),
    };
    #[cfg(feature = "net")]
    let net = {
        use crate::net::status::Connectivity;
        let snapshot = seams.network.read();
        match snapshot.connectivity {
            Connectivity::None | Connectivity::Portal => return End::refused(Code::Offline),
            Connectivity::Unknown | Connectivity::Limited | Connectivity::Full => {}
        }
        seams.network.net(snapshot)
    };
    let Ok(cancel) = Cancel::new() else {
        return End::refused(Code::Internal);
    };
    let (wake, woken) = mpsc::channel::<Wake>();
    forward(inputs, wake.clone());

    // The refresh, then the plan, on a worker: the cap and the inputs are
    // watched here.
    {
        let backend = Arc::clone(&backend);
        let token = cancel.token().clone();
        let name = name.clone();
        let wake = wake.clone();
        let spawned = std::thread::Builder::new()
            .name("headless-plan".into())
            .spawn(move || {
                // Its outcome is the next plan's input only: a failed or
                // busy refresh leaves the copy as it was.
                #[cfg(feature = "net")]
                let _ = backend.check_once(Some(&net), &token, None);
                #[cfg(not(feature = "net"))]
                let _ = backend.check_once();
                let planned = backend.plan_install(std::slice::from_ref(&name), &token);
                let _ = wake.send(Wake::Planned(planned));
            });
        if spawned.is_err() {
            return End::refused(Code::Internal);
        }
    }
    let deadline = Instant::now() + seams.plan_cap;
    let planned = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            cancel.cancel();
            return End::refused(Code::Timeout);
        }
        match woken.recv_timeout(left) {
            Ok(Wake::Planned(planned)) => break planned,
            Ok(Wake::Input(Input::Bad)) => {
                cancel.cancel();
                return End::Refused(Code::Protocol, Some("bad_message"));
            }
            Ok(Wake::Input(_)) => {
                cancel.cancel();
                return End::Cancelled;
            }
            Ok(Wake::Ended(_)) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return End::refused(Code::Internal),
        }
    };
    let reviewed = match planned {
        Ok(plan) => plan,
        Err(why) => {
            eprintln!("hyprnux-store: the plan failed: {why}");
            return End::refused(Code::Failed);
        }
    };
    if reviewed.is_empty() {
        return End::nothing_to_do();
    }
    if let Err(reason) = rule::check_plan(allowed, &reviewed) {
        return End::rule(reason);
    }

    // The window's path from here: the journal, `confirm`, the runner.
    let Ok(id) = new_action_id() else {
        return End::refused(Code::Internal);
    };
    let entry = seams
        .journal
        .entry(&id, Lane::Root, &Intent::Install(vec![name.clone()]));
    if let Some(entry) = &entry {
        entry.started_by(&reviewed, Origin::Settings);
    }
    let recorder = Arc::new(Rule {
        allowed,
        entry: entry.clone(),
        refused: Mutex::new(None),
    });
    let crossed = Arc::new(AtomicBool::new(false));
    let sink = sink(Arc::clone(stream), Arc::clone(&crossed));
    let context = JobContext::new(
        sink,
        cancel.clone(),
        Some(Arc::clone(&recorder) as Arc<dyn Recorder>),
    );
    let result = match confirm(reviewed, backend.as_ref()) {
        Ok(confirmed) => {
            let wake = wake.clone();
            let spawned = std::thread::Builder::new()
                .name("headless-run".into())
                .spawn(move || {
                    let ended = execute(confirmed, runner.as_ref(), &context);
                    let _ = wake.send(Wake::Ended(ended));
                });
            match spawned {
                Ok(_) => wait_for_the_end(&woken, &cancel, &crossed),
                Err(why) => Err((StoreError::Thread(why), false)),
            }
        }
        Err(why) => Err((why, false)),
    };
    let (result, violation) = match result {
        Ok(steps) => (Ok(steps), false),
        Err((why, bad)) => (Err(why), bad),
    };
    let ended = result.map(|steps| Ended {
        problems: steps.iter().any(|step| step.problems.is_some()),
        steps,
    });
    if let Some(entry) = &entry {
        entry.ended(&ended, cancel.is_cancelled());
    }
    let refused = *recorder
        .refused
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    match ended {
        Ok(ended) => done(ended),
        Err(_) if refused.is_some() => End::rule(refused.expect("checked")),
        Err(why) => failed(why, violation),
    }
}

/// Waits for the executed plan, cancelling it on an input until the
/// crossing; the result, and whether a bad line was read.
fn wait_for_the_end(
    woken: &Receiver<Wake>,
    cancel: &Cancel,
    crossed: &AtomicBool,
) -> Result<Vec<StepEnd>, (StoreError, bool)> {
    let mut violation = false;
    loop {
        match woken.recv() {
            Ok(Wake::Ended(ended)) => return ended.map_err(|why| (why, violation)),
            Ok(Wake::Input(input)) => {
                // Past `cancellable:false` nothing stops the run.
                if !crossed.load(Ordering::SeqCst) {
                    violation |= input == Input::Bad;
                    cancel.cancel();
                }
            }
            Ok(Wake::Planned(_)) => {}
            Err(_) => return Err((StoreError::JobLost, violation)),
        }
    }
}

/// The terminal line of a run that failed.
fn failed(why: StoreError, violation: bool) -> End {
    match why {
        StoreError::Cancelled if violation => End::Refused(Code::Protocol, Some("bad_message")),
        StoreError::Cancelled => End::Cancelled,
        StoreError::PasswordDismissed => End::refused(Code::PasswordDismissed),
        StoreError::StalePlan | StoreError::PlanChanged(_) => End::refused(Code::Changed),
        // Never adopted: the reason is what the rule sees in it.
        StoreError::HelperPlanDiffers(outcome) => End::rule(rule::differs(&outcome)),
        StoreError::Helper(failure) => End::refused(failure_code(failure)),
        StoreError::Backend(why) => {
            eprintln!("hyprnux-store: the run failed: {why}");
            End::refused(Code::Failed)
        }
        other => {
            eprintln!("hyprnux-store: the run failed: {other}");
            End::refused(Code::Internal)
        }
    }
}

/// The `result` of a run that ended.
fn done(ended: Ended) -> End {
    let mut changed = Vec::new();
    let mut pacnew = Vec::new();
    let mut hook_failures = Vec::new();
    let mut store_updated = false;
    for step in ended.steps {
        changed.extend(step.changed);
        store_updated |= step.store_updated;
        match step.problems {
            Some(problems) => {
                pacnew.extend(problems.pacnew);
                hook_failures.extend(problems.hook_failures);
            }
            None => pacnew.extend(step.pacnew),
        }
    }
    End::Done {
        problems: ended.problems,
        changed,
        pacnew,
        hook_failures,
        store_updated,
    }
}

/// Passes each input on to `wake`, until either side closes.
fn forward(inputs: Receiver<Input>, wake: Sender<Wake>) {
    let _ = std::thread::Builder::new()
        .name("headless-inputs".into())
        .spawn(move || {
            while let Ok(input) = inputs.recv() {
                if wake.send(Wake::Input(input)).is_err() {
                    return;
                }
            }
        });
}

/// The reports that become lines (§5); every other one is left out.
fn sink(stream: Arc<Stream>, crossed: Arc<AtomicBool>) -> Arc<dyn Fn(Progress) + Send + Sync> {
    let last_phase: Mutex<Option<Phase>> = Mutex::new(None);
    let hash: Mutex<Option<String>> = Mutex::new(None);
    Arc::new(move |report| match report {
        Progress::WaitingForLock => stream.line(&Line::WaitingForLock),
        Progress::Password(PasswordStep::Asked) => {
            stream.line(&Line::Password(PasswordStep::Asked));
        }
        Progress::Password(PasswordStep::Given) => {
            stream.line(&Line::Password(PasswordStep::Given));
            stream.line(&Line::Cancellable(true));
        }
        Progress::Accepted(id) => stream.line(&Line::Accepted(&id)),
        Progress::Helper(HelperReport::Phase(phase)) => {
            let mut last = last_phase.lock().unwrap_or_else(PoisonError::into_inner);
            if *last != Some(phase) {
                *last = Some(phase);
                stream.line(&Line::Phase(phase));
            }
        }
        Progress::Helper(HelperReport::Outcome { outcome, hash: of }) => {
            *hash.lock().unwrap_or_else(PoisonError::into_inner) = Some(of);
            stream.line(&Line::Outcome(&outcome));
        }
        Progress::Cancellable(false) => {
            crossed.store(true, Ordering::SeqCst);
            stream.line(&Line::Cancellable(false));
        }
        Progress::Helper(HelperReport::Confirmed) => {
            if let Some(of) = hash
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_deref()
            {
                stream.line(&Line::Confirm(of));
            }
        }
        _ => {}
    })
}

/// The run's recorder: the rule on the helper's outcome, before `confirm`,
/// then the journal's entry.
struct Rule {
    allowed: &'static Allowed,
    entry: Option<Arc<Entry>>,
    refused: Mutex<Option<Reason>>,
}

impl Recorder for Rule {
    fn record(&self, report: &Progress) -> Result<(), StoreError> {
        if let Progress::Helper(HelperReport::Outcome { outcome, .. }) = report {
            if let Err(reason) = rule::check_outcome(self.allowed, outcome) {
                *self.refused.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason);
                return Err(StoreError::Refused(format!(
                    "the headless rule refused the outcome: {}",
                    reason.word()
                )));
            }
        }
        match &self.entry {
            Some(entry) => entry.record(report),
            None => Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------
// --plan

/// `--plan`'s one object.
#[derive(Serialize)]
struct PlanLine {
    version: u32,
    #[serde(flatten)]
    state: PlanState,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum PlanState {
    Ready {
        #[serde(rename = "downloadBytes")]
        download_bytes: Option<u64>,
        packages: usize,
        upgrades: usize,
    },
    Installed,
    Refused {
        cause: &'static str,
        reason: &'static str,
    },
    Failed {
        cause: &'static str,
    },
}

impl PlanState {
    fn exit(&self) -> u8 {
        match self {
            Self::Ready { .. } | Self::Installed => 0,
            Self::Refused { cause, .. } if *cause == Code::Request.word() => Code::Request.exit(),
            Self::Refused { .. } => Code::Rule.exit(),
            Self::Failed { .. } => Code::Internal.exit(),
        }
    }
}

/// Runs `--plan <name>`: the object, newline included, and the exit
/// status. No refresh and no network: the copy as it is.
pub fn plan(name: &PackageName, seams: PlanSeams) -> (String, u8) {
    plan_line(plan_state(name, seams))
}

/// `--plan`'s answer to a root run, which it refuses: `failed`.
pub fn refused_as_root() -> (String, u8) {
    plan_line(PlanState::Failed { cause: "plan" })
}

fn plan_line(state: PlanState) -> (String, u8) {
    let exit = state.exit();
    let line = serde_json::to_string(&PlanLine { version: 1, state })
        .expect("a plan line always serializes");
    (format!("{line}\n"), exit)
}

fn plan_state(name: &PackageName, seams: PlanSeams) -> PlanState {
    let Some(allowed) = find(seams.list, name) else {
        return PlanState::Refused {
            cause: Code::Request.word(),
            reason: "not_allowed",
        };
    };
    let Ok(backend) = (seams.backend)() else {
        return PlanState::Failed { cause: "plan" };
    };
    let token = CancelToken::new();
    let (send, receive) = mpsc::channel();
    {
        let token = token.clone();
        let name = name.clone();
        let spawned = std::thread::Builder::new()
            .name("headless-plan".into())
            .spawn(move || {
                let _ = send.send(backend.plan_install(std::slice::from_ref(&name), &token));
            });
        if spawned.is_err() {
            return PlanState::Failed { cause: "plan" };
        }
    }
    let deadline = Instant::now() + seams.plan_cap;
    let left = deadline.saturating_duration_since(Instant::now());
    let planned = if left.is_zero() {
        None
    } else {
        receive.recv_timeout(left).ok()
    };
    let Some(planned) = planned else {
        token.cancel();
        return PlanState::Failed { cause: "timeout" };
    };
    let reviewed = match planned {
        Ok(plan) => plan,
        Err(why) => {
            eprintln!("hyprnux-store: the plan failed: {why}");
            return PlanState::Failed { cause: "plan" };
        }
    };
    if reviewed.is_empty() {
        return PlanState::Installed;
    }
    if let Err(reason) = rule::check_plan(allowed, &reviewed) {
        return PlanState::Refused {
            cause: Code::Rule.word(),
            reason: reason.word(),
        };
    }
    PlanState::Ready {
        download_bytes: reviewed.download_bytes(),
        packages: reviewed.changes().len(),
        upgrades: reviewed
            .changes()
            .iter()
            .filter(|change| matches!(change.action, ChangeAction::Upgrade { .. }))
            .count(),
    }
}
