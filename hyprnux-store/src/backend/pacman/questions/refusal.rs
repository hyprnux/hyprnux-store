//! The vocabulary of the question layer: what pacman would have asked, and
//! what the store does about it.

use super::shown::ShownText;
use crate::backend::pacman::PlanParseError;
use crate::ident::{PackageName, RepoName, RepoPkg};

/// How a pacman run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    /// Killed by a signal: no code.
    Signal,
}

impl Exit {
    pub fn success(self) -> bool {
        self == Exit::Code(0)
    }
}

/// A package as pacman prints it in a conflict: `name-version-release`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgVersion {
    pub name: PackageName,
    /// `[epoch:]version-release`, as printed.
    pub version: ShownText,
}

/// One entry of a provider menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderOption {
    /// The repository heading the entry sat under.
    pub repo: Option<RepoName>,
    pub name: PackageName,
}

/// A dependency pacman could not satisfy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingDep {
    /// The dependency string, with its version bound when it has one.
    pub dependency: ShownText,
    pub required_by: PackageName,
}

/// An installed package that still needs what a removal takes away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokenDep {
    /// The target whose removal breaks it.
    pub removing: PackageName,
    /// The dependency string, with its version bound when it has one.
    pub dependency: ShownText,
    pub required_by: PackageName,
}

/// What matched an [`IgnoredTarget`] in `pacman.conf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IgnoredBy {
    /// An `IgnorePkg` pattern.
    Package(ShownText),
    /// An `IgnoreGroup` pattern, with the group that matched it.
    Group(ShownText),
}

/// A target the user's `pacman.conf` says to leave alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredTarget {
    pub package: PackageName,
    /// Unknown when it comes from pacman's question (which names only the
    /// package).
    pub by: Option<IgnoredBy>,
}

/// A package pacman replaces with another (`Replace X with repo/Y`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replacement {
    pub old: PackageName,
    pub new: RepoPkg,
}

/// Why pacman's output was not read at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputProblem {
    TooManyBytes,
    TooManyLines,
    LongLine,
    /// Escape sequences, control characters, direction overrides or invalid
    /// text. A real run (colours off) has none.
    ControlBytes,
    /// A run that succeeded but showed none of the lines it must show
    /// (the confirmation, or "there is nothing to do"): another language,
    /// or wording this parser does not know. Anything it would have asked
    /// could have gone unseen, so the run is not trusted.
    Unrecognised,
    /// Print-mode output that is not `repo/name version size` lines.
    BadPlan(PlanParseError),
}

/// A point where pacman would ask, or choose, under `--noconfirm`. The
/// store never lets that happen silently: the plan is refused with this.
///
/// Each variant has a plain message for Basic and a detail for Advanced
/// ([`Refusal::text`](super::render)). Fields that hold [`PackageName`]s
/// and friends were validated; [`ShownText`] is for display only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Several packages provide what is needed. pacman takes the first
    /// without asking under `--noconfirm`, which can be a very large one.
    Providers {
        for_: ShownText,
        options: Vec<ProviderOption>,
        /// The entry pacman picks (the numbered default of its prompt).
        default: PackageName,
    },
    /// Two packages cannot be installed together. pacman would ask whether
    /// to remove `b`, the installed one, and `--noconfirm` answers no.
    Conflict {
        a: PkgVersion,
        b: PkgVersion,
        /// What they conflict over, when pacman names it.
        reason: Option<ShownText>,
    },
    /// What the targets need cannot be had (not in any enabled repository).
    Unresolvable {
        packages: Vec<PackageName>,
        missing: Vec<MissingDep>,
    },
    /// A removal target another installed package still needs. pacman
    /// refuses the transaction before it changes anything.
    Needed { breaks: Vec<BrokenDep> },
    /// A cached package file failed its check.
    Corrupted { file: ShownText, reason: ShownText },
    /// pacman asked to import a PGP key into the system's key ring.
    KeyImport {
        key_id: ShownText,
        uid: Option<ShownText>,
    },
    /// A target is in `IgnorePkg` or `IgnoreGroup`.
    Ignored { targets: Vec<IgnoredTarget> },
    /// `error: target not found`.
    NotFound { target: ShownText },
    /// `error: database not found`: a `repo/name` naming a repository this
    /// machine does not have.
    UnknownRepo { repo: ShownText },
    /// A line that ends like a prompt and that no parser knows: failing
    /// closed.
    UnknownQuestion { line: ShownText },
    /// The output itself could not be read ([`OutputProblem`]).
    Unreadable(OutputProblem),
    /// pacman failed and nothing above says why. `errors` are its
    /// `error:` lines.
    Failed { errors: Vec<ShownText>, exit: Exit },
}

impl Refusal {
    /// The installed package a conflict is with: the one pacman would
    /// have to remove. `None` for every other refusal.
    pub fn in_the_way(&self) -> Option<&PackageName> {
        match self {
            Refusal::Conflict { b, .. } => Some(&b.name),
            _ => None,
        }
    }

    /// Whether the system is certainly unchanged when this stops the
    /// commit run: the refusals pacman raises while it prepares or checks
    /// the transaction, before it writes anything. [`Refusal::Failed`],
    /// [`Refusal::UnknownQuestion`] and [`Refusal::Unreadable`] cannot
    /// promise it (the failure may come mid-transaction, or the output was
    /// not read), so the late message is not shown with them. What pacman
    /// printed after it started to change the system is never read as a
    /// cause here ([`parse_commit`](super::parse_commit)).
    pub fn leaves_system_unchanged(&self) -> bool {
        !matches!(
            self,
            Refusal::Failed { .. } | Refusal::UnknownQuestion { .. } | Refusal::Unreadable(_)
        )
    }
}

/// A question pacman answered by itself in the commit run and that did not
/// stop it: shown in Advanced as "pacman chose X". The commit's outcome is
/// a report, not a gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chosen {
    /// A provider menu: the default entry was taken.
    Provider {
        for_: ShownText,
        picked: PackageName,
        options: Vec<PackageName>,
    },
    /// An `IgnorePkg` target installed anyway.
    IgnoredInstalled {
        package: PackageName,
    },
    Replaced(Replacement),
    /// A PGP key imported into the key ring.
    KeyImported {
        key_id: ShownText,
        uid: Option<ShownText>,
    },
    /// A question the parsers do not know and pacman answered.
    Unknown {
        line: ShownText,
    },
}
