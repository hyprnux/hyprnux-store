//! The commit runner, `hyprnux-store-commit` (`docs/privileged-helper.md`
//! section 7, step 7, and section 10): what runs inside the transient unit.
//! Not a pkexec target and no polkit action; it takes only the
//! transaction's id ([`env::check_runner`]).
//!
//! It re-opens `<id>/` by the run folder's descriptor chain
//! ([`RunBase::reopen_run`], which holds the run lock and refuses a run that
//! already has a result), takes `<id>/plan` once and checks every part of it
//! again itself:
//!
//! - **A commit** ([`CommitPlan`]): the `outcome` line must seal back to
//!   the same bytes for the same id, and its `commit_argv` must be what the
//!   typed builders give for its verb and targets. Then, in this order:
//!   `db.lck` (an exclusive create; there already: `locked`), the local
//!   database's fingerprint under it (`changed`), the download step's sync
//!   databases installed into `/var/lib/pacman/sync` (all checked before
//!   any is copied: a regular file of the owner, no group or other write,
//!   at most [`SYNC_DB_MAX`]; each one's signature with it, a stale one
//!   removed), the lock released and the commit run under
//!   the commit guard and the inactivity watchdog. The local database read
//!   again says what changed; [`settle`] turns all of it into the result
//!   file (`<id>.json`).
//! - **A keyring install** ([`KeyringPlanFile`]): the keyring planned again
//!   from what the runner reads itself ([`keyring::replan`]), its offer
//!   sealed byte for byte to the consented line, the file checked again,
//!   then `-U` under the guard. How it ended goes to `<id>/keyring.json`
//!   ([`KeyringEnd`]); after the guard's `y`, a run that did not end
//!   cleanly is settled by the local database read again
//!   ([`settle_install`]). No result file: the helper answers `refused`.
//! - **A keyring repair** ([`KeyringRepairPlanFile`](super::unit::KeyringRepairPlanFile)):
//!   `db.lck` taken, the repair planned again from what the runner reads
//!   itself, its offer sealed byte for byte to the consented line, then
//!   the populate and the check, `db.lck` let go
//!   ([`keyring_repair::run_repair`]). How it ended goes to
//!   `<id>/keyring.json`; no result file.
//!
//! **Output.** pacman's two streams go, as read, to the runner's own stdout
//! and stderr: the unit's two files, which the helper relays.
//!
//! **The watchdog** is the `poll` deadline itself: while the guard sees an
//! unfinished stderr line it did not answer, the deadline is the last byte
//! plus [`WATCHDOG`]; every byte moves it, and nothing wakes the runner
//! otherwise. When it passes, stdin is closed unanswered (end of file
//! answers no) and the run is refused. Once the guard closed stdin there is
//! no deadline.
//!
//! **Signals.** `SIGHUP`, `SIGTERM` and `SIGINT` are blocked and never
//! watched: past the point of no return nothing stops the run.
//!
//! **Internal failures.** Once the databases are installed or pacman
//! started, an internal failure writes `incomplete` itself, with what the
//! local database shows changed. Before that, or when even the result file
//! cannot be written, it writes nothing and the helper answers
//! `incomplete` the same way.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::{Duration, Instant};

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;

use super::aur::outcome::HashedAurOutcome;
use super::aur::protocol::{
    AurHelperMessage, AurOutcome, AurPlanLine, LOCAL_PACKAGE_FILE, LOCAL_VERB,
};
use super::download::keep;
use super::exit::Exit;
use super::follow::HOOKS_START;
use super::keyring::{settle_install, HashedKeyringOffer};
use super::keyring_repair;
use super::local::{LocalDb, LOCAL_DB};
use super::outcome::HashedOutcome;
use super::protected::ProtectedList;
use super::protocol::{
    self, to_line, CommitResult, Detail, HelperMessage, Outcome, PacnewPath, Reason, Refusal,
    RefusalCode, RemoveMode, ResultStatus,
};
use super::root::HelperRoot;
use super::run_dir::{RunBase, RunDir};
use super::signals::Signals;
use super::transaction::{argv_strings, incomplete, plan_refusal, STORE_PACKAGE};
use super::unit::{CommitPlan, KeyringEnd, KeyringPlanFile, PlanFile, KEYRING_END_FILE, PLAN_FILE};
use super::{env, seams, Family};
use crate::backend::pacman::argv::{Argv, BuiltInstall, RootRemove, RootSync, RootTarget, Stage};
use crate::backend::pacman::conf::read_repo_order;
use crate::backend::pacman::keyring::{self, MissingKey};
use crate::backend::pacman::questions::{
    commit_outcome, parse_commit, CommitGuard, CommitOutcome, Exit as RunExit, GuardPlan,
    GuardRefusal, GuardVerdict, Refusal as PlanRefusal, ShownText, MAX_LINE_BYTES,
};
use crate::backend::pacman::syncdb::{DbReadError, DbReadKind, LocalIndex};
use crate::hex::hex;
use crate::ident::{PackageName, TransactionId};
use crate::process::{Exec, ExitKind, Mutation, MutationEvent, MutationStdin, Stream};

/// The runner's installed name: [`super::unit::RUNNER`]'s file name.
pub const PROGRAM: &str = "hyprnux-store-commit";

/// How long an unfinished, unanswered stderr line may go without a new
/// byte before stdin is closed (design, section 7, "Inactivity watchdog").
pub const WATCHDOG: Duration = Duration::from_secs(120);

/// The most bytes `<id>/plan` holds: an `outcome` line, at most.
const PLAN_MAX: u64 = 16 * 1024 * 1024;

/// The largest sync database the runner installs, and the largest
/// database signature.
pub const SYNC_DB_MAX: u64 = 256 * 1024 * 1024;
pub const SYNC_SIG_MAX: u64 = 64 * 1024;

