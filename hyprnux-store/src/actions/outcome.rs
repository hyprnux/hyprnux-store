//! How an action ended, in words: one text per end, its weight, and what
//! the person can do next.
//!
//! [`EndText::of`] reads the final state, the marks, the intent and the
//! action's [`Display`]. Its matches have no wildcard: a new state, failure
//! or error kind must pick its text here, or the crate does not build.
//!
//! | End | Basic | Weight |
//! |---|---|---|
//! | `Done`, no problem | Installed / Removed / Updated | Success |
//! | `Done` with problems | Finished with problems (Advanced: the hooks, the `.pacnew` files) | Warning |
//! | `Lost { Partial }`, or only some steps changed something | Partly finished | Warning |
//! | `Cancelled { Nothing }` | Cancelled, nothing changed | Info |
//! | `Cancelled { Partial }` / `{ Unknown }` | part of it was done / state needs checking | Warning |
//! | the password dismissed | Password not entered, nothing changed, and Retry | Info |
//! | `Unsettled`, `Lost { Unknown }` | the store cannot tell how it ended | Danger |
//! | a helper failure | its own text, and Retry when it offers one (an unusable lock file, an unsigned source and missing AUR building add what Advanced shows) | Danger |
//! | the keys could not be updated, were updated then stopped, or may have been | its own sentence, never a command, and Retry | Danger |
//! | refused by the build | the review's reason for an Install that is off | Warning |
//! | the plan changed | This plan changed since you saw it, and « See the new plan » | Info |
//! | a Flatpak install that found the app changed since the review | The app changed since you reviewed it (nothing was installed), and « See the new plan » | Info |
//! | a Flatpak install deployed in a newer version than the reviewed one | Installed, but in a newer version that asks for more (its permissions, and « Remove », which opens the usual removal review) / whose version could not be read; Advanced adds both commits. One that asks for nothing more stays a clean end, with a line in Advanced only | Warning when it offers the removal |
//!
//! An action whose point of no return could not be recorded says so on a
//! line of its own.

use hyprnux_ui::components::AlertVariant;

use super::fold::Display;
use crate::i18n::keys::{self, Key};
use crate::planner::action::{ActionState, Changed, Failure, Intent, Marks, StoreErrorKind};
use crate::planner::pacman_runner::HelperFailure;
use crate::planner::Problems;
#[cfg(feature = "net")]
use crate::planner::{flatpak_runner::NotAsReviewed, StepNote};

/// An ended action's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndText {
    /// The Basic sentence.
    pub basic: Key,
    /// How it is drawn.
    pub weight: AlertVariant,
    /// « Réessayer » is offered: a new review, never the old plan again.
    pub retry: bool,
    /// « Voir le nouveau plan » is offered: the plan made again at the head
    /// of the queue, to review.
    pub see_new_plan: bool,
    /// « L’historique n’a pas pu être enregistré », under the sentence.
    pub not_recorded: bool,
    /// What the steps left to report, for Advanced: the hooks that
    /// failed, and every `.pacnew` file, a clean run's included.
    pub problems: Problems,
    /// What Advanced adds to the sentence, when the sentence cannot say why
    /// (an unusable lock file, a source that is not signed, AUR building
    /// not installed).
    pub detail: Option<Key>,
    /// The Flatpak installs that deployed another version than the reviewed
    /// one, one per step that did: what the end shows of each (its
    /// permissions and the removal it offers in Basic, both commits in
    /// Advanced).
    #[cfg(feature = "net")]
    pub not_as_reviewed: Vec<NotAsReviewed>,
}

impl EndText {
    /// The text of an action in `state`; `None` while it is not over.
    pub fn of(
        state: &ActionState,
        marks: Marks,
        intent: &Intent,
        display: &Display,
    ) -> Option<Self> {
        let (basic, weight) = match state {
            ActionState::Queued
            | ActionState::Planning
            | ActionState::WaitingForPassword
            | ActionState::Running { .. }
            | ActionState::Cancelling => return None,
            ActionState::Done { problems: true } => {
                (keys::ACTION_END_PROBLEMS, AlertVariant::Warning)
            }
            ActionState::Done { problems: false } if only_some_changed(display) => {
                (keys::ACTION_END_PARTIAL, AlertVariant::Warning)
            }
            ActionState::Done { problems: false } => (done_key(intent), AlertVariant::Success),
            ActionState::Cancelled { changed } => cancelled(*changed, display),
            ActionState::Failed(failure) => failed(failure, marks, display),
        };
        #[cfg(feature = "net")]
        let not_as_reviewed = not_as_reviewed(display);
        #[cfg(feature = "net")]
        let (basic, weight) = if matches!(state, ActionState::Done { .. }) {
            with_removal_offer(basic, weight, &not_as_reviewed)
        } else {
            (basic, weight)
        };
        let retry = match state {
            ActionState::Failed(Failure::Store(StoreErrorKind::Helper(failure))) => {
                failure.offers_retry()
            }
            _ => basic == keys::ACTION_END_PASSWORD_DISMISSED,
        };
        Some(Self {
            basic,
            weight,
            retry,
            see_new_plan: matches!(state, ActionState::Failed(Failure::PlanChanged(_))),
            not_recorded: marks.not_recorded,
            problems: problems(display),
            detail: match state {
                ActionState::Failed(Failure::Store(StoreErrorKind::Helper(failure))) => {
                    failure_detail(*failure)
                }
                _ => None,
            },
            #[cfg(feature = "net")]
            not_as_reviewed,
        })
    }
}

