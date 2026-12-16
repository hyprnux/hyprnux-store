//! What the review of an AUR app is made from (`docs/privileged-helper.md`
//! 9.4): the recipe of the base asked for and of each AUR package it needs,
//! fetched as snapshots, unpacked ([`super::snapshot`]), parsed, planned
//! ([`crate::aur_recipe`]) and kept in the cache ([`super::recipes`]),
//! then the review model ([`AurReview`]) and, at the Build click, the
//! build request with the files read again ([`PreparedReview::build_input`]).
//!
//! No recipe code runs here and nothing runs as root: the snapshots are
//! data, read in memory with their caps, and the plan is the recipe
//! layer's, fail-closed. Root checks everything again.
//!
//! **Which recipes.** Node 0 is the base asked for. Each need of a build
//! ([`Srcinfo::build_needs`]) that no recipe already fetched meets, and the
//! repositories do not ([`RepoDeps`]), is looked up by its package name in
//! the AUR index ([`AurIndex`]); its base's snapshot is fetched once. At
//! most [`MAX_PLAN_NODES`] + 1 snapshots are fetched, so that a plan too
//! large is refused as such; a need the index does not name (a `provides`
//! only) is left to the plan, which refuses it as unresolved.
//!
//! **Node order.** The plan is a graph; the review is a tree, each node
//! under the node that first needed it. The request lists the nodes in the
//! review's order (`NodeId(i)` is request node `i`), each with the indexes
//! of every node it needs.

use std::collections::{BTreeSet, HashMap};

use crate::aur::local::input::{LocalFile, LocalInput, LocalNode};
use crate::aur_recipe::deps::{plan, AurRecipes, DepPlan, PlanError, RepoDeps, MAX_PLAN_NODES};
use crate::aur_recipe::policy::{check_sources, Decision, RecipeRefusal, Refusal as SourceRefusal};
use crate::aur_recipe::source::{Source as RecipeSource, SourceKind as RecipeSourceKind};
use crate::aur_recipe::{fetchers, Recipe, Srcinfo, SrcinfoError, BUILD_ARCH};
use crate::aurcheck::answer::is_text;
use crate::backend::pacman::vercmp::Depend;
use crate::cache_dir::CacheDir;
use crate::helper::aur::protocol::{RequestBuild, RequestNode, RequestRecipeFile, GIT_SOURCES_MAX};
use crate::ident::{AurBase, CommitId, GitRef, PackageName, RecipeFileName, Sha256Hex};
use crate::private_dir::PrivateDirError;
use crate::ui::review::aur::model::{
    AurNode, AurReview, GitRefShown, ModelError, NodeId, RecipeFile, Refusal, Source, SourceKind,
    SourceStatus, Sum,
};

use super::recipes;
use super::snapshot::{Snapshot, SnapshotRefusal};

/// What the AUR index says of one package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    pub base: AurBase,
    /// `None`: nobody maintains it.
    pub maintainer: Option<String>,
    pub votes: u64,
    pub out_of_date: bool,
    /// Seconds since the epoch.
    pub last_modified: Option<u64>,
}

/// The AUR's metadata, as a review reads it.
pub trait AurIndex {
    /// The package called `name`, if the index has one.
    fn package(&self, name: &PackageName) -> Option<IndexEntry>;
}

/// Each package by its own facts: a grouped item's are its first
/// variant's, so the item is never read.
impl AurIndex for crate::catalog::community::Community {
    fn package(&self, name: &PackageName) -> Option<IndexEntry> {
        let facts = crate::catalog::community::Community::package(self, name)?.facts;
        Some(IndexEntry {
            base: AurBase::new(facts.base.clone()),
            maintainer: facts.maintainer.clone(),
            votes: facts.votes,
            out_of_date: facts.out_of_date.is_some(),
            last_modified: Some(facts.last_modified),
        })
    }
}

/// pacman's sync databases, as the plan asks them: a need is met by a
/// package of that name at a version it accepts, or by a package that
/// provides the name. The databases keep no version of a `provides`, so a
/// versioned need a `provides` names counts as met: the review lists one
/// AUR recipe fewer, and root, which resolves every need again, refuses
/// the build if it was not.
#[derive(Debug, Default)]
pub struct SyncRepos {
    versions: HashMap<PackageName, Vec<String>>,
    /// Each name a package provides, with the first that does.
    provided: HashMap<PackageName, PackageName>,
}

