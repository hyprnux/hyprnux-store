//! What an action shows while it runs, folded from its reports.
//!
//! The engine keeps only what moves an action's state (the password,
//! `Cancellable`, the first report): a phase, a step, the bytes, a line of
//! output and the wait for another package manager's lock are display only,
//! so the app folds them here, before the engine sees the event. At the end
//! the steps' reports ([`StepEnd`]) are kept, for the end text and its
//! Advanced lines; the engine keeps none.

use std::collections::VecDeque;

use super::AurShown;
use crate::helper::aur::protocol::AurPhaseMessage;
use crate::planner::action::ActionState;
use crate::planner::aur_runner::{AskId, AurProgress};
use crate::planner::engine::Ended;
use crate::planner::local_runner::{LocalPhase, LocalProgress};
use crate::planner::{Phase, Progress, StepEnd, StoreError};

/// How many lines of output an action keeps for Advanced's log: the
/// oldest drop past it, so a long build cannot grow the window's memory.
pub const OUTPUT_LINES: usize = 2_000;

/// One action's display state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Display {
    /// The last phase reported.
    pub phase: Option<Phase>,
    /// The step started last: its index in the plan and the plan's count.
    pub step: Option<(usize, usize)>,
    /// Bytes downloaded by the step, against its total when known.
    pub bytes: Option<(u64, Option<u64>)>,
    /// A root step waits for another package manager to let go of its lock:
    /// until the next phase, the password prompt or a point of no return.
    pub waiting_for_lock: bool,
    /// The last line of output, for Advanced.
    pub last_line: Option<String>,
    /// The output so far, oldest first, at most [`OUTPUT_LINES`] lines:
    /// what the Activity screen's log shows in Advanced.
    pub output: VecDeque<String>,
    /// How many lines the bound dropped off the front of `output`, so a
    /// reader tells which lines it has taken already.
    pub output_dropped: usize,
    /// What each step left to report, once the action ended well.
    pub ends: Vec<StepEnd>,
    /// The person closed the password dialog: an end the state alone does
    /// not tell from a Cancel.
    pub password_dismissed: bool,
    /// A Cancel was answered "too late": the button stays off, with why.
    pub too_late: bool,
    /// An AUR action: what was reviewed, for Advanced.
    pub aur: Option<AurShown>,
    /// The last phase of an AUR build or its install, and its node.
    pub aur_phase: Option<AurPhaseMessage>,
    /// The last phase of a local AUR run (built under the person's own
    /// account).
    pub local_phase: Option<LocalPhase>,
    /// An AUR action waits on the person's answer to its confirm.
    pub asking: bool,
    /// A root run waits on the person's « Update keys » for the keyring
    /// offer this question asks: until it is answered, the next phase, a
    /// point of no return or the end.
    pub keyring: Option<AskId>,
    /// That offer reloads the system's keys from the installed key
    /// packages (the keyring is current): Advanced says so instead.
    pub keyring_repair: bool,
    /// The action installs a Flatpak app: when its plan changed or went
    /// stale, the end says the app changed since the review.
    #[cfg(feature = "net")]
    pub flatpak_install: bool,
    /// A Flatpak change for everyone was refused (this account, or
    /// polkit): the end says so in its own sentence. Like a dismissed
    /// password, the state alone does not tell it.
    #[cfg(feature = "net")]
    pub flatpak_everyone_refused: bool,
}

impl Display {
    /// The keyring question an action in `state` shows, the one its
    /// « Mettre à jour les clés » answers: only while it runs, before any
    /// point of no return, with no cancel under way and no lock awaited.
    pub fn keyring_asked(&self, state: &ActionState) -> Option<AskId> {
        match state {
            ActionState::Running { critical: false } if !self.waiting_for_lock => self.keyring,
            _ => None,
        }
    }

    /// Folds one report in.
    pub fn fold(&mut self, progress: &Progress) {
        match progress {
            Progress::Phase(phase) => {
                self.phase = Some(*phase);
                self.waiting_for_lock = false;
                self.keyring = None;
            }
            Progress::Step { done, total } => {
                self.step = Some((*done, *total));
                // A new step downloads its own bytes.
                self.bytes = None;
            }
            Progress::Bytes { done, total } => self.bytes = Some((*done, *total)),
            Progress::Line(line) => {
                self.last_line = Some(line.clone());
                if self.output.len() == OUTPUT_LINES {
                    self.output.pop_front();
                    self.output_dropped += 1;
                }
                self.output.push_back(line.clone());
            }
            Progress::WaitingForLock => self.waiting_for_lock = true,
            // The lock was let go: the step went on to the prompt or past
            // its point of no return.
            Progress::Password(_) | Progress::Cancellable(_) => {
                self.waiting_for_lock = false;
                self.asking = false;
                self.keyring = None;
            }
            Progress::KeyringOffer { ask, repair } => {
                self.keyring = Some(*ask);
                self.keyring_repair = *repair;
            }
            // The helper's own words are the headless stream's.
            Progress::OutputTruncated
            | Progress::Accepted(_)
            | Progress::KeyringInstall
            | Progress::Helper(_) => {}
            Progress::Aur(AurProgress::Phase(phase)) => {
                self.aur_phase = Some(*phase);
                self.waiting_for_lock = false;
                self.asking = false;
            }
            Progress::Aur(
                AurProgress::ConfirmBuild { .. } | AurProgress::ConfirmInstall { .. },
            ) => {
                self.asking = true;
            }
            Progress::Aur(AurProgress::Built(_)) => {}
            Progress::Local(LocalProgress::Phase(phase)) => {
                self.local_phase = Some(*phase);
                self.waiting_for_lock = false;
                self.asking = false;
            }
            Progress::Local(
                LocalProgress::ConfirmDeps { .. }
                | LocalProgress::ConfirmPackage { .. }
                | LocalProgress::ConfirmRemove { .. },
            ) => {
                self.asking = true;
            }
            Progress::Local(LocalProgress::Removed) => {}
        }
    }

