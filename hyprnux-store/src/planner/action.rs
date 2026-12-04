//! One action the store runs for a click, and the states it goes through.
//!
//! An [`Action`] is what a person asked for (an [`Intent`]), the plan they
//! reviewed, the [`Lane`] it waits in and its [`ActionState`]. Nothing here
//! runs anything, reads a file or starts a thread: the engine drives an
//! action by feeding it [`Input`]s, and [`ActionState::next`] is the one
//! place that says which state follows which. A pair it does not list is
//! [`Refused`], so no code path can reach a state by a side door.
//!
//! The transitions, one row each (`*` = whatever the marks say):
//!
//! | From | Input | To |
//! |---|---|---|
//! | `Queued` | `Start` | `Planning` |
//! | `Queued` | `Cancel` | `Cancelled { Nothing }` |
//! | `Planning` | `PasswordAsked` | `WaitingForPassword` |
//! | `Planning` | `Executing` | `Running { critical: false }` |
//! | `Planning` | `PlanChanged` | `Failed(PlanChanged)` |
//! | `Planning` | `Cancel` | `Cancelling` |
//! | `Planning` | `Failed` | `Failed(Store)` |
//! | `WaitingForPassword` | `PasswordGiven` | `Running { critical: false }` |
//! | `WaitingForPassword` | `PasswordDismissed` | `Cancelled { * }` |
//! | `WaitingForPassword` | `Cancel` | `Cancelling` |
//! | `WaitingForPassword` | `Failed` | `Failed(Store)` |
//! | `Running { false }` | `Cancellable(false)` | `Running { true }`, not the keyring's alone |
//! | `Running { false }` | `KeyringInstall` | `Running { true }`, the keyring's alone if nothing crossed before |
//! | `Running { true }` | `Cancellable(true)` | `Running { false }` |
//! | `Running { _ }` | `PasswordAsked` | `WaitingForPassword` |
//! | `Running { false }` | `Cancel` | `Cancelling` |
//! | `Running { true }` | `Cancel` | `Running { true }`, cancel refused (again if it already is) |
//! | `Running { true }` | `Cancellable(false)`, `KeyringInstall` | unchanged |
//! | `Running { false }` | `Cancellable(true)` | unchanged |
//! | `Running { _ }` | `Executing` | unchanged |
//! | `Running { _ }` | `StepEnded` | unchanged, and a download's crossing no longer excuses a plan that changed |
//! | `Running { _ }` | `PlanChanged`, nothing applied | `Failed(PlanChanged)` |
//! | `Running { _ }` | `Done` | `Done` |
//! | `Running { _ }` | `Failed(Cancelled)` | `Cancelled { * }` |
//! | `Running { _ }` | `Failed(NotRecorded)` | `Cancelled { * }`, not recorded |
//! | `Running { _ }` | `Failed(other)` | `Failed(Store)` |
//! | `Cancelling` | `Cancellable(false)` | `Running { true }`, cancel refused, not the keyring's alone |
//! | `Cancelling` | `KeyringInstall` | `Running { true }`, cancel refused, the keyring's alone if nothing crossed before |
//! | `Cancelling` | `Executing`, `PasswordAsked`, `PasswordGiven`, `Cancellable(true)`, `StepEnded` | unchanged |
//! | `Cancelling` | `PasswordDismissed` | `Cancelled { * }` |
//! | `Cancelling` | `Failed(Cancelled)` | `Cancelled { * }` |
//! | `Cancelling` | `Failed(NotRecorded)` | `Cancelled { * }`, not recorded |
//! | `Cancelling` | `Done` | `Done` |
//! | `Cancelling` | `Failed(other)` | `Failed(Store)` |
//! | not final | `Lost` | `Failed(Lost { * })` |
//! | `Done`, `Failed`, `Cancelled` | anything | refused |
//!
//! A report that repeats the state (the second step of a plan crossing its
//! point of no return again, an `Executing` for each step) is in the table
//! as "unchanged", and so is a report that was already on its way when
//! Cancel was asked: neither is an error, and neither needs a filter
//! before the table. A step that asks for the password after an earlier
//! step's point of no return (a plan with two root steps) is taken from
//! `Running { true }` too.
//!
//! A `PlanChanged` that comes from `Running` is a plan to review again only
//! when no step applied anything ([`Marks::unapplied`]): the root helper that
//! announces another plan than the confirmed one has applied nothing yet
//! (before its crossing), and a Flatpak install's runner makes it again only
//! before it deploys, so its download's crossing (the first step's, as long
//! as no step has ended) does not count. Nor does the keyring's install the
//! person consented to ([`Input::KeyringInstall`]), which comes before the
//! helper plans again: the plan after it is the one to review. Past an
//! applied step the input is [`Refused`], and the engine ends the action as
//! a failure instead.
//!
//! `*` is [`Changed::Partial`] once the action crossed a point of no return
//! ([`Marks::ever_critical`]) and [`Changed::Nothing`] before: "nothing was
//! changed" is only ever said of an action that never crossed one.
//!
//! A cancel refused for being too late is kept ([`Marks::cancel_pending`])
//! until a step releases its point of no return; every move to
//! `Cancelling` takes it, so it is applied once. [`Marks::cancel_refused`]
//! stays, for the UI to say it was too late.

