//! What the review's build press hands the local run, read again from the
//! cache (each file only while its sha256 is the reviewed one): the
//! recipes in the order to build them, each with the files to put in its
//! build folder, and the repository packages every build needs.

use crate::ident::{AurBase, CommitId, PackageName, RecipeFileName};

/// One file of a recipe, as reviewed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFile {
    pub name: RecipeFileName,
    pub bytes: Vec<u8>,
}

/// One recipe to build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalNode {
    pub base: AurBase,
    /// The commit of the snapshot the recipe was read from, when the
    /// snapshot said. Data only: it goes to the package's confirmation and
    /// the store's list of installs, and nothing is decided or sent from it.
    pub commit: Option<CommitId>,
    /// The nodes it needs installed before it builds: indexes into
    /// [`LocalInput::nodes`], all before its own.
    pub aur_deps: Vec<usize>,
    /// Every package its recipe declares. A build also makes `-debug`
    /// packages, which no recipe declares: they are never read as one of
    /// these.
    pub declared: Vec<PackageName>,
    /// The ones that are installed: the app asked for, for node 0; all of
    /// a dependency's.
    pub install: Vec<PackageName>,
    pub files: Vec<LocalFile>,
}

/// Everything a local run builds and installs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalInput {
    nodes: Vec<LocalNode>,
    repo_deps: Vec<PackageName>,
}

impl LocalInput {
    /// `nodes` in build order (every node after the ones it needs), and the
    /// repository packages their builds need, each once.
    pub fn new(nodes: Vec<LocalNode>, repo_deps: Vec<PackageName>) -> Self {
        debug_assert!(
            nodes
                .iter()
                .enumerate()
                .all(|(at, node)| node.aur_deps.iter().all(|dep| *dep < at)),
            "a node is built after the nodes it needs"
        );
        Self { nodes, repo_deps }
    }

    pub fn nodes(&self) -> &[LocalNode] {
        &self.nodes
    }

    pub fn repo_deps(&self) -> &[PackageName] {
        &self.repo_deps
    }

    /// The node the person asked for: the last one, built after everything
    /// it needs.
    pub fn requested(&self) -> &LocalNode {
        self.nodes.last().expect("a run has at least one node")
    }
}
