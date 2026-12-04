//! The AUR entry points' protocol, `aur.1` (`docs/privileged-helper.md`
//! sections 9.1, 9.2 and 9.7): section 6's framing with its own messages.
//!
//! - The framing is protocol 1's, unchanged: one JSON object a line with a
//!   `t` field, at most [`LINE_MAX`](super::super::protocol::LINE_MAX)
//!   bytes a line and [`LINES_MAX`](super::super::protocol::LINES_MAX) lines
//!   from the app, read by the same [`LineReader`](super::super::protocol::LineReader)
//!   and written by the same [`send`](super::super::protocol::send).
//! - Each side's first line is `hello` with `"protocol":"aur.1"`
//!   ([`PROTOCOL_ID`]). Protocol 1's `hello` (`"protocol":1`) is a protocol
//!   refusal here, and this one is one at protocol 1's entry points.
//! - The app's lines ([`AurClientMessage`]) are closed structs: an unknown
//!   field, a missing one or a value of another JSON type refuses the line.
//!   What the request's values say is checked afterwards, in order
//!   ([`super::request`]), as protocol 1 does.
//! - The helper's lines ([`AurHelperMessage`]) carry [`crate::ident`]'s
//!   types and bounded lists ([`Bounded`]): the app reads them through the
//!   same rules.
//! - A refusal carries an [`AurRefusalCode`] and an [`AurDetail`] of fixed
//!   words, numbers and parsed names; [`DetailText`] is the one bounded,
//!   cleaned text (a source as the checker read it, Advanced only).
//!
//! Protocol 1's types are not touched: `Request`, `Assumed`, `RefusalCode`
//! and the lines of section 6 stay byte for byte.

use std::fmt;
use std::marker::PhantomData;
use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use super::super::protocol::{
    Accepted, Action, Cancellable, CommitResult, HashAnswer, NoFields, PlanPackage, PlanRemoval,
    PlanReplacement, RefusalCode, RelayedLine, Route,
};
use crate::ident::{
    AurBase, CommitId, GitRef, PackageFileName, PackageName, PackageVersion, RepoName, Sha256Hex,
    SourceFileName, SourceSum, TransactionId, TreeHash,
};
use crate::url::PublicUrl;

/// The protocol id both sides' `hello` carry.
pub const PROTOCOL_ID: &str = "aur.1";

/// Nodes of a build: the app's choice (node 0) and its AUR dependencies.
pub const MAX_NODES: usize = 8;
/// Edges from node 0 to the deepest node.
pub const MAX_DEPTH: usize = 2;
/// Files of one recipe snapshot.
pub const RECIPE_FILES_MAX: usize = 32;
/// Bytes of one recipe file.
pub const RECIPE_FILE_MAX_BYTES: u64 = 256 * 1024;
/// Bytes of one node's recipe files together.
pub const RECIPE_NODE_MAX_BYTES: u64 = 2 * 1024 * 1024;
/// Files of one `install_aur` request.
pub const BUILT_FILES_MAX: usize = 8;
/// Package files one node's build may export.
pub const EXPORT_FILES_MAX: usize = 16;
/// `packages` of a `built` line.
pub const BUILT_PACKAGES_MAX: usize = MAX_NODES * EXPORT_FILES_MAX;
/// Downloads of one node (the recipe layer's own cap).
pub const SOURCES_MAX: usize = 32;
/// Git repositories of one node (the recipe layer's own cap).
pub const GIT_SOURCES_MAX: usize = 16;
/// Package names of one recipe (`.SRCINFO`'s cap).
pub const PKGNAMES_MAX: usize = 64;
/// Repository packages one node needs (the recipe layer's own cap).
pub const REPO_DEPS_MAX: usize = 256;
/// Resolvers a `build_plan` names.
pub const RESOLVERS_MAX: usize = 8;
/// The longest [`DetailText`], in bytes.
pub const DETAIL_TEXT_MAX: usize = 4096;
/// Bytes of one fetched file or git bundle.
pub const FETCHED_FILE_MAX_BYTES: u64 = 2 << 30;
/// Bytes of a build's sources together.
pub const FETCHED_MAX_BYTES: u64 = 4 << 30;
/// Bytes of one built package file.
pub const OUTPUT_FILE_MAX_BYTES: u64 = 2 << 30;
/// Bytes of a build's (or an install's) package files together.
pub const OUTPUT_MAX_BYTES: u64 = 4 << 30;
/// The second verb of the `install-aur` entry point: one package the
/// person built under their own account, its bytes on stdin.
pub const LOCAL_VERB: &str = "install_local";
/// Bytes of the one package an `install_local` request streams.
pub const LOCAL_PACKAGE_MAX_BYTES: u64 = OUTPUT_FILE_MAX_BYTES;
/// The name root gives its copy of that package, in
/// `/var/cache/hyprnux-store/built/<id>/`: fixed, never the person's.
pub const LOCAL_PACKAGE_FILE: &str = "package.pkg.tar.zst";

