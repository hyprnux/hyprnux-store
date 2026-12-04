//! What an install names: `repo/name` only when the index can prove `repo`
//! is the first repository of `pacman.conf`'s order that lists the package,
//! else the bare name, which pacman resolves in its own order.
//!
//! **Why it is a type.** A target qualified with the wrong repository would
//! install what an edition holds back: `hyprnux-pro` lists a package before
//! `extra` does and may hold an older version until it is promoted. So a
//! pinned target can only be made by the index
//! ([`FirstRepoPkg::new`] is private to the index): nothing else,
//! neither a rank nor an offering nor a name typed anywhere, can produce one,
//! the way no builder can produce `-Sy` alone.
//!
//! Its own file, with no dependency but [`crate::ident`]: the root helper's
//! entry points compile the argv builders, which name this type, without
//! the rest of the index.

use std::fmt;

use crate::ident::{PackageName, RepoPkg};

/// `repo/name`, where `repo` is the first repository of `pacman.conf`'s
/// order that lists `name` among those `pacman -S name` looks in (its
/// `Usage` has `Install` or `Upgrade`), every one of those before it having
/// been read. Only the index builds one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FirstRepoPkg(RepoPkg);

impl FirstRepoPkg {
    pub(super) fn new(pkg: RepoPkg) -> Self {
        Self(pkg)
    }

    pub fn repo_pkg(&self) -> &RepoPkg {
        &self.0
    }
}

/// One package an install asks for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InstallTarget {
    /// `repo/name`, from the first repository that lists it.
    Pinned(FirstRepoPkg),
    /// The name alone: pacman picks the repository, in `pacman.conf`'s
    /// order. The safe answer to every doubt.
    ByName(PackageName),
}

impl InstallTarget {
    /// The operand as pacman reads it, always placed after `--`.
    pub fn to_arg(&self) -> String {
        match self {
            Self::Pinned(pin) => pin.repo_pkg().to_string(),
            Self::ByName(name) => name.to_string(),
        }
    }

    pub fn is_pinned(&self) -> bool {
        matches!(self, Self::Pinned(_))
    }

    /// A pinned target for a test of something that is not the index. The
    /// index's own tests build theirs through [`PacmanIndex::install_target`](super::PacmanIndex::install_target).
    #[cfg(test)]
    pub fn pinned_for_test(pkg: RepoPkg) -> Self {
        Self::Pinned(FirstRepoPkg::new(pkg))
    }
}

impl fmt::Display for InstallTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_arg())
    }
}