impl SyncRepos {
    /// The databases of the user's copy. Blocking: a job thread only.
    pub fn read(
        copy: &crate::backend::pacman::dbcopy::RuntimeDbCopy,
    ) -> Result<Self, crate::backend::pacman::syncdb::DbReadError> {
        let index = crate::backend::pacman::syncdb::SyncIndex::read(copy)?;
        Ok(Self::of(
            index.packages().iter().map(|package| &package.record),
        ))
    }

    fn of<'a>(
        records: impl Iterator<Item = &'a crate::backend::pacman::syncdb::PackageRecord>,
    ) -> Self {
        let mut repos = Self::default();
        for record in records {
            repos
                .versions
                .entry(record.name.clone())
                .or_default()
                .push(record.version.as_str().to_string());
            for provided in &record.provides {
                repos
                    .provided
                    .entry(provided.clone())
                    .or_insert_with(|| record.name.clone());
            }
        }
        repos
    }

    /// Whether a database lists a package of that very name (not one that
    /// only provides it): an AUR recipe that declares it would replace a
    /// package of Arch's or Hyprnux's.
    pub fn lists(&self, name: &PackageName) -> bool {
        self.versions.contains_key(name)
    }
}

impl RepoDeps for SyncRepos {
    fn satisfies(&self, dep: &Depend) -> bool {
        self.versions
            .get(&dep.name)
            .is_some_and(|versions| versions.iter().any(|version| dep.accepts_version(version)))
            || self.provided.contains_key(&dep.name)
    }

    fn provider(&self, dep: &Depend) -> Option<PackageName> {
        let named = self
            .versions
            .get(&dep.name)
            .is_some_and(|versions| versions.iter().any(|version| dep.accepts_version(version)));
        if named {
            return Some(dep.name.clone());
        }
        self.provided.get(&dep.name).cloned()
    }
}

/// Why there is no review.
#[derive(Debug, thiserror::Error)]
pub enum PrepareError {
    /// A snapshot could not be downloaded.
    #[cfg(feature = "net")]
    #[error("the snapshot of {base} could not be fetched: {error}")]
    Net {
        base: AurBase,
        error: crate::net::error::FetchError,
    },
    #[error("the snapshot of {base} is refused: {why}")]
    Snapshot { base: AurBase, why: SnapshotRefusal },
    #[error("the .SRCINFO of {base} is refused: {error}")]
    Srcinfo { base: AurBase, error: SrcinfoError },
    /// The snapshot fetched for `asked` is the recipe of another base.
    #[error("the snapshot of {asked} holds the recipe of {found}")]
    WrongBase { asked: AurBase, found: AurBase },
    #[error("no build plan: {0:?}")]
    Plan(PlanError),
    #[error(transparent)]
    Model(#[from] ModelError),
    /// The reviewed recipes could not be kept in the cache.
    #[error(transparent)]
    Cache(#[from] PrivateDirError),
    #[error(transparent)]
    CacheHome(#[from] crate::cache_dir::CacheDirError),
    /// The cache seam refuses: nothing is fetched.
    #[error("no cache folder to keep the recipes in")]
    NoCache,
    #[error("cancelled")]
    Cancelled,
}

/// A recipe the review will show, with its snapshot.
#[derive(Debug, Clone)]
struct Fetched {
    snapshot: Snapshot,
    srcinfo: Srcinfo,
}

/// The recipes fetched so far, as the plan finds them.
struct Found<'a>(&'a [Fetched]);

impl AurRecipes for Found<'_> {
    fn find(&self, dep: &Depend) -> Option<&Srcinfo> {
        self.0
            .iter()
            .map(|fetched| &fetched.srcinfo)
            .find(|srcinfo| srcinfo.meets(dep, BUILD_ARCH))
    }
}

/// One node of the request, in the review's order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PreparedNode {
    base: AurBase,
    /// The commit its snapshot was, when the snapshot said (data for the
    /// store's list of installs; nothing is decided from it).
    commit: Option<CommitId>,
    /// Indexes of the nodes it needs, in this order.
    aur_deps: Vec<usize>,
    /// Each file with its size and its reviewed sha256, in the review's
    /// order.
    files: Vec<(RecipeFileName, u64, Sha256Hex)>,
    /// The packages its recipe makes.
    packages: Vec<PackageName>,
    /// The repository packages its builds need, each by the package that
    /// meets the need.
    repo_deps: Vec<PackageName>,
}

