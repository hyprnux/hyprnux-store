//! What one step of the build hands to the steps after it. Each type is
//! made by one step's file alone and read by the others; their shapes are
//! frozen (a change goes through the build's contract).

use std::collections::BTreeMap;

use crate::aurcheck::answer::{PackageInstall, Relation};
use crate::helper::aur::build::export::Fetched;
use crate::helper::aur::protocol::{
    BaseTree, BuildPlan, BuiltPackage, Fetcher, NodeIndex, RepoDep,
};
use crate::ident::{
    AurBase, GitRef, PackageName, PackageVersion, RecipeFileName, SourceFileName, SourceSum,
};
use crate::url::PublicUrl;

/// B3 passed (`snapshot.rs`): the host's sync databases and its package
/// cache are this transaction's snapshot, and the system is at it.
#[allow(
    dead_code,
    reason = "the build's contract: made by its step's file in the parallel slices"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot;

/// B4 (`base.rs`): the base tree at `paths::BASE_TREE`, at the snapshot.
#[allow(
    dead_code,
    reason = "the build's contract: made by its step's file in the parallel slices"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Base {
    pub tree: BaseTree,
}

/// A node's `.SRCINFO` as root uses it: the checker's typed answer read
/// again and the source rules applied (section 9.4), none refused. B5
/// makes it from the reviewed `.SRCINFO`, B8 from `--printsrcinfo`'s
/// output ([`Checks::srcinfo`](super::super::checks::Checks::srcinfo));
/// B8 refuses `sources_mismatch` unless both `sources` are equal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announced {
    /// `pkgbase`. B5 refuses `base_mismatch` unless it is the request's
    /// node's base.
    pub base: AurBase,
    pub version: PackageVersion,
    pub pkgnames: Vec<PackageName>,
    /// The x86_64 sources in makepkg's order.
    pub sources: Vec<AnnouncedSource>,
    /// `depends` and `makedepends` for x86_64: B9's input.
    pub needs: Vec<Relation>,
    /// The toolchains whose own fetcher the recipe uses.
    pub fetchers: Vec<Fetcher>,
    /// `arch` has x86_64 or `any`. B5 and B8 refuse `architecture` when
    /// it is false and the request's node does not ask for
    /// `ignore_arch`, and refuse the request when it is true and the node
    /// does (a bypass nothing needs).
    pub builds_here: bool,
    /// Each package's install script, by the recipe file `install` names
    /// for it, each package at most once and one of `pkgnames`. B5 refuses
    /// one that is not a reviewed file or not text, B8 refuses
    /// `install_script_unreviewed` unless both are equal, and a built
    /// package's `.INSTALL` must be exactly its file.
    pub installs: Vec<PackageInstall>,
}

/// One source, by its index in the node's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnouncedSource {
    pub index: usize,
    pub kind: AnnouncedKind,
}

#[allow(
    dead_code,
    reason = "the build's contract: used by its step's file in the parallel slices"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnnouncedKind {
    /// A file of the reviewed recipe.
    Local { name: RecipeFileName },
    /// A download, saved as `name`. `sum`: the recipe's, checked at B6;
    /// `None`: no usable sum (none, `SKIP` or a weak one), pinned by root's
    /// sha256 at B6 and confirmed in `build_plan`.
    File {
        name: SourceFileName,
        url: PublicUrl,
        sum: Option<SourceSum>,
    },
    /// A git repository, always pinned at B6 (commit and tree).
    Git {
        name: SourceFileName,
        url: PublicUrl,
        fragment: GitRef,
    },
}

impl Announced {
    /// The remote sources: what `Fetch(n)` fetches.
    pub fn remote(&self) -> impl Iterator<Item = &AnnouncedSource> {
        self.sources
            .iter()
            .filter(|source| !matches!(source.kind, AnnouncedKind::Local { .. }))
    }

    /// The recipe file `install` names for the package `name`, if any.
    pub fn install_of(&self, name: &PackageName) -> Option<&RecipeFileName> {
        self.installs
            .iter()
            .find(|install| &install.pkgname == name)
            .map(|install| &install.file)
    }

    /// Whether the node fetches anything.
    pub fn fetches(&self) -> bool {
        self.remote().next().is_some()
    }
}

/// B6, one node (`fetch.rs`): what was copied into the work folder's
/// `src/<n>`, by source index.
#[allow(
    dead_code,
    reason = "the build's contract: made by its step's file in the parallel slices"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedNode {
    pub sources: Vec<Fetched>,
}

/// B8, one node (`evaluate.rs`): `--printsrcinfo`'s reading, its
/// sources equal to B5's.
#[allow(
    dead_code,
    reason = "the build's contract: made by its step's file in the parallel slices"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluated {
    pub srcinfo: Announced,
}

/// B9 (`resolve.rs`): each node's repository dependencies, downloaded
/// into the run cache.
#[allow(
    dead_code,
    reason = "the build's contract: made by its step's file in the parallel slices"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// By node index.
    pub nodes: Vec<ResolvedNode>,
    /// What the downloads took.
    pub download_bytes: u64,
}

#[allow(
    dead_code,
    reason = "the build's contract: made by its step's file in the parallel slices"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedNode {
    /// For `build_plan`.
    pub repo_deps: Vec<RepoDep>,
    /// `Prep(n)`'s `pacman -U` from the run cache, in order.
    pub prep: Vec<PackageName>,
}

/// B10 (`confirm.rs`): the plan sent, which `confirm` answered.
#[allow(
    dead_code,
    reason = "the build's contract: made by its step's file in the parallel slices"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmed {
    pub plan: BuildPlan,
}

/// B11, one node (`build.rs`): its packages in the output folder, each
/// checked by the checker's `package` mode.
#[allow(
    dead_code,
    reason = "the build's contract: made by its step's file in the parallel slices"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltNode {
    pub node: NodeIndex,
    pub packages: Vec<BuiltPackage>,
}

/// What the steps handed on so far. Each field is written by the one
/// step file named on it.
#[allow(
    dead_code,
    reason = "the build's contract: used by its step's file in the parallel slices"
)]
#[derive(Debug, Default)]
pub struct Steps {
    /// `snapshot.rs`.
    pub snapshot: Option<Snapshot>,
    /// `base.rs`.
    pub base: Option<Base>,
    /// `announce.rs`, by node index.
    pub announced: BTreeMap<usize, Announced>,
    /// `fetch.rs`, by node index (a node with no remote source has none).
    pub fetched: BTreeMap<usize, FetchedNode>,
    /// `evaluate.rs`, by node index.
    pub evaluated: BTreeMap<usize, Evaluated>,
    /// `resolve.rs`.
    pub resolved: Option<Resolved>,
    /// `confirm.rs`.
    pub confirmed: Option<Confirmed>,
    /// `build.rs`, in build order.
    pub built: Vec<BuiltNode>,
}
