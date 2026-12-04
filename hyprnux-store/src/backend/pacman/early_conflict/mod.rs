//! Early conflict detection: a conflict that is certain is refused at the
//! preview, before anything is downloaded, with the same
//! [`Refusal::Conflict`] pacman's own question would become (design:
//! `docs/architecture.md` section 2a). It lives here, in the unprivileged
//! app side; the root helper never runs it.
//!
//! Print mode never evaluates conflicts, and `-w` switches the check off, so
//! without this the first sign is the commit's preparation. This check reads
//! `%CONFLICTS%`, `%PROVIDES%` and `%REPLACES%` from the sync databases of
//! the user's copy ([`SyncIndex`]) and the installed packages
//! ([`LocalIndex`]). It is pure: no process, no network.
//!
//! **Refuse only when sure.** A refusal needs a direct conflict **by name or
//! by provides** between
//!
//! - an *incoming* package: a requested target or any package of the print
//!   plan's closure ([`EstimatedPlan`]), and
//! - an *installed* package that the transaction neither replaces nor
//!   upgrades,
//!
//! in either direction, as pacman checks (`lib/libalpm/conflict.c`): the
//! incoming package's `%CONFLICTS%` against the installed names and their
//! `%PROVIDES%`, and the installed package's `%CONFLICTS%` against the
//! incoming name and its `%PROVIDES%`. An installed package is left alone
//! when the plan lists it (it is upgraded; the new version may drop the
//! conflict) or when any incoming package has a `%REPLACES%` entry for its
//! name or for one of its provides. That reading is **wider than pacman's on
//! purpose** (pacman matches the name only, with the version checked, and
//! skips packages under `IgnorePkg`): when unsure, nothing is refused.
//!
//! Everything else **defers** to the commit-time guard, where pacman aborts at
//! preparation with nothing installed:
//!
//! - a conflict entry with a version constraint (`foo<2.0`, `foo=1:2`; the
//!   text has `<`, `>` or `=` before any `": "` description): the version
//!   is left to pacman, so this check stays as narrow as it is (the
//!   [`vercmp`](super::vercmp) port serves the keyring pre-step, not it);
//! - two incoming packages that conflict with each other (by name or by
//!   provides, no constraint): pacman may drop one of them before it looks at
//!   the installed packages, so which ones are really added is not known;
//! - an entry, a database or a name that is not understood: a database that
//!   is not gzip, a truncated or damaged one, one over a bound, a package of
//!   the plan that the index cannot find at the planned version. Each is an
//!   [`EarlyError`].
//!
//! **Accepted false negatives**, all caught later by the commit-time guard:
//! version-constrained conflicts; conflicts between two incoming packages
//! (the whole check gives up); conflicts that only appear through a
//! dependency choice pacman makes later (a provider picked, a package the
//! closure does not list); file conflicts (`files` are never read); a package
//! whose entry was skipped by the reader; and a replacement the check counts
//! that pacman does not make: one that names a *provision* of the installed
//! package (pacman's replacers match the name only), one whose version
//! constraint the installed version fails, one blocked by `IgnorePkg`, one
//! from a repository without the `Upgrade` usage. There the install is
//! allowed to the commit, which aborts at preparation with nothing
//! installed. **False positives are the failure to avoid**: every rule above
//! that narrows a refusal exists for that.
//!
//! **An error is not a refusal.** [`early_conflict`] returns
//! `Err(`[`EarlyError`]`)` when the answer cannot be given; the caller logs it
//! at info level (it is the machine's state, not a defect) and goes on as if
//! the check had found nothing.
//!
//! # Calling it
//!
//! The databases are about 36 MB once decompressed, so call it **off the UI
//! thread**. Its answer only ever adds a refusal to the preview: `Ok(None)`
//! and `Err` are "not known", never "no conflict", and must change nothing
//! at the commit (the commit-time guard, the `--ask` and `--noconfirm`
//! answers, the arguments the helper gets). Its result is never passed to the
//! root helper, which decides on pacman's own words alone. The databases are
//! untrusted input (a mirror writes them); the helper reads them only through
//! `syncdb`'s narrow entry point for the keyring pre-step (its own
//! databases, one package), never through this check. pacman stays the
//! arbiter: where this reading differs from
//! pacman's, the only effect is an early warning added or missed, never an
//! install allowed that pacman would refuse.
//!
//! [`early_conflict`] reads and decompresses every database on each call.
//! [`early_conflict_cached`] takes a [`SyncIndexCache`] instead and reads
//! them again only when a database of the copy changed (its identity, size
//! or time); the answer is the same. The installed packages are read on each
//! call either way.

