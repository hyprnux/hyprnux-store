//! B9, the dependencies (contract R7): each node's repository
//! dependencies planned against the base tree's databases and downloaded
//! into the run cache. On success it sets
//! [`Steps::resolved`](super::shared::Steps::resolved).
//!
//! Design section 9.6, in order:
//!
//! 1. Each node's needs (`depends` and `makedepends`) come from its
//!    evaluated `.SRCINFO` ([`Steps::evaluated`](super::shared::Steps::evaluated)),
//!    each name parsed again as a [`PackageName`]: one that cannot be a
//!    package's refuses `unreviewed_dependency`.
//! 2. A need another node's evaluated `pkgname` names is an AUR edge; any
//!    other is a repository dependency.
//! 3. The AUR edges, not the request's claim: a cycle, or a path from node
//!    0 longer than [`MAX_DEPTH`], refuses `too_deep`; an edge the request
//!    did not declare refuses `unreviewed_dependency` (the build order and
//!    each build's AUR packages follow the request's).
//! 4. Per node with repository dependencies, the deps plan (`-Sp`) on the
//!    base tree's `basedb/`; a name pacman cannot find refuses
//!    `unreviewed_dependency`; each line must come from a repository of
//!    `pacman-conf --repo-list`. Then one deps download (`-Sw`) of every
//!    planned package into the run folder's `cache/`, at most
//!    [`DOWNLOAD_MAX`] in all, checked before it starts. More than
//!    [`DepsResolve`]'s 256 names, or more bytes, refuse `disk_space`.
//!
//! No name reaches an argv but a [`PackageName`] root parsed itself: the
//! needs at step 1, pacman's own plan lines at step 4.

use std::collections::BTreeSet;
use std::io::Write;
use std::os::fd::AsFd;

use super::shared::{Announced, Resolved, ResolvedNode};
use super::snapshot::stop_of;
use super::RealHost;
use crate::backend::pacman::argv::{DepsResolve, Stage};
use crate::backend::pacman::questions::{
    parse_download, parse_print_plan, DownloadOutcome, OutputProblem, Refusal,
};
use crate::backend::pacman::PlanParseError;
use crate::helper::aur::build::Stop;
use crate::helper::aur::net::token::NetworkCut;
use crate::helper::aur::protocol::{AurReason, RepoDep, MAX_DEPTH};
use crate::helper::request::read_repo_list;
use crate::helper::transaction::plan_refusal;
use crate::ident::{PackageName, PackageVersion, RepoName};

/// The most every deps download of a build may take (section 9.6).
pub const DOWNLOAD_MAX: u64 = 4 << 30;

/// One node's needs, split (step 2).
#[derive(Debug, Default, PartialEq, Eq)]
struct Split {
    /// The nodes it depends on.
    aur: BTreeSet<usize>,
    /// Its repository dependencies, each once, in the recipe's order.
    repo: Vec<PackageName>,
}

fn unreviewed() -> Stop {
    Stop::check(AurReason::UnreviewedDependency)
}

fn too_deep() -> Stop {
    Stop::check(AurReason::TooDeep)
}

/// Steps 1 and 2 on every node's evaluated reading.
fn split(evaluated: &[&Announced]) -> Result<Vec<Split>, Stop> {
    evaluated
        .iter()
        .enumerate()
        .map(|(at, announced)| {
            let mut split = Split::default();
            for need in &announced.needs {
                let name = need.name.as_package_name().ok_or_else(unreviewed)?;
                if announced.pkgnames.contains(&name) {
                    // A package of its own recipe: not a dependency.
                    continue;
                }
                let providers: Vec<usize> = evaluated
                    .iter()
                    .enumerate()
                    .filter(|(other, them)| *other != at && them.pkgnames.contains(&name))
                    .map(|(other, _)| other)
                    .collect();
                if providers.is_empty() {
                    if !split.repo.contains(&name) {
                        split.repo.push(name);
                    }
                } else {
                    split.aur.extend(providers);
                }
            }
            Ok(split)
        })
        .collect()
}

/// The longest path of AUR edges from `from`; a cycle refuses `too_deep`.
fn longest(splits: &[Split], from: usize, path: &mut Vec<usize>) -> Result<usize, Stop> {
    if path.contains(&from) {
        return Err(too_deep());
    }
    path.push(from);
    let mut deepest = 0;
    for &to in &splits[from].aur {
        deepest = deepest.max(1 + longest(splits, to, path)?);
    }
    path.pop();
    Ok(deepest)
}