/// pacman's folder, its lock and its sync databases, as the system names
/// them.
pub const PACMAN_DIR: &str = "/var/lib/pacman";
pub const LOCK_FILE: &str = "db.lck";
pub const SYNC_DIR: &str = "/var/lib/pacman/sync";

/// The mode of an installed sync database and of its signature.
const SYNC_DB_MODE: u32 = 0o644;

/// The most `.pacnew` paths and failed hooks a result carries.
const PACNEW_MAX: usize = 1024;
const HOOK_FAILURES_MAX: usize = 256;

/// The runner's `main`.
// The runner binary's alone: the tests run `run` and `env::check_runner`.
#[cfg_attr(test, allow(dead_code))]
pub fn main() -> ! {
    // First: every file and folder made from here, pacman's included, gets
    // at most 0644/0755 whatever umask the unit was started with.
    rustix::process::umask(Mode::from_raw_mode(0o022));
    // Blocked and never watched: no signal stops a commit. Before any
    // thread, as the helper does.
    let _signals = match Signals::block() {
        Ok(signals) => signals,
        Err(why) => {
            eprintln!("{PROGRAM}: blocking the signals: {why}");
            Exit::Internal.exit()
        }
    };
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let euid = rustix::process::geteuid().as_raw();
    let id = match env::check_runner(&args, euid, &env::ProcessEnv) {
        Ok(id) => id,
        Err(why) => {
            eprintln!("{PROGRAM}: {why}");
            why.exit().exit()
        }
    };
    let seams = match seams(euid) {
        Ok(seams) => seams,
        Err(exit) => exit.exit(),
    };
    let tuning = match Tuning::read() {
        Ok(tuning) => tuning,
        Err(why) => {
            eprintln!("{PROGRAM}: {why}");
            Exit::Internal.exit()
        }
    };
    run(&seams.root, &seams.exec, &id, tuning).exit()
}

/// What a run may be given besides its plan: the watchdog's delay and, in
/// a debug build only, an internal failure injected right after pacman
/// started.
#[derive(Debug, Clone, Copy)]
pub struct Tuning {
    pub watchdog: Duration,
    #[cfg(debug_assertions)]
    pub fail_after_start: bool,
}

impl Tuning {
    /// What a release build always runs with.
    pub const SHIPPED: Self = Self {
        watchdog: WATCHDOG,
        #[cfg(debug_assertions)]
        fail_after_start: false,
    };

    /// [`Self::SHIPPED`]; a debug build takes `FAKE_COMMIT_WATCHDOG_MS`
    /// and `FAKE_COMMIT_FAIL` (only `after-start`; any other value refuses
    /// the run) from `tests/fixtures/fake-systemd-inhibit`.
    #[cfg_attr(test, allow(dead_code))]
    fn read() -> Result<Self, String> {
        #[allow(unused_mut)]
        let mut tuning = Self::SHIPPED;
        #[cfg(debug_assertions)]
        {
            if let Some(ms) = std::env::var("FAKE_COMMIT_WATCHDOG_MS")
                .ok()
                .and_then(|text| text.parse::<u64>().ok())
            {
                tuning.watchdog = Duration::from_millis(ms);
            }
            match std::env::var_os("FAKE_COMMIT_FAIL") {
                None => {}
                Some(value) if value == "after-start" => tuning.fail_after_start = true,
                Some(value) => {
                    return Err(format!("an injected failure it cannot make: {value:?}"))
                }
            }
        }
        Ok(tuning)
    }

    fn fails_after_start(self) -> bool {
        #[cfg(debug_assertions)]
        return self.fail_after_start;
        #[cfg(not(debug_assertions))]
        false
    }
}

/// Runs the plan of transaction `id`, as the module says. Gives the exit,
/// which says what the result file says.
pub fn run(root: &HelperRoot, exec: &Exec, id: &TransactionId, tuning: Tuning) -> Exit {
    let internal = |what: &str, why: &dyn std::fmt::Display| {
        eprintln!("{PROGRAM}: {what}: {why}");
        Exit::Internal
    };
    let base = match RunBase::reopen(root) {
        Ok(base) => base,
        Err(why) => return internal("the run folder", &why),
    };
    let run = match base.reopen_run(id) {
        Ok(run) => run,
        Err(why) => return internal("the run folder", &why),
    };
    let plan = match run.take_plan(PLAN_FILE, PLAN_MAX) {
        Ok(plan) => plan,
        Err(why) => return internal("the plan", &why),
    };
    match serde_json::from_slice::<PlanFile>(&plan) {
        Ok(PlanFile::Commit(plan)) => commit(root, exec, &run, &plan, Kind::Repo, tuning),
        Ok(PlanFile::Keyring(plan)) => install_keyring(root, exec, &run, &plan, tuning),
        Ok(PlanFile::BuiltInstall(plan)) => commit(root, exec, &run, &plan, Kind::Aur, tuning),
        Ok(PlanFile::KeyringRepair(plan)) => {
            keyring_repair::run_repair(root, exec, &run, &plan, tuning.watchdog)
        }
        Err(why) => internal("the plan", &why),
    }
}

/// How a commit ended for the result file: a `result`, a `refused` found
/// before pacman ran, or an internal failure before the point of no return
/// (no file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Result(CommitResult),
    Refused(Refusal),
    Internal(String),
}

/// Which entry point's `outcome` a commit plan holds: protocol 1's
/// `install`, `sysupgrade` or `remove`, or `aur.1`'s `install_aur`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Repo,
    Aur,
}

/// A commit's `outcome`, taken back and sealed again.
enum Confirmed {
    Repo(HashedOutcome),
    Aur(HashedAurOutcome),
}

