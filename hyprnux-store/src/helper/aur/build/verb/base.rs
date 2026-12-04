//! B4, the base tree (contract R3, `docs/privileged-helper.md` section
//! 9.3): `paths::BASE_TREE` brought to the snapshot of B3 (made when
//! missing, upgraded when older), then `Init` through
//! [`RealHost::run_step`] when it was made; then the run folder's
//! `basedb/`, which the dependency stages plan against. On success it sets
//! [`Steps::base`](super::shared::Steps::base).
//!
//! **The stamp** `aurbuild/base.json` (root 0600) holds the sha256 of each
//! sync database the base was brought to, and whether `Init` finished. A
//! base whose stamp reads and names exactly this snapshot's databases is
//! [`BaseTree::Current`] and runs nothing. Otherwise the stamp is removed
//! before anything changes, and written again last: a base without a
//! readable stamp, a failed base stage, a failed `Init` or a cancel past
//! that point leaves the base deleted by descriptor
//! ([`folders::remove_dir_at`]), made again at the next build.
//!
//! **The base stages** ([`BaseSync`]) run on the snapshot's sync
//! databases, copied from the run folder's `db/sync/` into
//! `<Base>/var/lib/pacman/sync/`: the plan, every line of which must come
//! from a repository of the protected list's `ARCH` group (else
//! `build_check`, `base_unusable`), the download, then the commit under the
//! commit guard, whose plan is that base plan ([`GuardPlan::of_base`]). A
//! base stage that fails, does not start (its error number in the log) or
//! prints what cannot be read refuses `base_unusable` too; the log says why.
//!
//! **The build account.** `Init` adds `aurbuild` with `systemd-sysusers`,
//! which exits 0 even when an entry failed: before the stamp, root reads
//! the base's `etc/passwd` and `etc/group` ([`account::check`]), and a
//! base without exactly the account's lines refuses `base_unusable`. The
//! stamp's version is that of this check: a stamp of an older version is
//! no stamp, its base made again.
//!
//! **The commit's namespaces.** The commit runs in a mount and a PID
//! namespace of its own, with a new `/proc` and a `/dev` of six nodes over
//! the base's ([`Exec::start_base_commit`](crate::process::Exec::start_base_commit)),
//! so its hooks and install scripts find them. A failed hook or install
//! script (pacman's `error: command failed to execute correctly`, read by
//! the commit's own reader, [`Aftermath`]), a mount left under the base or a
//! regular file at `<Base>/dev/null` ([`namespace::left_by_commit`]) refuses
//! `base_unusable` too: the base is deleted, never stamped.
//!
//! Every root run goes through [`RealHost::root_run`]: the argv held again
//! to its stage ([`Mutation::new`]), its lines relayed, `cancel`, end of
//! file and the signals interrupting pacman.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::time::Instant;

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::shared::Base;
use super::{cancelled, RealHost, PROGRAM};
use crate::backend::pacman::argv::{Argv, BaseSync, Stage, BASE_DB};
use crate::backend::pacman::questions::{
    parse_download, parse_root_plan, CommitGuard, DownloadOutcome, Exit as RunExit, GuardPlan,
    GuardVerdict, RootPlanLine,
};
use crate::helper::aur::build::container::{self, SignedStep};
use crate::helper::aur::build::folders::{self, FolderError};
use crate::helper::aur::build::paths::AURBUILD_DIR;
use crate::helper::aur::build::runner::{Export, StepRun};
use crate::helper::aur::build::Stop;
use crate::helper::aur::protocol::{AurHelperMessage, AurReason, AurRefusalCode, BaseTree};
use crate::helper::aur::stage::plan::StagePlan;
use crate::helper::commit::{Aftermath, SYNC_DB_MAX, SYNC_SIG_MAX, WATCHDOG};
use crate::helper::download::{keep, RELAY_STOPPED_TEXT};
use crate::helper::protected::ProtectedList;
use crate::helper::protocol::{self as wire, LineStream, RelayedLine};
use crate::helper::root::{check_dir, open_dir_at};
use crate::helper::run_dir::{check_mode, PRIVATE_MODE};
use crate::ident::{RepoName, Sha256Hex};
use crate::process::{
    BaseMounts, ExecError, ExitKind, Mutation, MutationEvent, MutationStdin, Relayed, Stream,
};

