//! The `build` verb's steps B1 to B13 (`docs/privileged-helper.md` section
//! 9.2), in their order, over a [`Host`] that does each one.
//!
//! The order is this module's alone, and the network proofs hold it in
//! the types: a `Fetch` needs the [`FetchNetns`] that only
//! [`Networks::make_fetch`](crate::helper::aur::net::netns::Networks::make_fetch)
//! gives; every step that runs recipe code (`Evaluate`, `Build`), the
//! dependency plan and every opt-in namespace need the [`NetworkCut`] that
//! only the cut (or the proof that no fetch namespace was made) gives, and
//! taking the cut consumes the fetch namespace's proof (MUSTs b and h).
//!
//! - B5 to B8: a node's sources are announced from its reviewed
//!   `.SRCINFO` before any recipe code; the fetch namespace is made only
//!   when a node declares a remote source, and cut before the first
//!   evaluation, whether the fetches passed or not.
//! - B11: nodes deepest first (the longest path from node 0), so every
//!   AUR dependency is built before what needs it; a ticked node gets a
//!   fresh opt-in namespace for its `Build` alone, ended right after.
//! - The host is asked whether the build was cancelled before each step.
//! - The first step that fails stops the build; B13 ([`Host::end`]) runs
//!   whatever happened, told whether `built` was sent.

use crate::helper::aur::net::token::{FetchNetns, NetworkCut, OptinNetns};
use crate::helper::aur::protocol::{AurPhase, BaseTree, NodeIndex};
use crate::helper::aur::request::BuildNode;

use super::Stop;

/// What each step does.
pub trait Host {
    /// A node's declared sources (B5).
    type Sources;
    /// The plan `build_plan` shows (B9).
    type Plan;

    /// `Err(Stop::Cancelled)` once `cancel`, end of file or a signal came.
    fn cancelled(&mut self) -> Result<(), Stop>;
    fn phase(&mut self, phase: AurPhase, node: Option<NodeIndex>) -> Result<(), Stop>;
    /// B1: the recipe bytes, read and checked.
    fn recipes(&mut self) -> Result<(), Stop>;
    /// B2: the folders, the lock, the space, the build account; then the
    /// recipes written.
    fn folders(&mut self) -> Result<(), Stop>;
    /// B3.
    fn snapshot(&mut self) -> Result<(), Stop>;
    /// B4.
    fn base_tree(&mut self) -> Result<BaseTree, Stop>;
    /// B5: the checker's reading of the node's `.SRCINFO`, and the source
    /// rules.
    fn announce(&mut self, node: NodeIndex) -> Result<Self::Sources, Stop>;
    /// Whether `sources` has a remote source.
    fn fetches(sources: &Self::Sources) -> bool;
    fn make_fetch(&mut self) -> Result<FetchNetns, Stop>;
    /// B6, one node.
    fn fetch(
        &mut self,
        netns: &FetchNetns,
        node: NodeIndex,
        sources: &Self::Sources,
    ) -> Result<(), Stop>;
    /// B7.
    fn cut(&mut self, netns: FetchNetns) -> Result<NetworkCut, Stop>;
    /// B7 when no node fetches: no fetch namespace exists.
    fn never_made(&mut self) -> Result<NetworkCut, Stop>;
    /// B8, one node: its sources must be the announced ones.
    fn evaluate(
        &mut self,
        cut: &NetworkCut,
        node: NodeIndex,
        sources: &Self::Sources,
    ) -> Result<(), Stop>;
    /// B9.
    fn resolve(&mut self, cut: &NetworkCut, base: BaseTree) -> Result<Self::Plan, Stop>;
    /// B10: `build_plan` sent, `confirm` with its hash read.
    fn confirm(&mut self, plan: &Self::Plan) -> Result<(), Stop>;
    /// B11's `Prep(n)`.
    fn prep(&mut self, cut: &NetworkCut, node: NodeIndex) -> Result<(), Stop>;
    fn make_optin(&mut self, cut: &NetworkCut, node: NodeIndex) -> Result<OptinNetns, Stop>;
    /// B11's `Build(n)`, its export and the checker's `package` mode.
    fn build(
        &mut self,
        cut: &NetworkCut,
        node: NodeIndex,
        optin: Option<&OptinNetns>,
    ) -> Result<(), Stop>;
    fn end_optin(&mut self, optin: OptinNetns) -> Result<(), Stop>;
    /// B12.
    fn built(&mut self) -> Result<(), Stop>;
    /// B13, always last.
    fn end(&mut self, built: bool);
}

