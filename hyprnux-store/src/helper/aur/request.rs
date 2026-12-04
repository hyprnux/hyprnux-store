//! An AUR request's values, checked as root (`docs/privileged-helper.md`
//! 9.2 and 9.7). What the app parsed counts for nothing: every value is
//! read again here, in this order, and the first rule broken refuses the
//! whole request.
//!
//! 1. [`check_entry`]: the scope is `system` (`scope`, exit 2, before any
//!    other check), the verb is this entry point's, and the request carries
//!    that verb's body and no other.
//! 2. The `assumed` values and the locks ([`super::admit`]).
//! 3. [`check_body`], for `build`: 1 to [`MAX_NODES`] nodes; each base an
//!    [`AurBase`], none twice; each `aur_deps` entry another node's index,
//!    none twice; no cycle; no node more than [`MAX_DEPTH`] edges from
//!    node 0 (a deeper graph is refused, never cut); every node reached from
//!    node 0. Then each node's files: 1 to [`RECIPE_FILES_MAX`]; each name a
//!    [`RecipeFileName`], its size at most [`RECIPE_FILE_MAX_BYTES`] and its
//!    sha256 64 lowercase hex digits; no name twice; at most
//!    [`RECIPE_NODE_MAX_BYTES`] in all; a `PKGBUILD` and a `.SRCINFO`.
//!    For `install_aur`: the build's [`TransactionId`], then 1 to
//!    [`BUILT_FILES_MAX`] files, each a [`PackageFileName`] with its sha256,
//!    no file twice. For `install_local` (the `install-aur` entry point's
//!    second verb): a [`TransactionId`], a [`PackageName`], a
//!    [`PackageVersion`], a sha256 of 64 lowercase hex digits, a size of 1
//!    to [`LOCAL_PACKAGE_MAX_BYTES`].
//!
//! The bytes after a `build` or `install_local` request are not read here.

use std::collections::HashSet;

use super::super::request::SYSTEM_SCOPE;
use super::super::Family;
use super::protocol::{
    AurDetail, AurReason, AurRefusal, AurRefusalCode, AurRequest, Bounded, NodeIndex, RequestBuild,
    RequestBuilt, RequestLocal, BUILT_FILES_MAX, LOCAL_PACKAGE_MAX_BYTES, LOCAL_VERB, MAX_DEPTH,
    MAX_NODES, RECIPE_FILES_MAX, RECIPE_FILE_MAX_BYTES, RECIPE_NODE_MAX_BYTES,
};
use crate::ident::{
    AurBase, PackageFileName, PackageName, PackageVersion, RecipeFileName, Sha256Hex, TransactionId,
};

/// The files every recipe snapshot holds.
pub const REQUIRED_FILES: [&str; 2] = ["PKGBUILD", ".SRCINFO"];

/// Which rule a request broke. Each is a `refused` line: `scope` for the
/// first, `request` for the others, both exit 2. Indexes are from 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AurInvalid {
    Scope,
    Verb,
    Body,
    NodeCount,
    BadBase {
        node: usize,
    },
    DuplicateBase {
        node: usize,
    },
    BadDep {
        node: usize,
    },
    Cycle {
        chain: Vec<usize>,
    },
    TooDeep {
        chain: Vec<usize>,
    },
    Unreachable {
        node: usize,
    },
    /// `node` is `None` for `install_aur`'s files.
    FileCount {
        node: Option<usize>,
    },
    BadFileName {
        node: Option<usize>,
        file: usize,
    },
    DuplicateFile {
        node: Option<usize>,
        file: usize,
    },
    FileTooLarge {
        node: usize,
        file: usize,
    },
    BadSha256 {
        node: Option<usize>,
        file: usize,
    },
    RecipeTooLarge {
        node: usize,
    },
    MissingFile {
        node: usize,
    },
    BadBuildId,
    BadName,
    BadVersion,
    BadSize,
}