mod account;
mod namespace;

/// The base tree's name in [`AURBUILD_DIR`].
const BASE_NAME: &str = "base";
/// The stamp's name in [`AURBUILD_DIR`].
pub(super) const STAMP_NAME: &str = "base.json";
/// The stamp's own bound.
const STAMP_MAX: u64 = 64 * 1024;
/// The stamp's version.
const STAMP_VERSION: u32 = 2;
/// The run folder's database folder of the dependency stages.
pub(super) const BASE_DB_DIR: &str = "basedb";
/// The protected list's group every base package comes from.
pub(super) const BASE_GROUP: &str = "ARCH";
/// The most sync databases a snapshot holds.
const SYNC_DBS_MAX: usize = 64;
/// The base's own folders, made 0755 in a new base, as `pacstrap` makes
/// them; `var/lib/pacman/sync` last.
const BASE_DIRS: [&str; 5] = [
    "var",
    "var/lib",
    "var/log",
    "var/lib/pacman",
    "var/lib/pacman/sync",
];
/// `<Base>/var/lib/pacman/sync`, below the base.
const BASE_SYNC: &str = "var/lib/pacman/sync";
/// A copied database's mode, as pacman leaves its own.
const SYNC_DB_MODE: u32 = 0o644;

/// What `base.json` holds: each sync database's sha256 by repository, and
/// whether `Init` finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stamp {
    pub version: u32,
    pub databases: BTreeMap<RepoName, Sha256Hex>,
    pub init: bool,
}

/// One sync database of the snapshot, read whole from the run folder's
/// `db/sync/`, with its signature when it has one.
struct SyncDb {
    repo: RepoName,
    bytes: Vec<u8>,
    sig: Option<Vec<u8>>,
}

impl SyncDb {
    fn name(&self) -> String {
        format!("{}.db", self.repo)
    }
}

/// What a root run printed and how it ended, and what its output says
/// failed (a hook, an install script), read as it came.
pub(super) struct Ran {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit: RunExit,
    pub aftermath: Aftermath,
}