use serde::{Deserialize, Serialize};

use crate::backend::traits::UpdateScope;
use crate::backend::transaction::{Privilege, Transaction};
pub use crate::helper::protocol::RemoveMode;
use crate::ident::{ActionId, PackageName, SourceId};

use super::{HelperFailure, StoreError};

/// Where an action waits for its turn: one action runs at a time in a
/// lane, and lanes run side by side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Lane {
    /// Everything with a root step (pacman, the AUR's installs later): one
    /// lane, because they all take the same `db.lck`.
    Root,
    /// A source whose steps run as the user.
    User(SourceId),
}

impl Lane {
    /// The lane of a plan: [`Root`](Self::Root) as soon as one step runs as
    /// root, else its source's own.
    pub fn of(plan: &Transaction) -> Self {
        let root = plan
            .steps()
            .iter()
            .any(|step| step.privilege() == Privilege::Root);
        if root {
            Self::Root
        } else {
            Self::User(plan.source())
        }
    }
}

/// What the click asked for: what the engine plans again when the reviewed
/// plan went stale in the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    Install(Vec<PackageName>),
    /// The names, and what goes with them: [`RemoveMode::WithOrphans`] for
    /// every removal but a change of version's.
    Remove(Vec<PackageName>, RemoveMode),
    Update(UpdateScope),
}

/// What kind of work an [`Intent`] is, for the words that name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    Install,
    Remove,
    Update,
}

impl Intent {
    pub fn work(&self) -> Work {
        match self {
            Self::Install(_) => Work::Install,
            Self::Remove(..) => Work::Remove,
            Self::Update(_) => Work::Update,
        }
    }
}

/// How much of the system an action that did not finish may have changed.
/// Its words are the journal's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Changed {
    /// It never crossed a point of no return: nothing was modified.
    Nothing,
    /// It crossed one and did not report its end: some of it was applied.
    Partial,
    /// The worker is gone after a point of no return: nobody can say.
    Unknown,
}

/// A fixed word for a [`StoreError`], so a state holds no program text and
/// no path. The match in [`From`] has no wildcard: a new error must pick one.
/// Its words are the journal's.
///
/// The engine takes a [`StoreError::PasswordDismissed`] to
/// [`Input::PasswordDismissed`] and a [`StoreError::PlanChanged`] to
/// [`Input::PlanChanged`], which carry what a word cannot; their words are
/// here so the match stays whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreErrorKind {
    Backend,
    NotOffered,
    StalePlan,
    Refused,
    Cancelled,
    PasswordDismissed,
    PlanChanged,
    JobLost,
    Thread,
    /// The journal could not record the point of no return, so the step
    /// stopped before it: "The store could not record the action; nothing
    /// was changed."
    NotRecorded,
    /// The root helper's run ended without the change, and why.
    Helper(HelperFailure),
}

impl From<&StoreError> for StoreErrorKind {
    fn from(error: &StoreError) -> Self {
        match error {
            StoreError::Backend(_) => Self::Backend,
            StoreError::NotOffered(_) => Self::NotOffered,
            StoreError::StalePlan => Self::StalePlan,
            StoreError::Refused(_) => Self::Refused,
            StoreError::Cancelled => Self::Cancelled,
            StoreError::PasswordDismissed => Self::PasswordDismissed,
            StoreError::PlanChanged(_) => Self::PlanChanged,
            StoreError::JobLost => Self::JobLost,
            StoreError::Thread(_) => Self::Thread,
            StoreError::NotRecorded => Self::NotRecorded,
            StoreError::Helper(failure) => Self::Helper(*failure),
            // The engine adopts the helper's plan first; left as it is, it
            // is a plan that changed all the same.
            StoreError::HelperPlanDiffers(_) => Self::PlanChanged,
        }
    }
}