use std::collections::{HashMap, HashSet};
use std::fmt;

use super::index::InstallTarget;
use super::questions::{PkgVersion, Refusal, ShownText};
use super::syncdb::{
    DbReadError, LocalIndex, PackageRecord, SyncIndex, SyncIndexCache, SyncPackage,
};
use super::{dbcopy::RuntimeDbCopy, EstimatedPackage, EstimatedPlan};
use crate::backend::SystemRoot;
use crate::ident::{PackageName, RepoPkg};

#[cfg(test)]
mod tests;

/// Why the check could not give an answer: not a conflict, not a refusal.
#[derive(Debug)]
pub enum EarlyError {
    /// A sync database could not be read.
    Sync(DbReadError),
    /// The local database could not be read.
    Local(DbReadError),
    /// A package of the plan or a target is in no database of the copy.
    NotInIndex(RepoPkg),
    /// A target names the package alone: pacman picks its repository, so
    /// which package the transaction adds is not known here.
    Unpinned(PackageName),
    /// The copy lists the package at another version than the plan: the copy
    /// changed after the plan was made, so what it says is not the plan's.
    VersionDiffers {
        package: RepoPkg,
        planned: String,
        listed: String,
    },
}

impl fmt::Display for EarlyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sync(why) => write!(f, "early conflict check: sync databases: {why}"),
            Self::Local(why) => write!(f, "early conflict check: local database: {why}"),
            Self::NotInIndex(package) => {
                write!(f, "early conflict check: {package} is in no database")
            }
            Self::Unpinned(name) => write!(
                f,
                "early conflict check: {name} names no repository, so its package is not known"
            ),
            Self::VersionDiffers {
                package,
                planned,
                listed,
            } => write!(
                f,
                "early conflict check: {package} is planned at {planned}, listed at {listed}"
            ),
        }
    }
}

impl std::error::Error for EarlyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sync(why) | Self::Local(why) => Some(why),
            _ => None,
        }
    }
}

/// Reads the databases and runs [`find_conflict`]. `copy` is the user's
/// private copy (the one `plan` was computed against), `root` the system
/// whose local database lists what is installed. Show a returned refusal at
/// [`Stage::Preview`](super::questions::Stage::Preview).
pub fn early_conflict(
    copy: &RuntimeDbCopy,
    root: &SystemRoot,
    targets: &[InstallTarget],
    plan: &EstimatedPlan,
) -> Result<Option<Refusal>, EarlyError> {
    let sync = SyncIndex::read(copy).map_err(EarlyError::Sync)?;
    with_local(&sync, root, targets, plan)
}

/// [`early_conflict`] with the sync databases taken from `cache`: the same
/// answer, without reading them again while the copy is unchanged.
pub fn early_conflict_cached(
    cache: &mut SyncIndexCache,
    copy: &RuntimeDbCopy,
    root: &SystemRoot,
    targets: &[InstallTarget],
    plan: &EstimatedPlan,
) -> Result<Option<Refusal>, EarlyError> {
    let sync = cache.read(copy).map_err(EarlyError::Sync)?;
    with_local(&sync, root, targets, plan)
}

fn with_local(
    sync: &SyncIndex,
    root: &SystemRoot,
    targets: &[InstallTarget],
    plan: &EstimatedPlan,
) -> Result<Option<Refusal>, EarlyError> {
    let local = LocalIndex::read(root).map_err(EarlyError::Local)?;
    find_conflict(sync, &local, targets, plan)
}

/// The check itself, over indexes already read: the first sure conflict
/// between what the transaction adds and what is installed, or `None`. The
/// order is deterministic: the requested targets first, then the rest of the
/// plan; for each, its own `%CONFLICTS%` in the order written, then the
/// installed packages' (sorted by name).
pub fn find_conflict(
    sync: &SyncIndex,
    local: &LocalIndex,
    targets: &[InstallTarget],
    plan: &EstimatedPlan,
) -> Result<Option<Refusal>, EarlyError> {
    let incoming = incoming_packages(sync, local, &pinned(targets)?, plan)?;
    if conflict_among(&incoming) {
        return Ok(None);
    }
    let names: HashSet<&PackageName> = incoming.iter().map(|p| &p.record.name).collect();
    // Everything an incoming package says it replaces.
    let replaced: HashSet<&PackageName> = incoming
        .iter()
        .flat_map(|p| p.record.replaces.iter())
        .collect();

    // Whether pacman would leave `installed` alone: the transaction upgrades
    // it (or installs the very same package), or something in it replaces it.
    let apart = |installed: &PackageRecord| {
        names.contains(&installed.name)
            || replaced.contains(&installed.name)
            || installed
                .provides
                .iter()
                .any(|name| replaced.contains(name))
    };

    for package in &incoming {
        let new = &package.record;
        // The incoming package's conflicts: met by an installed package of
        // that name or one that provides it.
        for conflict in new.conflicts.iter().filter(|c| !c.constrained) {
            for installed in local.satisfying(&conflict.name) {
                if !apart(installed) {
                    return Ok(Some(refusal(new, installed, &conflict.name)));
                }
            }
        }
        // An installed package's conflicts: met by the incoming name or one
        // of its provides.
        for met in std::iter::once(&new.name).chain(&new.provides) {
            for installed in local.conflicting_with(met) {
                if !apart(installed) {
                    return Ok(Some(refusal(new, installed, met)));
                }
            }
        }
    }
    Ok(None)
}

