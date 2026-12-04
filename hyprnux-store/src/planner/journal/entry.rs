//! One action's live recorder: the [`Entry`] its thread writes through,
//! its saves, and the output's lines as they will be written.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};

use super::{
    lock, now, AurRecord, EndState, IntentKind, Kind, Milestone, Origin, OutLine, OutputSize,
    Record, Shared, TransactionRecord, OUTPUT_MAX, VERSION,
};
use crate::backend::transaction::Transaction;
use crate::ident::{ActionId, PackageName, SourceId};
use crate::planner::action::{Changed, Lane, StoreErrorKind};
use crate::planner::engine::Ended;
use crate::planner::job::Recorder;
use crate::planner::{HelperFailure, Progress, StoreError};

/// The last line of an output that was cut.
pub(super) const TRUNCATED_LINE: &[u8] = b"{\"truncated\":true}\n";

/// One action's recorder: what its thread writes, and when (module docs).
pub struct Entry {
    pub(super) shared: Arc<Shared>,
    pub(super) id: ActionId,
    pub(super) lane: Lane,
    pub(super) intent: IntentKind,
    pub(super) state: Mutex<EntryState>,
}

#[derive(Default)]
pub(super) struct EntryState {
    /// What the next write writes; `None` until the action started.
    pub(super) record: Option<Record>,
    /// The record as it is now is on disk, flushed.
    on_disk: bool,
    /// A point of no return was reported.
    crossed: bool,
    /// The only point of no return reported so far guards a download that
    /// changes nothing installed: a Flatpak install until a step ends, as
    /// [`Marks::download_only`](crate::planner::action::Marks::download_only)
    /// for the engine.
    download_only: bool,
    output: OutputBuffer,
    ended: bool,
}

/// The output as it will be written: JSON Lines, held to [`OUTPUT_MAX`]
/// with room left for the mark.
#[derive(Default)]
pub(super) struct OutputBuffer {
    bytes: Vec<u8>,
    lines: u64,
    pub(super) truncated: bool,
}

impl OutputBuffer {
    pub(super) fn push(&mut self, text: &str) {
        if self.truncated {
            return;
        }
        let line = OutLine {
            t: Some(text.to_string()),
            truncated: false,
        };
        let Ok(mut encoded) = serde_json::to_vec(&line) else {
            self.truncated = true;
            return;
        };
        encoded.push(b'\n');
        if self.bytes.len() + encoded.len() + TRUNCATED_LINE.len() > OUTPUT_MAX {
            self.truncated = true;
            return;
        }
        self.bytes.extend_from_slice(&encoded);
        self.lines += 1;
    }

    /// The file's bytes, the mark last when something was dropped.
    pub(super) fn finish(mut self) -> (Vec<u8>, OutputSize) {
        if self.truncated {
            self.bytes.extend_from_slice(TRUNCATED_LINE);
        }
        let size = OutputSize {
            lines: self.lines,
            bytes: self.bytes.len() as u64,
            truncated: self.truncated,
        };
        (self.bytes, size)
    }
}

/// How a record says an action ended: its state, failure word and what
/// changed.
pub(super) type End = (EndState, Option<StoreErrorKind>, Option<Changed>);

/// How an action ended, as its record says, from what its thread returned:
/// the end rows of the transition table, as the thread sees them.
pub(super) fn ending(result: &Result<Ended, StoreError>, crossed: bool, cancel_asked: bool) -> End {
    let outcome = match result {
        Ok(ended) => Ok(ended.problems),
        Err(error) => Err(StoreErrorKind::from(error)),
    };
    end_of(outcome, crossed, cancel_asked)
}

/// [`ending`] by the end's word: `Ok(problems)` for a run to its end, else
/// the failure's word. Also how a settled record ends
/// ([`recovery`](super::recovery)).
pub(super) fn end_of(
    outcome: Result<bool, StoreErrorKind>,
    crossed: bool,
    cancel_asked: bool,
) -> End {
    let kind = match outcome {
        Ok(false) => return (EndState::Done, None, None),
        Ok(true) => return (EndState::DoneWithProblems, None, None),
        Err(kind) => kind,
    };
    let kind = match kind {
        // A plan that changed while the person was cancelling: the cancel
        // wins, as in the engine.
        StoreErrorKind::PlanChanged if cancel_asked => StoreErrorKind::Cancelled,
        kind => kind,
    };
    let stopped = matches!(
        kind,
        StoreErrorKind::Cancelled | StoreErrorKind::PasswordDismissed | StoreErrorKind::NotRecorded
    );
    let changed = match (crossed, stopped, kind) {
        (false, _, _) => Changed::Nothing,
        (true, true, _) => Changed::Partial,
        // The root helper said how far its run went: a commit that did not
        // finish did part of it; one it could not report on, nobody knows;
        // any other end of its run came before its own point of no return
        // (the helper refuses before it writes), and a plan out of date is
        // refused before the commit.
        (true, false, StoreErrorKind::Helper(HelperFailure::Incomplete)) => Changed::Partial,
        (true, false, StoreErrorKind::Helper(HelperFailure::Unsettled)) => Changed::Unknown,
        (true, false, StoreErrorKind::Helper(_) | StoreErrorKind::StalePlan) => Changed::Nothing,
        (true, false, _) => Changed::Unknown,
    };
    let state = if stopped {
        EndState::Cancelled
    } else {
        EndState::Failed
    };
    (state, Some(kind), Some(changed))
}

