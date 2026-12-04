//! What an earlier session left unfinished: the records that never reached
//! `ended` (the store was killed, the computer stopped), what each one
//! truly did, and how one is settled. Nothing here runs anything, asks for
//! a password, touches pacman's `db.lck` or goes on the network, and
//! nothing read here is turned into a plan or a step to run again.
//!
//! # Alone with the folder
//!
//! Each instance holds a shared `flock` on `transactions/` from its first
//! opening (module docs of [`journal`](super)). Reading back and settling
//! take, without waiting, the `flock` of `transactions/recovery/` (a private
//! folder kept for it), then turn this instance's own lock on
//! `transactions/` exclusive, without waiting, and back to shared when done:
//! while another instance lives, the second fails and the call gets
//! [`RecoveryError::HeldElsewhere`]. Linux does not turn a `flock` in one
//! go: it lets the shared lock go first, so a refusal leaves none, and this
//! instance takes it again before it answers. That gap is safe: only the
//! holder of `recovery/` ever asks for `transactions/` exclusive, so nobody
//! else reads back or settles meanwhile. Taking the shared lock back never
//! waits for the same reason (it is still bounded, as every wait on the
//! folder's lock is), and an instance starting meanwhile waits for its own,
//! at most [`flock::BRIEF_WAIT`], before it writes anything.
//!
//! The `flock` of `recovery/` is let go explicitly ([`flock::unlock`])
//! before its descriptor closes: a child process forked meanwhile holds a
//! copy of the descriptor until its `exec`, and a `flock` lives as long as
//! any copy does.
//!
//! # Reading back ([`Journal::recovery`])
//!
//! The folder is listed first, this session's actions under way are read
//! after the listing (as pruning does) and left out, then the records are
//! read by the journal's own reader (a regular file of ours, 0600, not a
//! link, within [`RECORD_MAX`](super::RECORD_MAX), no unknown field, its
//! `id` its name, its `helper` a [`TransactionId`]): a record that fails any
//! of these is absent, never listed and never settled. A folder that cannot
//! be listed is [`RecoveryError::Unlisted`], never an empty list.
//!
//! For a root action that reached `committing`, the run's result file,
//! `/run/hyprnux-store/<helper>.json`, is read by the helper's own check
//! ([`RunBase::read_result`]): `/run` and `hyprnux-store` held to root,
//! the file opened from the folder's descriptor without following a link, a
//! regular file of root at exactly 0644, at most
//! [`RESULT_MAX`](crate::helper::run_dir::RESULT_MAX). Its name is built
//! from the record's `helper` only, a [`TransactionId`] (lowercase hex, no
//! `/`, `.` or NUL): an id that is not one never reaches this point.
//!
//! # Classing ([`interrupted`])
//!
//! A pure function of the records and what was read for them
//! ([`Evidence`]):
//!
//! | Lane | Milestone | Result file | Unit | [`Verdict`] |
//! |---|---|---|---|---|
//! | root | `started`, `accepted` | | | `NothingChanged` |
//! | root | `committing` | `result` or `refused` | | `Ended(…)` |
//! | root | `committing` | absent | active | `StillRunning` |
//! | root | `committing` | absent | gone, not looked at | `Unknown` |
//! | root | `committing` | unreadable, not read | | `Unknown` |
//! | root (AUR) | `committing` | `helper` is not the install's run | | `Unknown` |
//! | user | any | | | `Unknown` |
//!
//! "Nothing changed" is only said where the journal promises it: on the
//! root lane, the `committing` write is on disk before any point of no
//! return, or the step stops. A user lane's step goes on past a failed
//! write, so its milestone proves nothing. The unit's state is an input:
//! this module never asks systemd.
//!
//! # Settling ([`Journal::settle`])
//!
//! The record and its run's result file are read again, alone with the
//! folder, with the run's unit as the caller saw it. When the result file
//! is absent only the unit tells a run still going from one that stopped
//! half way, so a record whose run left none is settled only once the
//! caller looked at the unit: without it, [`RecoveryError::UnitNotSeen`]
//! and nothing is written. The record is then
//! written again in its own format, version 1, by the journal's atomic
//! write, `milestone: ended` and the end its verdict says, as the action's
//! own end would have been written:
//!
//! | [`Verdict`] | `state` | `failure` | `changed` |
//! |---|---|---|---|
//! | `NothingChanged` | `failed` | `{"helper": "unsettled"}` | `nothing` |
//! | `Ended(Done)` | `done` | | |
//! | `Ended(DoneWithProblems)` | `done_with_problems` | | |
//! | `Ended(Incomplete)` | `failed` | `{"helper": "incomplete"}` | `partial` |
//! | `Ended(Refused(…))` | `failed` | the refusal's word | `nothing` |
//! | `Unknown` | `failed` | `{"helper": "unsettled"}` | `unknown` |
//! | `StillRunning` | not settled: [`RecoveryError::StillRunning`] | | |
//! | no result file, unit not looked at | not settled: [`RecoveryError::UnitNotSeen`] | | |
//!
//! A settled record is ended: it is never listed again. A record already
//! ended is left as it is.

