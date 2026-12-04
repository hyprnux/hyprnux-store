//! What the AUR review shows, as plain data: one package of the AUR (and
//! the AUR packages it needs), with its recipe files, its sources and what
//! its build asks for.
//!
//! Everything in here is **untrusted**: it comes from the AUR (the recipe's
//! files, the names, the maintainer) or from reading the recipe (the
//! sources). The model keeps it as it came; [`super::text`] makes it safe
//! to show. `crate::aur::recipe` fills these types from the snapshots it
//! fetched; the tests also build them by hand. [`Fetcher`] is the
//! protocol's own closed set, so the review and `build_plan` name the same
//! tools.

use std::collections::BTreeSet;

use super::text;
pub use crate::helper::aur::protocol::Fetcher;

/// The deepest an AUR dependency may be (the package asked for is 0).
pub const MAX_DEPTH: usize = 2;

/// The most packages one review holds, the one asked for included.
pub const MAX_NODES: usize = 8;

/// The program the build runs through, as the helper's package installs it.
pub const HELPER_PROGRAM: &str = "/usr/lib/hyprnux-store/hyprnux-store-helper-build";

/// One package of the review, by its place in the tree read top to bottom
/// (the package asked for is 0, then each dependency after its parent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub usize);

/// What a recipe file is: from its name, except the install script,
/// which is the file the recipe's `install` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// The `PKGBUILD`: the recipe itself.
    Pkgbuild,
    /// The script an `install` of the `.SRCINFO` names, whatever its name
    /// ([`RecipeFile::install_script`]): the system runs it as
    /// administrator when the package is installed. Never from a name: a
    /// `.install` nobody names runs nowhere, and `foo.sh` may be the one.
    Install,
    /// A patch applied to the sources.
    Patch,
    Other,
}

impl FileKind {
    /// What `name` says: never [`Self::Install`].
    pub fn of(name: &str) -> Self {
        if name == "PKGBUILD" {
            Self::Pkgbuild
        } else if name.ends_with(".patch") || name.ends_with(".diff") {
            Self::Patch
        } else {
            Self::Other
        }
    }
}

/// What a file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileBody {
    /// Text, shown whole as written.
    Text(String),
    /// Not text: listed with its size and its sha256, never drawn.
    Binary { sha256: String },
}

/// One file of a recipe, to read before anything is built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeFile {
    pub name: String,
    pub kind: FileKind,
    pub body: FileBody,
    /// In bytes.
    pub size: u64,
}

impl RecipeFile {
    /// A text file called `name`; its size is its text's.
    pub fn text(name: &str, text: &str) -> Self {
        Self {
            name: name.to_string(),
            kind: FileKind::of(name),
            body: FileBody::Text(text.to_string()),
            size: text.len() as u64,
        }
    }

    /// The same file, as the install script an `install` names.
    pub fn install_script(self) -> Self {
        Self {
            kind: FileKind::Install,
            ..self
        }
    }

    /// Whether it is text, shown whole: only text can be read.
    pub fn is_text(&self) -> bool {
        matches!(self.body, FileBody::Text(_))
    }

    /// A file that is not text.
    pub fn binary(name: &str, size: u64, sha256: &str) -> Self {
        Self {
            name: name.to_string(),
            kind: FileKind::of(name),
            body: FileBody::Binary {
                sha256: sha256.to_string(),
            },
            size,
        }
    }
}

/// How a source is fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// A tarball or a zip.
    Archive,
    /// A single file.
    File,
    /// A git repository.
    Git,
    Other,
}

/// A checksum the recipe fixes for a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sum {
    /// `sha256`, `sha512`, `b2`, or a weak one the build refuses.
    pub algo: String,
    pub hex: String,
}

/// Why a source, or the whole recipe, stops the build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A download whose recipe fixes no sum (`SKIP`, or none).
    Unpinned,
    /// Only a weak sum (`md5`, `sha1`, `ck`).
    WeakSum,
    /// Not `https://` (or git over another transport, or another VCS), or
    /// an address the store does not fetch from.
    Insecure,
    /// The recipe asks for a signature check this build cannot do
    /// (`?signed`, `validpgpkeys`).
    Signed,
    /// A source the store cannot use as written: no usable file name, a
    /// name used twice, a fragment it does not take, a file the snapshot
    /// does not hold.
    Unusable,
    /// The recipe: more downloads or git repositories than a build takes.
    TooManySources,
    /// The recipe: its install script, which would run as administrator,
    /// is not text, so nobody can read it.
    InstallNotText,
}