/// Why an action failed. A closed set: later pieces add their causes here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The plan changed while the action waited: the plan to review again.
    PlanChanged(Transaction),
    Store(StoreErrorKind),
    /// The worker disappeared (a panic).
    Lost {
        changed: Changed,
    },
    /// Read back after a crash, with no way to know how it ended.
    Unsettled,
}

/// Where an action is. `Done`, `Failed` and `Cancelled` are final.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionState {
    Queued,
    Planning,
    WaitingForPassword,
    /// `critical`: a point of no return was crossed and not yet released
    /// (pacman's commit): Cancel is refused.
    Running {
        critical: bool,
    },
    /// Cancel was asked and the runner has not answered yet.
    Cancelling,
    /// `problems`: it finished with something to report (a failed hook).
    Done {
        problems: bool,
    },
    Failed(Failure),
    /// A choice of the person, not a failure.
    Cancelled {
        changed: Changed,
    },
}

/// What happened to an action: one report from the engine or its runner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// The lane is free and the action is at its head.
    Start,
    /// Cancel was asked, or the window is closing.
    Cancel,
    /// The plan was confirmed and its first step runs as the user, with
    /// nothing to ask.
    Executing,
    /// A step asked for the password (`pkexec` is up).
    PasswordAsked,
    /// The password was given: the root helper answered.
    PasswordGiven,
    /// The person closed the password dialog.
    PasswordDismissed,
    /// [`Progress::Cancellable`](super::Progress::Cancellable): `false` when
    /// a point of no return is crossed, `true` when it is released.
    Cancellable(bool),
    /// [`Progress::KeyringInstall`](super::Progress::KeyringInstall): the
    /// point of no return crossed now is the keyring's install, before the
    /// root helper plans again. Its `Cancellable(false)` follows.
    KeyringInstall,
    /// The plan read again at the head of the queue is not the one reviewed,
    /// or the runner found, before it applied anything, that what the plan
    /// names is no longer what was reviewed.
    PlanChanged(Box<Transaction>),
    /// A step ended and the next one starts
    /// ([`Progress::Step`](super::Progress::Step) with `done` above 0).
    StepEnded,
    /// The worker ended with a result; `problems` is `DoneWithProblems`.
    Done { problems: bool },
    /// The worker ended with an error.
    Failed(StoreErrorKind),
    /// The worker's events ended without a result.
    Lost,
}

/// A pair of state and [`Input`] the table does not list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("that is not a step the action can take from where it is")]
pub struct Refused;

/// What an action remembers beside its state, which a transition reads and
/// updates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marks {
    /// A point of no return was crossed at some time (and stays so, even
    /// after the keyring's `-U` released it): something may have changed.
    pub ever_critical: bool,
    /// Cancel came when it was too late (the UI says so). It stays set.
    pub cancel_refused: bool,
    /// A cancel refused for being too late, still to apply when the step
    /// releases its point of no return. Cleared by the move to
    /// `Cancelling` that applies it.
    pub cancel_pending: bool,
    /// The action stopped before a point of no return because the journal
    /// could not record it: the UI says "The store could not record the
    /// action", then what [`ActionState::Cancelled`] says changed.
    pub not_recorded: bool,
    /// The point of no return this action crosses guards a download that
    /// changes nothing installed (a Flatpak install: the runner downloads,
    /// checks what it got, and only then deploys), until a step ends. Set
    /// when the action is made, cleared by [`Input::StepEnded`].
    pub download_only: bool,
    /// The only point of no return crossed so far is the keyring's install
    /// ([`Input::KeyringInstall`]): the keys changed, the plan's own change
    /// was not applied. Cleared by any other crossing.
    pub keyring_only: bool,
}

impl Marks {
    /// Whether nothing of the plan was applied to the system so far: no
    /// point of no return was crossed, or the one that was guards a
    /// download only ([`Marks::download_only`]), or is the keyring's install
    /// alone ([`Marks::keyring_only`]). A plan that changed is then a plan
    /// to review again; after an applied step it is a failure.
    pub fn unapplied(self) -> bool {
        !self.ever_critical || self.download_only || self.keyring_only
    }