// The app does not call it: the tests are its only callers.
#![cfg_attr(not(test), allow(dead_code))]

use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use rustix::fs::FlockOperation;

use super::entry::{end_of, End};
use super::{
    latest_first, lock, now, record_ids, Folder, Journal, Milestone, Record, Shared, WriteError,
};
use crate::flock::{self, FlockError};
use crate::helper::protocol::{self, HelperMessage, ResultStatus};
use crate::helper::root::{DirRefused, HelperRoot};
use crate::helper::run_dir::{RunBase, RunDirError};
use crate::ident::{ActionId, TransactionId};
use crate::planner::action::{Lane, StoreErrorKind};
use crate::planner::pacman_runner::client::refusal_error;
use crate::planner::HelperFailure;
use crate::private_dir::ensure_private_dir;

/// The folder in `transactions/` whose `flock` lets one instance at a time
/// try to be alone with the journal.
const RECOVERY: &str = "recovery";

/// How a run ended, as its result file says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    Done,
    DoneWithProblems,
    /// The commit started and did not finish: part of it was done.
    Incomplete,
    /// The runner refused before pacman ran, with the failure's word the
    /// app would have shown: this run changed nothing (an earlier step of
    /// the same plan may have).
    Refused(StoreErrorKind),
}

/// What `/run/hyprnux-store/<id>.json` was found to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultSeen {
    /// No file, or no `/run/hyprnux-store` at all (`/run` is emptied at
    /// each boot).
    Absent,
    /// A `result` or `refused` line.
    Ended(RunEnd),
    /// Refused by the check (a link, another owner or mode, too large, the
    /// folder itself untrusted), or not a `result` or `refused` line.
    Unreadable,
}

/// The run's systemd unit, `hyprnux-store-commit-<id>`, as looked up by the
/// caller (read only, no elevation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitSeen {
    Active,
    Gone,
}

/// What was read for the runs the records name: each by its id, a run not
/// in a map was not looked at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Evidence {
    pub results: BTreeMap<TransactionId, ResultSeen>,
    pub units: BTreeMap<TransactionId, UnitSeen>,
}

/// What an interrupted action did, as far as anyone can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// It stopped before any point of no return.
    NothingChanged,
    /// Its run ended after the store did, and said how.
    Ended(RunEnd),
    /// Its run is still going.
    StillRunning,
    /// It may have been done in part: nobody can say.
    Unknown,
}

/// A record that never reached `ended`, with its verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interrupted {
    pub record: Record,
    pub verdict: Verdict,
}