/// The ref a git source names, as its recipe writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitRefShown {
    /// No fragment: the remote's default branch (`HEAD`).
    Head,
    Branch(String),
    Tag(String),
    /// A full object name.
    Commit(String),
}

/// Whether a source may be fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceStatus {
    /// `https://` with a strong sum fixed by the recipe.
    Allowed,
    /// Fixed when the build fetches it, before anything of the recipe
    /// runs: a git source at the ref its recipe names (`HEAD`, `branch=…`,
    /// `tag=…` or `commit=…`) to one commit and tree, a download (`None`)
    /// to its sha256. The build's confirm shows what it was fixed to.
    Pinned {
        reference: Option<GitRefShown>,
    },
    Refused(Refusal),
}

/// One source of a recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub url: String,
    pub kind: SourceKind,
    pub sum: Option<Sum>,
    pub status: SourceStatus,
}

/// The name a fetcher is shown by: the tool's own, which no translation
/// changes.
pub fn fetcher_name(fetcher: Fetcher) -> &'static str {
    crate::aur_recipe::fetchers::package_name(fetcher)
}

/// A package of the AUR in the review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurNode {
    pub name: String,
    pub version: String,
    /// `None`: nobody maintains it (an orphan).
    pub maintainer: Option<String>,
    pub votes: u32,
    /// When it was last changed on the AUR, in seconds since 1970.
    pub last_updated: Option<u64>,
    pub out_of_date: bool,
    /// The files to read: the `PKGBUILD` first, then the rest.
    pub files: Vec<RecipeFile>,
    pub sources: Vec<Source>,
    /// The toolchains with their own downloader that the recipe's
    /// `.SRCINFO` names in `makedepends` or `depends` (`fetchers`, MUST d):
    /// with the network ticked, each pulls in dependencies nobody
    /// reviewed. Every package has the tick; these only add a line to its
    /// warning.
    pub fetchers: Vec<Fetcher>,
    /// Why the recipe as a whole cannot be built, if it cannot.
    pub recipe_refused: Option<Refusal>,
    /// The recipe names neither `x86_64` nor `any`: it is built only when
    /// the person ticks « Essayer quand même » for it (`ignore_arch`).
    pub other_arch: bool,
    /// The AUR packages this one needs.
    pub deps: Vec<AurNode>,
}

impl AurNode {
    /// A node with a name, a version and its files; the rest empty.
    pub fn new(name: &str, version: &str, files: Vec<RecipeFile>) -> Self {
        Self {
            name: name.to_string(),
            version: version.to_string(),
            maintainer: None,
            votes: 0,
            last_updated: None,
            out_of_date: false,
            files,
            sources: Vec::new(),
            fetchers: Vec::new(),
            recipe_refused: None,
            other_arch: false,
            deps: Vec::new(),
        }
    }

    /// Whether an install script of this package is not text: nobody can
    /// read what would run as administrator.
    pub fn install_not_text(&self) -> bool {
        self.files
            .iter()
            .any(|file| file.kind == FileKind::Install && !file.is_text())
    }

    /// What stops the build of this package for good: the recipe as a
    /// whole (`None` for the place), else its first refused source with its
    /// place in the list. [`other_arch`](Self::other_arch) is not in it: a
    /// tick can lift it.
    pub fn refused(&self) -> Option<(Option<usize>, Refusal)> {
        if let Some(why) = self.recipe_refused {
            return Some((None, why));
        }
        self.sources
            .iter()
            .enumerate()
            .find_map(|(n, source)| match source.status {
                SourceStatus::Refused(why) => Some((Some(n), why)),
                _ => None,
            })
    }
}

/// Why a review cannot be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    #[error("a package of the review has no name")]
    NoName,
    #[error("a package of the review has no PKGBUILD to read")]
    NoPkgbuild,
    #[error("a dependency goes deeper than {MAX_DEPTH}")]
    TooDeep,
    #[error("more than {MAX_NODES} packages")]
    TooMany,
}

