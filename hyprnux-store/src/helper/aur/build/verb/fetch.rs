//! B6, the fetch (contract R5): one `Fetch(n)` in the fetch namespace
//! through [`RealHost::run_step`], its plan from the announced remote
//! sources, its export copied into the work folder's `src/<n>`. On
//! success it sets [`Steps::fetched`](super::shared::Steps::fetched) for
//! the node.
//!
//! A download with no usable sum (none, `SKIP` or a weak one: `sum` is
//! `None`) is fetched all the same: root's sha256 of the bytes it copied
//! out ([`Fetched::File`]) becomes its pin, which `build_plan` shows with
//! `pinned: true` on its own line, covered by the plan's one confirmation,
//! and the build then gets only that file, with the network cut
//!. [`planned`] makes those
//! lines for `build_plan`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

use rustix::fs::Mode;
use rustix::io::Errno;

use super::shared::{Announced, AnnouncedKind, FetchedNode};
use super::RealHost;
use crate::helper::aur::build::container;
use crate::helper::aur::build::export::{Collected, FetchKind, FetchSource, Fetched};
use crate::helper::aur::build::runner::{Export, StepRun};
use crate::helper::aur::build::Stop;
use crate::helper::aur::net::token::FetchNetns;
use crate::helper::aur::protocol::{
    AurDetail, AurReason, AurRefusal, AurRefusalCode, NodeIndex, PlannedGit, PlannedSource,
};
use crate::helper::aur::stage::plan::{FetchItem, FetchPlan, HttpsUrl, StagePlan};
use crate::helper::root::{check_dir, open_dir_at};
use crate::ident::{GitRef, RecipeFileName, SourceSum};

/// The sources' folder in the work folder.
pub const SRC_DIR: &str = "src";

/// The most bytes of sources and bundles one build copies out (section
/// 9.2's output bounds); each file is also held to 2 GiB.
pub const SOURCES_TOTAL_MAX: u64 = 4 << 30;

/// A refusal about one source of one node.
fn source_refused(code: AurRefusalCode, reason: AurReason, node: NodeIndex, index: usize) -> Stop {
    Stop::Refused(Box::new(AurRefusal {
        code,
        detail: AurDetail {
            reason: Some(reason),
            node: u32::try_from(node.get()).ok(),
            source: u32::try_from(index).ok(),
            ..AurDetail::default()
        },
    }))
}

/// The stage's plan and the export's expectations for `sources`' remote
/// sources, in their order. A URL that is not `https://` refuses
/// (`build_check`, `unsupported_source`) before anything runs.
fn fetch_plan(
    node: NodeIndex,
    sources: &Announced,
) -> Result<(Vec<FetchItem>, Vec<FetchSource>), Stop> {
    let mut items = Vec::new();
    let mut expect = Vec::new();
    for source in sources.remote() {
        let unsupported = || {
            source_refused(
                AurRefusalCode::BuildCheck,
                AurReason::UnsupportedSource,
                node,
                source.index,
            )
        };
        let index = u32::try_from(source.index).map_err(|_| unsupported())?;
        let (url, git, kind) = match &source.kind {
            AnnouncedKind::Local { .. } => continue,
            AnnouncedKind::File { name, url, sum } => {
                let name: RecipeFileName = name.as_str().parse().map_err(|_| unsupported())?;
                let kind = FetchKind::File { name, sum: *sum };
                (url, None, kind)
            }
            AnnouncedKind::Git { url, fragment, .. } => {
                (url, Some(fragment.clone()), FetchKind::Git)
            }
        };
        let url = HttpsUrl::try_from(String::from(url.clone())).map_err(|_| unsupported())?;
        items.push(FetchItem { index, url, git });
        expect.push(FetchSource {
            index: source.index,
            kind,
        });
    }
    Ok((items, expect))
}

/// `name` in `parent`, root 0755: made when `new` (it must not exist
/// yet), else made or reused. One reused is held to that mode, never
/// changed to it: any other mode refuses.
pub(super) fn folder(
    parent: BorrowedFd<'_>,
    name: &str,
    here: &Path,
    owner: u32,
    new: bool,
) -> Result<OwnedFd, Stop> {
    let internal = |why: String| Stop::Internal(format!("{}: {why}", here.display()));
    let made = match rustix::fs::mkdirat(parent, name, Mode::from_raw_mode(0o755)) {
        Ok(()) => true,
        Err(Errno::EXIST) if !new => false,
        Err(errno) => return Err(internal(errno.to_string())),
    };
    let dir =
        open_dir_at(parent, OsStr::new(name), here).map_err(|why| internal(why.to_string()))?;
    if made {
        rustix::fs::fchmod(&dir, Mode::from_raw_mode(0o755))
            .map_err(|errno| internal(errno.to_string()))?;
    }
    let stat = check_dir(&dir, here, owner).map_err(|why| internal(why.to_string()))?;
    if stat.st_mode & 0o7777 != 0o755 {
        return Err(internal(format!("mode {:o}", stat.st_mode & 0o7777)));
    }
    Ok(dir)
}