/// A review ready to be read, and what its Build sends.
#[derive(Debug)]
pub struct PreparedReview {
    review: AurReview,
    nodes: Vec<PreparedNode>,
    bases: Vec<AurBase>,
    cache: CacheDir,
}

/// What the Build click sends, read again from the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // kept for the sandboxed build path
pub struct BuildInput {
    pub request: RequestBuild,
    /// Every file's bytes, node by node, in the request's order.
    pub bytes: Vec<u8>,
    /// The packages of node 0: the action's install.
    pub packages: Vec<PackageName>,
    /// Whether a node builds with the network.
    pub network: bool,
}

/// A file no longer what the review showed (or gone): nothing is sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the recipe changed since it was read")]
pub struct RecipeChanged {
    pub base: AurBase,
    pub file: RecipeFileName,
}

impl PreparedReview {
    pub fn review(&self) -> &AurReview {
        &self.review
    }

    /// Request node `i` is the review's `NodeId(i)`.
    pub fn bases(&self) -> &[AurBase] {
        &self.bases
    }

    /// Every package a recipe of the review makes (`pkgname`), node by
    /// node: what the build would install, its new AUR dependencies too.
    pub fn declared(&self) -> impl Iterator<Item = &PackageName> {
        self.nodes.iter().flat_map(|node| &node.packages)
    }

    /// The build request, each file read again from the cache and sent only
    /// while its sha256 is the reviewed one; the network on for the nodes
    /// in `network`, the architecture ignored for those in `ignore_arch`
    /// (the review's [`Go`](crate::ui::review::aur::Go)).
    #[allow(dead_code)] // kept for the sandboxed build path
    pub fn build_input(
        &self,
        network: &BTreeSet<NodeId>,
        ignore_arch: &BTreeSet<NodeId>,
    ) -> Result<BuildInput, RecipeChanged> {
        let folder = self.cache.open().ok().flatten();
        let mut bytes = Vec::new();
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for (index, node) in self.nodes.iter().enumerate() {
            let mut files = Vec::with_capacity(node.files.len());
            for (name, size, sha256) in &node.files {
                let changed = || RecipeChanged {
                    base: node.base.clone(),
                    file: name.clone(),
                };
                let folder = folder.as_ref().ok_or_else(changed)?;
                let again = recipes::read_again(folder, &node.base, name).ok_or_else(changed)?;
                let snapshot = super::snapshot::SnapshotFile::new(name.clone(), again);
                if snapshot.sha256 != *sha256 || snapshot.bytes.len() as u64 != *size {
                    return Err(changed());
                }
                bytes.extend_from_slice(&snapshot.bytes);
                files.push(RequestRecipeFile {
                    name: name.as_str().to_string(),
                    size: *size,
                    sha256: sha256.to_hex(),
                });
            }
            nodes.push(RequestNode {
                base: node.base.as_str().to_string(),
                aur_deps: node.aur_deps.iter().map(|dep| *dep as u64).collect(),
                network: network.contains(&NodeId(index)),
                ignore_arch: ignore_arch.contains(&NodeId(index)),
                files,
            });
        }
        Ok(BuildInput {
            network: nodes.iter().any(|node| node.network),
            request: RequestBuild { nodes },
            bytes,
            packages: self.nodes[0].packages.clone(),
        })
    }
}