/// `aur.1` itself: the one value a helper's `hello` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProtocolId {
    #[serde(rename = "aur.1")]
    Aur1,
}

/// A list of `MIN` to `MAX` items: longer or shorter refuses the line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Bounded<T, const MIN: usize, const MAX: usize>(Vec<T>);

/// A list outside its bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{len} items, not {min} to {max}")]
pub struct BoundsError {
    pub len: usize,
    pub min: usize,
    pub max: usize,
}

impl<T, const MIN: usize, const MAX: usize> Bounded<T, MIN, MAX> {
    pub fn new(items: Vec<T>) -> Result<Self, BoundsError> {
        if (MIN..=MAX).contains(&items.len()) {
            Ok(Self(items))
        } else {
            Err(BoundsError {
                len: items.len(),
                min: MIN,
                max: MAX,
            })
        }
    }

    pub fn as_slice(&self) -> &[T] {
        &self.0
    }

    pub fn into_vec(self) -> Vec<T> {
        self.0
    }
}

impl<T: Serialize, const MIN: usize, const MAX: usize> Serialize for Bounded<T, MIN, MAX> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>, const MIN: usize, const MAX: usize> Deserialize<'de>
    for Bounded<T, MIN, MAX>
{
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Item by item, refused at the first one past `MAX`: a longer list
        // is never held.
        struct Items<T, const MIN: usize, const MAX: usize>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const MIN: usize, const MAX: usize> serde::de::Visitor<'de>
            for Items<T, MIN, MAX>
        {
            type Value = Bounded<T, MIN, MAX>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a list of {MIN} to {MAX} items")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    if items.len() == MAX {
                        return Err(serde::de::Error::invalid_length(MAX + 1, &self));
                    }
                    items.push(item);
                }
                Bounded::new(items).map_err(serde::de::Error::custom)
            }
        }
        deserializer.deserialize_seq(Items::<T, MIN, MAX>(PhantomData))
    }
}

/// A node of the request, by its index from 0 (node 0 is the app the
/// person asked for): below [`MAX_NODES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct NodeIndex(u8);

/// Not below [`MAX_NODES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a node index below {MAX_NODES}")]
pub struct NodeIndexError;

impl NodeIndex {
    pub fn new(index: usize) -> Option<Self> {
        (index < MAX_NODES).then_some(Self(index as u8))
    }

    pub fn get(self) -> usize {
        usize::from(self.0)
    }
}

impl TryFrom<u64> for NodeIndex {
    type Error = NodeIndexError;

    fn try_from(index: u64) -> Result<Self, NodeIndexError> {
        usize::try_from(index)
            .ok()
            .and_then(Self::new)
            .ok_or(NodeIndexError)
    }
}

impl From<NodeIndex> for u64 {
    fn from(index: NodeIndex) -> u64 {
        u64::from(index.0)
    }
}

/// The app's `hello`. Its protocol is read as text and compared with
/// [`PROTOCOL_ID`], never echoed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AurClientHello {
    pub protocol: String,
}

impl AurClientHello {
    pub fn current() -> Self {
        Self {
            protocol: PROTOCOL_ID.to_string(),
        }
    }
}