impl<F: AsFd, W: Write> RealHost<'_, F, W> {
    /// B4.
    pub(super) fn base_step(&mut self) -> Result<BaseTree, Stop> {
        let owner = self.root.owner();
        let dbs = read_snapshot(self.folders_made()?.run().sync(), owner)?;
        let hashes: BTreeMap<RepoName, Sha256Hex> = dbs
            .iter()
            .map(|db| (db.repo.clone(), sha256(&db.bytes)))
            .collect();
        let aurbuild_here = self.root.base().join(&AURBUILD_DIR[1..]);
        let aurbuild = self
            .root
            .open_dir(Path::new(AURBUILD_DIR))
            .map_err(|why| internal(&why))?;
        let stamp = read_stamp(&aurbuild, owner);
        let there = match rustix::fs::statat(&aurbuild, BASE_NAME, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => true,
            Err(Errno::NOENT) => false,
            Err(errno) => return Err(internal(&errno)),
        };
        let current = there
            && stamp
                .as_ref()
                .is_some_and(|stamp| stamp.init && stamp.databases == hashes);
        let tree = if current {
            BaseTree::Current
        } else {
            unlink_stamp(&aurbuild)?;
            let base_here = aurbuild_here.join(BASE_NAME);
            let made = there && stamp.as_ref().is_some_and(|stamp| stamp.init);
            if there && !made {
                remove_base(&aurbuild, &base_here)?;
            }
            let brought = self.bring_base(&aurbuild, &base_here, &dbs, !made);
            let brought = brought.and_then(|tree| {
                let stamp = Stamp {
                    version: STAMP_VERSION,
                    databases: hashes,
                    init: true,
                };
                write_stamp(&aurbuild, &stamp, self.id.transaction().as_str())?;
                Ok(tree)
            });
            match brought {
                Ok(tree) => tree,
                Err(stop) => {
                    // Logged; with no stamp, the next build deletes it.
                    let _ = remove_base(&aurbuild, &base_here);
                    return Err(stop);
                }
            }
        };
        self.make_base_db(&dbs)?;
        self.steps.base = Some(Base { tree });
        Ok(tree)
    }

    /// The base stages on `dbs`, then `Init` on a base made here (`new`):
    /// how the base was brought. The stamp is the caller's.
    fn bring_base(
        &mut self,
        aurbuild: &OwnedFd,
        here: &Path,
        dbs: &[SyncDb],
        new: bool,
    ) -> Result<BaseTree, Stop> {
        let base = if new {
            make_base(aurbuild, here, self.root.owner())?
        } else {
            open_dir_at(aurbuild, OsStr::new(BASE_NAME), here)
                .and_then(|dir| check_dir(&dir, here, self.root.owner()).map(|_| dir))
                .map_err(|why| internal(&why))?
        };
        let sync = open_below(&base, BASE_SYNC, here, self.root.owner())?;
        copy_dbs(
            &sync,
            dbs,
            self.id.transaction().as_str(),
            &here.join(BASE_SYNC),
        )?;
        let id = self.id.transaction().clone();
        let plan = self.root_run(Stage::BasePlan, BaseSync::plan_step(&id), None, None)?;
        let plan =
            parse_root_plan(&plan.stdout, &plan.stderr, plan.exit).map_err(|why| unusable(&why))?;
        let list = ProtectedList::load(self.root).map_err(|why| unusable(&why))?;
        check_base_plan(&list, &plan)?;
        if plan.is_empty() {
            return if new {
                Err(unusable(&"a new base with nothing to install"))
            } else {
                Ok(BaseTree::Current)
            };
        }
        let download = self.root_run(
            Stage::BaseDownload,
            BaseSync::download_step(&id),
            None,
            None,
        )?;
        if download.exit != RunExit::Code(0) {
            return Err(unusable(&format!("the base download: {:?}", download.exit)));
        }
        match parse_download(&download.stdout, &download.stderr, download.exit) {
            DownloadOutcome::Clear { replacements, .. } if replacements.is_empty() => {}
            DownloadOutcome::Clear { replacements, .. } => {
                return Err(unusable(&format!("replacements {replacements:?}")))
            }
            DownloadOutcome::Refused(why) => return Err(unusable(&why)),
        }
        let mounts = namespace::base_mounts(&base, here, self.root.owner())
            .map_err(|why| unusable(&format!("the base commit's mount points: {why}")))?;
        let mut guard = CommitGuard::new(GuardPlan::of_base(&plan));
        let commit = self.root_run(
            Stage::BaseCommit,
            BaseSync::commit_step(&id),
            Some(&mut guard),
            Some(mounts),
        )?;
        if *guard.verdict() != GuardVerdict::Confirmed || commit.exit != RunExit::Code(0) {
            return Err(unusable(&format!(
                "the base commit: {:?}, {:?}",
                guard.verdict(),
                commit.exit
            )));
        }
        if commit.aftermath.has_problems() {
            return Err(unusable(
                &"the base commit: a hook or an install script failed",
            ));
        }
        namespace::left_by_commit(&base, here)
            .map_err(|why| unusable(&format!("after the base commit: {why}")))?;
        if !new {
            return Ok(BaseTree::Updated);
        }
        self.run_step(StepRun {
            argv: container::signed(&self.id, SignedStep::Init, self.limits),
            plan: StagePlan::Init,
            export: Export::Nothing,
        })?;
        account::check(&base, here, self.root.owner())
            .map_err(|why| unusable(&format!("after Init: {why}")))?;
        Ok(BaseTree::Created)
    }

    /// `/run/hyprnux-store/<id>/basedb/`, made like `db/`: exactly
    /// [`PRIVATE_MODE`], its `local` a link to the base's own, its `sync/`
    /// the snapshot's databases.
    fn make_base_db(&self, dbs: &[SyncDb]) -> Result<(), Stop> {
        let owner = self.root.owner();
        let run = self.folders_made()?.run();
        let here = run.path().join(BASE_DB_DIR);
        let basedb = make_private(run.dir(), BASE_DB_DIR, &here, owner)?;
        let local = self.root.base().join(&BASE_DB[1..]).join("local");
        rustix::fs::symlinkat(&local, &basedb, "local").map_err(|errno| internal(&errno))?;
        let sync = make_private(basedb.as_fd(), "sync", &here.join("sync"), owner)?;
        copy_dbs(&sync, dbs, run.id().as_str(), &here.join("sync"))
    }

    /// Runs one root pacman run of this build to its end: `argv` held
    /// again to `stage` and the build's id ([`Mutation::new`]), its lines
    /// relayed, and `cancel`, end of file or a signal interrupting it (the
    /// stop is returned once pacman exited). With `guard`, pacman's stdin
    /// is a pipe only the guard writes to, and an unanswered prompt left
    /// for [`WATCHDOG`] closes it. With `mounts`, it is the base commit,
    /// started in its own namespaces.
    pub(super) fn root_run(
        &mut self,
        stage: Stage,
        argv: Argv,
        mut guard: Option<&mut CommitGuard>,
        mounts: Option<BaseMounts>,
    ) -> Result<Ran, Stop> {
        let stdin = match guard {
            Some(_) => MutationStdin::Pipe,
            None => MutationStdin::Null,
        };
        let mutation = Mutation::new(stage, argv, self.id.transaction(), stdin)
            .map_err(|why| internal(&why))?;
        cancelled(self.lines, self.signals)?;
        let started = match mounts {
            Some(mounts) => self.exec.start_base_commit(&mutation, mounts),
            None => self.exec.start(&mutation),
        };
        let mut running = started.map_err(|why| not_started(stage, &why))?;
        let mut pipe = running.take_stdin().map(File::from);
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let mut aftermath = Aftermath::default();
        let mut stopped: Option<Stop> = None;
        let mut interrupted = false;
        let mut last_byte = Instant::now();
        loop {
            let deadline = guard
                .as_ref()
                .filter(|guard| guard.waits_on_unanswered_line())
                .map(|_| last_byte + WATCHDOG);
            let watch = [self.signals, self.lines.fd()];
            let watch: &[BorrowedFd<'_>] = if stopped.is_some() { &[] } else { &watch };
            let event = running
                .next(watch, deadline)
                .map_err(|why| unusable(&format!("{stage:?}: pacman's run: {why}")))?;
            let (relayed, ended) = match event {
                MutationEvent::Output {
                    stream,
                    bytes,
                    relayed,
                } => {
                    last_byte = Instant::now();
                    match stream {
                        Stream::Stdout => {
                            keep(&mut stdout, &bytes);
                            aftermath.stdout(&bytes);
                            if let Some(guard) = guard.as_mut() {
                                guard.stdout(&bytes);
                            }
                        }
                        Stream::Stderr => {
                            keep(&mut stderr, &bytes);
                            aftermath.stderr(&bytes);
                            if let Some(answer) = guard.as_mut().and_then(|g| g.stderr(&bytes)) {
                                let written = pipe.as_mut().is_some_and(|pipe| {
                                    pipe.write_all(answer.reply.bytes()).is_ok()
                                });
                                if answer.close || !written {
                                    pipe = None;
                                }
                            }
                        }
                    }
                    (relayed, None)
                }
                MutationEvent::Ready(_) => {
                    if let Err(stop) = cancelled(self.lines, self.signals) {
                        stopped = Some(stop);
                    }
                    (Vec::new(), None)
                }
                MutationEvent::Deadline => {
                    if let Some(guard) = guard.as_mut() {
                        if guard.waits_on_unanswered_line() {
                            eprintln!("{PROGRAM}: no answer to pacman's line for {WATCHDOG:?}");
                            guard.time_out();
                        }
                    }
                    (Vec::new(), None)
                }
                MutationEvent::Finished { status, relayed } => (relayed, Some(status)),
            };
            if guard.as_ref().is_some_and(|guard| guard.is_closed()) {
                pipe = None;
            }
            for line in relayed {
                if stopped.is_none() && self.relay(line).is_err() {
                    stopped = Some(Stop::Cancelled);
                }
            }
            if let Some(status) = ended {
                if let Some(stop) = stopped {
                    return Err(stop);
                }
                return Ok(Ran {
                    stdout,
                    stderr,
                    exit: match status {
                        ExitKind::Code(code) => RunExit::Code(code),
                        ExitKind::Signal(_) => RunExit::Signal,
                    },
                    aftermath,
                });
            }
            if stopped.is_some() && !interrupted {
                interrupted = true;
                pipe = None;
                if let Err(why) = running.interrupt() {
                    eprintln!("{PROGRAM}: interrupting pacman: {why}");
                }
            }
        }
    }

    /// Sends one relayed line as `line`; a failed write means the app is
    /// gone.
    fn relay(&mut self, line: Relayed) -> Result<(), Stop> {
        let line = match line {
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
        };
        wire::send(self.out, &AurHelperMessage::Line(line)).map_err(|_| Stop::Cancelled)
    }
}