/// Step 3: the evaluated edges against the depth cap, then against the
/// request's own edges (`declared`, by node).
fn check_edges(splits: &[Split], declared: &[BTreeSet<usize>]) -> Result<(), Stop> {
    for start in 0..splits.len() {
        let deepest = longest(splits, start, &mut Vec::new())?;
        if start == 0 && deepest > MAX_DEPTH {
            return Err(too_deep());
        }
    }
    for (split, declared) in splits.iter().zip(declared) {
        if !split.aur.is_subset(declared) {
            return Err(unreviewed());
        }
    }
    Ok(())
}

/// A plan line that is not one: refused as root refuses its own plan's.
fn bad_line(number: usize) -> Stop {
    stop_of(plan_refusal(
        Refusal::Unreadable(OutputProblem::BadPlan(PlanParseError::BadLine(number))),
        None,
    ))
}

impl<F: AsFd, W: Write> RealHost<'_, F, W> {
    /// B9.
    pub(super) fn resolve_step(&mut self, _cut: &NetworkCut) -> Result<(), Stop> {
        let evaluated = (0..self.nodes.len())
            .map(|at| {
                self.steps
                    .evaluated
                    .get(&at)
                    .map(|evaluated| &evaluated.srcinfo)
                    .ok_or_else(|| Stop::Internal(format!("node {at} not evaluated before B9")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let splits = split(&evaluated)?;
        let declared: Vec<BTreeSet<usize>> = self
            .nodes
            .iter()
            .map(|node| node.aur_deps.iter().map(|dep| dep.get()).collect())
            .collect();
        check_edges(&splits, &declared)?;

        let id = self.id.transaction().clone();
        let repos = if splits.iter().any(|split| !split.repo.is_empty()) {
            read_repo_list(self.exec)
                .map_err(|why| Stop::Internal(format!("pacman-conf --repo-list: {why:?}")))?
        } else {
            Vec::new()
        };
        let mut nodes = Vec::with_capacity(splits.len());
        // Every planned package once, with its download size.
        let mut wanted: Vec<(PackageName, u64)> = Vec::new();
        for split in &splits {
            if split.repo.is_empty() {
                nodes.push(ResolvedNode {
                    repo_deps: Vec::new(),
                    prep: Vec::new(),
                });
                continue;
            }
            let argv = DepsResolve::plan_step(&id, &split.repo)
                .ok_or_else(|| Stop::check(AurReason::DiskSpace))?;
            let ran = self.pacman_step(Stage::DepsPlan, argv)?;
            let plan = parse_print_plan(&ran.stdout, &ran.stderr, ran.exit).map_err(|refusal| {
                match refusal {
                    Refusal::NotFound { .. } => unreviewed(),
                    refusal => stop_of(plan_refusal(refusal, None)),
                }
            })?;
            let mut node = ResolvedNode {
                repo_deps: Vec::with_capacity(plan.packages().len()),
                prep: Vec::with_capacity(plan.packages().len()),
            };
            for (at, line) in plan.packages().iter().enumerate() {
                let name = line.package.name().clone();
                let repo: &RepoName = line.package.repo();
                if !repos.contains(repo) {
                    return Err(unreviewed());
                }
                let version: PackageVersion = line.version.parse().map_err(|_| bad_line(at + 1))?;
                if node.prep.contains(&name) {
                    return Err(bad_line(at + 1));
                }
                if !wanted.iter().any(|(seen, _)| *seen == name) {
                    wanted.push((name.clone(), line.download_bytes));
                }
                node.repo_deps.push(RepoDep {
                    repo: repo.clone(),
                    name: name.clone(),
                    version,
                });
                node.prep.push(name);
            }
            nodes.push(node);
        }

        let download_bytes = wanted
            .iter()
            .try_fold(0u64, |total, (_, bytes)| total.checked_add(*bytes))
            .filter(|total| *total <= DOWNLOAD_MAX)
            .ok_or_else(|| Stop::check(AurReason::DiskSpace))?;
        if !wanted.is_empty() {
            let names: Vec<PackageName> = wanted.into_iter().map(|(name, _)| name).collect();
            let argv = DepsResolve::download_step(&id, &names)
                .ok_or_else(|| Stop::check(AurReason::DiskSpace))?;
            let ran = self.pacman_step(Stage::DepsDownload, argv)?;
            match parse_download(&ran.stdout, &ran.stderr, ran.exit) {
                DownloadOutcome::Clear { replacements, .. } if replacements.is_empty() => {}
                DownloadOutcome::Clear { .. } => {
                    return Err(Stop::Internal("a replacement in a deps download".into()))
                }
                DownloadOutcome::Refused(refusal) => {
                    return Err(stop_of(plan_refusal(refusal, None)))
                }
            }
        }
        self.steps.resolved = Some(Resolved {
            nodes,
            download_bytes,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