/// The lockable settings the app's decision relied on: a closed set of
/// keys, any other refusing the request. `sources.aur.buildNetwork` is an
/// administrator lock only, with no setting for the person; until the lock
/// exists, the helper refuses it `true`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AurAssumed {
    #[serde(
        rename = "sources.pacman.enabled",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub pacman_enabled: Option<bool>,
    #[serde(
        rename = "sources.aur.enabled",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub aur_enabled: Option<bool>,
    #[serde(
        rename = "sources.aur.buildNetwork",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub aur_build_network: Option<bool>,
}

/// One file of a recipe snapshot, as the request names it: the bytes follow
/// the request line, `size` of them, node by node in the listed order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestRecipeFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// One node of a `build` request. `network` and `ignore_arch` are
/// required: no default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestNode {
    pub base: String,
    pub aur_deps: Vec<u64>,
    pub network: bool,
    /// The recipe does not say it builds for x86_64 (nor `any`), and the
    /// person chose to try anyway: `makepkg --ignorearch`. Root refuses it
    /// for a recipe that does build here.
    pub ignore_arch: bool,
    pub files: Vec<RequestRecipeFile>,
}

/// `build`'s body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestBuild {
    pub nodes: Vec<RequestNode>,
}

/// One package file of an `install_aur` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestBuiltFile {
    pub name: String,
    pub sha256: String,
}

/// `install_aur`'s body: the build's transaction id and its files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestBuilt {
    pub build: String,
    pub files: Vec<RequestBuiltFile>,
}

/// `install_local`'s body, the header of the bytes that follow the request
/// line: exactly `size` of them, the package. `name`, `version` and
/// `has_install` are what the person was shown before the password; root
/// reads them again from its copy and refuses any difference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestLocal {
    /// The transaction id the app drew: the run folder's and the copy's.
    pub id: String,
    pub name: String,
    pub version: String,
    pub sha256: String,
    pub size: u64,
    /// The package has an `.INSTALL`: scripts that run as root.
    pub has_install: bool,
}

/// The app's `request` on an AUR entry point, as it arrives: every field
/// present and of its JSON type, and nothing else. `build` goes with the
/// verb `build`, `built` with `install_aur`, `local` with `install_local`;
/// which body a verb has is checked with the rest ([`super::request`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AurRequest {
    pub verb: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<RequestBuild>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built: Option<RequestBuilt>,
    /// Boxed: the other messages stay small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<Box<RequestLocal>>,
    pub assumed: AurAssumed,
}

/// A line from the app to an AUR entry point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum AurClientMessage {
    Hello(AurClientHello),
    Request(AurRequest),
    /// The sha256 of the `build_plan` or `outcome` line it answers.
    Confirm(HashAnswer),
    Cancel(NoFields),
}

/// The helper's `hello`: `aur.1` and its package version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AurHelperHello {
    pub protocol: ProtocolId,
    pub helper: String,
}

impl AurHelperHello {
    pub fn current() -> Self {
        Self {
            protocol: ProtocolId::Aur1,
            helper: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// What the helper is doing: the build's steps, then the install's, which
/// are protocol 1's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AurPhase {
    Preparing,
    Fetching,
    Evaluating,
    Building,
    Syncing,
    Downloading,
    Checking,
    Committing,
    Finishing,
}

/// `phase`, with the node it is at when it is one node's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AurPhaseMessage {
    pub phase: AurPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeIndex>,
}

/// Whether the build's base tree was used as it was, brought to this
/// snapshot, or made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseTree {
    Current,
    Updated,
    Created,
}

/// A toolchain whose own fetcher a recipe uses (`fetchers`): shown with
/// the network opt-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fetcher {
    Cargo,
    Rust,
    Rustup,
    Go,
    Nodejs,
    Npm,
    Yarn,
    Pnpm,
    Bun,
}

impl Fetcher {
    pub const ALL: [Fetcher; 9] = [
        Self::Cargo,
        Self::Rust,
        Self::Rustup,
        Self::Go,
        Self::Nodejs,
        Self::Npm,
        Self::Yarn,
        Self::Pnpm,
        Self::Bun,
    ];
}