/// What is left of the build's sources budget after the nodes fetched
/// so far.
fn budget_left(fetched: &BTreeMap<usize, FetchedNode>) -> Result<u64, Stop> {
    let spent: u64 = fetched
        .values()
        .flat_map(|node| &node.sources)
        .map(|source| match source {
            Fetched::File { bytes, .. } => *bytes,
            Fetched::Git { bundle_bytes, .. } => *bundle_bytes,
        })
        .sum();
    SOURCES_TOTAL_MAX
        .checked_sub(spent)
        .ok_or_else(|| Stop::Internal("over the sources' budget".into()))
}

/// A `#commit=` source must have fetched that commit (the stage checks it
/// too).
fn check_commits(node: NodeIndex, sources: &Announced, got: &[Fetched]) -> Result<(), Stop> {
    for fetched in got {
        let Fetched::Git { index, commit, .. } = fetched else {
            continue;
        };
        let fragment = sources
            .sources
            .iter()
            .find_map(|source| match &source.kind {
                AnnouncedKind::Git { fragment, .. } if source.index == *index => Some(fragment),
                _ => None,
            });
        if let Some(GitRef::Commit(want)) = fragment {
            if want != commit {
                return Err(source_refused(
                    AurRefusalCode::BuildFailed,
                    AurReason::GitPinMismatch,
                    node,
                    *index,
                ));
            }
        }
    }
    Ok(())
}

impl<F: AsFd, W: Write> RealHost<'_, F, W> {
    /// B6, one node.
    pub(super) fn fetch_step(
        &mut self,
        netns: &FetchNetns,
        node: NodeIndex,
        sources: &Announced,
    ) -> Result<(), Stop> {
        let n = node.get();
        if self.steps.fetched.contains_key(&n) {
            return Err(Stop::Internal(format!("node {n} fetched twice")));
        }
        let (items, expect) = fetch_plan(node, sources)?;
        if items.is_empty() {
            return Err(Stop::Internal(format!("node {n} fetches nothing")));
        }
        let mut budget = budget_left(&self.steps.fetched)?;
        let owner = self.root.owner();
        let argv = container::fetch(netns, node, self.limits);
        let folders = self.folders_made()?;
        let work = folders.work();
        let src_here = work.path().join(SRC_DIR);
        let src = folder(work.dir(), SRC_DIR, &src_here, owner, false)?;
        let name = node.get().to_string();
        let dest = folder(src.as_fd(), &name, &src_here.join(&name), owner, true)?;
        let collected = self.run_step(StepRun {
            argv,
            plan: StagePlan::Fetch(FetchPlan { sources: items }),
            export: Export::Fetch {
                sources: &expect,
                dest: dest.as_fd(),
                budget: &mut budget,
            },
        })?;
        let Some(Collected::Fetch(got)) = collected else {
            return Err(Stop::Internal(format!(
                "Fetch({n}) exported something else"
            )));
        };
        let indexes = |fetched: &Fetched| match fetched {
            Fetched::File { index, .. } | Fetched::Git { index, .. } => *index,
        };
        if !got
            .iter()
            .map(indexes)
            .eq(expect.iter().map(|source| source.index))
        {
            return Err(Stop::Internal(format!("Fetch({n}) exported other sources")));
        }
        check_commits(node, sources, &got)?;
        self.steps.fetched.insert(n, FetchedNode { sources: got });
        Ok(())
    }
}

/// `build_plan`'s lines for one node's downloads and git sources, in the
/// announced order, from what B6 copied out. A download whose recipe
/// gave no usable sum is `pinned`, its sum root's sha256 of the bytes it
/// fetched; any other keeps the recipe's sum, which B6 checked. A remote
/// source without its fetched copy (or one of another kind) is a bug.
#[allow(
    dead_code,
    reason = "build_plan's sources, called by confirm.rs in its slice"
)]
pub(super) fn planned(
    sources: &Announced,
    fetched: Option<&FetchedNode>,
) -> Result<(Vec<PlannedSource>, Vec<PlannedGit>), Stop> {
    let mut files = Vec::new();
    let mut git = Vec::new();
    for source in sources.remote() {
        let copy = fetched.and_then(|node| {
            node.sources.iter().find(|fetched| match fetched {
                Fetched::File { index, .. } | Fetched::Git { index, .. } => *index == source.index,
            })
        });
        let missing = || Stop::Internal(format!("source {} was not fetched", source.index));
        match (&source.kind, copy) {
            (AnnouncedKind::Local { .. }, _) => {}
            (AnnouncedKind::File { name, url, sum }, Some(Fetched::File { bytes, sha256, .. })) => {
                let (sum, pinned) = match sum {
                    Some(sum) => (*sum, false),
                    None => (SourceSum::Sha256(*sha256.as_bytes()), true),
                };
                files.push(PlannedSource {
                    file: name.clone(),
                    url: url.clone(),
                    sum,
                    bytes: *bytes,
                    pinned,
                });
            }
            (
                AnnouncedKind::Git {
                    name,
                    url,
                    fragment,
                },
                Some(Fetched::Git {
                    commit,
                    tree,
                    bundle_bytes,
                    ..
                }),
            ) => git.push(PlannedGit {
                name: name.clone(),
                url: url.clone(),
                reference: fragment.clone(),
                commit: (*commit).into(),
                tree: (*tree).into(),
                bundle_bytes: *bundle_bytes,
            }),
            _ => return Err(missing()),
        }
    }
    Ok((files, git))
}

#[cfg(test)]
mod tests;