impl AurInvalid {
    pub fn refusal(&self) -> AurRefusal {
        let index = |index: usize| u32::try_from(index).ok();
        let at = |reason, node: Option<usize>, file: Option<usize>| AurDetail {
            reason: Some(reason),
            node: node.and_then(index),
            file: file.and_then(index),
            ..AurDetail::default()
        };
        let chain = |reason, chain: &[usize]| AurDetail {
            chain: Bounded::new(chain.iter().filter_map(|&node| index(node)).collect()).ok(),
            ..at(reason, chain.last().copied(), None)
        };
        let (code, detail) = match self {
            Self::Scope => (AurRefusalCode::Scope, AurDetail::default()),
            Self::Verb => (
                AurRefusalCode::Request,
                at(AurReason::WrongVerb, None, None),
            ),
            Self::Body => (
                AurRefusalCode::Request,
                at(AurReason::WrongBody, None, None),
            ),
            Self::NodeCount => (
                AurRefusalCode::Request,
                at(AurReason::NodeCount, None, None),
            ),
            Self::BadBase { node } => (
                AurRefusalCode::Request,
                at(AurReason::BadBase, Some(*node), None),
            ),
            Self::DuplicateBase { node } => (
                AurRefusalCode::Request,
                at(AurReason::DuplicateBase, Some(*node), None),
            ),
            Self::BadDep { node } => (
                AurRefusalCode::Request,
                at(AurReason::BadDep, Some(*node), None),
            ),
            Self::Cycle { chain: nodes } => {
                (AurRefusalCode::Request, chain(AurReason::Cycle, nodes))
            }
            Self::TooDeep { chain: nodes } => {
                (AurRefusalCode::Request, chain(AurReason::TooDeep, nodes))
            }
            Self::Unreachable { node } => (
                AurRefusalCode::Request,
                at(AurReason::Unreachable, Some(*node), None),
            ),
            Self::FileCount { node } => (
                AurRefusalCode::Request,
                at(AurReason::FileCount, *node, None),
            ),
            Self::BadFileName { node, file } => (
                AurRefusalCode::Request,
                at(AurReason::BadFileName, *node, Some(*file)),
            ),
            Self::DuplicateFile { node, file } => (
                AurRefusalCode::Request,
                at(AurReason::DuplicateFile, *node, Some(*file)),
            ),
            Self::FileTooLarge { node, file } => (
                AurRefusalCode::Request,
                at(AurReason::FileTooLarge, Some(*node), Some(*file)),
            ),
            Self::BadSha256 { node, file } => (
                AurRefusalCode::Request,
                at(AurReason::BadSha256, *node, Some(*file)),
            ),
            Self::RecipeTooLarge { node } => (
                AurRefusalCode::Request,
                at(AurReason::RecipeTooLarge, Some(*node), None),
            ),
            Self::MissingFile { node } => (
                AurRefusalCode::Request,
                at(AurReason::MissingFile, Some(*node), None),
            ),
            Self::BadBuildId => (
                AurRefusalCode::Request,
                at(AurReason::BadBuildId, None, None),
            ),
            Self::BadName => (AurRefusalCode::Request, at(AurReason::BadName, None, None)),
            Self::BadVersion => (
                AurRefusalCode::Request,
                at(AurReason::BadVersion, None, None),
            ),
            Self::BadSize => (AurRefusalCode::Request, at(AurReason::BadSize, None, None)),
        };
        AurRefusal { code, detail }
    }
}

/// One recipe file, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeFile {
    pub name: RecipeFileName,
    pub size: u64,
    pub sha256: Sha256Hex,
}

/// One node, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildNode {
    pub base: AurBase,
    pub aur_deps: Vec<NodeIndex>,
    pub network: bool,
    pub ignore_arch: bool,
    pub files: Vec<RecipeFile>,
}

/// A package file to install, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltFile {
    pub name: PackageFileName,
    pub sha256: Sha256Hex,
}

/// `install_local`'s header, checked: what the person was shown, which
/// root holds its copy to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalHeader {
    pub id: TransactionId,
    pub name: PackageName,
    pub version: PackageVersion,
    pub sha256: Sha256Hex,
    pub size: u64,
    pub has_install: bool,
}

/// A body that passed every check of this module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidBody {
    Build(Vec<BuildNode>),
    InstallAur {
        build: TransactionId,
        files: Vec<BuiltFile>,
    },
    InstallLocal(LocalHeader),
}