impl PreparedReview {
    /// What the local run builds and installs, each file read again from
    /// the cache and taken only while its sha256 is the reviewed one: the
    /// recipes in the order to build them (each after the ones it needs),
    /// and the repository packages every build needs, `base-devel` first.
    /// The requested recipe, last, installs the packages of `asked` it
    /// makes (all of them when it makes none of those); each recipe it
    /// needs installs all of its own.
    pub fn local_input(&self, asked: &[PackageName]) -> Result<LocalInput, RecipeChanged> {
        let folder = self.cache.open().ok().flatten();
        let order = self.build_order();
        let mut at = vec![0; self.nodes.len()];
        for (position, node) in order.iter().enumerate() {
            at[*node] = position;
        }
        let mut nodes = Vec::with_capacity(order.len());
        let mut repo_deps = vec![base_devel()];
        for &index in &order {
            let node = &self.nodes[index];
            let mut files = Vec::with_capacity(node.files.len());
            for (name, size, sha256) in &node.files {
                let changed = || RecipeChanged {
                    base: node.base.clone(),
                    file: name.clone(),
                };
                let folder = folder.as_ref().ok_or_else(changed)?;
                let again = recipes::read_again(folder, &node.base, name).ok_or_else(changed)?;
                let snapshot = super::snapshot::SnapshotFile::new(name.clone(), again);
                if snapshot.sha256 != *sha256 || snapshot.bytes.len() as u64 != *size {
                    return Err(changed());
                }
                files.push(LocalFile {
                    name: name.clone(),
                    bytes: snapshot.bytes,
                });
            }
            for dep in &node.repo_deps {
                if !repo_deps.contains(dep) {
                    repo_deps.push(dep.clone());
                }
            }
            let install: Vec<PackageName> = if index == 0 {
                let wanted: Vec<_> = node
                    .packages
                    .iter()
                    .filter(|package| asked.contains(package))
                    .cloned()
                    .collect();
                if wanted.is_empty() {
                    node.packages.clone()
                } else {
                    wanted
                }
            } else {
                node.packages.clone()
            };
            nodes.push(LocalNode {
                base: node.base.clone(),
                commit: node.commit,
                aur_deps: node.aur_deps.iter().map(|dep| at[*dep]).collect(),
                declared: node.packages.clone(),
                install,
                files,
            });
        }
        Ok(LocalInput::new(nodes, repo_deps))
    }

    /// The nodes in the order to build them: each after the nodes it needs,
    /// node 0 last.
    fn build_order(&self) -> Vec<usize> {
        fn visit(nodes: &[PreparedNode], node: usize, done: &mut Vec<usize>) {
            if done.contains(&node) {
                return;
            }
            for &dep in &nodes[node].aur_deps {
                visit(nodes, dep, done);
            }
            done.push(node);
        }
        let mut done = Vec::with_capacity(self.nodes.len());
        visit(&self.nodes, 0, &mut done);
        done
    }
}

/// The meta package every build of a recipe needs: `makepkg` does not
/// install it, and a recipe does not list the compiler and the tools it
/// takes for granted.
fn base_devel() -> PackageName {
    BASE_DEVEL.parse().expect("base-devel is a package name")
}

/// The name of that package, for the screens that tell whether it is there
/// before any build.
pub const BASE_DEVEL: &str = "base-devel";

/// Fetches and prepares the review of `base` (see the module docs).
/// Blocking: a job thread only.
#[cfg(feature = "net")]
pub fn prepare_review(
    net: &crate::net::Net,
    aur: &crate::net::consent::AurEnabled,
    index: &dyn AurIndex,
    repo: &dyn RepoDeps,
    cache: &CacheDir,
    base: &AurBase,
    cancel: &crate::backend::types::CancelToken,
) -> Result<PreparedReview, PrepareError> {
    prepare_with(
        &mut |base| fetch_snapshot(net, aur, base, cancel),
        index,
        repo,
        cache,
        base,
        cancel,
    )
}

/// One snapshot, downloaded and unpacked.
#[cfg(feature = "net")]
pub fn fetch_snapshot(
    net: &crate::net::Net,
    aur: &crate::net::consent::AurEnabled,
    base: &AurBase,
    cancel: &crate::backend::types::CancelToken,
) -> Result<Snapshot, PrepareError> {
    use crate::net::request::Request;
    use crate::net::Outcome;

    let response = net
        .fetch(&Request::aur_snapshot(base, aur), cancel)
        .map_err(|error| PrepareError::Net {
            base: base.clone(),
            error,
        })?;
    let refused = |why| PrepareError::Snapshot {
        base: base.clone(),
        why,
    };
    match response.outcome {
        Outcome::Fresh(body) => super::snapshot::unpack(body.as_bytes(), base).map_err(refused),
        // The request is never conditional: an answer with no body is no
        // snapshot.
        Outcome::NotModified => Err(refused(SnapshotRefusal::Gzip)),
    }
}

