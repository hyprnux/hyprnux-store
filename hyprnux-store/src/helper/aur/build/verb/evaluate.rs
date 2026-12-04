//! B8, the evaluation (contract R6): one `Evaluate(n)`, offline, through
//! [`RealHost::run_step`]; the checker reads its `.SRCINFO`, whose sources
//! must be the announced ones (`sources_mismatch`), and whose install
//! scripts must be the announced ones too (`install_script_unreviewed`). On success it sets
//! [`Steps::evaluated`](super::shared::Steps::evaluated) for the node.
//!
//! The evaluated recipe must be the request's node's (`base_mismatch`) and
//! build here: one that does not, and the
//! person did not choose to try anyway (`ignore_arch`), refuses
//! `architecture`; `ignore_arch` on a recipe that does build here is a
//! request the app should not have sent.

use std::io::Write;
use std::os::fd::AsFd;

use super::shared::{Announced, AnnouncedKind, AnnouncedSource, Evaluated};
use super::RealHost;
use crate::helper::aur::build::container;
use crate::helper::aur::build::export::Collected;
use crate::helper::aur::build::runner::{Export, StepRun};
use crate::helper::aur::build::Stop;
use crate::helper::aur::net::token::NetworkCut;
use crate::helper::aur::protocol::{
    AurDetail, AurReason, AurRefusal, AurRefusalCode, NodeIndex, SourceField,
};
use crate::helper::aur::stage::plan::{EvaluatePlan, NetRule, PlanFile, StagePlan};

fn refused(
    code: AurRefusalCode,
    reason: Option<AurReason>,
    node: NodeIndex,
    at: Option<(usize, SourceField)>,
) -> Stop {
    Stop::Refused(Box::new(AurRefusal {
        code,
        detail: AurDetail {
            reason,
            node: u32::try_from(node.get()).ok(),
            source: at.and_then(|(index, _)| u32::try_from(index).ok()),
            field: at.map(|(_, field)| field),
            ..AurDetail::default()
        },
    }))
}

/// What differs between two sources at the same place.
fn field(announced: &AnnouncedSource, evaluated: &AnnouncedSource) -> SourceField {
    use AnnouncedKind::{File, Git, Local};
    match (&announced.kind, &evaluated.kind) {
        _ if announced.index != evaluated.index => SourceField::Entry,
        (Local { name: a }, Local { name: b }) if a != b => SourceField::Name,
        (File { name: a, .. }, File { name: b, .. })
        | (Git { name: a, .. }, Git { name: b, .. })
            if a != b =>
        {
            SourceField::Name
        }
        (File { url: a, .. }, File { url: b, .. }) | (Git { url: a, .. }, Git { url: b, .. })
            if a != b =>
        {
            SourceField::Url
        }
        (File { sum: a, .. }, File { sum: b, .. }) if a != b => SourceField::Sum,
        (Git { fragment: a, .. }, Git { fragment: b, .. }) if a != b => SourceField::Fragment,
        _ => SourceField::Entry,
    }
}

/// The first place where the evaluated sources are not the announced
/// ones, by source index, and what differs there: `Order` when the source
/// found there is announced elsewhere, `Entry` when one list is longer.
fn mismatch(announced: &Announced, evaluated: &Announced) -> Option<(usize, SourceField)> {
    let (a, b) = (&announced.sources, &evaluated.sources);
    (0..a.len().max(b.len())).find_map(|at| match (a.get(at), b.get(at)) {
        (Some(x), Some(y)) if x == y => None,
        (Some(_), Some(y)) if a.iter().any(|other| other.kind == y.kind) => {
            Some((at, SourceField::Order))
        }
        (Some(x), Some(y)) => Some((at, field(x, y))),
        _ => Some((at, SourceField::Entry)),
    })
}

impl<F: AsFd, W: Write> RealHost<'_, F, W> {
    /// B8, one node.
    pub(super) fn evaluate_step(
        &mut self,
        cut: &NetworkCut,
        node: NodeIndex,
        sources: &Announced,
    ) -> Result<(), Stop> {
        let n = node.get();
        if self.steps.evaluated.contains_key(&n) {
            return Err(Stop::Internal(format!("node {n} evaluated twice")));
        }
        let built = self
            .nodes
            .get(n)
            .ok_or_else(|| Stop::Internal(format!("no node {n}")))?;
        let recipe = built
            .files
            .iter()
            .map(|file| PlanFile {
                name: file.name.clone(),
                sha256: file.sha256,
            })
            .collect();
        let ignore_arch = built.ignore_arch;
        let base = built.base.clone();
        let collected = self.run_step(StepRun {
            argv: container::evaluate(cut, node, self.limits),
            plan: StagePlan::Evaluate(EvaluatePlan {
                recipe,
                network: NetRule {
                    fetch_cookie: cut.dead_cookie(),
                    optin_cookie: None,
                },
            }),
            export: Export::Evaluate,
        })?;
        let Some(Collected::Evaluate(bytes)) = collected else {
            return Err(Stop::Internal(format!(
                "Evaluate({n}) exported something else"
            )));
        };
        let srcinfo = self.checks.srcinfo(node, &bytes)?;
        if srcinfo.base != base {
            return Err(refused(
                AurRefusalCode::BuildCheck,
                Some(AurReason::BaseMismatch),
                node,
                None,
            ));
        }
        match (srcinfo.builds_here, ignore_arch) {
            (false, false) => {
                return Err(refused(
                    AurRefusalCode::BuildCheck,
                    Some(AurReason::Architecture),
                    node,
                    None,
                ));
            }
            (true, true) => {
                return Err(refused(AurRefusalCode::Request, None, node, None));
            }
            _ => {}
        }
        if let Some(at) = mismatch(sources, &srcinfo) {
            return Err(refused(
                AurRefusalCode::BuildCheck,
                Some(AurReason::SourcesMismatch),
                node,
                Some(at),
            ));
        }
        // The install scripts makepkg packs are the files the reviewed
        // `.SRCINFO` names: the review labelled those, and the install
        // binds each `.INSTALL` to its file.
        if srcinfo.installs != sources.installs {
            return Err(refused(
                AurRefusalCode::BuildCheck,
                Some(AurReason::InstallScriptUnreviewed),
                node,
                None,
            ));
        }
        self.steps.evaluated.insert(n, Evaluated { srcinfo });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