/// The notes of the steps that installed a Flatpak app in another version
/// than the reviewed one, in the order of the steps.
#[cfg(feature = "net")]
fn not_as_reviewed(display: &Display) -> Vec<NotAsReviewed> {
    display
        .ends
        .iter()
        .flat_map(|end| &end.notes)
        .filter_map(|note| match note {
            StepNote::FlatpakNotAsReviewed(note) => Some(NotAsReviewed::clone(note)),
            StepNote::IgnoredReplaced(_) => None,
        })
        .collect()
}

/// A version that asks for more, or that could not be read, is the end's
/// own sentence and a warning (the app is installed, and the person is
/// offered its removal); a clean « Installed » gives way to it. One that
/// asks for nothing more leaves the end as it was, with its line in
/// Advanced only.
#[cfg(feature = "net")]
fn with_removal_offer(
    basic: Key,
    weight: AlertVariant,
    notes: &[NotAsReviewed],
) -> (Key, AlertVariant) {
    let Some(note) = notes.iter().find(|note| note.offers_removal()) else {
        return (basic, weight);
    };
    let basic = if basic == keys::ACTION_END_INSTALLED {
        note.text()
    } else {
        basic
    };
    (basic, AlertVariant::Warning)
}

/// What a plan that changed says: for a Flatpak install, that the app is no
/// longer the one reviewed.
fn plan_changed(display: &Display) -> Key {
    if flatpak_install(display) {
        changed_since_review()
    } else {
        keys::ACTION_PLAN_CHANGED
    }
}

#[cfg(feature = "net")]
fn flatpak_install(display: &Display) -> bool {
    display.flatpak_install
}

#[cfg(not(feature = "net"))]
fn flatpak_install(_display: &Display) -> bool {
    false
}

#[cfg(feature = "net")]
fn changed_since_review() -> Key {
    crate::planner::flatpak_runner::CHANGED_SINCE_REVIEW
}

#[cfg(not(feature = "net"))]
fn changed_since_review() -> Key {
    keys::ACTION_PLAN_CHANGED
}

/// What Advanced says of a helper failure beyond its sentence.
fn failure_detail(failure: HelperFailure) -> Option<Key> {
    match failure {
        HelperFailure::LocksUnusable => Some(keys::ACTION_END_DETAIL_LOCKS_UNUSABLE),
        HelperFailure::UnsignedSource => Some(keys::ACTION_END_DETAIL_UNSIGNED_SOURCE),
        HelperFailure::UnreadableOutput => Some(keys::ACTION_END_DETAIL_UNREADABLE_OUTPUT),
        HelperFailure::AurNotInstalled => Some(keys::ACTION_END_DETAIL_AUR_NOT_INSTALLED),
        HelperFailure::KeyringNeeded
        | HelperFailure::KeyringUpdated
        | HelperFailure::KeyringUncertain => Some(keys::ACTION_END_DETAIL_KEYRING),
        HelperFailure::Launch
        | HelperFailure::AuthFailed
        | HelperFailure::NotAdmin
        | HelperFailure::VersionMismatch
        | HelperFailure::Protocol
        | HelperFailure::Request
        | HelperFailure::Policy
        | HelperFailure::Protected
        | HelperFailure::Busy
        | HelperFailure::Question
        | HelperFailure::KeyNeeded
        | HelperFailure::Stopped
        | HelperFailure::UnsafeInstall
        | HelperFailure::KeyringFiles
        | HelperFailure::NotInstalled
        | HelperFailure::Failed
        | HelperFailure::BuildStopped(_)
        | HelperFailure::BuildFailed
        | HelperFailure::Incomplete
        | HelperFailure::Unsettled => None,
    }
}