impl Confirmed {
    /// The guard's plan, from the hashed line only.
    fn guard_plan(&self) -> GuardPlan {
        match self {
            Self::Repo(hashed) => GuardPlan::of(hashed),
            Self::Aur(hashed) => GuardPlan::of_aur(hashed),
        }
    }

    /// Whether the local database shows the plan done.
    fn is_shown_in(&self, after: &LocalDb) -> bool {
        match self {
            Self::Repo(hashed) => shows_plan(hashed.outcome(), after),
            Self::Aur(hashed) => hashed.outcome().plan.iter().all(|line| {
                let (name, version) = match line {
                    AurPlanLine::Repo(package) => (&package.name, package.version.as_str()),
                    AurPlanLine::Built(package) => (&package.name, package.version.as_str()),
                };
                after.version(name) == Some(version)
            }),
        }
    }
}

fn commit(
    root: &HelperRoot,
    exec: &Exec,
    run: &RunDir,
    plan: &CommitPlan,
    kind: Kind,
    tuning: Tuning,
) -> Exit {
    let (message, exit) = match commit_ended(root, exec, run, plan, kind, tuning) {
        Ended::Result(result) => {
            let exit = match result.status {
                ResultStatus::Done => Exit::Done,
                ResultStatus::DoneWithProblems => Exit::DoneWithProblems,
                ResultStatus::Incomplete => Exit::Incomplete,
            };
            (HelperMessage::Result(result), exit)
        }
        Ended::Refused(refusal) => {
            let exit = Exit::for_refusal(refusal.code);
            (HelperMessage::Refused(refusal), exit)
        }
        Ended::Internal(why) => {
            eprintln!("{PROGRAM}: {why}");
            return Exit::Internal;
        }
    };
    match run.write_result(&to_line(&message)) {
        Ok(()) => exit,
        Err(why) => {
            eprintln!("{PROGRAM}: the result file: {why}");
            Exit::Internal
        }
    }
}

/// The commit's checks, its run and what it came to.
fn commit_ended(
    root: &HelperRoot,
    exec: &Exec,
    run: &RunDir,
    plan: &CommitPlan,
    kind: Kind,
    tuning: Tuning,
) -> Ended {
    let id = run.id();
    let rebuilt =
        match kind {
            Kind::Repo => rebuild(plan, id)
                .map(|(hashed, stage, argv)| (Confirmed::Repo(hashed), stage, argv)),
            Kind::Aur => rebuild_aur(plan, id)
                .map(|(hashed, stage, argv)| (Confirmed::Aur(hashed), stage, argv)),
        };
    let (confirmed, stage, argv) = match rebuilt {
        Ok(rebuilt) => rebuilt,
        Err(why) => return Ended::Internal(why),
    };

    // The lock, the fingerprint under it, then the databases.
    let pacman_dir = match root.open_dir(Path::new(PACMAN_DIR)) {
        Ok(dir) => dir,
        Err(why) => return Ended::Internal(why.to_string()),
    };
    let lock = match DbLock::take(&pacman_dir) {
        Ok(lock) => lock,
        Err(ended) => return ended,
    };
    let before = match LocalDb::read(root) {
        Ok(local) => local,
        Err(why) => {
            eprintln!("{PROGRAM}: the local database: {why}");
            return refused(RefusalCode::UnsafeInstall, Some(Reason::LocalDatabase));
        }
    };
    if hex(&before.fingerprint()) != plan.local {
        return refused(RefusalCode::Changed, None);
    }
    // Past the point of no return (the databases installed, or pacman
    // started), an internal failure is `incomplete`, written here.
    let broken = |why: String| {
        eprintln!("{PROGRAM}: {why}");
        Ended::Result(incomplete(root, &before))
    };
    // `-Su` and the AUR's `-U` both resolve against the sync databases:
    // the download step's, installed under the lock.
    let past = matches!(stage, Stage::Commit | Stage::BuiltInstall);
    if past {
        let staged = match stage_sync_dbs(root, exec, run) {
            Ok(staged) => staged,
            Err(ended) => return ended,
        };
        if let Err(why) = staged.install() {
            return broken(why);
        }
    }
    let fail = |why: String| {
        if past {
            broken(why)
        } else {
            Ended::Internal(why)
        }
    };
    if let Err(why) = lock.release() {
        return fail(why);
    }

    // The commit, under the guard.
    let mutation = match Mutation::new(stage, argv, id, MutationStdin::Pipe) {
        Ok(mutation) => mutation,
        Err(why) => return fail(format!("{stage:?}: {why}")),
    };
    let mut guard = CommitGuard::new(confirmed.guard_plan());
    let mut aftermath = Aftermath::default();
    let ran = match run_guarded(exec, &mutation, &mut guard, &mut aftermath, tuning) {
        Ok(ran) => ran,
        Err(Broke::NotStarted(why)) => return fail(why),
        Err(Broke::Started(why)) => return broken(why),
    };
    let after = LocalDb::read(root);
    let changed = match &after {
        Ok(after) => before.changed_in(after),
        Err(why) => {
            eprintln!("{PROGRAM}: the local database after the commit: {why}");
            Vec::new()
        }
    };
    let shown = after
        .as_ref()
        .is_ok_and(|after| confirmed.is_shown_in(after));
    let report = commit_outcome(
        guard.verdict(),
        parse_commit(&ran.stdout, &ran.stderr, ran.exit),
    );
    let protected = ProtectedList::load(root).ok();
    match settle(report, changed, shown, aftermath, protected.as_ref()) {
        Ended::Internal(why) => broken(why),
        ended => ended,
    }
}