/// Whether two of the incoming packages conflict with each other, by name or
/// by provides, with no version constraint. pacman drops a package B from the
/// transaction when another incoming A conflicts with it and provides its name
/// (`sync.c`, `_alpm_sync_prepare`) before it checks the installed ones, so
/// what is really added is not known and the check gives up. A package never
/// conflicts with itself: `pipewire-jack` conflicts with and provides `jack`.
fn conflict_among(incoming: &[&SyncPackage]) -> bool {
    // Name to the incoming packages that are it or provide it.
    let mut owners: HashMap<&PackageName, Vec<usize>> = HashMap::new();
    for (index, package) in incoming.iter().enumerate() {
        let record = &package.record;
        for name in std::iter::once(&record.name).chain(&record.provides) {
            owners.entry(name).or_default().push(index);
        }
    }
    incoming.iter().enumerate().any(|(index, package)| {
        package
            .record
            .conflicts
            .iter()
            .filter(|conflict| !conflict.constrained)
            .any(|conflict| {
                owners
                    .get(&conflict.name)
                    .is_some_and(|who| who.iter().any(|other| *other != index))
            })
    })
}

/// The targets as the packages they name. A target that names the package
/// alone has no repository, so the check cannot say which package it adds:
/// [`EarlyError::Unpinned`], which leaves the decision to the commit.
fn pinned(targets: &[InstallTarget]) -> Result<Vec<&RepoPkg>, EarlyError> {
    targets
        .iter()
        .map(|target| match target {
            InstallTarget::Pinned(pin) => Ok(pin.repo_pkg()),
            InstallTarget::ByName(name) => Err(EarlyError::Unpinned(name.clone())),
        })
        .collect()
}

/// The packages the transaction adds, from the copy: the requested targets
/// (one that is installed and that the plan does not list is up to date,
/// `--needed` leaves it), then the rest of the plan. Each must be in the copy,
/// and a planned one at the version the plan says, else the answer is not
/// sure.
fn incoming_packages<'a>(
    sync: &'a SyncIndex,
    local: &LocalIndex,
    targets: &[&RepoPkg],
    plan: &EstimatedPlan,
) -> Result<Vec<&'a SyncPackage>, EarlyError> {
    let lines: HashMap<&RepoPkg, &EstimatedPackage> =
        plan.packages().iter().map(|p| (&p.package, p)).collect();
    let in_order = targets
        .iter()
        .copied()
        .chain(plan.packages().iter().map(|p| &p.package));
    let mut seen: HashSet<&RepoPkg> = HashSet::new();
    let mut incoming = Vec::new();
    for package in in_order {
        if !seen.insert(package) {
            continue;
        }
        let line = lines.get(package);
        if line.is_none() && local.get(package.name()).is_some() {
            continue;
        }
        let listed = sync
            .get(package)
            .ok_or_else(|| EarlyError::NotInIndex(package.clone()))?;
        if let Some(line) = line {
            if listed.record.version.as_str() != line.version {
                return Err(EarlyError::VersionDiffers {
                    package: package.clone(),
                    planned: line.version.clone(),
                    listed: listed.record.version.to_string(),
                });
            }
        }
        incoming.push(listed);
    }
    Ok(incoming)
}

/// pacman's own wording of a conflict: `new-version and installed-version
/// are in conflict (name)`, where the bracket is left out when `name` is the
/// name of either package (`callback.c`: it would only repeat what is said).
fn refusal(new: &PackageRecord, installed: &PackageRecord, over: &PackageName) -> Refusal {
    Refusal::Conflict {
        a: PkgVersion {
            name: new.name.clone(),
            version: new.version.clone(),
        },
        b: PkgVersion {
            name: installed.name.clone(),
            version: installed.version.clone(),
        },
        reason: (over != &new.name && over != &installed.name)
            .then(|| ShownText::new(over.as_str())),
    }
}