    /// Whether a keyring's install crossing now leaves the keyring's the
    /// only crossing.
    fn keyring_alone(self) -> bool {
        !self.ever_critical || self.keyring_only
    }

    /// What a stop here leaves behind.
    fn changed(self) -> Changed {
        if self.ever_critical {
            Changed::Partial
        } else {
            Changed::Nothing
        }
    }
}

impl ActionState {
    /// `Done`, `Failed` or `Cancelled`: nothing follows.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Done { .. } | Self::Failed(_) | Self::Cancelled { .. }
        )
    }

    /// The state after `input`, with the marks it leaves; the one transition
    /// table. Pure: nothing is changed, and a pair the table lacks is
    /// [`Refused`].
    pub fn next(&self, marks: Marks, input: &Input) -> Result<(Self, Marks), Refused> {
        let (state, mut marks) = self.row(marks, input)?;
        if state == Self::Cancelling {
            // The cancel is under way: nothing is left pending.
            marks.cancel_pending = false;
        }
        Ok((state, marks))
    }

    /// The row of the table for `input`, before the rule that every move to
    /// `Cancelling` takes the pending cancel.
    fn row(&self, marks: Marks, input: &Input) -> Result<(Self, Marks), Refused> {
        use ActionState as S;

        let same = |state| Ok((state, marks));
        let cancelled = || {
            same(S::Cancelled {
                changed: marks.changed(),
            })
        };
        let failed = |kind| same(S::Failed(Failure::Store(kind)));
        let not_recorded = || {
            Ok((
                S::Cancelled {
                    changed: marks.changed(),
                },
                Marks {
                    not_recorded: true,
                    ..marks
                },
            ))
        };

        if self.is_final() {
            return Err(Refused);
        }
        match (self, input) {
            // A worker that vanished leaves any live action failed.
            (_, Input::Lost) => same(S::Failed(Failure::Lost {
                changed: if marks.ever_critical {
                    Changed::Unknown
                } else {
                    Changed::Nothing
                },
            })),

            (S::Queued, Input::Start) => same(S::Planning),
            (S::Queued, Input::Cancel) => same(S::Cancelled {
                changed: Changed::Nothing,
            }),

            (S::Planning, Input::PasswordAsked) => same(S::WaitingForPassword),
            (S::Planning, Input::Executing) => same(S::Running { critical: false }),
            (S::Planning, Input::PlanChanged(plan)) => {
                same(S::Failed(Failure::PlanChanged((**plan).clone())))
            }
            (S::Planning, Input::Cancel) => same(S::Cancelling),
            (S::Planning, Input::Failed(kind)) => failed(*kind),

            (S::WaitingForPassword, Input::PasswordGiven) => same(S::Running { critical: false }),
            (S::WaitingForPassword, Input::PasswordDismissed) => cancelled(),
            (S::WaitingForPassword, Input::Cancel) => same(S::Cancelling),
            (S::WaitingForPassword, Input::Failed(kind)) => failed(*kind),

            (S::Running { critical: false }, Input::Cancellable(false)) => Ok((
                S::Running { critical: true },
                Marks {
                    ever_critical: true,
                    keyring_only: false,
                    ..marks
                },
            )),
            (S::Running { critical: false }, Input::KeyringInstall) => Ok((
                S::Running { critical: true },
                Marks {
                    ever_critical: true,
                    keyring_only: marks.keyring_alone(),
                    ..marks
                },
            )),
            (S::Running { critical: true }, Input::Cancellable(true)) => {
                same(S::Running { critical: false })
            }
            (S::Running { .. }, Input::PasswordAsked) => same(S::WaitingForPassword),
            (S::Running { critical: false }, Input::Cancel) => same(S::Cancelling),
            // Too late: nothing is sent, the action finishes on its own.
            (S::Running { critical: true }, Input::Cancel) => Ok((
                S::Running { critical: true },
                Marks {
                    cancel_refused: true,
                    cancel_pending: true,
                    ..marks
                },
            )),
            // A report that repeats the state: nothing to record.
            (S::Running { critical: true }, Input::Cancellable(false) | Input::KeyringInstall)
            | (S::Running { critical: false }, Input::Cancellable(true))
            | (S::Running { .. }, Input::Executing) => same(self.clone()),
            // A step ended: what is applied from now on is not a download.
            (S::Running { .. } | S::Cancelling, Input::StepEnded) => Ok((
                self.clone(),
                Marks {
                    download_only: false,
                    ..marks
                },
            )),
            // Nothing was applied: the plan to review again, as from
            // `Planning`.
            (S::Running { .. }, Input::PlanChanged(plan)) if marks.unapplied() => {
                same(S::Failed(Failure::PlanChanged((**plan).clone())))
            }
            (S::Running { .. } | S::Cancelling, Input::Done { problems }) => same(S::Done {
                problems: *problems,
            }),
            // The step stopped for the cancel that was asked (kept while the
            // step was critical): a choice, not a failure.
            (S::Running { .. }, Input::Failed(StoreErrorKind::Cancelled)) => cancelled(),
            // The step stopped before its point of no return, which the
            // journal could not record: nothing more was changed.
            (S::Running { .. } | S::Cancelling, Input::Failed(StoreErrorKind::NotRecorded)) => {
                not_recorded()
            }
            (S::Running { .. }, Input::Failed(kind)) => failed(*kind),

            // The runner crossed its point of no return as Cancel arrived.
            (S::Cancelling, Input::Cancellable(false)) => Ok((
                S::Running { critical: true },
                Marks {
                    ever_critical: true,
                    cancel_refused: true,
                    cancel_pending: true,
                    keyring_only: false,
                    ..marks
                },
            )),
            (S::Cancelling, Input::KeyringInstall) => Ok((
                S::Running { critical: true },
                Marks {
                    ever_critical: true,
                    cancel_refused: true,
                    cancel_pending: true,
                    keyring_only: marks.keyring_alone(),
                    ..marks
                },
            )),
            // Reports already on their way when Cancel was asked.
            (
                S::Cancelling,
                Input::Executing
                | Input::PasswordAsked
                | Input::PasswordGiven
                | Input::Cancellable(true),
            ) => same(S::Cancelling),
            (S::Cancelling, Input::PasswordDismissed) => cancelled(),
            (S::Cancelling, Input::Failed(StoreErrorKind::Cancelled)) => cancelled(),
            (S::Cancelling, Input::Failed(kind)) => failed(*kind),

            _ => Err(Refused),
        }
    }
}