/// The `outcome` line taken back and the commit's argv rebuilt from it by
/// the typed builders: the line must seal to the same bytes for this
/// transaction, and its one `commit_argv` must be the rebuilt one.
fn rebuild(plan: &CommitPlan, id: &TransactionId) -> Result<(HashedOutcome, Stage, Argv), String> {
    let line = plan.outcome.as_bytes();
    let outcome: Outcome = match protocol::parse::<HelperMessage>(line) {
        Ok(HelperMessage::Outcome(outcome)) => outcome,
        _ => return Err("the plan's outcome is not an outcome line".to_string()),
    };
    let hashed = HashedOutcome::seal(outcome);
    if hashed.line() != line || hashed.outcome().id != *id {
        return Err("the plan's outcome is not this transaction's, as sealed".to_string());
    }
    let outcome = hashed.outcome();
    let (stage, argv) = match outcome.verb.as_str() {
        "remove" => {
            let names = outcome
                .targets
                .iter()
                .map(|name| name.parse::<PackageName>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|why| format!("a removal target: {why}"))?;
            // The mode is the one whose builder gives the sealed commit.
            let remove = [RemoveMode::WithOrphans, RemoveMode::TargetsOnly]
                .into_iter()
                .map(|mode| RootRemove::new(names.clone(), mode))
                .find(|remove| outcome.commit_argv == [argv_strings(&remove.commit_step(id))])
                .ok_or("the plan's commit is not the builders'")?;
            (remove.commit_stage(), remove.commit_step(id))
        }
        "install" | "sysupgrade" => {
            let targets = outcome
                .targets
                .iter()
                .map(|text| parse_target(text))
                .collect::<Option<Vec<_>>>()
                .ok_or("a target that is not a package")?;
            (Stage::Commit, RootSync::new(targets).commit_step(id))
        }
        _ => return Err("a verb that commits nothing".to_string()),
    };
    if outcome.commit_argv != [argv_strings(&argv)] {
        return Err("the plan's commit is not the builders'".to_string());
    }
    Ok((hashed, stage, argv))
}

/// The AUR install's `outcome` line taken back and its `-U` rebuilt from
/// it by the typed builder: the line must seal to the same bytes for this
/// transaction, its verb be `install_aur`, or `install_local` with root's
/// one copy as its file, and its one `commit_argv` be the `-U` of its own
/// files in `built/<id>/`.
fn rebuild_aur(
    plan: &CommitPlan,
    id: &TransactionId,
) -> Result<(HashedAurOutcome, Stage, Argv), String> {
    let line = plan.outcome.as_bytes();
    let outcome: AurOutcome = match protocol::parse::<AurHelperMessage>(line) {
        Ok(AurHelperMessage::Outcome(outcome)) => outcome,
        _ => return Err("the plan's outcome is not an AUR outcome line".to_string()),
    };
    let hashed = HashedAurOutcome::seal(outcome);
    if hashed.line() != line || hashed.outcome().id != *id {
        return Err("the plan's outcome is not this transaction's, as sealed".to_string());
    }
    let outcome = hashed.outcome();
    let local = outcome.verb == LOCAL_VERB;
    if local {
        let copy = [LOCAL_PACKAGE_FILE];
        if !outcome
            .files
            .as_slice()
            .iter()
            .map(|file| file.as_str())
            .eq(copy)
        {
            return Err("a local install of another file than root's copy".to_string());
        }
    } else if outcome.verb != Family::InstallAur.verb() {
        return Err("a verb that commits nothing".to_string());
    }
    let argv =
        BuiltInstall::new(outcome.files.as_slice().to_vec(), hashed.repo_lines()).install_step(id);
    if outcome.commit_argv != [argv_strings(&argv)] {
        return Err("the plan's commit is not the builder's".to_string());
    }
    Ok((hashed, Stage::BuiltInstall, argv))
}

fn parse_target(text: &str) -> Option<RootTarget> {
    if text.contains('/') {
        text.parse().ok().map(RootTarget::Repo)
    } else {
        text.parse().ok().map(RootTarget::Name)
    }
}

fn refused(code: RefusalCode, reason: Option<Reason>) -> Ended {
    Ended::Refused(Refusal {
        code,
        detail: Detail {
            reason,
            ..Detail::default()
        },
    })
}

/// pacman's `db.lck`, taken by an exclusive create and removed by
/// [`release`](Self::release) or, on a refusal, when dropped.
pub(super) struct DbLock<'a> {
    dir: &'a OwnedFd,
    held: bool,
}

impl<'a> DbLock<'a> {
    pub(super) fn take(dir: &'a OwnedFd) -> Result<Self, Ended> {
        let flags = OFlags::WRONLY
            .union(OFlags::CREATE)
            .union(OFlags::EXCL)
            .union(OFlags::NOFOLLOW)
            .union(OFlags::CLOEXEC);
        match rustix::fs::openat(dir, LOCK_FILE, flags, Mode::empty()) {
            Ok(_) => Ok(Self { dir, held: true }),
            Err(Errno::EXIST) => Err(refused(RefusalCode::Locked, None)),
            Err(errno) => Err(Ended::Internal(format!(
                "{PACMAN_DIR}/{LOCK_FILE}: {errno}"
            ))),
        }
    }

    pub(super) fn release(mut self) -> Result<(), String> {
        self.held = false;
        rustix::fs::unlinkat(self.dir, LOCK_FILE, AtFlags::empty())
            .map_err(|errno| format!("releasing {PACMAN_DIR}/{LOCK_FILE}: {errno}"))
    }
}

impl Drop for DbLock<'_> {
    fn drop(&mut self) {
        if self.held {
            let _ = rustix::fs::unlinkat(self.dir, LOCK_FILE, AtFlags::empty());
        }
    }
}

/// One file to install into `/var/lib/pacman/sync`: its name there, its
/// source in the run's `db/sync/`, open and checked, and its size.
struct Source {
    name: String,
    fd: OwnedFd,
    size: u64,
}