impl Entry {
    pub(super) fn lock(&self) -> MutexGuard<'_, EntryState> {
        lock(&self.state)
    }

    /// The action left its queue: its record, with the plan reviewed.
    pub fn started(&self, plan: &Transaction) {
        self.start(TransactionRecord::of(plan), None, None);
    }

    /// The same, for an action `origin` started without the window.
    pub fn started_by(&self, plan: &Transaction, origin: Origin) {
        self.start(TransactionRecord::of(plan), None, Some(origin));
    }

    /// An AUR action left its queue: its record, with what it installs and
    /// whether a node builds with the network.
    pub fn started_aur(&self, packages: &[PackageName], network: bool) {
        let aur = AurRecord {
            packages: packages.to_vec(),
            network,
            build: None,
            install: None,
        };
        self.start(TransactionRecord::aur(), Some(aur), None);
    }

    fn start(&self, plan: TransactionRecord, aur: Option<AurRecord>, origin: Option<Origin>) {
        let mut state = self.lock();
        state.download_only =
            self.lane == Lane::User(SourceId::Flatpak) && self.intent == IntentKind::Install;
        state.record = Some(Record {
            version: VERSION,
            id: self.id.clone(),
            lane: self.lane,
            intent: self.intent,
            started_at: now(),
            ended_at: None,
            milestone: Milestone::Started,
            helper: None,
            plan,
            state: None,
            failure: None,
            changed: None,
            output: None,
            aur,
            origin,
        });
        self.save(&mut state, Milestone::Started);
    }

    /// The action's thread is done: the output, then the record with how
    /// it ended, then the folder is pruned. `cancel_asked`: the request to
    /// stop had come.
    pub fn ended(&self, result: &Result<Ended, StoreError>, cancel_asked: bool) {
        let mut state = self.lock();
        if state.ended {
            return;
        }
        state.ended = true;
        let (bytes, size) = std::mem::take(&mut state.output).finish();
        let kept = self
            .shared
            .write(&self.id, Kind::Output, Milestone::Ended, &bytes)
            .is_ok();
        if !kept {
            self.shared.failed_writes.fetch_add(1, Ordering::Relaxed);
        }
        // A plan that changed before a Flatpak install deployed: the
        // download's crossing applied nothing, and the engine says it is a
        // plan to review again, not an end that changed the system.
        let unapplied = state.download_only
            && !cancel_asked
            && matches!(result, Err(StoreError::PlanChanged(_)));
        let (end, failure, changed) = ending(result, state.crossed && !unapplied, cancel_asked);
        if let Some(record) = &mut state.record {
            record.milestone = Milestone::Ended;
            record.ended_at = Some(now());
            record.state = Some(end);
            record.failure = failure;
            record.changed = changed;
            record.output = kept.then_some(size);
        }
        self.save(&mut state, Milestone::Ended);
        drop(state);
        lock(&self.shared.live).remove(&self.id);
        if let Ok(folder) = self.shared.folder() {
            self.shared.prune(&folder);
        }
    }

    /// Writes the record as it is now; whether it is on disk. A failure is
    /// counted.
    fn save(&self, state: &mut EntryState, milestone: Milestone) -> bool {
        let written = match &state.record {
            Some(record) => self.shared.write_record(record, milestone).is_ok(),
            None => false,
        };
        state.on_disk = written;
        if !written {
            self.shared.failed_writes.fetch_add(1, Ordering::Relaxed);
        }
        written
    }
}

impl Recorder for Entry {
    fn record(&self, report: &Progress) -> Result<(), StoreError> {
        let mut state = self.lock();
        match report {
            Progress::Accepted(helper) => {
                if let Some(record) = &mut state.record {
                    record.helper = Some(helper.clone());
                    // An AUR action's first run is its build, the second
                    // its install.
                    if let Some(aur) = &mut record.aur {
                        let run = if aur.build.is_none() {
                            &mut aur.build
                        } else {
                            &mut aur.install
                        };
                        *run = Some(helper.clone());
                    }
                    record.milestone = record.milestone.max(Milestone::Accepted);
                }
                self.save(&mut state, Milestone::Accepted);
            }
            Progress::Cancellable(false) => {
                let committing = state
                    .record
                    .as_ref()
                    .is_some_and(|record| record.milestone == Milestone::Committing);
                // On disk already, with the helper it names now.
                if committing && state.on_disk {
                    state.crossed = true;
                    return Ok(());
                }
                let before = state.record.as_ref().map(|record| record.milestone);
                if let Some(record) = &mut state.record {
                    record.milestone = Milestone::Committing;
                }
                if !self.save(&mut state, Milestone::Committing) && self.lane == Lane::Root {
                    // The runner stops here, before its point of no return:
                    // the record keeps the milestone it had, so that no
                    // later write says it got that far.
                    if let (Some(record), Some(before)) = (&mut state.record, before) {
                        record.milestone = before;
                    }
                    return Err(StoreError::NotRecorded);
                }
                state.crossed = true;
            }
            Progress::Line(text) => state.output.push(text),
            Progress::OutputTruncated => state.output.truncated = true,
            // The steps before this one ended: what a later step applies is
            // no longer a download that changed nothing.
            Progress::Step { done, .. } if *done > 0 => state.download_only = false,
            Progress::Phase(_)
            | Progress::Step { .. }
            | Progress::Bytes { .. }
            | Progress::Cancellable(true)
            | Progress::Password(_)
            | Progress::KeyringInstall
            | Progress::KeyringOffer { .. }
            | Progress::WaitingForLock => {}
            Progress::Aur(_) | Progress::Local(_) | Progress::Helper(_) => {}
        }
        Ok(())
    }
}

impl Drop for Entry {
    /// A thread that panicked never said how it ended: the record says the
    /// action was lost, as the engine does.
    fn drop(&mut self) {
        let lost = {
            let state = self.lock();
            state.record.is_some() && !state.ended
        };
        if lost {
            self.ended(&Err(StoreError::JobLost), false);
        } else {
            lock(&self.shared.live).remove(&self.id);
        }
    }
}