/// Runs the build of `nodes` (checked by the request) on `host`.
pub fn run<H: Host>(host: &mut H, nodes: &[BuildNode]) -> Result<(), Stop> {
    let ended = steps(host, nodes);
    host.end(ended.is_ok());
    ended
}

fn index(at: usize) -> Result<NodeIndex, Stop> {
    NodeIndex::new(at).ok_or_else(|| Stop::Internal("a node past the cap".into()))
}

fn steps<H: Host>(host: &mut H, nodes: &[BuildNode]) -> Result<(), Stop> {
    let all = (0..nodes.len()).map(index).collect::<Result<Vec<_>, _>>()?;
    host.recipes()?;
    host.cancelled()?;
    host.phase(AurPhase::Preparing, None)?;
    host.folders()?;
    host.cancelled()?;
    host.snapshot()?;
    host.cancelled()?;
    let base = host.base_tree()?;

    let mut announced = Vec::with_capacity(all.len());
    for &node in &all {
        host.cancelled()?;
        announced.push(host.announce(node)?);
    }

    let cut = if announced.iter().any(H::fetches) {
        host.cancelled()?;
        let netns = host.make_fetch()?;
        for (&node, sources) in all.iter().zip(&announced) {
            if H::fetches(sources) {
                host.cancelled()?;
                host.phase(AurPhase::Fetching, Some(node))?;
                host.fetch(&netns, node, sources)?;
            }
        }
        host.cut(netns)?
    } else {
        host.never_made()?
    };

    for (&node, sources) in all.iter().zip(&announced) {
        host.cancelled()?;
        host.phase(AurPhase::Evaluating, Some(node))?;
        host.evaluate(&cut, node, sources)?;
    }

    host.cancelled()?;
    let plan = host.resolve(&cut, base)?;
    host.confirm(&plan)?;

    for node in build_order(nodes)? {
        host.cancelled()?;
        host.phase(AurPhase::Building, Some(node))?;
        host.prep(&cut, node)?;
        host.cancelled()?;
        if nodes[node.get()].network {
            let optin = host.make_optin(&cut, node)?;
            host.build(&cut, node, Some(&optin))?;
            host.end_optin(optin)?;
        } else {
            host.build(&cut, node, None)?;
        }
    }
    host.built()
}

/// The nodes deepest first: by their longest path from node 0, then by
/// index. A node's AUR dependencies are always deeper than the node.
pub fn build_order(nodes: &[BuildNode]) -> Result<Vec<NodeIndex>, Stop> {
    let mut depth = vec![0usize; nodes.len()];
    // The request's graph has no cycle and at most `MAX_DEPTH` edges from
    // node 0: as many passes as nodes settle every longest path.
    for _ in 0..nodes.len() {
        for (at, node) in nodes.iter().enumerate() {
            for dep in &node.aur_deps {
                let dep = dep.get();
                if dep >= nodes.len() {
                    return Err(Stop::Internal("a dependency past the nodes".into()));
                }
                depth[dep] = depth[dep].max(depth[at] + 1);
            }
        }
    }
    if depth.iter().any(|&d| d >= nodes.len().max(1)) {
        return Err(Stop::Internal("a dependency cycle".into()));
    }
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by(|a, b| depth[*b].cmp(&depth[*a]).then(a.cmp(b)));
    order.into_iter().map(index).collect()
}

#[cfg(test)]
mod tests;