/// Opens `name` from the run's `db/sync/` descriptor with `O_NOFOLLOW`:
/// `None` when it is not there; refused (`unsafe_install`,
/// `sync_database`) unless it is a regular file of the owner, with no
/// group or other write, of at most `max` bytes.
fn open_source(
    root: &HelperRoot,
    run: &RunDir,
    name: String,
    max: u64,
) -> Result<Option<Source>, Ended> {
    let unsafe_db = || refused(RefusalCode::UnsafeInstall, Some(Reason::SyncDatabase));
    let flags = OFlags::RDONLY
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC)
        .union(OFlags::NONBLOCK);
    let fd = match rustix::fs::openat(run.sync(), name.as_str(), flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(errno) => {
            eprintln!("{PROGRAM}: {name}: {errno}");
            return Err(unsafe_db());
        }
    };
    let stat = rustix::fs::fstat(&fd).map_err(|_| unsafe_db())?;
    let size = stat.st_size as u64;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || owned_and_not_writable(&stat, root.owner()).is_err()
        || size > max
    {
        eprintln!("{PROGRAM}: {name} is not trusted");
        return Err(unsafe_db());
    }
    Ok(Some(Source { name, fd, size }))
}

/// One step of the install, on `/var/lib/pacman/sync`.
enum Step {
    /// A temporary copy renamed onto its name.
    Move { temporary: String, name: String },
    /// A signature the download no longer has: removed (none there is
    /// fine).
    Unlink(String),
}

/// The sync databases copied and waiting to be renamed onto their names:
/// the folder's descriptor and the steps left. A copy whose step is left
/// when this is dropped (a failed copy or install) is removed.
struct Staged {
    target: OwnedFd,
    steps: Vec<Step>,
}

impl Staged {
    /// Copies `source` to a temporary file of the folder, as [`copy_file`]
    /// says, and adds its rename.
    fn copy(&mut self, source: &Source, id: &TransactionId) -> Result<(), Ended> {
        let temporary = format!(".{}.{id}.tmp", source.name);
        self.steps.push(Step::Move {
            temporary: temporary.clone(),
            name: source.name.clone(),
        });
        copy_file(source, &self.target, &temporary).map_err(|why| match why {
            CopyError::Grew => refused(RefusalCode::UnsafeInstall, Some(Reason::SyncDatabase)),
            CopyError::Io(why) => Ended::Internal(format!("{SYNC_DIR}/{}: {why}", source.name)),
        })
    }

    /// Each step in order, then the folder synced. Past the first step
    /// the system's databases may have changed: a failure is the caller's
    /// to report as such.
    fn install(mut self) -> Result<(), String> {
        while let Some(step) = self.steps.first() {
            let done = match step {
                Step::Move { temporary, name } => rustix::fs::renameat(
                    &self.target,
                    temporary.as_str(),
                    &self.target,
                    name.as_str(),
                )
                .map_err(|errno| format!("{SYNC_DIR}/{name}: {errno}")),
                Step::Unlink(name) => {
                    match rustix::fs::unlinkat(&self.target, name.as_str(), AtFlags::empty()) {
                        Ok(()) | Err(Errno::NOENT) => Ok(()),
                        Err(errno) => Err(format!("{SYNC_DIR}/{name}: {errno}")),
                    }
                }
            };
            done?;
            self.steps.remove(0);
        }
        rustix::fs::fsync(&self.target).map_err(|errno| format!("{SYNC_DIR}: {errno}"))
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        for step in &self.steps {
            if let Step::Move { temporary, .. } = step {
                let _ = rustix::fs::unlinkat(&self.target, temporary.as_str(), AtFlags::empty());
            }
        }
    }
}

/// Stages the download step's `<repo>.db` of each repository `pacman-conf`
/// lists (a repository with none is left as it is), with its
/// `<repo>.db.sig` when the download has one: every source opened and
/// checked first ([`open_source`]; a signature at most [`SYNC_SIG_MAX`]),
/// then each copied to a temporary file of `/var/lib/pacman/sync` and
/// synced. A database downloaded without a signature takes the system's
/// old one away when installed. Any source that cannot be trusted refuses
/// before anything is copied.
fn stage_sync_dbs(root: &HelperRoot, exec: &Exec, run: &RunDir) -> Result<Staged, Ended> {
    let order = read_repo_order(exec)
        .map_err(|why| Ended::Internal(format!("the repository order: {why:?}")))?;
    let mut sources = Vec::new();
    for repo in order.repos() {
        let name = format!("{repo}.db");
        let sig = format!("{name}.sig");
        let Some(db) = open_source(root, run, name, SYNC_DB_MAX)? else {
            continue;
        };
        let signature = open_source(root, run, sig.clone(), SYNC_SIG_MAX)?;
        sources.push((db, sig, signature));
    }
    let target = root.open_dir(Path::new(SYNC_DIR)).map_err(|why| {
        eprintln!("{PROGRAM}: {why}");
        refused(RefusalCode::UnsafeInstall, Some(Reason::SyncDatabase))
    })?;
    let mut staged = Staged {
        target,
        steps: Vec::new(),
    };
    for (db, sig, signature) in &sources {
        match signature {
            Some(signature) => staged.copy(signature, run.id())?,
            None => staged.steps.push(Step::Unlink(sig.clone())),
        }
        staged.copy(db, run.id())?;
    }
    Ok(staged)
}

enum CopyError {
    /// The source holds more than it did when checked.
    Grew,
    Io(String),
}