/// The request's body, of the verb [`check_entry`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body<'a> {
    Build(&'a RequestBuild),
    InstallAur(&'a RequestBuilt),
    InstallLocal(&'a RequestLocal),
}

impl Body<'_> {
    /// Whether a node asks for the network (only `build`'s can).
    pub fn wants_network(&self) -> bool {
        match self {
            Self::Build(build) => build.nodes.iter().any(|node| node.network),
            Self::InstallAur(_) | Self::InstallLocal(_) => false,
        }
    }
}

/// Rule 1: the scope first, then the verb of `family` (`install-aur` has
/// two: `install_aur` and [`LOCAL_VERB`]), then its body and only it. A
/// family of protocol 1 takes no AUR request at all.
pub fn check_entry(family: Family, request: &AurRequest) -> Result<Body<'_>, AurInvalid> {
    if request.scope != SYSTEM_SCOPE {
        return Err(AurInvalid::Scope);
    }
    let local = family == Family::InstallAur && request.verb == LOCAL_VERB;
    if request.verb != family.verb() && !local {
        return Err(AurInvalid::Verb);
    }
    match (family, &request.build, &request.built, &request.local) {
        (Family::Build, Some(build), None, None) => Ok(Body::Build(build)),
        (Family::InstallAur, None, Some(built), None) if !local => Ok(Body::InstallAur(built)),
        (Family::InstallAur, None, None, Some(header)) if local => Ok(Body::InstallLocal(header)),
        (Family::Build | Family::InstallAur, ..) => Err(AurInvalid::Body),
        (Family::Update | Family::Install | Family::Remove | Family::Maintain, ..) => {
            Err(AurInvalid::Verb)
        }
    }
}

/// Rules 3 and 4: the body's values.
pub fn check_body(body: Body<'_>) -> Result<ValidBody, AurInvalid> {
    match body {
        Body::Build(build) => check_build(build).map(ValidBody::Build),
        Body::InstallAur(built) => check_built(built),
        Body::InstallLocal(header) => check_local(header).map(ValidBody::InstallLocal),
    }
}

fn check_local(header: &RequestLocal) -> Result<LocalHeader, AurInvalid> {
    Ok(LocalHeader {
        id: header.id.parse().map_err(|_| AurInvalid::BadBuildId)?,
        name: header.name.parse().map_err(|_| AurInvalid::BadName)?,
        version: header.version.parse().map_err(|_| AurInvalid::BadVersion)?,
        sha256: header.sha256.parse().map_err(|_| AurInvalid::BadSha256 {
            node: None,
            file: 0,
        })?,
        size: Some(header.size)
            .filter(|size| (1..=LOCAL_PACKAGE_MAX_BYTES).contains(size))
            .ok_or(AurInvalid::BadSize)?,
        has_install: header.has_install,
    })
}

fn check_build(build: &RequestBuild) -> Result<Vec<BuildNode>, AurInvalid> {
    let raw = &build.nodes;
    if !(1..=MAX_NODES).contains(&raw.len()) {
        return Err(AurInvalid::NodeCount);
    }
    let mut bases: Vec<AurBase> = Vec::with_capacity(raw.len());
    for (node, entry) in raw.iter().enumerate() {
        let base: AurBase = entry
            .base
            .parse()
            .map_err(|_| AurInvalid::BadBase { node })?;
        if bases.contains(&base) {
            return Err(AurInvalid::DuplicateBase { node });
        }
        bases.push(base);
    }
    let mut deps: Vec<Vec<NodeIndex>> = Vec::with_capacity(raw.len());
    for (node, entry) in raw.iter().enumerate() {
        let mut own = Vec::with_capacity(entry.aur_deps.len());
        for &dep in &entry.aur_deps {
            let dep = usize::try_from(dep)
                .ok()
                .filter(|&dep| dep < raw.len() && dep != node)
                .and_then(NodeIndex::new)
                .ok_or(AurInvalid::BadDep { node })?;
            if own.contains(&dep) {
                return Err(AurInvalid::BadDep { node });
            }
            own.push(dep);
        }
        deps.push(own);
    }
    let mut reached = vec![false; raw.len()];
    reached[0] = true;
    check_paths(&deps, &mut vec![0], &mut reached)?;
    if let Some(node) = reached.iter().position(|&reached| !reached) {
        return Err(AurInvalid::Unreachable { node });
    }
    let mut nodes = Vec::with_capacity(raw.len());
    for (node, ((entry, base), aur_deps)) in raw.iter().zip(bases).zip(deps).enumerate() {
        nodes.push(BuildNode {
            base,
            aur_deps,
            network: entry.network,
            ignore_arch: entry.ignore_arch,
            files: check_recipe_files(node, &entry.files)?,
        });
    }
    Ok(nodes)
}