/// The review of one AUR package and what it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AurReview {
    root: AurNode,
}

/// What the whole review holds, for its summary line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Total {
    pub nodes: usize,
    pub files: usize,
    /// What there is to read, in bytes.
    pub bytes: u64,
    pub sources: usize,
}

impl AurReview {
    /// A review of `root` and its dependencies: at most [`MAX_NODES`]
    /// packages, [`MAX_DEPTH`] deep, each named and with a `PKGBUILD`.
    pub fn new(root: AurNode) -> Result<Self, ModelError> {
        let review = Self { root };
        let nodes = review.nodes();
        if nodes.len() > MAX_NODES {
            return Err(ModelError::TooMany);
        }
        for (_, depth, node) in nodes {
            if depth > MAX_DEPTH {
                return Err(ModelError::TooDeep);
            }
            if node.name.trim().is_empty() {
                return Err(ModelError::NoName);
            }
            if !node.files.iter().any(|f| f.kind == FileKind::Pkgbuild) {
                return Err(ModelError::NoPkgbuild);
            }
        }
        Ok(review)
    }

    pub fn root(&self) -> &AurNode {
        &self.root
    }

    /// The tests change a review in place; a real one never changes.
    #[cfg(test)]
    pub fn root_mut(&mut self) -> &mut AurNode {
        &mut self.root
    }

    /// Every package, the one asked for first, each dependency after its
    /// parent, with its depth.
    pub fn nodes(&self) -> Vec<(NodeId, usize, &AurNode)> {
        fn walk<'a>(node: &'a AurNode, depth: usize, out: &mut Vec<(NodeId, usize, &'a AurNode)>) {
            out.push((NodeId(out.len()), depth, node));
            for dep in &node.deps {
                walk(dep, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.root, 0, &mut out);
        out
    }

    pub fn node(&self, id: NodeId) -> Option<&AurNode> {
        self.nodes()
            .into_iter()
            .find_map(|(found, _, node)| (found == id).then_some(node))
    }

    pub fn total(&self) -> Total {
        let nodes = self.nodes();
        Total {
            nodes: nodes.len(),
            files: nodes.iter().map(|(_, _, n)| n.files.len()).sum(),
            bytes: nodes
                .iter()
                .flat_map(|(_, _, n)| n.files.iter().map(|f| f.size))
                .sum(),
            sources: nodes.iter().map(|(_, _, n)| n.sources.len()).sum(),
        }
    }

    /// What the build runs, exactly: the helper's program and the request
    /// it gets, with the network on for the packages in `network` and the
    /// architecture ignored for those in `ignore_arch`.
    pub fn helper_action(
        &self,
        network: &BTreeSet<NodeId>,
        ignore_arch: &BTreeSet<NodeId>,
    ) -> HelperAction {
        HelperAction {
            nodes: self
                .nodes()
                .into_iter()
                .map(|(id, _, node)| ActionNode {
                    base: node.name.clone(),
                    files: node
                        .files
                        .iter()
                        .map(|f| (f.name.clone(), f.size))
                        .collect(),
                    network: network.contains(&id),
                    ignore_arch: ignore_arch.contains(&id),
                })
                .collect(),
        }
    }
}

/// One package of the request the helper gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionNode {
    pub base: String,
    /// Each file's name and size.
    pub files: Vec<(String, u64)>,
    pub network: bool,
    pub ignore_arch: bool,
}

/// The one action a confirmed review starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperAction {
    pub nodes: Vec<ActionNode>,
}

impl HelperAction {
    /// As the review writes it for reading: the command, then the request.
    /// Names come from the recipe, so they go through [`text::line`].
    pub fn display_for_reading(&self) -> String {
        let mut out = format!("pkexec {HELPER_PROGRAM}\nrequest: verb=build scope=system");
        for (n, node) in self.nodes.iter().enumerate() {
            let files: Vec<String> = node
                .files
                .iter()
                .map(|(name, size)| format!("{} ({size} B)", text::line(name)))
                .collect();
            out.push_str(&format!(
                "\nnode {n}: {} files=[{}] network={} ignore_arch={}",
                text::line(&node.base),
                files.join(", "),
                on_off(node.network),
                on_off(node.ignore_arch),
            ));
        }
        out
    }
}

fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}