/// A repository package a node needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoDep {
    pub repo: RepoName,
    pub name: PackageName,
    pub version: PackageVersion,
}

/// A download, fetched and checked against its sum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedSource {
    pub file: SourceFileName,
    pub url: PublicUrl,
    /// The recipe's sum, checked; or, when `pinned`, the sha256 root
    /// computed over the bytes it fetched.
    pub sum: SourceSum,
    pub bytes: u64,
    /// The recipe gave no usable sum (none, `SKIP` or a weak one): `sum`
    /// is root's pin, which the person confirms for this source alone.
    /// Required: a line without it is refused.
    pub pinned: bool,
}

/// A git repository, cloned and pinned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedGit {
    pub name: SourceFileName,
    pub url: PublicUrl,
    #[serde(rename = "ref")]
    pub reference: GitRef,
    pub commit: CommitId,
    pub tree: TreeHash,
    pub bundle_bytes: u64,
}

/// One node of `build_plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedNode {
    pub base: AurBase,
    pub version: PackageVersion,
    pub pkgnames: Bounded<PackageName, 1, PKGNAMES_MAX>,
    pub repo_deps: Bounded<RepoDep, 0, REPO_DEPS_MAX>,
    pub aur_deps: Bounded<NodeIndex, 0, { MAX_NODES - 1 }>,
    pub sources: Bounded<PlannedSource, 0, SOURCES_MAX>,
    pub git: Bounded<PlannedGit, 0, GIT_SOURCES_MAX>,
    pub network: bool,
    /// The request's: built with `--ignorearch`, said again for the
    /// confirmation.
    pub ignore_arch: bool,
    pub fetchers: Bounded<Fetcher, 0, { Fetcher::ALL.len() }>,
}

/// `build_plan`: what the build will do, which `confirm` answers with the
/// sha256 of this line's exact bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildPlan {
    pub id: TransactionId,
    pub nodes: Bounded<PlannedNode, 1, MAX_NODES>,
    pub fetched_bytes: u64,
    pub download_bytes: u64,
    pub base_tree: BaseTree,
    pub resolvers: Bounded<IpAddr, 0, RESOLVERS_MAX>,
}

/// What a built package holds that the install review shows, from the
/// checker's `package` mode: the install script's sha256 (`null` when it
/// has none) and the number of each kind of entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageSummary {
    pub install_script: Option<Sha256Hex>,
    /// Entries with the setuid or setgid bit.
    pub setid_entries: u64,
    /// Files outside `/usr`.
    pub outside_usr: u64,
    pub systemd_units: u64,
    pub pacman_hooks: u64,
    /// Every entry of the archive.
    pub entries: u64,
}

/// One package of `built`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuiltPackage {
    pub node: NodeIndex,
    pub name: PackageName,
    pub version: PackageVersion,
    pub file: PackageFileName,
    pub sha256: Sha256Hex,
    pub size: u64,
    pub summary: PackageSummary,
}

/// `built`: the build's output folder, by its transaction id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Built {
    pub id: TransactionId,
    pub packages: Bounded<BuiltPackage, 1, BUILT_PACKAGES_MAX>,
}

/// A plan line of `install_aur` built on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuiltPlanPackage {
    pub name: PackageName,
    pub version: PackageVersion,
    pub action: Action,
    pub file: PackageFileName,
    pub summary: PackageSummary,
}

/// One line of `install_aur`'s plan, by where it comes from:
/// `"source":"repo"` (protocol 1's plan line) or `"source":"built"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum AurPlanLine {
    Repo(PlanPackage),
    Built(BuiltPlanPackage),
}

