//! The system update, planned by pacman itself as the user: `pacman -Sup`
//! with no target on the private copy ([`PlanQuery`](crate::backend::pacman::argv::PlanQuery)),
//! the copy the update check refreshes. Never a `-y` as the user, and never
//! on the system's own databases: the one refresh is the root helper's,
//! into its private databases, in the same `-Syuw` as the download, then
//! its `-Su` ([`SyncInstall::system_update`]).
//!
//! **The whole system, or nothing.** [`UpdateScope::Only`] is a partial
//! upgrade, which pacman does not support: it is refused before anything
//! runs.
//!
//! **The protected list is checked on the resolved plan**: a line that
//! takes a protected package from a repository outside its group refuses
//! the plan before the review ([`BackendError::Protected`]). Print mode
//! sees no replacement and no conflict; the helper's own `outcome` does,
//! and an adopted plan is checked again with its replacements (the old
//! name and the new package) and its removals. The helper checks the same
//! plan again as root, with the installed list.
//!
//! **The keyring** is updated only on the person's click: the helper offers
//! a keyring step, the window asks « Mettre à jour les clés », and only that
//! click consents (the runner's client); a headless run, which cannot ask,
//! ends with
//! [`HelperFailure::KeyringNeeded`](crate::planner::pacman_runner::HelperFailure::KeyringNeeded).

use super::remove::check_resolved;
use super::*;
use crate::backend::traits::{Listing, UpdateScope, Updater};
use crate::helper::protected::{Replacement as Replacing, ResolvedPlan};

impl Updater for PacmanBackend {
    /// The whole system at once, never a part (module docs).
    fn updates_apart(&self) -> bool {
        false
    }

    /// The index is the one of the files now: a system update just made is
    /// listed once its change is read. Behind while a rebuild is to come
    /// (the files moved past the index, the lock's removal, an order now
    /// known); stuck when none will come by itself.
    fn listing(&self) -> Listing {
        let Ok(index) = self.index_or_backend_error() else {
            return Listing::Stuck;
        };
        let order = self.inputs.order();
        self.rebuild_if_order_became_known(&order);
        let files_now = self.inputs.fingerprint(&order);
        match index.stale() {
            None if files_now == index.fingerprint() => Listing::Current,
            // `pacman-conf` fails now: nothing reads it again by itself.
            _ if order.is_err() => Listing::Stuck,
            None | Some(IndexError::Locked) => Listing::Behind,
            Some(_) => Listing::Stuck,
        }
    }

    /// The updates the index holds now (no network, no command): the
    /// update check refreshes the private copy and rebuilds the index.
    /// Refused while the index cannot see everything a full upgrade takes
    /// (the order is unknown, a repository was not read in full,
    /// [`PacmanIndex::updates_complete`]): an empty list would say "up to
    /// date" when that is not known.
    fn check_updates(&self, cancel: &CancelToken) -> Result<Vec<AvailableUpdate>, BackendError> {
        cancel.check()?;
        let index = self.index_or_backend_error()?;
        if !index.updates_complete() {
            return Err(BackendError::Refused(
                "not every package list was read: what waits is not known".to_string(),
            ));
        }
        Ok(index.available_updates())
    }