/// Why nothing was read back or settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RecoveryError {
    /// The refusing seam (a test's): nothing is kept.
    #[error("the journal keeps nothing")]
    Inactive,
    /// The folder could not be opened.
    #[error("the journal's folder cannot be opened")]
    NoFolder,
    /// The folder could not be listed.
    #[error("the journal's folder cannot be listed")]
    Unlisted,
    /// Another instance lives, or is reading back.
    #[error("another instance holds the journal")]
    HeldElsewhere,
    /// The folder's locks cannot be taken at all (not "taken elsewhere").
    #[error("the journal's folder cannot be locked")]
    Lock,
    /// No record of that id reads.
    #[error("no such record")]
    Absent,
    /// An action of this session: it is not interrupted.
    #[error("the action runs in this session")]
    Live,
    /// Its run is still going: it ends by itself.
    #[error("the action's run is still going")]
    StillRunning,
    /// Its run left no result file and its unit was not looked at: it may
    /// still be going.
    #[error("the action's run left no result and its unit was not looked at")]
    UnitNotSeen,
    /// The settled record could not be written.
    #[error("the record could not be written")]
    NotWritten,
}

/// What [`Journal::settle`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// The record now says how it ended.
    Settled,
    /// It had ended already: nothing was written.
    AlreadyEnded,
}

/// The records that never reached `ended`, each with its verdict, in the
/// order given. Pure: nothing is read, written or run.
pub fn interrupted(records: &[Record], evidence: &Evidence) -> Vec<Interrupted> {
    records
        .iter()
        .filter(|record| record.milestone != Milestone::Ended)
        .map(|record| Interrupted {
            record: record.clone(),
            verdict: verdict(record, evidence),
        })
        .collect()
}

/// One record's verdict (the module's table).
pub fn verdict(record: &Record, evidence: &Evidence) -> Verdict {
    match (record.lane, record.milestone) {
        // Only the root lane holds its step until `committing` is on disk.
        (Lane::User(_), _) => Verdict::Unknown,
        (Lane::Root, Milestone::Started | Milestone::Accepted) => Verdict::NothingChanged,
        // Not an interrupted record: never listed, never claimed.
        (Lane::Root, Milestone::Ended) => Verdict::Unknown,
        (Lane::Root, Milestone::Committing) => {
            let Some(run) = committing_run(record) else {
                return Verdict::Unknown;
            };
            match evidence.results.get(run) {
                Some(ResultSeen::Ended(end)) => Verdict::Ended(*end),
                Some(ResultSeen::Absent) => match evidence.units.get(run) {
                    Some(UnitSeen::Active) => Verdict::StillRunning,
                    Some(UnitSeen::Gone) | None => Verdict::Unknown,
                },
                Some(ResultSeen::Unreadable) | None => Verdict::Unknown,
            }
        }
    }
}

/// The run that was crossing its point of no return when a root record
/// stopped at `committing`: its `helper`, which for an AUR action must be
/// the install's run (the build's never commits). `None` otherwise.
fn committing_run(record: &Record) -> Option<&TransactionId> {
    let helper = record.helper.as_ref()?;
    match &record.aur {
        None => Some(helper),
        Some(aur) => (aur.install.as_ref() == Some(helper)).then_some(helper),
    }
}

/// The run whose result file says how a record ended: a root record's that
/// stopped at `committing` ([`committing_run`]). `None` for any other.
fn run_to_read(record: &Record) -> Option<&TransactionId> {
    (record.lane == Lane::Root && record.milestone == Milestone::Committing)
        .then(|| committing_run(record))
        .flatten()
}

/// How a record settled with this verdict ends (the module's table): as the
/// action's own end would have been written ([`end_of`]), past its point of
/// no return unless nothing changed. `None` for a run still going.
fn settled_end(verdict: Verdict) -> Option<End> {
    let unsettled = Err(StoreErrorKind::Helper(HelperFailure::Unsettled));
    let (outcome, crossed) = match verdict {
        Verdict::StillRunning => return None,
        Verdict::NothingChanged => (unsettled, false),
        Verdict::Unknown => (unsettled, true),
        Verdict::Ended(RunEnd::Done) => (Ok(false), true),
        Verdict::Ended(RunEnd::DoneWithProblems) => (Ok(true), true),
        Verdict::Ended(RunEnd::Incomplete) => {
            (Err(StoreErrorKind::Helper(HelperFailure::Incomplete)), true)
        }
        Verdict::Ended(RunEnd::Refused(kind)) => (Err(kind), true),
    };
    Some(end_of(outcome, crossed, false))
}