/// `install_aur`'s `outcome`, which `confirm` answers with the sha256 of
/// this line's exact bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AurOutcome {
    pub id: TransactionId,
    pub verb: String,
    /// The request's files, as the helper parsed them.
    pub files: Bounded<PackageFileName, 1, BUILT_FILES_MAX>,
    pub plan: Vec<AurPlanLine>,
    pub replacements: Vec<PlanReplacement>,
    pub removals: Vec<PlanRemoval>,
    /// The `%CSIZE%` of the repository lines, from the helper's databases.
    pub download_bytes: u64,
    /// The commands the commit runs, each program first.
    pub commit_argv: Vec<Vec<String>>,
}

/// Why an AUR entry point refused: a closed set. The codes protocol 1 has
/// are spelled as there ([`AurRefusalCode::shared`]); `build_failed` is
/// this protocol's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AurRefusalCode {
    Protocol,
    Request,
    Scope,
    Policy,
    LocksUnusable,
    Protected,
    Locked,
    Question,
    Key,
    Hash,
    Timeout,
    UnsafeInstall,
    Changed,
    /// A check before or between the build's steps failed.
    BuildCheck,
    /// makepkg, git, curl or the container did not produce what was
    /// planned (exit 12).
    BuildFailed,
    Failed,
}

impl AurRefusalCode {
    pub const ALL: [AurRefusalCode; 16] = [
        Self::Protocol,
        Self::Request,
        Self::Scope,
        Self::Policy,
        Self::LocksUnusable,
        Self::Protected,
        Self::Locked,
        Self::Question,
        Self::Key,
        Self::Hash,
        Self::Timeout,
        Self::UnsafeInstall,
        Self::Changed,
        Self::BuildCheck,
        Self::BuildFailed,
        Self::Failed,
    ];

    /// The code's word on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Protocol => "protocol",
            Self::Request => "request",
            Self::Scope => "scope",
            Self::Policy => "policy",
            Self::LocksUnusable => "locks_unusable",
            Self::Protected => "protected",
            Self::Locked => "locked",
            Self::Question => "question",
            Self::Key => "key",
            Self::Hash => "hash",
            Self::Timeout => "timeout",
            Self::UnsafeInstall => "unsafe_install",
            Self::Changed => "changed",
            Self::BuildCheck => "build_check",
            Self::BuildFailed => "build_failed",
            Self::Failed => "failed",
        }
    }

    /// Protocol 1's code of the same word and meaning, if it has one.
    pub const fn shared(self) -> Option<RefusalCode> {
        Some(match self {
            Self::Protocol => RefusalCode::Protocol,
            Self::Request => RefusalCode::Request,
            Self::Scope => RefusalCode::Scope,
            Self::Policy => RefusalCode::Policy,
            Self::LocksUnusable => RefusalCode::LocksUnusable,
            Self::Protected => RefusalCode::Protected,
            Self::Locked => RefusalCode::Locked,
            Self::Question => RefusalCode::Question,
            Self::Key => RefusalCode::Key,
            Self::Hash => RefusalCode::Hash,
            Self::Timeout => RefusalCode::Timeout,
            Self::UnsafeInstall => RefusalCode::UnsafeInstall,
            Self::Changed => RefusalCode::Changed,
            Self::BuildCheck => RefusalCode::BuildCheck,
            Self::Failed => RefusalCode::Failed,
            Self::BuildFailed => return None,
        })
    }
}

