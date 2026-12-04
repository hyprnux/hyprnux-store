//! The closed list (`docs/headless-install.md` §11): the only packages a
//! headless run installs, compiled in. A Settings manifest cannot extend
//! it; a name outside it is refused before anything is read.

use crate::ident::{PackageName, HYPRNUX_REPOS};

/// One package a headless run may install, and the repositories its line
/// must come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowed {
    pub name: &'static str,
    pub repos: &'static [&'static str],
}

/// The repository group `HYPRNUX` of `data/helper/protected-packages.json`
/// (the store's one list of our repositories, `ident::HYPRNUX_REPOS`).
pub const HYPRNUX: &[&str] = HYPRNUX_REPOS;

/// « Activer le chat » installs the pets, from a Hyprnux repository only.
pub const HEADLESS_PACKAGES: &[Allowed] = &[Allowed {
    name: "hyprnux-pets",
    repos: HYPRNUX,
}];

/// `name`'s entry in `list`, if it has one.
pub fn find(list: &'static [Allowed], name: &PackageName) -> Option<&'static Allowed> {
    list.iter().find(|allowed| allowed.name == name.as_str())
}
