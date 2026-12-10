//! The closed list (`docs/headless-install.md` §11): the only packages a
//! headless run installs, one per valid activation entry of the system
//! ([`crate::activation::entries`]). Nothing about a package is compiled in,
//! and a Settings manifest cannot extend the list; a name outside it is
//! refused before anything is read.

use crate::activation::{entries, service::allowed_list};
use crate::backend::SystemRoot;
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

/// The list of the system under `root`: the package of each valid
/// activation entry, from the Hyprnux repositories alone (`Entry::allowed`),
/// and nothing else. Empty when the system has no entry. Read once and kept
/// for the life of the process, as the runs' seams need.
pub fn of_system(root: &SystemRoot) -> &'static [Allowed] {
    allowed_list(&entries::read(root))
}

/// `name`'s entry in `list`, if it has one.
pub fn find(list: &'static [Allowed], name: &PackageName) -> Option<&'static Allowed> {
    list.iter().find(|allowed| allowed.name == name.as_str())
}