/// Every base plan line from a repository of the `ARCH` group, else
/// `base_unusable`.
pub(super) fn check_base_plan(list: &ProtectedList, plan: &[RootPlanLine]) -> Result<(), Stop> {
    match plan
        .iter()
        .find(|line| !list.group_has(BASE_GROUP, line.package.repo()))
    {
        Some(line) => Err(unusable(&format!(
            "{} is not from {BASE_GROUP}",
            line.package
        ))),
        None => Ok(()),
    }
}

fn internal(why: &dyn std::fmt::Display) -> Stop {
    Stop::Internal(format!("B4: {why}"))
}

/// A base stage whose pacman did not start: `base_unusable`, as any failed
/// base stage, and why in the log (the error's kind and number, never a
/// word of pacman's).
fn not_started(stage: Stage, why: &ExecError) -> Stop {
    unusable(&format!("{stage:?}: pacman did not start: {why}"))
}

/// `build_check`, `base_unusable`, and why in the log.
fn unusable(why: &dyn std::fmt::Debug) -> Stop {
    eprintln!("{PROGRAM}: the base tree: {why:?}");
    Stop::check(AurReason::BaseUnusable)
}

/// A snapshot database that cannot be trusted: `unsafe_install`,
/// `run_folder`.
fn untrusted(here: &str) -> Stop {
    eprintln!("{PROGRAM}: {here} is not trusted");
    Stop::refused(AurRefusalCode::UnsafeInstall, Some(AurReason::RunFolder))
}