/// Copies `source` to the new file `temporary` in `target`, made by
/// `O_CREAT | O_EXCL | O_NOFOLLOW`, [`SYNC_DB_MODE`] whatever the umask,
/// at most the size checked, and syncs it.
fn copy_file(source: &Source, target: &OwnedFd, temporary: &str) -> Result<(), CopyError> {
    let io = |why: &dyn std::fmt::Display| CopyError::Io(why.to_string());
    let flags = OFlags::WRONLY
        .union(OFlags::CREATE)
        .union(OFlags::EXCL)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);
    let fd = rustix::fs::openat(target, temporary, flags, Mode::RUSR | Mode::WUSR)
        .map_err(|errno| io(&errno))?;
    rustix::fs::fchmod(&fd, Mode::from_raw_mode(SYNC_DB_MODE)).map_err(|errno| io(&errno))?;
    let from = rustix::io::fcntl_dupfd_cloexec(&source.fd, 0).map_err(|errno| io(&errno))?;
    let mut from = File::from(from).take(source.size + 1);
    let mut file = File::from(fd);
    let copied = std::io::copy(&mut from, &mut file).map_err(|why| io(&why))?;
    if copied != source.size {
        return Err(CopyError::Grew);
    }
    file.sync_all().map_err(|why| io(&why))
}

/// Whether the local database `after` shows the plan: each plan line at
/// its version, each removal gone.
fn shows_plan(outcome: &Outcome, after: &LocalDb) -> bool {
    outcome
        .plan
        .iter()
        .all(|line| after.version(&line.name) == Some(line.version.as_str()))
        && outcome
            .removals
            .iter()
            .all(|removal| after.version(&removal.name).is_none())
}

/// What a commit came to (design, section 7, "What the run came to"), from
/// the guard's verdict read with the transcript (`report`), what the local
/// database shows changed and whether it shows the plan (`shown`):
///
/// - something changed: `done` when the run is committed and the plan
///   shown (`done_with_problems` with a failed hook or install script),
///   `incomplete` otherwise;
/// - nothing changed: `done` for nothing to do with the plan shown; a
///   guard's refusal, an unproven run or a plan not shown is `changed`; a
///   run pacman stopped on its own is that refusal when it leaves the
///   system unchanged, `incomplete` otherwise. The same holds when the
///   guard said no to a question the download step could not see (a
///   conflict, a providers menu) and pacman then stopped on it: that
///   refusal is the answer, not `changed`.
pub fn settle(
    report: CommitOutcome,
    changed: Vec<PackageName>,
    shown: bool,
    aftermath: Aftermath,
    protected: Option<&ProtectedList>,
) -> Ended {
    let store_updated = changed.iter().any(|name| name.as_str() == STORE_PACKAGE);
    let problems = aftermath.has_problems();
    let result = |status| {
        Ended::Result(CommitResult {
            status,
            changed: changed.clone(),
            pacnew: aftermath.pacnew.iter().cloned().collect(),
            hook_failures: aftermath.hook_failures.iter().copied().collect(),
            store_updated,
        })
    };
    if !changed.is_empty() {
        return match report {
            CommitOutcome::Committed { .. } if shown && problems => {
                result(ResultStatus::DoneWithProblems)
            }
            CommitOutcome::Committed { .. } if shown => result(ResultStatus::Done),
            _ => result(ResultStatus::Incomplete),
        };
    }
    match report {
        CommitOutcome::NothingToDo if shown => result(ResultStatus::Done),
        CommitOutcome::Aborted(refusal) if refusal.leaves_system_unchanged() => {
            plan_stop(refusal, protected)
        }
        // The guard answered `n` to a question only the commit could see
        // and pacman stopped on it, leaving the system unchanged: it is
        // that question's refusal. `changed` would say the update moved
        // and send the app to re-plan into the same question, forever.
        // Any other guard refusal, or a stop pacman's output does not
        // prove, stays `changed`.
        CommitOutcome::Refused {
            guard: GuardRefusal::Question { .. },
            pacman: Some(refusal),
        } if refusal.leaves_system_unchanged() => plan_stop(refusal, protected),
        CommitOutcome::Aborted(_) | CommitOutcome::Committed { .. } => {
            result(ResultStatus::Incomplete)
        }
        CommitOutcome::NothingToDo
        | CommitOutcome::Refused { .. }
        | CommitOutcome::Unproven { .. } => refused(RefusalCode::Changed, None),
    }
}

/// A stop pacman made by itself, as the protocol answers it: the plan's
/// refusal for it (`protected` first for a conflict that removes a
/// protected package).
fn plan_stop(refusal: PlanRefusal, protected: Option<&ProtectedList>) -> Ended {
    match plan_refusal(refusal, protected) {
        super::download::End::Refused(refusal) => Ended::Refused(refusal),
        other => Ended::Internal(format!("{other:?}")),
    }
}

/// Why a guarded run has no end to read: pacman never started, or
/// following it failed (it was then waited for, its stdin closed).
enum Broke {
    NotStarted(String),
    Started(String),
}

impl std::fmt::Display for Broke {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotStarted(why) | Self::Started(why) => f.write_str(why),
        }
    }
}

/// What a guarded run printed and how it ended.
struct Ran {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exit: RunExit,
}

