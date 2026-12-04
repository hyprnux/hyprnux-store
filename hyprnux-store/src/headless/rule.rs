//! The confirmation rule (`docs/headless-install.md` §8): what a headless
//! run holds the reviewed plan to before any prompt ([`check_plan`]), and
//! the helper's outcome to before `confirm` ([`check_outcome`]). Headless,
//! nobody reviews: a plan the rule refuses is never run, and an outcome
//! other than the reviewed plan is never adopted.
//!
//! The conditions, in the order they are checked (the first that fails
//! names the refusal):
//!
//! 1. no removal, beyond the package a replacement takes away (the helper
//!    lists that one among its removals too: it is condition 2's);
//! 2. no replacement;
//! 3. no line from a third-party repository, a dependency's included;
//! 4. the target is exactly the listed package: an install, one target
//!    named `<name>` (pinned, if at all, to a repository of its entry), and
//!    one plan line for it, an install from a repository of its entry;
//! 5. (the client's own) the outcome is the reviewed plan, and `confirm`'s
//!    fingerprint holds: [`Reason::PlanDiffers`] when it is not;
//! 6. no pending upgrade rides along: no upgrade line.

use super::list::Allowed;
use crate::backend::transaction::{ChangeAction, Transaction};
use crate::helper::protocol::{Action, Outcome, PlanPackage};
use crate::helper::Family;

/// Why the rule refused: the `detail.reason` of `refused` `rule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Removal,
    Replacement,
    ThirdParty,
    Target,
    PlanDiffers,
    UpdatesPending,
}

impl Reason {
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ALL: [Reason; 6] = [
        Self::Removal,
        Self::Replacement,
        Self::ThirdParty,
        Self::Target,
        Self::PlanDiffers,
        Self::UpdatesPending,
    ];

    /// The contract's word.
    pub fn word(self) -> &'static str {
        match self {
            Self::Removal => "removal",
            Self::Replacement => "replacement",
            Self::ThirdParty => "third_party",
            Self::Target => "target",
            Self::PlanDiffers => "plan_differs",
            Self::UpdatesPending => "updates_pending",
        }
    }
}

/// What the rule reads of a plan or an outcome.
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    /// The run is the install entry point's.
    pub install: bool,
    /// The targets, as the helper reads them back (`name` or `repo/name`).
    pub targets: &'a [String],
    pub plan: &'a [PlanPackage],
    pub replacements: bool,
    /// A removal other than a replaced package.
    pub removals: bool,
}

impl<'a> Facts<'a> {
    pub fn of_outcome(outcome: &'a Outcome) -> Self {
        Self {
            install: outcome.verb == Family::Install.verb(),
            targets: &outcome.targets,
            plan: &outcome.plan,
            replacements: !outcome.replacements.is_empty(),
            removals: removes_more(outcome),
        }
    }
}

/// `outcome` removes a package that no replacement of it takes away.
fn removes_more(outcome: &Outcome) -> bool {
    outcome.removals.iter().any(|removal| {
        !outcome
            .replacements
            .iter()
            .any(|replacement| replacement.old == removal.name)
    })
}

/// Conditions 1 to 4 and 6 on `facts`, in that order.
pub fn check(allowed: &Allowed, facts: &Facts) -> Result<(), Reason> {
    if facts.removals {
        return Err(Reason::Removal);
    }
    if facts.replacements {
        return Err(Reason::Replacement);
    }
    if facts.plan.iter().any(|line| line.third_party.is_some()) {
        return Err(Reason::ThirdParty);
    }
    if !(facts.install && target_is(allowed, facts.targets) && line_is(allowed, facts.plan)) {
        return Err(Reason::Target);
    }
    if facts.plan.iter().any(|line| line.action == Action::Upgrade) {
        return Err(Reason::UpdatesPending);
    }
    Ok(())
}

/// One target, the listed name, pinned (if at all) to one of its
/// repositories.
fn target_is(allowed: &Allowed, targets: &[String]) -> bool {
    let [target] = targets else {
        return false;
    };
    match target.split_once('/') {
        Some((repo, name)) => name == allowed.name && allowed.repos.contains(&repo),
        None => target == allowed.name,
    }
}

/// Exactly one plan line for the listed name: an install from one of its
/// repositories.
fn line_is(allowed: &Allowed, plan: &[PlanPackage]) -> bool {
    let mut lines = plan
        .iter()
        .filter(|line| line.name.as_str() == allowed.name);
    match (lines.next(), lines.next()) {
        (Some(line), None) => {
            line.action == Action::Install && allowed.repos.contains(&line.repo.as_str())
        }
        _ => false,
    }
}

/// The rule on the reviewed plan, before any prompt: its changes, then the
/// one helper run it must be and the outcome that run expects.
pub fn check_plan(allowed: &Allowed, plan: &Transaction) -> Result<(), Reason> {
    let replaced = |name: &crate::ident::PackageName| {
        plan.replacements()
            .iter()
            .any(|replacement| replacement.old == *name)
    };
    let removals = plan.changes().iter().any(|change| {
        matches!(change.action, ChangeAction::Remove { .. }) && !replaced(&change.name)
    });
    let replacements = !plan.replacements().is_empty();
    let run = match plan.steps() {
        [step] => step.helper_run(),
        _ => None,
    };
    let Some(run) = run else {
        // Not one run of the helper: conditions 1 and 2 still come first.
        return Err(if removals {
            Reason::Removal
        } else if replacements {
            Reason::Replacement
        } else {
            Reason::Target
        });
    };
    let expected = run.expected();
    check(
        allowed,
        &Facts {
            install: run.family() == Family::Install && expected.verb() == Family::Install.verb(),
            targets: expected.targets(),
            plan: expected.plan(),
            replacements: replacements || !expected.replacements().is_empty(),
            removals: removals
                || expected.removals().iter().any(|removal| {
                    !expected
                        .replacements()
                        .iter()
                        .any(|replacement| replacement.old == removal.name)
                        && !replaced(&removal.name)
                }),
        },
    )?;
    // The changes say it too, should the expected outcome leave one out.
    if plan
        .changes()
        .iter()
        .any(|change| matches!(change.action, ChangeAction::Upgrade { .. }))
    {
        return Err(Reason::UpdatesPending);
    }
    Ok(())
}

/// The rule on the helper's outcome that matched the reviewed plan, before
/// `confirm`.
pub fn check_outcome(allowed: &Allowed, outcome: &Outcome) -> Result<(), Reason> {
    check(allowed, &Facts::of_outcome(outcome))
}

/// The reason for an outcome that is not the reviewed plan (the client
/// cancelled it before anything changed): what conditions 1 to 3 see in
/// it, else [`Reason::PlanDiffers`].
pub fn differs(outcome: &Outcome) -> Reason {
    if removes_more(outcome) {
        Reason::Removal
    } else if !outcome.replacements.is_empty() {
        Reason::Replacement
    } else if outcome.plan.iter().any(|line| line.third_party.is_some()) {
        Reason::ThirdParty
    } else {
        Reason::PlanDiffers
    }
}