/// Which rule was broken, as a fixed word. The words of the source rules
/// are the recipe layer's own codes (`aur_recipe::policy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AurReason {
    // `protocol` and `request`: the lines.
    /// Not a message of this protocol, or protocol 1's.
    BadMessage,
    /// A message of the protocol, not the one expected at this point.
    UnexpectedMessage,
    /// A line longer than protocol 1's `LINE_MAX`.
    LineTooLong,
    /// More lines than protocol 1's `LINES_MAX`.
    TooManyLines,

    // `request`: the request's values, in the order they are checked.
    /// Not the one verb of this entry point.
    WrongVerb,
    /// No body for the verb, the other verb's body, or both.
    WrongBody,
    /// No node, or more than [`MAX_NODES`].
    NodeCount,
    /// A `base` that is not an [`AurBase`].
    BadBase,
    /// The same base twice.
    DuplicateBase,
    /// An `aur_deps` entry that is not another node's index, or names one
    /// twice.
    BadDep,
    /// A node that depends on itself through others.
    Cycle,
    /// A node more than [`MAX_DEPTH`] edges from node 0.
    TooDeep,
    /// A node that node 0 does not depend on, even through others.
    Unreachable,
    /// No file, or more than [`RECIPE_FILES_MAX`] (`build`) or
    /// [`BUILT_FILES_MAX`] (`install_aur`).
    FileCount,
    /// A recipe file name that is not a
    /// [`RecipeFileName`](crate::ident::RecipeFileName), or a package file
    /// name that is not a [`PackageFileName`].
    BadFileName,
    /// The same file twice.
    DuplicateFile,
    /// A recipe file over [`RECIPE_FILE_MAX_BYTES`].
    FileTooLarge,
    /// A node's recipe over [`RECIPE_NODE_MAX_BYTES`].
    RecipeTooLarge,
    /// A sha256 that is not 64 lowercase hex digits.
    BadSha256,
    /// A recipe without its `PKGBUILD` or its `.SRCINFO`.
    MissingFile,
    /// A `build` that is not a [`TransactionId`], or an `install_local` id
    /// that names no fresh run folder.
    BadBuildId,
    /// `install_local`: a `name` that is not a [`PackageName`].
    BadName,
    /// `install_local`: a `version` that is not a [`PackageVersion`].
    BadVersion,
    /// `install_local`: a `size` of 0 or over [`LOCAL_PACKAGE_MAX_BYTES`].
    BadSize,
    /// `install_aur`, which this build does not offer: refused once its
    /// request is read, before anything else ([`super::unavailable`]).
    Unavailable,

    // `policy`.
    /// `assumed` lacks a value the verb needs true: `sources.aur.enabled`,
    /// `sources.pacman.enabled` for `install_aur`, and
    /// `sources.aur.buildNetwork` when a node asks for the network.
    NotAssumed,
    /// A value the app assumed, which a lock fixes otherwise.
    Contradiction,
    /// A source of the verb is locked off. With `sources.aur.buildNetwork`:
    /// the request asks for the build network, refused whole in this
    /// version.
    SourceOff,

    // `unsafe_install`.
    ProtectedList,
    RunFolder,
    /// The build account or group is missing or not the one expected.
    BuildAccount,

    // `build_check`.
    /// A recipe file's bytes are short or not its sha256.
    RecipeChanged,
    /// A recipe with a subfolder.
    RecipeLayout,
    /// Another build holds the machine-wide lock.
    Busy,
    /// Less free space than a build needs.
    DiskSpace,
    /// Less memory than a build needs.
    TooSmall,
    /// Repository updates are pending: update the system first.
    SystemOutdated,
    BaseUnusable,
    BaseMismatch,
    Architecture,
    UnpinnedSource,
    UnsupportedSource,
    GitFragment,
    SignedSource,
    NotInRecipe,
    TooManySources,
    SourcesMismatch,
    NetworkSetup,
    NetworkCut,
    UnreviewedDependency,
    /// The checker failed, timed out or answered what cannot be read.
    Checker,
    /// The checker could open a socket: its unit's sandbox is not in
    /// place, and it read nothing.
    CheckerSandbox,
    LocalSignatureRequired,
    /// The output folder is another person's.
    OtherUser,
    /// The output folder is more than a day old.
    Expired,
    /// A package's install script is not exactly the recipe file its
    /// `install` names.
    InstallScriptUnreviewed,
    /// The recipe file an `install` names is not text (not UTF-8, or a
    /// NUL): nobody could read the script that would run as root.
    InstallScriptNotText,
    /// The entry point is installed but its verb is not there yet.
    NotImplemented,

    // `install_local`, on root's copy.
    /// The stream ended before `size` bytes.
    PackageShort,
    /// The copy's sha256 is not the request's (`changed`).
    PackageChecksum,
    /// The copy is not a package root reads (`unsafe_install`).
    PackageUnreadable,
    /// The copy's `.PKGINFO` names another package or version (`changed`).
    PackageMismatch,
    /// The copy has an `.INSTALL` and the request said none, or the reverse
    /// (`changed`).
    InstallScriptMismatch,
    /// Root could not write its log line (`unsafe_install`).
    Journal,

    // `build_failed`.
    FetchFailed,
    GitFetchFailed,
    SourceTooLarge,
    SourceChecksum,
    GitPinMismatch,
    NetworkSuspected,
    /// A step's container ended with a failure.
    StepFailed,
    /// The build's export is not what a build exports.
    Export,
}