/// What the result file of `run` is, read by the helper's own check from
/// `base`, `/run/hyprnux-store` as [`RunBase::reopen`] found it: missing (a
/// reboot), every file is absent; refused, every file is unreadable.
fn read_result(base: &Result<RunBase, RunDirError>, run: &TransactionId) -> ResultSeen {
    let base = match base {
        Ok(base) => base,
        Err(RunDirError::Dir(DirRefused::Missing(_))) => return ResultSeen::Absent,
        Err(_) => return ResultSeen::Unreadable,
    };
    match base.read_result(run) {
        Ok(None) => ResultSeen::Absent,
        Ok(Some(bytes)) => match protocol::parse::<HelperMessage>(&bytes) {
            Ok(HelperMessage::Result(result)) => ResultSeen::Ended(match result.status {
                ResultStatus::Done => RunEnd::Done,
                ResultStatus::DoneWithProblems => RunEnd::DoneWithProblems,
                ResultStatus::Incomplete => RunEnd::Incomplete,
            }),
            Ok(HelperMessage::Refused(refusal)) => ResultSeen::Ended(RunEnd::Refused(
                StoreErrorKind::from(&refusal_error(&refusal)),
            )),
            Ok(_) | Err(_) => ResultSeen::Unreadable,
        },
        Err(_) => ResultSeen::Unreadable,
    }
}

/// This instance alone with the folder: the `flock` of `recovery/`, and
/// its own lock on `transactions/` exclusive. Dropped, the lock on
/// `transactions/` goes back to shared, then `recovery/` is let go.
struct Alone {
    folder: Arc<Folder>,
    recovery: OwnedFd,
}

impl Drop for Alone {
    fn drop(&mut self) {
        give_back(&self.folder);
        let_go(&self.recovery);
    }
}

/// Lets the `flock` of `recovery/` go before its descriptor closes (module
/// docs).
fn let_go(recovery: &OwnedFd) {
    flock::unlock(recovery);
}

/// Takes this instance's shared lock on `transactions/` again, after it was
/// turned exclusive or after a refusal let it go. Never waits for long:
/// only the holder of `recovery/`, this instance, ever holds it exclusive.
/// Should it fail, this instance never reads back again.
fn give_back(folder: &Folder) {
    if flock::wait_at_most(
        &folder.fd,
        FlockOperation::NonBlockingLockShared,
        flock::BRIEF_WAIT,
    )
    .is_err()
    {
        folder.alive.store(false, Ordering::SeqCst);
    }
}

impl Shared {
    /// This instance alone with the folder (module docs), or why not.
    fn alone(&self, folder: &Arc<Folder>) -> Result<Alone, RecoveryError> {
        if !folder.alive.load(Ordering::SeqCst) {
            return Err(RecoveryError::Lock);
        }
        let path = folder.path.join(RECOVERY);
        let recovery = ensure_private_dir(&folder.fd, RECOVERY, self.owner(folder), &path)
            .map_err(|_| RecoveryError::NoFolder)?;
        match flock::try_lock(&recovery, FlockOperation::NonBlockingLockExclusive) {
            Ok(true) => {}
            Ok(false) => return Err(RecoveryError::HeldElsewhere),
            Err(_) => return Err(RecoveryError::Lock),
        }
        // Linux lets the shared lock go before it tries: a refusal leaves
        // none until `give_back` (module docs).
        match flock::try_lock(&folder.fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(true) => Ok(Alone {
                folder: Arc::clone(folder),
                recovery,
            }),
            Ok(false) => {
                give_back(folder);
                let_go(&recovery);
                Err(RecoveryError::HeldElsewhere)
            }
            Err(_) => {
                give_back(folder);
                let_go(&recovery);
                Err(RecoveryError::Lock)
            }
        }
    }
}