    /// Folds the action's end in: the steps' reports of an end that went
    /// well, and a dismissed password.
    pub fn end(&mut self, result: &Result<Ended, StoreError>) {
        self.waiting_for_lock = false;
        self.asking = false;
        self.keyring = None;
        match result {
            Ok(ended) => self.ends = ended.steps.clone(),
            Err(StoreError::PasswordDismissed) => self.password_dismissed = true,
            #[cfg(feature = "net")]
            Err(StoreError::Backend(crate::backend::types::BackendError::Refused(why)))
                if why == crate::planner::flatpak_runner::EVERYONE_REFUSED =>
            {
                self.flatpak_everyone_refused = true;
            }
            Err(_) => {}
        }
    }

    /// How many lines of output came so far, the dropped ones included: a
    /// line's place in the whole output is its index here.
    pub fn output_total(&self) -> usize {
        self.output_dropped + self.output.len()
    }

    /// The share downloaded, when the step said how much it downloads.
    pub fn fraction(&self) -> Option<f32> {
        match self.bytes {
            Some((done, Some(total))) if total > 0 => Some((done as f64 / total as f64) as f32),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::sim::fixtures::name;

    #[test]
    fn fold_waiting_for_lock_then_phase() {
        let mut display = Display::default();
        display.fold(&Progress::WaitingForLock);
        assert!(display.waiting_for_lock);
        // A line of output is no news of the lock.
        display.fold(&Progress::Line("still waiting".into()));
        assert!(display.waiting_for_lock);
        display.fold(&Progress::Phase(Phase::Preparing));
        assert!(!display.waiting_for_lock);
        assert_eq!(display.phase, Some(Phase::Preparing));

        // The prompt also says the lock is free.
        display.fold(&Progress::WaitingForLock);
        display.fold(&Progress::Password(crate::planner::PasswordStep::Asked));
        assert!(!display.waiting_for_lock);
    }

    #[test]
    fn an_aur_question_shows_until_the_next_phase_or_the_end() {
        use crate::helper::aur::protocol::AurPhase;
        let phase =
            |phase| Progress::Aur(AurProgress::Phase(AurPhaseMessage { phase, node: None }));
        let mut display = Display::default();
        display.fold(&phase(AurPhase::Fetching));
        assert_eq!(display.aur_phase.map(|m| m.phase), Some(AurPhase::Fetching));
        let plan = crate::ui::review::aur_confirm::tests::plan(&[]);
        display.fold(&Progress::Aur(AurProgress::ConfirmBuild {
            ask: crate::planner::aur_runner::AskId(1),
            plan: Box::new(plan),
        }));
        assert!(display.asking);
        display.fold(&phase(AurPhase::Building));
        assert!(!display.asking);
        display.fold(&Progress::Aur(AurProgress::ConfirmInstall {
            ask: crate::planner::aur_runner::AskId(2),
            outcome: Box::new(crate::ui::review::aur_confirm::tests::outcome()),
        }));
        assert!(display.asking);
        display.end(&Err(StoreError::Cancelled));
        assert!(!display.asking);
    }

    #[test]
    fn the_output_keeps_the_last_lines_and_counts_the_dropped_ones() {
        let mut display = Display::default();
        for n in 0..OUTPUT_LINES + 3 {
            display.fold(&Progress::Line(format!("line {n}")));
        }
        assert_eq!(display.output.len(), OUTPUT_LINES);
        assert_eq!(display.output_dropped, 3);
        assert_eq!(display.output_total(), OUTPUT_LINES + 3);
        assert_eq!(display.output.front().unwrap(), "line 3");
        assert_eq!(
            display.last_line.as_deref(),
            Some(&*format!("line {}", OUTPUT_LINES + 2))
        );
    }

    #[test]
    fn a_step_starts_its_bytes_again() {
        let mut display = Display::default();
        display.fold(&Progress::Step { done: 0, total: 2 });
        display.fold(&Progress::Bytes {
            done: 50,
            total: Some(200),
        });
        assert_eq!(display.fraction(), Some(0.25));
        display.fold(&Progress::Step { done: 1, total: 2 });
        assert_eq!(display.fraction(), None);
        display.fold(&Progress::Bytes {
            done: 5,
            total: None,
        });
        assert_eq!(display.fraction(), None, "no total: no share");
    }

    #[test]
    fn the_end_keeps_the_steps_reports_and_the_dismissed_password() {
        let mut display = Display::default();
        let step = StepEnd {
            changed: vec![name("vlc")],
            ..StepEnd::default()
        };
        display.end(&Ok(Ended {
            problems: false,
            steps: vec![step.clone()],
        }));
        assert_eq!(display.ends, [step]);

        let mut dismissed = Display::default();
        dismissed.end(&Err(StoreError::PasswordDismissed));
        assert!(dismissed.password_dismissed && dismissed.ends.is_empty());
    }
}