/// A lock key `aur.1` names: the three `assumed` may hold. A closed set of
/// its own, so a refusal can name `sources.aur.buildNetwork` before the
/// store's table has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AurLockKey {
    #[serde(rename = "sources.pacman.enabled")]
    PacmanEnabled,
    #[serde(rename = "sources.aur.enabled")]
    AurEnabled,
    #[serde(rename = "sources.aur.buildNetwork")]
    AurBuildNetwork,
}

impl AurLockKey {
    pub const ALL: [AurLockKey; 3] = [Self::PacmanEnabled, Self::AurEnabled, Self::AurBuildNetwork];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PacmanEnabled => "sources.pacman.enabled",
            Self::AurEnabled => "sources.aur.enabled",
            Self::AurBuildNetwork => "sources.aur.buildNetwork",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.as_str() == name)
    }
}

/// A step of the build, the container it ran in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildStep {
    Init,
    Prep,
    Fetch,
    Evaluate,
    Build,
}

/// `sources_mismatch`: what differs between the reviewed and the evaluated
/// sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceField {
    Entry,
    Order,
    Name,
    Url,
    Fragment,
    Sum,
    Validpgpkeys,
}

/// A text a refusal shows in Advanced (a source as the checker read it): at
/// most [`DETAIL_TEXT_MAX`] bytes, no control character.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DetailText(String);

/// Too long or with a control character.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a detail text")]
pub struct DetailTextError;

impl DetailText {
    pub fn new(text: &str) -> Result<Self, DetailTextError> {
        if text.len() > DETAIL_TEXT_MAX || text.chars().any(char::is_control) {
            return Err(DetailTextError);
        }
        Ok(Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for DetailText {
    type Error = DetailTextError;

    fn try_from(text: String) -> Result<Self, DetailTextError> {
        Self::new(&text)
    }
}

impl From<DetailText> for String {
    fn from(text: DetailText) -> String {
        text.0
    }
}

/// What a refusal says beyond its code: fixed words, numbers, parsed names,
/// and at most one [`DetailText`]; never the app's raw text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AurDetail {
    /// `protocol`: the helper's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_protocol: Option<ProtocolId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<AurReason>,
    /// `policy`: the lock key that refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<AurLockKey>,
    /// The node, by its index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<u32>,
    /// The file, by its index in its node (`build`) or in the request
    /// (`install_aur`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<u32>,
    /// The source, by its index in the node's list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<u32>,
    /// `cycle` and `too_deep`: the path from node 0, by index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<Bounded<u32, 1, { MAX_NODES + 1 }>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<AurBase>,
    /// `protected`: the protected package; `unreviewed_dependency`: the
    /// name not found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<PackageName>,
    /// `protected`: how the plan reaches it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<Route>,
    /// `build_failed`: the step that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<BuildStep>,
    /// `sources_mismatch`: what differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<SourceField>,
    /// The source's text as the checker read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<DetailText>,
}

/// `refused`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AurRefusal {
    pub code: AurRefusalCode,
    pub detail: AurDetail,
}

/// A line from an AUR entry point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum AurHelperMessage {
    Hello(AurHelperHello),
    Accepted(Accepted),
    Phase(AurPhaseMessage),
    Line(RelayedLine),
    Cancellable(Cancellable),
    BuildPlan(BuildPlan),
    Built(Built),
    Outcome(AurOutcome),
    Result(CommitResult),
    Refused(AurRefusal),
    Cancelled(NoFields),
}

#[cfg(test)]
mod tests;