/// [`prepare_review`] with the snapshots from `fetch`.
pub fn prepare_with(
    fetch: &mut dyn FnMut(&AurBase) -> Result<Snapshot, PrepareError>,
    index: &dyn AurIndex,
    repo: &dyn RepoDeps,
    cache: &CacheDir,
    base: &AurBase,
    cancel: &crate::backend::types::CancelToken,
) -> Result<PreparedReview, PrepareError> {
    let folder = cache.open()?.ok_or(PrepareError::NoCache)?;
    let found = gather(fetch, index, repo, base, cancel)?;
    let plan = plan(&found[0].srcinfo, repo, &Found(&found)).map_err(PrepareError::Plan)?;
    let by_base = |wanted: &AurBase| {
        found
            .iter()
            .find(|fetched| fetched.srcinfo.base == *wanted)
            .expect("every node of the plan is a recipe fetched")
    };
    let order = tree_order(&plan);
    let mut position = vec![0; order.len()];
    for (at, node) in order.iter().enumerate() {
        position[*node] = at;
    }
    let mut prepared = Vec::with_capacity(order.len());
    let mut shown = Vec::with_capacity(order.len());
    for &node in &order {
        let plan_node = &plan.nodes()[node];
        let fetched = by_base(&plan_node.base);
        if cancel.is_cancelled() {
            return Err(PrepareError::Cancelled);
        }
        recipes::keep(&folder, &plan_node.base, fetched.snapshot.files())?;
        let files = shown_order(&fetched.snapshot);
        prepared.push(PreparedNode {
            base: plan_node.base.clone(),
            commit: fetched.snapshot.commit(),
            aur_deps: plan_node
                .aur_deps
                .iter()
                .map(|dep| position[*dep])
                .collect(),
            files: files
                .iter()
                .map(|file| (file.name.clone(), file.bytes.len() as u64, file.sha256))
                .collect(),
            packages: fetched
                .srcinfo
                .packages
                .iter()
                .map(|package| package.name.clone())
                .collect(),
            repo_deps: plan_node
                .repo_deps
                .iter()
                .map(|dep| repo.provider(dep).unwrap_or_else(|| dep.name.clone()))
                .collect(),
        });
        shown.push(node_of(fetched, &files, index));
    }
    let git_sources: usize = shown
        .iter()
        .map(|node| {
            node.sources
                .iter()
                .filter(|source| source.kind == SourceKind::Git)
                .count()
        })
        .sum();
    if git_sources > GIT_SOURCES_MAX && shown[0].recipe_refused.is_none() {
        shown[0].recipe_refused = Some(Refusal::TooManySources);
    }
    let review = AurReview::new(nest(shown, &order, &plan))?;
    Ok(PreparedReview {
        review,
        bases: prepared.iter().map(|node| node.base.clone()).collect(),
        nodes: prepared,
        cache: cache.clone(),
    })
}

/// The recipes a plan of `base` may need, `base`'s first.
fn gather(
    fetch: &mut dyn FnMut(&AurBase) -> Result<Snapshot, PrepareError>,
    index: &dyn AurIndex,
    repo: &dyn RepoDeps,
    base: &AurBase,
    cancel: &crate::backend::types::CancelToken,
) -> Result<Vec<Fetched>, PrepareError> {
    let mut found = vec![read_one(fetch, base, cancel)?];
    let mut next = 0;
    while next < found.len() {
        let needs = found[next].srcinfo.build_needs(BUILD_ARCH);
        next += 1;
        for (dep, _) in needs {
            if Found(&found).find(&dep).is_some() || repo.satisfies(&dep) {
                continue;
            }
            let Some(entry) = index.package(&dep.name) else {
                continue;
            };
            let known = found
                .iter()
                .any(|fetched| fetched.srcinfo.base == entry.base);
            if known || found.len() > MAX_PLAN_NODES {
                continue;
            }
            found.push(read_one(fetch, &entry.base, cancel)?);
        }
    }
    Ok(found)
}

/// `base`'s snapshot and its `.SRCINFO`, which must be `base`'s.
fn read_one(
    fetch: &mut dyn FnMut(&AurBase) -> Result<Snapshot, PrepareError>,
    base: &AurBase,
    cancel: &crate::backend::types::CancelToken,
) -> Result<Fetched, PrepareError> {
    if cancel.is_cancelled() {
        return Err(PrepareError::Cancelled);
    }
    let snapshot = fetch(base)?;
    let srcinfo = Srcinfo::parse(snapshot.srcinfo()).map_err(|error| PrepareError::Srcinfo {
        base: base.clone(),
        error,
    })?;
    if srcinfo.base != *base {
        return Err(PrepareError::WrongBase {
            asked: base.clone(),
            found: srcinfo.base,
        });
    }
    Ok(Fetched { snapshot, srcinfo })
}

