//! A removal, planned by pacman itself as the user: `pacman -Rsp` on the
//! private copy ([`RemovePreviewQuery`](crate::backend::pacman::argv::RemovePreviewQuery)),
//! whose `local` is the system's own, read in place.
//!
//! **`-Rs`, the dependencies nothing else needs go too.** The plan is every
//! name `-Rsp` prints: the targets, and each package pacman installed as a
//! dependency of them that no other installed package needs. A package
//! installed explicitly stays, needed or not; nothing that needs a target
//! goes with it (no `-c`): pacman refuses such a removal instead, and the
//! review says it cannot be done. The root helper runs the same `-Rsp` on
//! the system before its `outcome`, and the run goes on only when that
//! outcome is this plan, package for package.
//!
//! A change of version asks for the targets alone
//! ([`RemoveMode::TargetsOnly`]): `-Rp` here, `-Rp` then `-R` as root, the
//! same checks. What the app pulled in stays for the version that
//! replaces it, and a target another package needs is refused the same
//! way.
//!
//! **The protected list is checked on the resolved plan**, the whole `-Rsp`
//! list and not only the targets: a removal that takes a protected package
//! with it is refused before the review ([`BackendError::Protected`]). The
//! list is the one the store ships, built in; the helper checks again with
//! the installed copy, as root.

use super::*;
use crate::backend::pacman::argv::PackageRemove;
use crate::backend::pacman::questions::parse_removal_plan;
use crate::helper::protected::{verdict, ProtectedList, ResolvedPlan};
use crate::helper::protocol::RemoveMode;

/// The protected list the store ships (`data/helper/protected-packages.json`,
/// installed for the helper as
/// [`PROTECTED_LIST`](crate::helper::protected::PROTECTED_LIST)).
const SHIPPED_PROTECTED: &[u8] = include_bytes!("../../../../data/helper/protected-packages.json");

/// Refuses a removal of `targets` that takes `removals` (the whole `-Rsp`
/// list) when either touches a protected package; the shipped list that
/// cannot be read refuses too.
pub(super) fn check_protected(
    targets: &[PackageName],
    removals: &[PackageName],
) -> Result<(), BackendError> {
    check_resolved(&ResolvedPlan {
        removed_targets: targets.to_vec(),
        removals: removals.to_vec(),
        ..ResolvedPlan::default()
    })
}

/// Refuses `plan` when it touches a protected package as the helper's own
/// [`verdict`] says, with the shipped list; the shipped list that cannot be
/// read refuses too. A removal fills its targets and removals, an update
/// its lines, replacements and conflicts.
pub(super) fn check_resolved(plan: &ResolvedPlan) -> Result<(), BackendError> {
    let list = ProtectedList::parse(SHIPPED_PROTECTED).map_err(|why| {
        BackendError::Refused(format!("the protected list cannot be read: {why}"))
    })?;
    verdict(&list, plan).map_err(|protected| BackendError::Protected(Box::new(protected)))
}

impl Remover for PacmanBackend {
    /// pacman's plan of removing `targets` in `mode` (module docs), at most
    /// [`TARGETS_MAX`] of them, each installed: `-Rsp` (or `-Rp`) on the
    /// private copy,
    /// read whole or refused ([`parse_removal_plan`]; a failure is
    /// [`BackendError::PlanRefused`]), then the protected list on the whole
    /// list. Each name is a removal at its installed version, with the size
    /// it frees. An index behind the files plans nothing: its versions
    /// would not be the helper's.
    fn plan_remove(
        &self,
        targets: &[PackageName],
        mode: RemoveMode,
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        cancel.check()?;
        check_targets(targets, "remove")?;
        let (index, files_now) = self.index_and_files_now()?;
        if index.is_stale() || files_now != index.fingerprint() {
            return Err(BackendError::Refused(
                "the installed packages are being read again".to_string(),
            ));
        }
        if let Some(missing) = targets
            .iter()
            .find(|name| index.installed_version(name).is_none())
        {
            return Err(BackendError::NotFound(missing.clone()));
        }
        let remove = PackageRemove::new(targets.to_vec(), mode);
        let output = self.run_copy_query(remove.preview_stage(), |copy| {
            copy.remove_query(&remove).argv()
        })?;
        cancel.check()?;
        let exit = match output.status {
            ExitKind::Code(code) => Exit::Code(code),
            ExitKind::Signal(_) => Exit::Signal,
        };
        let removed = parse_removal_plan(&output.stdout, &output.stderr, exit)
            .map_err(|refusal| BackendError::PlanRefused(Box::new(refusal)))?;
        let malformed = |why: String| BackendError::Malformed {
            what: "pacman's removal plan".to_string(),
            why,
        };
        if let Some(left) = targets.iter().find(|name| !removed.contains(name)) {
            return Err(malformed(format!("{left} is not in it")));
        }
        check_protected(targets, &removed)?;
        let changes = removed
            .iter()
            .map(|name| {
                let version = index
                    .installed_version(name)
                    .ok_or_else(|| malformed(format!("{name} is not installed")))?;
                Ok(PackageChange {
                    name: name.clone(),
                    action: ChangeAction::Remove {
                        version: version.to_string(),
                    },
                    provides_for: None,
                    download_bytes: None,
                    installed_bytes: index.installed_size(name),
                    origin: None,
                })
            })
            .collect::<Result<Vec<_>, BackendError>>()?;
        let run = HelperRun::remove(remove, &changes)
            .map_err(|why| BackendError::Refused(why.to_string()))?;
        Ok(Transaction::new(
            SourceId::Pacman,
            index.fingerprint(),
            changes,
            Vec::new(),
            Vec::new(),
            vec![Step::new(StepCommand::PacmanHelper(run))],
        ))
    }

    /// The helper's `outcome` as the removal to review
    /// ([`PacmanBackend::adopt`]): its removals, checked against the
    /// protected list again.
    fn adopt_helper_plan(
        &self,
        reviewed: &Transaction,
        outcome: Outcome,
    ) -> Result<Transaction, BackendError> {
        self.adopt(reviewed, outcome, Family::Remove)
    }
}

#[cfg(test)]
mod tests;
