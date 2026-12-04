//! The system's runner: `systemd-run --scope` and nspawn through
//! [`Exec::start_container`], in the order [`super`] gives.
//!
//! - **The plan** is written by root in the run folder's `stage/` (0755),
//!   `<step>.json` 0644 with `O_EXCL | O_NOFOLLOW`, only once the stage's own
//!   parser takes it back: a plan the stage would refuse is a bug here.
//! - **The container** starts from its [`ContainerArgv`] only. Its console
//!   is relayed line by line, cut and bounded by [`RunningMutation`]; one
//!   `poll` watches it, the signals and the app.
//! - **A stop** (a cancel, a relay the app no longer reads, a deadline) is
//!   `SIGTERM` through the pidfd, `SIGKILL` 10 s later, and at most 10 s
//!   more to see it end.
//! - **The scope** is stopped once nspawn is reaped, whatever the step's
//!   end (`systemctl stop`), then confirmed gone (`systemctl is-active`):
//!   nothing of a step outlives it, and a scope still there is `Internal`,
//!   over any other end.
//! - **The deadline** is the step's `RuntimeMaxSec`, cut to what is left of
//!   the build's totals: 2 h of `Fetch`, 4 h of `Prep` and `Build` (B11).
//!   systemd enforces the same `RuntimeMaxSec` on the scope; a failure at
//!   or past it is a timeout too.
//! - **The export** is collected only after the stage program's `0`, from
//!   the step's tree, owned by the range nspawn picked.

use std::ffi::OsStr;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::fs::{AtFlags, Mode, OFlags};
use rustix::io::Errno;

use super::{Containers, Export, StepIo, StepRun};
use crate::helper::aur::build::container::ContainerArgv;
use crate::helper::aur::build::export::{self, Collected, Expect};
use crate::helper::aur::build::folders::Folders;
use crate::helper::aur::build::paths;
use crate::helper::aur::build::step::Step;
use crate::helper::aur::build::Stop;
use crate::helper::aur::protocol::{AurDetail, AurReason, AurRefusal, AurRefusalCode, BuildStep};
use crate::helper::aur::stage::plan::StagePlan;
use crate::helper::aur::stage::StageExit;
use crate::helper::protocol::{LineStream, RelayedLine};
use crate::helper::root::{check_dir, open_dir_at, DirRefused};
use crate::helper::run_dir::RunDir;
use crate::process::{Exec, ExitKind, MutationEvent, Relayed, RunningMutation, Stream};

/// The run folder's folder of plans.
pub const STAGE_DIR: &str = "stage";

/// Said once when a step's output reached the relay's total.
pub const RELAY_STOPPED_TEXT: &str = "[the rest of the build's output is not shown]";

/// The runner's clock.
#[derive(Debug, Clone, Copy)]
struct Timing {
    /// Each step's `RuntimeMaxSec`.
    step_max: fn(Step) -> Duration,
    /// All the build's `Fetch` steps.
    fetch_total: Duration,
    /// All the build's `Prep` and `Build` steps (B11).
    build_total: Duration,
    /// From `SIGTERM` to `SIGKILL`, and from `SIGKILL` to giving up the
    /// wait.
    grace: Duration,
}

const TIMING: Timing = Timing {
    step_max: Step::runtime_max,
    fetch_total: Duration::from_secs(2 * 3600),
    build_total: Duration::from_secs(4 * 3600),
    grace: Duration::from_secs(10),
};

/// What the build's steps took so far, against its totals.
#[derive(Debug, Default, Clone, Copy)]
struct Spent {
    fetch: Duration,
    build: Duration,
}

/// The runner of one build.
pub struct SystemContainers<'a> {
    exec: &'a Exec,
    timing: Timing,
    spent: Spent,
}

impl<'a> SystemContainers<'a> {
    /// The machine's limits are already in each step's argv: the runner
    /// needs none of them.
    pub fn new(exec: &'a Exec) -> Self {
        Self {
            exec,
            timing: TIMING,
            spent: Spent::default(),
        }
    }

    /// The step's deadline from now, or a timeout when the build's total
    /// for it is spent.
    fn allowed(&self, step: Step) -> Result<Duration, Stop> {
        let max = (self.timing.step_max)(step);
        let left = match step {
            Step::Fetch(_) => self.timing.fetch_total.saturating_sub(self.spent.fetch),
            Step::Prep(_) | Step::Build(_) => {
                self.timing.build_total.saturating_sub(self.spent.build)
            }
            Step::Init | Step::Evaluate(_) => return Ok(max),
        };
        if left.is_zero() {
            return Err(timeout(step));
        }
        Ok(max.min(left))
    }