/// Runs `mutation` to its end under `guard` and the watchdog, as the module
/// says: pacman's bytes go to the runner's own streams as read, stdout
/// first in each `poll` round, so the list pacman flushed before a prompt
/// is in the guard before the prompt. Each answer is written to pacman's
/// stdin, which is closed when the guard says so (or a write fails).
fn run_guarded(
    exec: &Exec,
    mutation: &Mutation,
    guard: &mut CommitGuard,
    aftermath: &mut Aftermath,
    tuning: Tuning,
) -> Result<Ran, Broke> {
    let watchdog = tuning.watchdog;
    let mut running = exec
        .start(mutation)
        .map_err(|why| Broke::NotStarted(format!("pacman did not start: {why}")))?;
    let broke = |why: String| Broke::Started(why);
    if tuning.fails_after_start() {
        // Dropped: stdin closed (no), pacman waited for.
        return Err(broke(
            "an injected failure after pacman started".to_string(),
        ));
    }
    let stdin = running
        .take_stdin()
        .ok_or_else(|| broke("a guarded run without a stdin pipe".to_string()))?;
    let mut stdin = Some(File::from(stdin));
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut last_byte = Instant::now();
    loop {
        let deadline = guard
            .waits_on_unanswered_line()
            .then(|| last_byte + watchdog);
        let event = running
            .next(&[], deadline)
            .map_err(|why| broke(format!("pacman's run: {why}")))?;
        match event {
            MutationEvent::Output { stream, bytes, .. } => {
                last_byte = Instant::now();
                forward(stream, &bytes);
                match stream {
                    Stream::Stdout => {
                        keep(&mut stdout, &bytes);
                        guard.stdout(&bytes);
                        aftermath.stdout(&bytes);
                    }
                    Stream::Stderr => {
                        keep(&mut stderr, &bytes);
                        aftermath.stderr(&bytes);
                        if let Some(answer) = guard.stderr(&bytes) {
                            let written = stdin
                                .as_mut()
                                .is_some_and(|pipe| pipe.write_all(answer.reply.bytes()).is_ok());
                            if answer.close || !written {
                                stdin = None;
                            }
                        }
                    }
                }
            }
            MutationEvent::Deadline => {
                if guard.waits_on_unanswered_line() {
                    eprintln!("{PROGRAM}: no answer to pacman's line for {watchdog:?}");
                    guard.time_out();
                }
            }
            // Nothing else is watched.
            MutationEvent::Ready(_) => {}
            MutationEvent::Finished { status, .. } => {
                return Ok(Ran {
                    stdout,
                    stderr,
                    exit: match status {
                        ExitKind::Code(code) => RunExit::Code(code),
                        ExitKind::Signal(_) => RunExit::Signal,
                    },
                });
            }
        }
        if guard.is_closed() {
            stdin = None;
        }
    }
}

/// Writes pacman's `bytes` to the runner's own stream: the unit's file. A
/// failed write loses only what the helper relays.
fn forward(stream: Stream, bytes: &[u8]) {
    let _ = match stream {
        Stream::Stdout => {
            let mut out = std::io::stdout().lock();
            out.write_all(bytes).and_then(|()| out.flush())
        }
        Stream::Stderr => {
            let mut err = std::io::stderr().lock();
            err.write_all(bytes).and_then(|()| err.flush())
        }
    };
}

/// pacman's lines that report a failed command and leave a `.pacnew`
/// (the hooks' start is [`HOOKS_START`]).
const COMMAND_FAILED: &[u8] = b"error: command failed to execute correctly";
const PACNEW_PREFIX: &[u8] = b"warning: ";
const PACNEW_MIDDLE: &str = " installed as ";

/// What a commit's output says besides the guard's dialogue: the
/// post-transaction hooks that failed (by their `(n/m)` number), an install
/// script or another hook that failed, and the `.pacnew` files left.
///
/// A failed command is pacman's `error:` line on stderr, after the hook's
/// `(n/m)` line on stdout: the two streams are read apart, stdout first in
/// each round, and a hook runs a while between the two, so the failure goes
/// to the last hook number read. Before the hooks start it is an install
/// script's. Lines longer than pacman's longest are skipped, and each list
/// is bounded.
#[derive(Debug, Default)]
pub struct Aftermath {
    out: LineBuffer,
    err: LineBuffer,
    in_hooks: bool,
    hook: Option<u32>,
    hook_failures: std::collections::BTreeSet<u32>,
    other_failure: bool,
    pacnew: std::collections::BTreeSet<PacnewPath>,
}

impl Aftermath {
    pub fn stdout(&mut self, bytes: &[u8]) {
        for line in self.out.push(bytes) {
            self.stdout_line(&line);
        }
    }

    pub fn stderr(&mut self, bytes: &[u8]) {
        for line in self.err.push(bytes) {
            self.stderr_line(&line);
        }
    }

    /// Whether a hook or an install script failed.
    pub fn has_problems(&self) -> bool {
        !self.hook_failures.is_empty() || self.other_failure
    }

    fn stdout_line(&mut self, line: &[u8]) {
        if line == HOOKS_START.as_bytes() {
            self.in_hooks = true;
            self.hook = None;
        } else if self.in_hooks {
            if let Some(number) = hook_number(line) {
                self.hook = Some(number);
            }
        }
    }

    fn stderr_line(&mut self, line: &[u8]) {
        if line == COMMAND_FAILED {
            match self.hook.filter(|_| self.in_hooks) {
                Some(number) if self.hook_failures.len() < HOOK_FAILURES_MAX => {
                    self.hook_failures.insert(number);
                }
                Some(_) => {}
                None => self.other_failure = true,
            }
        } else if let Some(path) = pacnew_path(line) {
            if self.pacnew.len() < PACNEW_MAX {
                self.pacnew.insert(path);
            }
        }
    }
}

/// `n` of a `(n/m) …` line, `1 <= n <= m`; pacman pads both numbers with
/// spaces to the same width.
fn hook_number(line: &[u8]) -> Option<u32> {
    let text = std::str::from_utf8(line).ok()?;
    let (counts, _) = text.strip_prefix('(')?.split_once(')')?;
    let (n, m) = counts.split_once('/')?;
    let number = |text: &str| {
        let text = text.trim_start_matches(' ');
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<u32>().ok())
            .flatten()
    };
    let (n, m) = (number(n)?, number(m)?);
    (1..=m).contains(&n).then_some(n)
}

/// The `.pacnew` of `warning: <path> installed as <path>.pacnew`.
fn pacnew_path(line: &[u8]) -> Option<PacnewPath> {
    let text = std::str::from_utf8(line.strip_prefix(PACNEW_PREFIX)?).ok()?;
    let (original, pacnew) = text.split_once(PACNEW_MIDDLE)?;
    let path = PacnewPath::new(pacnew)?;
    (pacnew.strip_suffix(".pacnew") == Some(original)).then_some(path)
}