fn sha256(bytes: &[u8]) -> Sha256Hex {
    Sha256Hex::from_bytes(Sha256::digest(bytes).into())
}

/// The snapshot's databases: every `<repo>.db` of the run folder's
/// `db/sync/` (a name that is not a repository's is left out), each with
/// its `<repo>.db.sig` when there is one, read by [`read_trusted`]. At
/// least one, at most [`SYNC_DBS_MAX`].
fn read_snapshot(sync: BorrowedFd<'_>, owner: u32) -> Result<Vec<SyncDb>, Stop> {
    let mut dbs = Vec::new();
    let mut entries = rustix::fs::Dir::read_from(sync).map_err(|errno| internal(&errno))?;
    let mut repos = Vec::new();
    while let Some(entry) = entries.read() {
        let entry = entry.map_err(|errno| internal(&errno))?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        let Some(repo) = name.strip_suffix(".db") else {
            continue;
        };
        if let Ok(repo) = repo.parse::<RepoName>() {
            repos.push(repo);
        }
    }
    repos.sort();
    if repos.is_empty() || repos.len() > SYNC_DBS_MAX {
        return Err(untrusted(&format!(
            "db/sync/ with {} databases",
            repos.len()
        )));
    }
    for repo in repos {
        let name = format!("{repo}.db");
        let bytes = read_trusted(sync, &name, owner, SYNC_DB_MAX)?
            .ok_or_else(|| untrusted(&format!("db/sync/{name}")))?;
        let sig = read_trusted(sync, &format!("{name}.sig"), owner, SYNC_SIG_MAX)?;
        dbs.push(SyncDb { repo, bytes, sig });
    }
    Ok(dbs)
}