    fn spend(&mut self, step: Step, took: Duration) {
        match step {
            Step::Fetch(_) => self.spent.fetch += took,
            Step::Prep(_) | Step::Build(_) => self.spent.build += took,
            Step::Init | Step::Evaluate(_) => {}
        }
    }

    /// Starts the container and reads it to its end: its exit, or the stop
    /// that ended it (stopped then).
    fn watch(
        &self,
        io: &mut dyn StepIo,
        argv: &ContainerArgv,
        deadline: Instant,
    ) -> Result<ExitKind, Stop> {
        let step = argv.step();
        let mut running = self
            .exec
            .start_container(argv)
            .map_err(|why| Stop::Internal(format!("starting {}: {why}", step.name())))?;
        let ended = self.read(io, &mut running, step, deadline);
        // nspawn reaped, then whatever is left in its scope stopped: no
        // step leaves anything running, whatever its end.
        drop(running);
        self.stop_scope(argv)?;
        ended
    }

    /// Reads the container to its end, or stops it.
    fn read(
        &self,
        io: &mut dyn StepIo,
        running: &mut RunningMutation,
        step: Step,
        deadline: Instant,
    ) -> Result<ExitKind, Stop> {
        loop {
            let event = {
                let watched = io.watched();
                running.next(&watched, Some(deadline))
            };
            let stopped = match event {
                Err(why) => Err(Stop::Internal(format!("reading {}: {why}", step.name()))),
                Ok(MutationEvent::Output { relayed, .. }) => relay(io, relayed),
                Ok(MutationEvent::Ready(_)) => io.cancelled(),
                Ok(MutationEvent::Deadline) => Err(timeout(step)),
                Ok(MutationEvent::Finished { status, relayed }) => {
                    return relay(io, relayed).map(|()| status);
                }
            };
            if let Err(stop) = stopped {
                self.stop(running);
                return Err(stop);
            }
        }
    }

    /// Stops the step's scope, then makes sure it is gone: a scope still
    /// there is a bug, whatever the step's own end.
    fn stop_scope(&self, argv: &ContainerArgv) -> Result<(), Stop> {
        let unit = paths::scope(argv.id(), argv.step());
        let failed = |why: String| Stop::Internal(format!("{unit}: {why}"));
        self.exec
            .stop_scope(argv)
            .map_err(|why| failed(format!("systemctl stop: {why}")))?;
        let state = self
            .exec
            .scope_state(argv)
            .map_err(|why| failed(format!("systemctl is-active: {why}")))?;
        match state.stdout.trim_ascii() {
            b"inactive" | b"failed" => Ok(()),
            b"active" | b"activating" | b"deactivating" | b"reloading" | b"refreshing" => {
                Err(failed(format!(
                    "still {}",
                    String::from_utf8_lossy(state.stdout.trim_ascii())
                )))
            }
            _ => Err(failed("an unknown state".into())),
        }
    }

    /// `SIGTERM`, then `SIGKILL` when it is still there after the grace.
    /// Its output is read and dropped meanwhile.
    fn stop(&self, running: &mut RunningMutation) {
        let _ = running.terminate();
        if self.ended(running) {
            return;
        }
        let _ = running.kill();
        self.ended(running);
    }

    /// Whether the container ends within the grace.
    fn ended(&self, running: &mut RunningMutation) -> bool {
        let until = Instant::now() + self.timing.grace;
        loop {
            match running.next(&[], Some(until)) {
                Ok(MutationEvent::Finished { .. }) => return true,
                Ok(MutationEvent::Deadline) | Err(_) => return false,
                Ok(_) => {}
            }
        }
    }
}

impl Containers for SystemContainers<'_> {
    fn run(
        &mut self,
        folders: &Folders,
        io: &mut dyn StepIo,
        run: StepRun<'_>,
    ) -> Result<Option<Collected>, Stop> {
        let StepRun { argv, plan, export } = run;
        let step = argv.step();
        if !fits(step, &plan, &export) {
            return Err(Stop::Internal(format!(
                "{}: the plan or the export of another step",
                step.name()
            )));
        }
        if argv.id().transaction() != folders.run().id() {
            return Err(Stop::Internal(format!(
                "{}: another build's argv",
                step.name()
            )));
        }
        let allowed = self.allowed(step)?;
        write_plan(folders.run(), step, &plan)?;
        let started = Instant::now();
        let ended = self.watch(io, &argv, started + allowed);
        let took = started.elapsed();
        self.spend(step, took);
        exited(step, ended?, took >= allowed)?;
        collected(folders, step, export).map_err(|stop| with_step(stop, step))
    }
}

