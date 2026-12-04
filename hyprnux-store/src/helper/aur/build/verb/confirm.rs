//! B10, the plan and its confirmation (contract R9): `build_plan` made
//! from [`Steps`](super::shared::Steps), sent, then `confirm` with the
//! sha256 of that line's exact bytes, within 15 minutes. On success it
//! sets [`Steps::confirmed`](super::shared::Steps::confirmed).
//!
//! The plan is serialized once: the bytes sent are the bytes hashed, and
//! what [`Confirmed`] keeps is read back from those bytes, so the steps
//! after B10 build what the person confirmed and nothing else. One
//! `confirm` line is read; any other line, a wrong hash or the deadline
//! refuses, with no second try.

use std::io::Write;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::shared::{AnnouncedKind, Confirmed};
use super::RealHost;
use crate::helper::aur::build::export::Fetched;
use crate::helper::aur::build::Stop;
use crate::helper::aur::net::resolv;
use crate::helper::aur::protocol::{
    AurClientMessage, AurDetail, AurHelperMessage, AurReason, AurRefusal, AurRefusalCode, BaseTree,
    Bounded, BoundsError, BuildPlan, PlannedGit, PlannedNode, PlannedSource,
};
use crate::helper::aur::request::BuildNode;
use crate::helper::download::CONFIRM_WAIT;
use crate::helper::protocol::{self as wire, LineError, Waited};
use crate::ident::{Sha256Hex, SourceSum};