impl Journal {
    /// The folder, opened, for reading back or settling: one whose shared
    /// lock was not taken in time is held by a recovery elsewhere.
    fn recovery_folder(&self) -> Result<(&Arc<Shared>, Arc<Folder>), RecoveryError> {
        let shared = self.shared.as_ref().ok_or(RecoveryError::Inactive)?;
        let folder = shared.folder().map_err(|error| match error {
            WriteError::Lock(FlockError::TimedOut(_)) => RecoveryError::HeldElsewhere,
            _ => RecoveryError::NoFolder,
        })?;
        Ok((shared, folder))
    }

    /// The interrupted actions an earlier session left, the latest started
    /// first, with their verdicts: the records read back, the result files
    /// of the runs they name read under `root` (`/` but in the tests), then
    /// [`interrupted`]. No unit is looked at here. Only while no other
    /// instance lives (module docs). File work: off the app's thread.
    pub fn recovery(&self, root: &HelperRoot) -> Result<Vec<Interrupted>, RecoveryError> {
        let (shared, folder) = self.recovery_folder()?;
        let _alone = shared.alone(&folder)?;
        let ids = record_ids(&folder).map_err(|_| RecoveryError::Unlisted)?;
        #[cfg(test)]
        if let Some(listed) = lock(&shared.listed).take() {
            listed();
        }
        // Read after the listing: an action of this session that wrote
        // before it was listed is in it unless it has ended, and then its
        // record, read below, says so.
        let live = lock(&shared.live).clone();
        let mut records: Vec<Record> = ids
            .iter()
            .filter(|id| !live.contains(id))
            .filter_map(|id| shared.read_record(&folder, id))
            .filter(|record| record.milestone != Milestone::Ended)
            .collect();
        latest_first(&mut records);
        let mut evidence = Evidence::default();
        let runs: Vec<&TransactionId> = records.iter().filter_map(run_to_read).collect();
        if !runs.is_empty() {
            // `/run/hyprnux-store`, opened once by the helper's own chain.
            let base = RunBase::reopen(root);
            for run in runs {
                evidence
                    .results
                    .insert(run.clone(), read_result(&base, run));
            }
        }
        Ok(interrupted(&records, &evidence))
    }

    /// Settles the interrupted action `id` (module docs): its record says
    /// from now on how it ended, from the record and its run's result file
    /// read again under `root`, and `unit`, the run's unit as the caller saw
    /// it (`None`: not looked at). Only while no other instance lives, never
    /// for an action of this session nor for a run still going, and never
    /// for a run that left no result file while its unit was not looked at.
    pub fn settle(
        &self,
        root: &HelperRoot,
        id: &ActionId,
        unit: Option<UnitSeen>,
    ) -> Result<Settled, RecoveryError> {
        let (shared, folder) = self.recovery_folder()?;
        let _alone = shared.alone(&folder)?;
        if lock(&shared.live).contains(id) {
            return Err(RecoveryError::Live);
        }
        let mut record = shared
            .read_record(&folder, id)
            .ok_or(RecoveryError::Absent)?;
        if record.milestone == Milestone::Ended {
            return Ok(Settled::AlreadyEnded);
        }
        let mut evidence = Evidence::default();
        if let Some(run) = run_to_read(&record) {
            let seen = read_result(&RunBase::reopen(root), run);
            // Only the unit tells a run still going from one that stopped
            // half way (module docs).
            if seen == ResultSeen::Absent && unit.is_none() {
                return Err(RecoveryError::UnitNotSeen);
            }
            evidence.results.insert(run.clone(), seen);
            evidence.units.extend(unit.map(|unit| (run.clone(), unit)));
        }
        let (state, failure, changed) =
            settled_end(verdict(&record, &evidence)).ok_or(RecoveryError::StillRunning)?;
        record.milestone = Milestone::Ended;
        record.ended_at = Some(now());
        record.state = Some(state);
        record.failure = failure;
        record.changed = changed;
        shared
            .write_record(&record, Milestone::Ended)
            .map_err(|_| RecoveryError::NotWritten)?;
        Ok(Settled::Settled)
    }
}

#[cfg(test)]
mod tests;