/// One stream's current line, cut into whole lines; a line longer than
/// [`MAX_LINE_BYTES`] is skipped whole. Not [`crate::process::Relay`],
/// which cuts and cleans a long line for display: a cut line could read as
/// another, shorter `error:` or `warning:` line.
#[derive(Debug, Default)]
struct LineBuffer {
    line: Vec<u8>,
    cut: bool,
}

impl LineBuffer {
    fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut lines = Vec::new();
        for &byte in bytes {
            if byte == b'\n' {
                if !self.cut {
                    lines.push(std::mem::take(&mut self.line));
                }
                self.line.clear();
                self.cut = false;
            } else if self.line.len() < MAX_LINE_BYTES {
                self.line.push(byte);
            } else {
                self.cut = true;
            }
        }
        lines
    }
}

/// The keyring install, as the module says. Gives the exit; how it ended
/// is in `<id>/keyring.json`.
fn install_keyring(
    root: &HelperRoot,
    exec: &Exec,
    run: &RunDir,
    plan: &KeyringPlanFile,
    tuning: Tuning,
) -> Exit {
    let end = keyring_end(root, exec, run, plan, tuning).unwrap_or_else(|why| {
        eprintln!("{PROGRAM}: the keyring install: {why}");
        KeyringEnd::Fallback
    });
    let bytes = serde_json::to_vec(&end).expect("a keyring end always serializes");
    if let Err(why) = run.write_private(KEYRING_END_FILE, &bytes) {
        eprintln!("{PROGRAM}: {KEYRING_END_FILE}: {why}");
        return Exit::Internal;
    }
    match end {
        KeyringEnd::Installed => Exit::Done,
        KeyringEnd::Changed => Exit::for_refusal(RefusalCode::Changed),
        KeyringEnd::KeyringChanged => Exit::for_refusal(RefusalCode::KeyringChanged),
        KeyringEnd::KeyringUncertain => Exit::for_refusal(RefusalCode::KeyringUncertain),
        KeyringEnd::Fallback => Exit::for_refusal(RefusalCode::KeyringFallback),
    }
}

fn keyring_end(
    root: &HelperRoot,
    exec: &Exec,
    run: &RunDir,
    plan: &KeyringPlanFile,
    tuning: Tuning,
) -> Result<KeyringEnd, String> {
    let id = run.id();
    let line = plan.offer.as_bytes();
    let offer = match protocol::parse::<HelperMessage>(line) {
        Ok(HelperMessage::KeyringOffer(offer)) if offer.id == *id => offer,
        _ => return Err("the plan's offer is not this transaction's".to_string()),
    };
    let key = MissingKey {
        key_id: ShownText::new(&offer.key.id),
        uid: offer.key.uid.as_deref().map(ShownText::new),
    };
    let local = match root.open_dir(Path::new(LOCAL_DB)) {
        Ok(dir) => LocalIndex::read_with_details_in(dir, Path::new(LOCAL_DB)),
        Err(why) => {
            eprintln!("{PROGRAM}: the local database: {why}");
            Err(DbReadError::new(LOCAL_DB, DbReadKind::NotOwned))
        }
    };
    let planned = keyring::replan(id.clone(), key, run.sync(), root.owner(), local)
        .map_err(|fallback| format!("{:?}", fallback.reason))?;
    let Some(consent) = HashedKeyringOffer::seal(planned, id).consent_to_line(line) else {
        // What the runner reads now is not what was offered.
        return Ok(KeyringEnd::Changed);
    };
    let planned = consent.plan();
    planned
        .check_file_under(&run.cache(), root)
        .map_err(|fallback| format!("{:?}", fallback.reason))?;
    let mutation = Mutation::new(
        Stage::KeyringInstall,
        planned.install_step(),
        id,
        MutationStdin::Pipe,
    )
    .map_err(|why| why.to_string())?;
    let mut guard = CommitGuard::new(GuardPlan::of_keyring(&consent));
    let ran = run_guarded(
        exec,
        &mutation,
        &mut guard,
        &mut Aftermath::default(),
        tuning,
    );
    // A run that broke after its `y` was still waited for: the local
    // database settles it below. Before the `y`, the plain fallback.
    let exit = match ran {
        Ok(ran) => Ok(ran.exit),
        Err(Broke::Started(why)) if *guard.verdict() == GuardVerdict::Confirmed => Err(why),
        Err(why) => return Err(why.to_string()),
    };
    Ok(match (guard.verdict(), exit) {
        (GuardVerdict::Confirmed, Ok(RunExit::Code(0))) => KeyringEnd::Installed,
        // pacman had its `y`: it may have committed, its scriptlet
        // populating the keyring, whatever its exit.
        (GuardVerdict::Confirmed, ended) => {
            eprintln!("{PROGRAM}: the keyring install was confirmed, then {ended:?}");
            settle_install(PROGRAM, root, planned)
        }
        (GuardVerdict::Refused(why), _) => {
            eprintln!("{PROGRAM}: the keyring install's guard: {why:?}");
            KeyringEnd::Changed
        }
        // No `y` was ever written (only the proceed question gets one, and
        // it makes the verdict `Confirmed`): `-U` runs without
        // `--noconfirm` and `--ask`, and pacman's installation question
        // takes `n`, end of file or a closed pipe as no, so it never
        // reached its commit and the system is unchanged.
        (GuardVerdict::NotAsked, exit) => {
            eprintln!("{PROGRAM}: the keyring install: NotAsked, {exit:?}");
            KeyringEnd::Fallback
        }
    })
}

#[cfg(test)]
mod tests;