impl<F: AsFd, W: Write> RealHost<'_, F, W> {
    /// B9's end: the plan of every step so far.
    pub(super) fn plan_step(&mut self, base: BaseTree) -> Result<BuildPlan, Stop> {
        let resolved = self
            .steps
            .resolved
            .as_ref()
            .ok_or_else(|| Stop::Internal("no resolve before the plan".into()))?;
        if resolved.nodes.len() != self.nodes.len() {
            return Err(Stop::Internal("a resolve of other nodes".into()));
        }
        let mut fetched_bytes = 0u64;
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for (at, node) in self.nodes.iter().enumerate() {
            let missing = |step: &str| Stop::Internal(format!("node {at}: no {step}"));
            let announced = self
                .steps
                .announced
                .get(&at)
                .ok_or_else(|| missing("announce"))?;
            let evaluated = &self
                .steps
                .evaluated
                .get(&at)
                .ok_or_else(|| missing("evaluation"))?
                .srcinfo;
            // B8 refused any difference already; the plan shows the
            // sources that were fetched and checked, so they must still be
            // the ones makepkg will see.
            if evaluated.sources != announced.sources {
                return Err(Stop::check(AurReason::SourcesMismatch));
            }
            let fetched = self
                .steps
                .fetched
                .get(&at)
                .map_or(&[][..], |node| node.sources.as_slice());
            let planned = planned_sources(at, node, &announced.sources, fetched)?;
            fetched_bytes = fetched
                .iter()
                .map(|source| match source {
                    Fetched::File { bytes, .. } => *bytes,
                    Fetched::Git { bundle_bytes, .. } => *bundle_bytes,
                })
                .try_fold(fetched_bytes, u64::checked_add)
                .ok_or_else(|| Stop::Internal("fetched bytes overflow".into()))?;
            nodes.push(PlannedNode {
                base: node.base.clone(),
                version: evaluated.version.clone(),
                pkgnames: Bounded::new(evaluated.pkgnames.clone())
                    .map_err(bounds(at, "pkgnames"))?,
                repo_deps: Bounded::new(resolved.nodes[at].repo_deps.clone())
                    .map_err(bounds(at, "repo_deps"))?,
                aur_deps: Bounded::new(node.aur_deps.clone()).map_err(bounds(at, "aur_deps"))?,
                sources: Bounded::new(planned.files)
                    .map_err(|_| Stop::check(AurReason::TooManySources))?,
                git: Bounded::new(planned.git)
                    .map_err(|_| Stop::check(AurReason::TooManySources))?,
                network: node.network,
                ignore_arch: node.ignore_arch,
                fetchers: Bounded::new(evaluated.fetchers.clone())
                    .map_err(bounds(at, "fetchers"))?,
            });
        }
        Ok(BuildPlan {
            id: self.id.transaction().clone(),
            nodes: Bounded::new(nodes).map_err(|why| Stop::Internal(format!("nodes: {why}")))?,
            fetched_bytes,
            download_bytes: resolved.download_bytes,
            base_tree: base,
            resolvers: Bounded::new(resolv::resolvers())
                .map_err(|why| Stop::Internal(format!("resolvers: {why}")))?,
        })
    }

    /// B10.
    pub(super) fn confirm_step(&mut self, plan: &BuildPlan) -> Result<(), Stop> {
        self.confirm_within(plan, CONFIRM_WAIT)
    }

    /// B10, `confirm` awaited at most `wait`.
    fn confirm_within(&mut self, plan: &BuildPlan, wait: Duration) -> Result<(), Stop> {
        if self.steps.confirmed.is_some() {
            return Err(Stop::Internal("a second build_plan".into()));
        }
        // What the request chose is shown as it chose it, or not at all.
        if !self.requested(plan) {
            return Err(Stop::Internal("a build_plan other than the request".into()));
        }
        let sealed = Sealed::seal(plan)?;
        self.out
            .write_all(&sealed.line)
            .and_then(|()| self.out.write_all(b"\n"))
            .and_then(|()| self.out.flush())
            // Nobody reads: the app is gone.
            .map_err(|_| Stop::Cancelled)?;
        let deadline = Instant::now() + wait;
        let line = match self.lines.next_line_or(deadline, self.signals) {
            Ok(Waited::Line(line)) => line,
            Ok(Waited::Watched) | Err(LineError::Eof) => return Err(Stop::Cancelled),
            Err(LineError::Timeout) => return Err(Stop::refused(AurRefusalCode::Timeout, None)),
            Err(LineError::TooLong) => {
                return Err(Stop::refused(
                    AurRefusalCode::Protocol,
                    Some(AurReason::LineTooLong),
                ))
            }
            Err(LineError::TooMany) => {
                return Err(Stop::refused(
                    AurRefusalCode::Protocol,
                    Some(AurReason::TooManyLines),
                ))
            }
            Err(LineError::Io(kind)) => {
                return Err(Stop::Internal(format!("reading the app: {kind:?}")))
            }
        };
        let hash = match wire::parse::<AurClientMessage>(&line) {
            Ok(AurClientMessage::Confirm(answer)) => answer.hash,
            Ok(AurClientMessage::Cancel(_)) => return Err(Stop::Cancelled),
            Ok(_) => {
                return Err(Stop::refused(
                    AurRefusalCode::Protocol,
                    Some(AurReason::UnexpectedMessage),
                ))
            }
            Err(_) => {
                return Err(Stop::refused(
                    AurRefusalCode::Protocol,
                    Some(AurReason::BadMessage),
                ))
            }
        };
        // Compared once: a wrong hash has no second try.
        if hash.parse::<Sha256Hex>().ok() != Some(sealed.sha256) {
            return Err(Stop::refused(AurRefusalCode::Hash, None));
        }
        self.steps.confirmed = Some(Confirmed { plan: sealed.plan });
        Ok(())
    }

    /// Whether `plan` is of this build and says, node by node, what the
    /// request asked: the base, the AUR dependencies, the network and
    /// `ignore_arch`.
    fn requested(&self, plan: &BuildPlan) -> bool {
        let planned = plan.nodes.as_slice();
        plan.id == *self.id.transaction()
            && planned.len() == self.nodes.len()
            && planned.iter().zip(self.nodes).all(|(planned, node)| {
                planned.base == node.base
                    && planned.aur_deps.as_slice() == node.aur_deps.as_slice()
                    && planned.network == node.network
                    && planned.ignore_arch == node.ignore_arch
            })
    }
}

/// A plan as its `build_plan` line: the bytes, their sha256, and the plan
/// those bytes read back as.
struct Sealed {
    /// Without its newline: what the hash is of.
    line: Vec<u8>,
    sha256: Sha256Hex,
    plan: BuildPlan,
}