/// `name` in `dir`, whole, opened with `O_NOFOLLOW`: `None` when it is not
/// there; refused unless it is a regular file of `owner`, with no group or
/// other write, of at most `max` bytes (read to one byte past it).
fn read_trusted(
    dir: BorrowedFd<'_>,
    name: &str,
    owner: u32,
    max: u64,
) -> Result<Option<Vec<u8>>, Stop> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = match rustix::fs::openat(dir, name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(_) => return Err(untrusted(name)),
    };
    let stat = rustix::fs::fstat(&fd).map_err(|_| untrusted(name))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || owned_and_not_writable(&stat, owner).is_err()
    {
        return Err(untrusted(name));
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| internal(&why))?;
    if bytes.len() as u64 > max {
        return Err(untrusted(name));
    }
    Ok(Some(bytes))
}

/// The stamp, when it reads: a regular root 0600 file of at most
/// [`STAMP_MAX`], strict JSON of [`STAMP_VERSION`]. Anything else is no
/// stamp.
pub(super) fn read_stamp(aurbuild: &OwnedFd, owner: u32) -> Option<Stamp> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = rustix::fs::openat(aurbuild, STAMP_NAME, flags, Mode::empty()).ok()?;
    let stat = rustix::fs::fstat(&fd).ok()?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_uid != owner
        || stat.st_mode & 0o7777 != 0o600
    {
        return None;
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(STAMP_MAX + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > STAMP_MAX {
        return None;
    }
    let stamp: Stamp = serde_json::from_slice(&bytes).ok()?;
    (stamp.version == STAMP_VERSION).then_some(stamp)
}

fn unlink_stamp(aurbuild: &OwnedFd) -> Result<(), Stop> {
    match rustix::fs::unlinkat(aurbuild, STAMP_NAME, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(errno) => Err(internal(&errno)),
    }
}

/// The stamp, written to a new temporary file (root 0600, `O_EXCL`),
/// synced, then renamed onto its name.
fn write_stamp(aurbuild: &OwnedFd, stamp: &Stamp, id: &str) -> Result<(), Stop> {
    let bytes = serde_json::to_vec(stamp).map_err(|why| internal(&why))?;
    let temporary = format!(".{STAMP_NAME}.{id}.tmp");
    write_new(aurbuild, &temporary, &bytes, 0o600)?;
    rustix::fs::renameat(aurbuild, temporary.as_str(), aurbuild, STAMP_NAME)
        .map_err(|errno| internal(&errno))?;
    rustix::fs::fsync(aurbuild).map_err(|errno| internal(&errno))
}

/// `bytes` in the new file `name` of `dir` (`O_CREAT | O_EXCL |
/// O_NOFOLLOW`), `mode` whatever the umask, synced. A failed write removes
/// it.
fn write_new(dir: &OwnedFd, name: &str, bytes: &[u8], mode: u32) -> Result<(), Stop> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(dir, name, flags, Mode::RUSR | Mode::WUSR)
        .map_err(|errno| internal(&errno))?;
    let written = (|| {
        rustix::fs::fchmod(&fd, Mode::from_raw_mode(mode))?;
        let mut file = File::from(fd);
        file.write_all(bytes)?;
        file.sync_all()
    })();
    written.map_err(|why| {
        let _ = rustix::fs::unlinkat(dir, name, AtFlags::empty());
        internal(&why)
    })
}

/// Copies each database (and its signature, or takes a stale one away)
/// into `sync`, each through a temporary file renamed onto its name.
fn copy_dbs(sync: &OwnedFd, dbs: &[SyncDb], id: &str, here: &Path) -> Result<(), Stop> {
    for db in dbs {
        let name = db.name();
        let sig = format!("{name}.sig");
        match &db.sig {
            Some(bytes) => replace(sync, &sig, bytes, id)?,
            None => match rustix::fs::unlinkat(sync, sig.as_str(), AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(errno) => return Err(internal(&format!("{}: {errno}", here.display()))),
            },
        }
        replace(sync, &name, &db.bytes, id)?;
    }
    rustix::fs::fsync(sync).map_err(|errno| internal(&errno))
}