/// One action in the engine: what was asked, the plan reviewed for it, and
/// where it is.
#[derive(Debug)]
pub struct Action {
    id: ActionId,
    lane: Lane,
    intent: Intent,
    /// The plan the person reviewed: what the engine confirms, or compares
    /// with the plan read again when the queue made it stale. An AUR
    /// action has none: its plans are the helper's, asked of the person as
    /// they come.
    reviewed: Option<Transaction>,
    state: ActionState,
    marks: Marks,
}

impl Action {
    /// A new action, queued in its plan's lane.
    pub fn new(id: ActionId, intent: Intent, reviewed: Transaction) -> Self {
        let lane = Lane::of(&reviewed);
        // A Flatpak install downloads past its point of no return and
        // deploys only after it checked the download.
        let download_only =
            lane == Lane::User(SourceId::Flatpak) && matches!(intent, Intent::Install(_));
        Self {
            id,
            lane,
            intent,
            reviewed: Some(reviewed),
            state: ActionState::Queued,
            marks: Marks {
                download_only,
                ..Marks::default()
            },
        }
    }

    /// A new AUR build and install, queued on the root lane: both its runs
    /// are root steps.
    pub fn aur(id: ActionId, intent: Intent) -> Self {
        Self {
            id,
            lane: Lane::Root,
            intent,
            reviewed: None,
            state: ActionState::Queued,
            marks: Marks::default(),
        }
    }

    pub fn id(&self) -> &ActionId {
        &self.id
    }

    pub fn lane(&self) -> Lane {
        self.lane
    }

    pub fn intent(&self) -> &Intent {
        &self.intent
    }

    pub fn reviewed(&self) -> Option<&Transaction> {
        self.reviewed.as_ref()
    }

    pub fn state(&self) -> &ActionState {
        &self.state
    }

    pub fn marks(&self) -> Marks {
        self.marks
    }

    /// Takes `input` through [`ActionState::next`]. A refused input leaves
    /// the action as it was.
    pub fn apply(&mut self, input: &Input) -> Result<(), Refused> {
        let (state, marks) = self.state.next(self.marks, input)?;
        self.state = state;
        self.marks = marks;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
