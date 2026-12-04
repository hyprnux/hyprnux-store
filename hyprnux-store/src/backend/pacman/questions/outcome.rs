//! What a guarded run came to: the guard's final verdict and the commit
//! report read together, the one place the two meet.
//!
//! pacman's exit code never proves a change: it exits 0 too when it had
//! nothing to do, or when it skipped a target whose question the guard
//! refused. So the guard's refusal wins over the exit code: the guard closed
//! stdin without a yes to the installation question, which pacman (run
//! without `--noconfirm`) cannot pass without, so nothing was installed.
//! Only a transcript that contradicts it (pacman read yes to that question
//! and exited 0) leaves the run unproven. A change is claimed only when the
//! guard confirmed the plan, pacman's confirmation line shows it read that
//! yes, and it exited 0; the root helper then rereads the local database
//! before it reports anything as changed.

use super::commit::{CommitReport, Ending};
use super::guard::{GuardRefusal, GuardVerdict};
use super::refusal::{Chosen, OutputProblem, Refusal};

/// What a guarded commit (or keyring install) came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The guard confirmed the plan, pacman read that yes and exited 0: the
    /// only outcome that claims a change, still to be checked against the
    /// local database. `chosen` lists the questions pacman answered itself;
    /// `output_problem` only says the report may be incomplete, the claim
    /// stands on the guard's yes and the confirmation line.
    Committed {
        chosen: Vec<Chosen>,
        ignored_lines: usize,
        output_problem: Option<OutputProblem>,
    },
    /// The guard never answered and pacman said there was nothing to do, in
    /// a transcript read whole: nothing changed.
    NothingToDo,
    /// The guard said no: nothing changed, whatever the exit code. `pacman`
    /// is why pacman stopped when it did (`None` when it exited 0).
    Refused {
        guard: GuardRefusal,
        pacman: Option<Refusal>,
    },
    /// pacman stopped on its own; [`Refusal::leaves_system_unchanged`] says
    /// whether nothing changed.
    Aborted(Refusal),
    /// pacman exited 0 but its lines and the guard's verdict do not agree on
    /// a change or on nothing to do: no confirmation line after the guard's
    /// yes, a yes the guard never gave or refused (`guard` then holds its
    /// reason), or "nothing to do" in a transcript that could not be read
    /// whole (only there does an `output_problem` make a run unproven).
    /// Neither is claimed; the helper's reread of the local database tells.
    Unproven {
        chosen: Vec<Chosen>,
        output_problem: Option<OutputProblem>,
        guard: Option<GuardRefusal>,
    },
}

impl CommitOutcome {
    /// Whether the outcome claims that the system changed.
    pub fn claims_change(&self) -> bool {
        matches!(self, Self::Committed { .. })
    }
}

/// Reads the guard's final `verdict` and the [`CommitReport`] of the same
/// run together. See the module documentation for the rule.
pub fn commit_outcome(verdict: &GuardVerdict, report: CommitReport) -> CommitOutcome {
    let (chosen, ignored_lines, output_problem, ending) = match (verdict, report) {
        // pacman read a yes the guard refused to give: a contradiction, not
        // a refusal that can promise nothing changed.
        (
            GuardVerdict::Refused(why),
            CommitReport::Done {
                chosen,
                output_problem,
                ending: Ending::Proceeded,
                ..
            },
        ) => {
            return CommitOutcome::Unproven {
                chosen,
                output_problem,
                guard: Some(why.clone()),
            }
        }
        (GuardVerdict::Refused(why), report) => {
            return CommitOutcome::Refused {
                guard: why.clone(),
                pacman: match report {
                    CommitReport::Aborted(refusal) => Some(refusal),
                    CommitReport::Done { .. } => None,
                },
            }
        }
        (_, CommitReport::Aborted(refusal)) => return CommitOutcome::Aborted(refusal),
        (
            _,
            CommitReport::Done {
                chosen,
                ignored_lines,
                output_problem,
                ending,
            },
        ) => (chosen, ignored_lines, output_problem, ending),
    };
    match (verdict, ending) {
        (GuardVerdict::Confirmed, Ending::Proceeded) => CommitOutcome::Committed {
            chosen,
            ignored_lines,
            output_problem,
        },
        (GuardVerdict::NotAsked, Ending::NothingToDo) if output_problem.is_none() => {
            CommitOutcome::NothingToDo
        }
        _ => CommitOutcome::Unproven {
            chosen,
            output_problem,
            guard: None,
        },
    }
}