    /// pacman's plan of the system update (module docs): `-Sup` with no
    /// target on the private copy, read whole or refused
    /// ([`parse_print_plan`]; a failure is [`BackendError::PlanRefused`]),
    /// then the protected list on its lines. Each line is a change, an
    /// upgrade from the installed version, or an add (a new dependency),
    /// with its download size; the plan says how much more the disk holds
    /// once it ran when every size is known. An index behind the files
    /// plans nothing: its versions would not be the helper's. A plan with
    /// lines goes on: the helper's own `-Syuw` reads every repository. A
    /// plan with no line has no step, the system is up to date, unless a
    /// repository of the order has no database in the copy, which pacman
    /// passed over: then the plan is the helper's run with no line, the
    /// same `update` entry point, password and `-Syuw`, which fetches every
    /// list. Its expected outcome has no line either, so whatever the
    /// helper's sync finds to update is a plan that differs: the run stops
    /// before its `confirm` and that plan comes back to be reviewed
    /// (`HelperPlanDiffers`). Only a review's Confirm runs it.
    fn plan_update(
        &self,
        scope: &UpdateScope,
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        cancel.check()?;
        if let UpdateScope::Only(_) = scope {
            return Err(BackendError::PartialUpdate);
        }
        let (index, files_now) = self.index_and_files_now()?;
        if index.is_stale() || files_now != index.fingerprint() {
            return Err(BackendError::Refused(
                "the installed packages are being read again".to_string(),
            ));
        }
        let third_party = self.third_party()?;
        let update = SyncInstall::system_update();
        let output = self.run_plan_query(&update)?;
        cancel.check()?;
        let exit = match output.status {
            ExitKind::Code(code) => Exit::Code(code),
            ExitKind::Signal(_) => Exit::Signal,
        };
        let plan = parse_print_plan(&output.stdout, &output.stderr, exit)
            .map_err(|refusal| BackendError::PlanRefused(Box::new(refusal)))?;
        let changes = changes_of(&plan, &index)?;
        // A plan with lines goes to the helper.
        let mut to_helper = !changes.is_empty();
        // So does nothing planned while pacman passed over a repository the
        // copy has no database for: not "up to date", but lists to fetch.
        to_helper |= index.lacks_a_database();
        check_resolved(&ResolvedPlan {
            lines: plan
                .packages()
                .iter()
                .map(|line| line.package.clone())
                .collect(),
            ..ResolvedPlan::default()
        })?;
        let delta = installed_delta(&changes, &index);
        let steps = if to_helper {
            let run = HelperRun::update(&changes, &third_party)
                .map_err(|why| BackendError::Refused(why.to_string()))?;
            vec![Step::new(StepCommand::PacmanHelper(run))]
        } else {
            Vec::new()
        };
        Ok(Transaction::new(
            SourceId::Pacman,
            index.fingerprint(),
            changes,
            Vec::new(),
            Vec::new(),
            steps,
        )
        .with_installed_delta(delta))
    }

    /// The helper's `outcome` as the update to review
    /// ([`PacmanBackend::adopt`]): its lines, replacements and removals,
    /// checked against the protected list ([`check_outcome`]).
    fn adopt_helper_plan(
        &self,
        reviewed: &Transaction,
        outcome: Outcome,
    ) -> Result<Transaction, BackendError> {
        self.adopt(reviewed, outcome, Family::Update)
    }
}

/// Refuses the helper's `outcome` of an update when it touches a protected
/// package: a line or a replacing package from a repository outside its
/// group, a replaced package, or a removal (a conflict's).
pub(super) fn check_outcome(outcome: &Outcome) -> Result<(), BackendError> {
    check_resolved(&ResolvedPlan {
        lines: outcome
            .plan
            .iter()
            .map(|line| RepoPkg::new(line.repo.clone(), line.name.clone()))
            .collect(),
        replacements: outcome
            .replacements
            .iter()
            .map(|replacement| Replacing {
                old: replacement.old.clone(),
                new: replacement.new.clone(),
            })
            .collect(),
        conflicts: outcome
            .removals
            .iter()
            .map(|removal| removal.name.clone())
            .collect(),
        ..ResolvedPlan::default()
    })
}

/// How much more the disk holds once `changes` ran, from the sizes the
/// databases give: an add is its new size, an upgrade its new size less the
/// installed one, a removal less its installed size. `None` when any size
/// is not known (or the new one is not the planned version's), or the total
/// does not fit.
pub(super) fn installed_delta(changes: &[PackageChange], index: &PacmanIndex) -> Option<i64> {
    let new_size = |change: &PackageChange, version: &str| {
        index.offered_size(change.origin.as_ref()?, &change.name, version)
    };
    let mut total: i128 = 0;
    for change in changes {
        let (added, taken) = match &change.action {
            ChangeAction::Add { version } => (new_size(change, version)?, 0),
            ChangeAction::Upgrade { to, .. } => {
                (new_size(change, to)?, index.installed_size(&change.name)?)
            }
            ChangeAction::Remove { .. } => (0, index.installed_size(&change.name)?),
        };
        total += i128::from(added) - i128::from(taken);
    }
    i64::try_from(total).ok()
}

#[cfg(test)]
mod tests;