/// What a clean end says, by what was asked.
fn done_key(intent: &Intent) -> Key {
    match intent {
        Intent::Install(_) => keys::ACTION_END_INSTALLED,
        Intent::Remove(..) => keys::ACTION_END_REMOVED,
        Intent::Update(_) => keys::ACTION_END_UPDATED,
    }
}

/// A plan of several steps where some changed something and others
/// nothing: it went through, but not all of it took.
fn only_some_changed(display: &Display) -> bool {
    let changed = display
        .ends
        .iter()
        .filter(|end| !end.changed.is_empty())
        .count();
    changed > 0 && changed < display.ends.len()
}

/// A cancel's end: a choice, never a failure. A dismissed password is told
/// apart, with Retry.
fn cancelled(changed: Changed, display: &Display) -> (Key, AlertVariant) {
    match changed {
        Changed::Nothing if display.password_dismissed => {
            (keys::ACTION_END_PASSWORD_DISMISSED, AlertVariant::Info)
        }
        Changed::Nothing => (keys::ACTION_END_CANCELLED_NOTHING, AlertVariant::Info),
        Changed::Partial => (keys::ACTION_END_CANCELLED_PARTIAL, AlertVariant::Warning),
        Changed::Unknown => (keys::ACTION_END_CANCELLED_UNKNOWN, AlertVariant::Warning),
    }
}

fn failed(failure: &Failure, marks: Marks, display: &Display) -> (Key, AlertVariant) {
    match failure {
        Failure::PlanChanged(_) => (plan_changed(display), AlertVariant::Info),
        Failure::Unsettled => (keys::ACTION_FAILURE_UNSETTLED, AlertVariant::Danger),
        Failure::Lost { changed } => match changed {
            Changed::Nothing => (keys::ACTION_FAILURE_FAILED, AlertVariant::Danger),
            Changed::Partial => (keys::ACTION_END_PARTIAL, AlertVariant::Warning),
            Changed::Unknown => (keys::ACTION_FAILURE_UNSETTLED, AlertVariant::Danger),
        },
        Failure::Store(kind) => store_failure(*kind, marks, display),
    }
}

/// An error's end. One that came after a point of no return may have left
/// part of it done, and says so.
fn store_failure(kind: StoreErrorKind, marks: Marks, display: &Display) -> (Key, AlertVariant) {
    let crossed = marks.ever_critical;
    match kind {
        StoreErrorKind::Helper(failure) => (failure.text_key(), AlertVariant::Danger),
        // The build runs nothing: what the review says of its Install.
        StoreErrorKind::Refused => (keys::REVIEW_BLOCKED_BASIC, AlertVariant::Warning),
        StoreErrorKind::Cancelled => cancelled(
            if crossed {
                Changed::Partial
            } else {
                Changed::Nothing
            },
            &Display::default(),
        ),
        StoreErrorKind::PasswordDismissed => {
            (keys::ACTION_END_PASSWORD_DISMISSED, AlertVariant::Info)
        }
        // A plan out of date with no new plan to show: the person installs
        // again, from a new review.
        StoreErrorKind::PlanChanged | StoreErrorKind::StalePlan => {
            (plan_changed(display), AlertVariant::Info)
        }
        StoreErrorKind::NotRecorded => (keys::ACTION_END_NOT_RECORDED, AlertVariant::Warning),
        // A Flatpak change for everyone this account may not make: refused
        // before any run, or by polkit (a run it refuses changes nothing).
        #[cfg(feature = "net")]
        StoreErrorKind::Backend if display.flatpak_everyone_refused => (
            crate::planner::flatpak_runner::EVERYONE_REFUSED_TEXT,
            AlertVariant::Warning,
        ),
        StoreErrorKind::Backend
        | StoreErrorKind::NotOffered
        | StoreErrorKind::JobLost
        | StoreErrorKind::Thread => {
            if crossed {
                (keys::ACTION_FAILURE_INCOMPLETE, AlertVariant::Danger)
            } else {
                (keys::ACTION_FAILURE_FAILED, AlertVariant::Danger)
            }
        }
    }
}

/// The hooks that failed and the files kept aside, over every step, a
/// clean step's files included.
fn problems(display: &Display) -> Problems {
    let mut all = Problems::default();
    for end in &display.ends {
        if let Some(problems) = &end.problems {
            all.hook_failures.extend(&problems.hook_failures);
            all.pacnew.extend(problems.pacnew.iter().cloned());
        }
        all.pacnew.extend(end.pacnew.iter().cloned());
    }
    all
}

#[cfg(test)]
mod tests;