/// Each plan node's parent in the review: the first node, in plan order,
/// one level up that needs it. `None` for node 0.
fn parents(plan: &DepPlan) -> Vec<Option<usize>> {
    let nodes = plan.nodes();
    (0..nodes.len())
        .map(|child| {
            if child == 0 {
                return None;
            }
            let needs = |parent: &usize| nodes[*parent].aur_deps.contains(&child);
            (0..nodes.len())
                .filter(needs)
                .find(|parent| nodes[*parent].depth + 1 == nodes[child].depth)
                .or_else(|| (0..nodes.len()).find(needs))
        })
        .collect()
}

/// The plan's nodes in the review's order: node 0, then each child after
/// its parent, depth first.
fn tree_order(plan: &DepPlan) -> Vec<usize> {
    let parents = parents(plan);
    fn walk(node: usize, parents: &[Option<usize>], out: &mut Vec<usize>) {
        out.push(node);
        for (child, parent) in parents.iter().enumerate() {
            if *parent == Some(node) {
                walk(child, parents, out);
            }
        }
    }
    let mut out = Vec::with_capacity(parents.len());
    walk(0, &parents, &mut out);
    out
}

/// The review's tree from its nodes in `order` (plan indexes).
fn nest(shown: Vec<AurNode>, order: &[usize], plan: &DepPlan) -> AurNode {
    let parents = parents(plan);
    let mut by_plan: HashMap<usize, AurNode> = order.iter().copied().zip(shown).collect();
    fn build(
        node: usize,
        parents: &[Option<usize>],
        order: &[usize],
        by_plan: &mut HashMap<usize, AurNode>,
    ) -> AurNode {
        let mut out = by_plan.remove(&node).expect("each node once");
        for child in order {
            if parents[*child] == Some(node) {
                let dep = build(*child, parents, order, by_plan);
                out.deps.push(dep);
            }
        }
        out
    }
    build(0, &parents, order, &mut by_plan)
}

/// The files as the review lists them: the `PKGBUILD` first, then the
/// others by name.
fn shown_order(snapshot: &Snapshot) -> Vec<&super::snapshot::SnapshotFile> {
    let mut files: Vec<_> = snapshot.files().iter().collect();
    files.sort_by_key(|file| (file.name.as_str() != "PKGBUILD", file.name.clone()));
    files
}

/// One node of the review.
fn node_of(
    fetched: &Fetched,
    files: &[&super::snapshot::SnapshotFile],
    index: &dyn AurIndex,
) -> AurNode {
    let srcinfo = &fetched.srcinfo;
    // The files an `install` names are the scripts pacman runs as root,
    // whatever their names.
    let installs = srcinfo.install_files();
    let mut node = AurNode::new(
        srcinfo.base.as_str(),
        &srcinfo.version.to_string(),
        files
            .iter()
            .map(|file| {
                let shown = recipe_file(file);
                if installs.contains(&&file.name) {
                    shown.install_script()
                } else {
                    shown
                }
            })
            .collect(),
    );
    let entry = std::iter::once(srcinfo.base.as_package_name())
        .chain(srcinfo.packages.iter().map(|package| &package.name))
        .find_map(|name| index.package(name));
    if let Some(entry) = entry {
        node.maintainer = entry.maintainer;
        node.votes = u32::try_from(entry.votes).unwrap_or(u32::MAX);
        node.last_updated = entry.last_modified;
        node.out_of_date = entry.out_of_date;
    }
    let recipe = Recipe::new(
        srcinfo.clone(),
        fetched
            .snapshot
            .files()
            .iter()
            .map(|file| file.name.clone()),
    );
    let verdict = check_sources(&recipe);
    node.sources = verdict
        .sources
        .iter()
        .map(|verdict| source_of(&verdict.source, &verdict.decision))
        .collect();
    node.recipe_refused = node
        .install_not_text()
        .then_some(Refusal::InstallNotText)
        .or_else(|| verdict.recipe.iter().find_map(recipe_refusal));
    node.other_arch = verdict
        .recipe
        .iter()
        .any(|why| matches!(why, RecipeRefusal::Architecture(_)));
    node.fetchers = fetchers(srcinfo, BUILD_ARCH);
    node
}