fn replace(dir: &OwnedFd, name: &str, bytes: &[u8], id: &str) -> Result<(), Stop> {
    let temporary = format!(".{name}.{id}.tmp");
    write_new(dir, &temporary, bytes, SYNC_DB_MODE)?;
    rustix::fs::renameat(dir, temporary.as_str(), dir, name).map_err(|errno| {
        let _ = rustix::fs::unlinkat(dir, temporary.as_str(), AtFlags::empty());
        internal(&errno)
    })
}

/// A new base: `base/` 0755 in `aurbuild/`, which must not hold one, and
/// [`BASE_DIRS`] in it.
fn make_base(aurbuild: &OwnedFd, here: &Path, owner: u32) -> Result<OwnedFd, Stop> {
    rustix::fs::mkdirat(aurbuild, BASE_NAME, Mode::from_raw_mode(0o755))
        .map_err(|errno| internal(&errno))?;
    let base = open_dir_at(aurbuild, OsStr::new(BASE_NAME), here).map_err(|why| internal(&why))?;
    rustix::fs::fchmod(&base, Mode::from_raw_mode(0o755)).map_err(|errno| internal(&errno))?;
    check_dir(&base, here, owner).map_err(|why| internal(&why))?;
    for dir in BASE_DIRS {
        rustix::fs::mkdirat(&base, dir, Mode::from_raw_mode(0o755))
            .map_err(|errno| internal(&format!("{dir}: {errno}")))?;
        let made = open_below(&base, dir, here, owner)?;
        rustix::fs::fchmod(&made, Mode::from_raw_mode(0o755)).map_err(|errno| internal(&errno))?;
    }
    Ok(base)
}

/// `rel` below `base`, one part at a time ([`open_dir_at`]), each held to
/// the owner and write-bit rule.
fn open_below(base: &OwnedFd, rel: &str, here: &Path, owner: u32) -> Result<OwnedFd, Stop> {
    let mut path = here.to_owned();
    let mut dir = rustix::io::fcntl_dupfd_cloexec(base, 0).map_err(|errno| internal(&errno))?;
    for part in rel.split('/') {
        path.push(part);
        dir = open_dir_at(&dir, OsStr::new(part), &path).map_err(|why| internal(&why))?;
        check_dir(&dir, &path, owner).map_err(|why| internal(&why))?;
    }
    Ok(dir)
}

/// `name` in `parent`, a new folder, exactly [`PRIVATE_MODE`].
fn make_private(
    parent: BorrowedFd<'_>,
    name: &str,
    here: &Path,
    owner: u32,
) -> Result<OwnedFd, Stop> {
    rustix::fs::mkdirat(parent, name, Mode::from_raw_mode(PRIVATE_MODE))
        .map_err(|errno| internal(&format!("{}: {errno}", here.display())))?;
    let dir = open_dir_at(parent, OsStr::new(name), here).map_err(|why| internal(&why))?;
    rustix::fs::fchmod(&dir, Mode::from_raw_mode(PRIVATE_MODE))
        .map_err(|errno| internal(&errno))?;
    let stat = check_dir(&dir, here, owner).map_err(|why| internal(&why))?;
    check_mode(stat.st_mode, PRIVATE_MODE, here).map_err(|why| internal(&why))?;
    Ok(dir)
}

/// Deletes the base by descriptor; a failure is logged, and leaves no
/// stamp behind it.
fn remove_base(aurbuild: &OwnedFd, here: &Path) -> Result<(), Stop> {
    folders::remove_dir_at(aurbuild.as_fd(), BASE_NAME, here).map_err(|why: FolderError| {
        eprintln!("{PROGRAM}: B4: deleting the base: {why}");
        internal(&why)
    })
}

#[cfg(test)]
mod tests;