/// Whether `plan` and `export` are `step`'s kinds.
fn fits(step: Step, plan: &StagePlan, export: &Export<'_>) -> bool {
    matches!(
        (step, plan, export),
        (Step::Init, StagePlan::Init, Export::Nothing)
            | (Step::Prep(_), StagePlan::Prep(_), Export::Nothing)
            | (Step::Fetch(_), StagePlan::Fetch(_), Export::Fetch { .. })
            | (Step::Evaluate(_), StagePlan::Evaluate(_), Export::Evaluate)
            | (Step::Build(_), StagePlan::Build(_), Export::Build { .. })
    )
}

/// The protocol's name of a step.
fn build_step(step: Step) -> BuildStep {
    match step {
        Step::Init => BuildStep::Init,
        Step::Prep(_) => BuildStep::Prep,
        Step::Fetch(_) => BuildStep::Fetch,
        Step::Evaluate(_) => BuildStep::Evaluate,
        Step::Build(_) => BuildStep::Build,
    }
}

fn node(step: Step) -> Option<u32> {
    match step {
        Step::Init => None,
        Step::Prep(n) | Step::Fetch(n) | Step::Evaluate(n) | Step::Build(n) => {
            u32::try_from(n.get()).ok()
        }
    }
}

/// A refusal of `step`.
fn refused(code: AurRefusalCode, reason: Option<AurReason>, step: Step) -> Stop {
    Stop::Refused(Box::new(AurRefusal {
        code,
        detail: AurDetail {
            reason,
            step: Some(build_step(step)),
            node: node(step),
            ..AurDetail::default()
        },
    }))
}

fn timeout(step: Step) -> Stop {
    refused(AurRefusalCode::Timeout, None, step)
}

/// `stop` with `step` and its node said, when it does not say them.
fn with_step(stop: Stop, step: Step) -> Stop {
    match stop {
        Stop::Refused(mut refusal) => {
            refusal.detail.step.get_or_insert(build_step(step));
            if let Some(node) = node(step) {
                refusal.detail.node.get_or_insert(node);
            }
            Stop::Refused(refusal)
        }
        stop => stop,
    }
}

/// The stage program's exits that say why.
const STAGE_EXITS: [StageExit; 15] = [
    StageExit::Done,
    StageExit::Setup,
    StageExit::UserNamespace,
    StageExit::Network,
    StageExit::RecipeChanged,
    StageExit::GitPin,
    StageExit::MissingSource,
    StageExit::FetchFailed,
    StageExit::GitFetchFailed,
    StageExit::TooLarge,
    StageExit::StepFailed,
    StageExit::Export,
    StageExit::Processes,
    StageExit::Internal,
    StageExit::SourceChanged,
];

/// The container's end as a [`Stop`]: the stage program's `0` is the only
/// success; `out_of_time`, any failure is a timeout (systemd's
/// `RuntimeMaxSec` was first); its own refusals keep their reason; any
/// other end, a signal included, is `step_failed`.
fn exited(step: Step, status: ExitKind, out_of_time: bool) -> Result<(), Stop> {
    if status.is_success() {
        return Ok(());
    }
    if out_of_time {
        return Err(timeout(step));
    }
    let said = match status {
        ExitKind::Code(code) => STAGE_EXITS.into_iter().find(|exit| *exit as i32 == code),
        ExitKind::Signal(_) => None,
    };
    let (code, reason) = match said {
        Some(StageExit::Network) => (AurRefusalCode::BuildCheck, AurReason::NetworkCut),
        Some(StageExit::RecipeChanged) => (AurRefusalCode::BuildCheck, AurReason::RecipeChanged),
        Some(StageExit::GitPin) => (AurRefusalCode::BuildFailed, AurReason::GitPinMismatch),
        Some(StageExit::FetchFailed) => (AurRefusalCode::BuildFailed, AurReason::FetchFailed),
        Some(StageExit::GitFetchFailed) => (AurRefusalCode::BuildFailed, AurReason::GitFetchFailed),
        Some(StageExit::TooLarge) if matches!(step, Step::Fetch(_)) => {
            (AurRefusalCode::BuildFailed, AurReason::SourceTooLarge)
        }
        Some(StageExit::TooLarge | StageExit::Export) => {
            (AurRefusalCode::BuildFailed, AurReason::Export)
        }
        Some(StageExit::SourceChanged) => (AurRefusalCode::BuildFailed, AurReason::SourceChecksum),
        _ => (AurRefusalCode::BuildFailed, AurReason::StepFailed),
    };
    Err(refused(code, Some(reason), step))
}