impl Sealed {
    fn seal(plan: &BuildPlan) -> Result<Self, Stop> {
        let mut line = wire::to_line(&AurHelperMessage::BuildPlan(plan.clone()));
        line.pop();
        // What later steps use is what the bytes say, not the value they
        // were made from: a field the line would drop or change stops here.
        let plan = match wire::parse::<AurHelperMessage>(&line) {
            Ok(AurHelperMessage::BuildPlan(read)) if read == *plan => read,
            _ => return Err(Stop::Internal("build_plan does not read back".into())),
        };
        let sha256 = Sha256Hex::from_bytes(Sha256::digest(&line).into());
        Ok(Self { line, sha256, plan })
    }
}

/// One node's downloads and git repositories, as `build_plan` shows them.
#[derive(Debug, Default)]
struct Planned {
    files: Vec<PlannedSource>,
    git: Vec<PlannedGit>,
}

/// Every remote source of node `at` with what B6 fetched for it; a
/// source without its fetched copy, a copy of another kind, a copy no
/// source asked for, or a recipe sha256 the copy does not have refuses.
fn planned_sources(
    at: usize,
    node: &BuildNode,
    sources: &[super::shared::AnnouncedSource],
    fetched: &[Fetched],
) -> Result<Planned, Stop> {
    let mut planned = Planned::default();
    let mut used = vec![false; fetched.len()];
    for source in sources {
        if let AnnouncedKind::Local { .. } = source.kind {
            continue;
        }
        let found = fetched.iter().position(|copy| match copy {
            Fetched::File { index, .. } | Fetched::Git { index, .. } => *index == source.index,
        });
        let refuse = |reason| source_refusal(reason, at, node, source.index);
        let Some(found) = found.filter(|&found| !used[found]) else {
            return Err(refuse(AurReason::UnpinnedSource));
        };
        used[found] = true;
        match (&source.kind, &fetched[found]) {
            (AnnouncedKind::File { name, url, sum }, Fetched::File { bytes, sha256, .. }) => {
                let pin = SourceSum::Sha256(*sha256.as_bytes());
                if matches!(sum, Some(SourceSum::Sha256(_))) && *sum != Some(pin) {
                    return Err(refuse(AurReason::SourceChecksum));
                }
                planned.files.push(PlannedSource {
                    file: name.clone(),
                    url: url.clone(),
                    sum: sum.unwrap_or(pin),
                    bytes: *bytes,
                    pinned: sum.is_none(),
                });
            }
            (
                AnnouncedKind::Git {
                    name,
                    url,
                    fragment,
                },
                Fetched::Git {
                    bundle_bytes,
                    commit,
                    tree,
                    ..
                },
            ) => planned.git.push(PlannedGit {
                name: name.clone(),
                url: url.clone(),
                reference: fragment.clone(),
                commit: (*commit).into(),
                tree: (*tree).into(),
                bundle_bytes: *bundle_bytes,
            }),
            _ => return Err(refuse(AurReason::UnpinnedSource)),
        }
    }
    if used.contains(&false) {
        return Err(Stop::check(AurReason::SourcesMismatch));
    }
    Ok(planned)
}

/// A list of node `at` past its protocol bound, which the steps before
/// already hold: a broken invariant, not the recipe's doing.
fn bounds(at: usize, what: &'static str) -> impl FnOnce(BoundsError) -> Stop {
    move |why| Stop::Internal(format!("node {at}: {what}: {why}"))
}

/// `build_check` on one source of node `at`.
fn source_refusal(reason: AurReason, at: usize, node: &BuildNode, source: usize) -> Stop {
    Stop::Refused(Box::new(AurRefusal {
        code: AurRefusalCode::BuildCheck,
        detail: AurDetail {
            reason: Some(reason),
            node: u32::try_from(at).ok(),
            source: u32::try_from(source).ok(),
            base: Some(node.base.clone()),
            ..AurDetail::default()
        },
    }))
}

#[cfg(test)]
mod tests;