/// A file as the review shows it: text when it is UTF-8 with no NUL, else
/// its size and its sha256.
fn recipe_file(file: &super::snapshot::SnapshotFile) -> RecipeFile {
    let name = file.name.as_str();
    match std::str::from_utf8(&file.bytes) {
        Ok(text) if is_text(text.as_bytes()) => RecipeFile::text(name, text),
        _ => RecipeFile::binary(name, file.bytes.len() as u64, &file.sha256.to_hex()),
    }
}

/// Whether a download's name is an archive.
fn is_archive(name: &str) -> bool {
    const ARCHIVES: [&str; 12] = [
        ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tar.zst", ".tar.lz",
        ".zip", ".7z", ".rar",
    ];
    ARCHIVES.iter().any(|ext| name.ends_with(ext))
}

fn source_of(source: &RecipeSource, decision: &Decision) -> Source {
    let kind = match &source.kind {
        RecipeSourceKind::Https(_) => match &source.name {
            Some(name) if is_archive(name.as_str()) => SourceKind::Archive,
            _ => SourceKind::File,
        },
        RecipeSourceKind::Git { .. } => SourceKind::Git,
        RecipeSourceKind::Local(_) => SourceKind::File,
        RecipeSourceKind::Unsupported(_) => SourceKind::Other,
    };
    let sum = source
        .sums
        .iter()
        .find(|sum| sum.pins_content())
        .or_else(|| source.sums.iter().find(|sum| !sum.is_skip()))
        .or_else(|| source.sums.first())
        .map(|sum| {
            let text = sum.to_string();
            let hex = text.split_once('=').map_or("", |(_, hex)| hex);
            Sum {
                algo: sum.algo().name().to_string(),
                hex: hex.to_string(),
            }
        });
    let status = match decision {
        Decision::Allowed => SourceStatus::Allowed,
        Decision::NeedsPin => SourceStatus::Pinned {
            reference: match &source.kind {
                RecipeSourceKind::Git { reference, .. } => Some(ref_shown(reference)),
                _ => None,
            },
        },
        Decision::Refused(why) => SourceStatus::Refused(source_refusal(why)),
    };
    Source {
        url: source.raw().to_string(),
        kind,
        sum,
        status,
    }
}

fn ref_shown(reference: &GitRef) -> GitRefShown {
    match reference {
        GitRef::Default => GitRefShown::Head,
        GitRef::Branch(name) => GitRefShown::Branch(name.as_str().to_string()),
        GitRef::Tag(name) => GitRefShown::Tag(name.as_str().to_string()),
        GitRef::Commit(id) => GitRefShown::Commit(String::from(*id)),
    }
}

fn source_refusal(why: &SourceRefusal) -> Refusal {
    match why {
        SourceRefusal::NotHttps(_)
        | SourceRefusal::UnsupportedVcs(_)
        | SourceRefusal::MalformedUrl(_)
        | SourceRefusal::UnsafeHost(_) => Refusal::Insecure,
        SourceRefusal::NoChecksum | SourceRefusal::SkippedChecksum => Refusal::Unpinned,
        SourceRefusal::WeakChecksum(_) => Refusal::WeakSum,
        SourceRefusal::SignedSource => Refusal::Signed,
        SourceRefusal::BadFileName
        | SourceRefusal::BadFragment
        | SourceRefusal::NotInRecipe
        | SourceRefusal::DuplicateFile => Refusal::Unusable,
    }
}

/// What stops a recipe for good; `None` for its architecture, which the
/// review's « Essayer quand même » can lift (`AurNode::other_arch`).
fn recipe_refusal(why: &RecipeRefusal) -> Option<Refusal> {
    match why {
        RecipeRefusal::Architecture(_) => None,
        RecipeRefusal::SigningKeys(_) => Some(Refusal::Signed),
        RecipeRefusal::TooManySources(_) | RecipeRefusal::TooManyGit(_) => {
            Some(Refusal::TooManySources)
        }
        // Only an evaluation is compared with its review.
        RecipeRefusal::SourcesMismatch { .. } => Some(Refusal::Unusable),
    }
}

#[cfg(test)]
mod tests;