/// Relays `lines` as `line`s, each on its stream.
fn relay(io: &mut dyn StepIo, lines: Vec<Relayed>) -> Result<(), Stop> {
    for line in lines {
        io.relay(match line {
            Relayed::Line { stream, text, .. } => RelayedLine {
                stream: match stream {
                    Stream::Stdout => LineStream::Stdout,
                    Stream::Stderr => LineStream::Stderr,
                },
                text,
            },
            Relayed::Stopped => RelayedLine {
                stream: LineStream::Stderr,
                text: RELAY_STOPPED_TEXT.to_string(),
            },
        })?;
    }
    Ok(())
}

fn internal(here: &Path, why: impl std::fmt::Display) -> Stop {
    Stop::Internal(format!("{}: {why}", here.display()))
}

/// Writes `plan` at `stage/<step>.json` in the run folder, made 0755
/// (or reused) as the run folder's owner.
fn write_plan(run: &RunDir, step: Step, plan: &StagePlan) -> Result<(), Stop> {
    let bytes = serde_json::to_vec(plan).map_err(|why| Stop::Internal(why.to_string()))?;
    if StagePlan::parse(&bytes).as_ref() != Ok(plan) {
        return Err(Stop::Internal(format!(
            "{}: a plan the stage refuses",
            step.name()
        )));
    }
    let owner = rustix::fs::fstat(run.dir())
        .map_err(|errno| internal(run.path(), errno))?
        .st_uid;
    let here = run.path().join(STAGE_DIR);
    match rustix::fs::mkdirat(run.dir(), STAGE_DIR, Mode::from_raw_mode(0o755)) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(errno) => return Err(internal(&here, errno)),
    }
    let stage =
        open_dir_at(run.dir(), OsStr::new(STAGE_DIR), &here).map_err(|why| internal(&here, why))?;
    rustix::fs::fchmod(&stage, Mode::from_raw_mode(0o755))
        .map_err(|errno| internal(&here, errno))?;
    check_dir(&stage, &here, owner).map_err(|why| internal(&here, why))?;
    let name = format!("{}.json", step.name());
    let here = here.join(&name);
    let file: OwnedFd = rustix::fs::openat(
        &stage,
        name.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o644),
    )
    .map_err(|errno| internal(&here, errno))?;
    rustix::fs::fchmod(&file, Mode::from_raw_mode(0o644))
        .map_err(|errno| internal(&here, errno))?;
    std::fs::File::from(file)
        .write_all(&bytes)
        .map_err(|why| internal(&here, why))
}

/// The export after a `0`: none for `Init` (no tree) and `Prep` (whose
/// tree must have no export), else [`export::collect`] from the step's
/// tree as its range.
fn collected(folders: &Folders, step: Step, export: Export<'_>) -> Result<Option<Collected>, Stop> {
    let export_refused = || Stop::refused(AurRefusalCode::BuildFailed, Some(AurReason::Export));
    let Some(name) = step.tree_name() else {
        return Ok(None);
    };
    let here = folders.trees().path().join(&name);
    let tree =
        open_dir_at(folders.trees().dir(), OsStr::new(&name), &here).map_err(|why| match why {
            DirRefused::Missing(_) | DirRefused::Symlink(_) | DirRefused::NotADirectory(_) => {
                export_refused()
            }
            why => internal(&here, why),
        })?;
    let collect = |expect, dest: BorrowedFd<'_>, budget: &mut u64| {
        let owner = export::container_range(tree.as_fd())?;
        export::collect(tree.as_fd(), owner, expect, dest, budget).map(Some)
    };
    match export {
        Export::Nothing => no_export(tree.as_fd(), &here).map(|()| None),
        Export::Fetch {
            sources,
            dest,
            budget,
        } => collect(Expect::Fetch(sources), dest, budget),
        // Nothing is copied: the `.SRCINFO` comes back as bytes.
        Export::Evaluate => collect(Expect::Evaluate, tree.as_fd(), &mut 0),
        Export::Build { dest, budget } => collect(Expect::Build, dest, budget),
    }
}

/// A `Prep` tree exports nothing: no `hyprnux/export` of any kind.
fn no_export(tree: BorrowedFd<'_>, here: &Path) -> Result<(), Stop> {
    let export_refused = || Stop::refused(AurRefusalCode::BuildFailed, Some(AurReason::Export));
    let (parent, name) = export::EXPORT
        .split_once('/')
        .expect("the export is one folder down");
    let parent = match rustix::fs::openat(
        tree,
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(parent) => parent,
        Err(Errno::NOENT) => return Ok(()),
        Err(Errno::LOOP | Errno::NOTDIR) => return Err(export_refused()),
        Err(errno) => return Err(internal(here, errno)),
    };
    match rustix::fs::statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => Ok(()),
        Ok(_) => Err(export_refused()),
        Err(errno) => Err(internal(here, errno)),
    }
}

#[cfg(test)]
mod tests;