/// Every path from node 0: no node twice on a path (a cycle), no path
/// longer than [`MAX_DEPTH`] edges; marks each node a path reaches.
fn check_paths(
    deps: &[Vec<NodeIndex>],
    path: &mut Vec<usize>,
    reached: &mut [bool],
) -> Result<(), AurInvalid> {
    let last = *path.last().unwrap_or(&0);
    for next in deps[last].iter().map(|dep| dep.get()) {
        let mut chain = path.clone();
        chain.push(next);
        if path.contains(&next) {
            let start = path.iter().position(|&seen| seen == next).unwrap_or(0);
            return Err(AurInvalid::Cycle {
                chain: chain[start..].to_vec(),
            });
        }
        if path.len() > MAX_DEPTH {
            return Err(AurInvalid::TooDeep { chain });
        }
        reached[next] = true;
        path.push(next);
        check_paths(deps, path, reached)?;
        path.pop();
    }
    Ok(())
}

fn check_recipe_files(
    node: usize,
    raw: &[super::protocol::RequestRecipeFile],
) -> Result<Vec<RecipeFile>, AurInvalid> {
    if !(1..=RECIPE_FILES_MAX).contains(&raw.len()) {
        return Err(AurInvalid::FileCount { node: Some(node) });
    }
    let mut files: Vec<RecipeFile> = Vec::with_capacity(raw.len());
    let mut total: u64 = 0;
    for (file, entry) in raw.iter().enumerate() {
        let name: RecipeFileName = entry.name.parse().map_err(|_| AurInvalid::BadFileName {
            node: Some(node),
            file,
        })?;
        if files.iter().any(|seen| seen.name == name) {
            return Err(AurInvalid::DuplicateFile {
                node: Some(node),
                file,
            });
        }
        if entry.size > RECIPE_FILE_MAX_BYTES {
            return Err(AurInvalid::FileTooLarge { node, file });
        }
        let sha256: Sha256Hex = entry.sha256.parse().map_err(|_| AurInvalid::BadSha256 {
            node: Some(node),
            file,
        })?;
        total += entry.size;
        files.push(RecipeFile {
            name,
            size: entry.size,
            sha256,
        });
    }
    if total > RECIPE_NODE_MAX_BYTES {
        return Err(AurInvalid::RecipeTooLarge { node });
    }
    let has = |wanted: &str| files.iter().any(|file| file.name.as_str() == wanted);
    if !REQUIRED_FILES.into_iter().all(has) {
        return Err(AurInvalid::MissingFile { node });
    }
    Ok(files)
}

fn check_built(built: &RequestBuilt) -> Result<ValidBody, AurInvalid> {
    let build: TransactionId = built.build.parse().map_err(|_| AurInvalid::BadBuildId)?;
    if !(1..=BUILT_FILES_MAX).contains(&built.files.len()) {
        return Err(AurInvalid::FileCount { node: None });
    }
    let mut files: Vec<BuiltFile> = Vec::with_capacity(built.files.len());
    let mut seen = HashSet::new();
    for (file, entry) in built.files.iter().enumerate() {
        let name: PackageFileName = entry
            .name
            .parse()
            .map_err(|_| AurInvalid::BadFileName { node: None, file })?;
        if !seen.insert(name.clone()) {
            return Err(AurInvalid::DuplicateFile { node: None, file });
        }
        let sha256: Sha256Hex = entry
            .sha256
            .parse()
            .map_err(|_| AurInvalid::BadSha256 { node: None, file })?;
        files.push(BuiltFile { name, sha256 });
    }
    Ok(ValidBody::InstallAur { build, files })
}

#[cfg(test)]
mod tests;
