//! The pacman argvs the AUR build adds as root (`docs/privileged-helper.md`
//! sections 9.3 and 9.6): the base tree's three stages ([`BaseSync`]) and
//! the repository dependencies' two ([`DepsResolve`]). Like every root argv
//! here, each passes [`check_argv_for`](super::check_argv_for) with the
//! build's own transaction id, and its only inputs are that id and
//! [`PackageName`]s root parsed again.
//!
//! **The one `--root`.** `--root` is never used anywhere else: only the base
//! stages allow it, and only with the value [`BASE_TREE`] byte for byte, with
//! `--dbpath` exactly [`BASE_DB`] beside it, so pacman never writes the
//! system's own databases from a base stage.

use std::ffi::{OsStr, OsString};

use super::{
    push_operands, Argv, HelperCacheDir, PinnedPackage, Stage, ARCH_KEYRING, DOWNLOAD_ASK_ARG,
    HELPER_RUN_DIR, PACMAN, PLAN_PRINT_FORMAT, ROOT_PLAN_PRINT_FORMAT,
};
use crate::ident::{PackageName, TransactionId};

/// The base tree, the only `--root` any stage takes. Equal to the build's
/// `paths::BASE_TREE` (a test holds them equal).
pub const BASE_TREE: &str = "/var/lib/hyprnux-store/aurbuild/base";

/// The base tree's own databases, `<Base>/var/lib/pacman`: the only
/// `--dbpath` of a base stage.
pub const BASE_DB: &str = "/var/lib/hyprnux-store/aurbuild/base/var/lib/pacman";

/// The name of a transaction's base database folder, `<id>/basedb`: its
/// `local` is the base tree's, its `sync/` the snapshot's.
pub(super) const HELPER_BASE_DB_DIR: &str = "basedb";

/// What the base tree holds, and the base stages' only operands, in this
/// order: each from Arch's own repository, whatever an edition lists first.
pub const BASE_PACKAGES: [PinnedPackage; 3] = [
    PinnedPackage {
        repo: "core",
        name: "base-devel",
    },
    ARCH_KEYRING,
    PinnedPackage {
        repo: "extra",
        name: "git",
    },
];

/// The most names one dependency stage takes (section 9.6).
pub const DEPS_OPERANDS_MAX: usize = 256;

/// The `--dbpath` of the dependency stages: exactly
/// `/run/hyprnux-store/<id>/basedb` for a validated [`TransactionId`], made
/// by root at B4 like `db/`. No constructor from a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperBaseDb(OsString);

impl HelperBaseDb {
    pub fn new(id: &TransactionId) -> Self {
        Self(OsString::from(format!(
            "{HELPER_RUN_DIR}/{id}/{HELPER_BASE_DB_DIR}"
        )))
    }

    pub fn as_os_str(&self) -> &OsStr {
        &self.0
    }
}

/// The base tree's three root stages (section 9.3), on the build's own
/// cache. They take no input but the id: the operands are
/// [`BASE_PACKAGES`].
///
/// - [`plan_step`](Self::plan_step): `pacman --root <Base> --dbpath
///   <BaseDb> --cachedir <cache> --logfile /dev/null -Sup --needed
///   --print-format '%r/%n %v' -- core/base-devel core/archlinux-keyring
///   extra/git`.
/// - [`download_step`](Self::download_step): the same with `-Suw --needed
///   --noconfirm --ask 64`, no print. A key import is answered no.
/// - [`commit_step`](Self::commit_step): `--noprogressbar -Su --needed`. It
///   changes the base tree, so it answers nothing itself: its questions go
///   to the commit guard.
///
/// None refreshes (`-y`): the base databases are the snapshot's, copied in
/// by root before the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaseSync;

impl BaseSync {
    pub fn plan_step(own: &TransactionId) -> Argv {
        let mut parts = base_parts(own);
        parts.extend([
            OsString::from("--logfile"),
            OsString::from("/dev/null"),
            OsString::from("-Sup"),
            OsString::from("--needed"),
            OsString::from("--print-format"),
            OsString::from(ROOT_PLAN_PRINT_FORMAT),
        ]);
        push_base_operands(&mut parts);
        Argv::new_root(Stage::BasePlan, parts, own)
    }

    pub fn download_step(own: &TransactionId) -> Argv {
        let mut parts = base_parts(own);
        parts.extend([
            OsString::from("-Suw"),
            OsString::from("--needed"),
            OsString::from("--noconfirm"),
            OsString::from("--ask"),
            OsString::from(DOWNLOAD_ASK_ARG),
        ]);
        push_base_operands(&mut parts);
        Argv::new_root(Stage::BaseDownload, parts, own)
    }

    pub fn commit_step(own: &TransactionId) -> Argv {
        let mut parts = base_parts(own);
        parts.extend([
            OsString::from("--noprogressbar"),
            OsString::from("-Su"),
            OsString::from("--needed"),
        ]);
        push_base_operands(&mut parts);
        Argv::new_root(Stage::BaseCommit, parts, own)
    }
}

/// `pacman --root <Base> --dbpath <BaseDb> --cachedir <cache>`.
fn base_parts(own: &TransactionId) -> Vec<OsString> {
    vec![
        OsString::from(PACMAN),
        OsString::from("--root"),
        OsString::from(BASE_TREE),
        OsString::from("--dbpath"),
        OsString::from(BASE_DB),
        OsString::from("--cachedir"),
        HelperCacheDir::new(own).as_os_str().to_owned(),
    ]
}

fn push_base_operands(parts: &mut Vec<OsString>) {
    push_operands(
        parts,
        BASE_PACKAGES
            .iter()
            .map(|package| package.repo_pkg().to_string()),
    );
}

/// The repository dependencies' two root stages (section 9.6), planned
/// against the base tree's packages (`basedb/`, whose `local` is the
/// base's) and downloaded into the build's run cache, which `Prep(n)`
/// binds read-only. Both take 1 to [`DEPS_OPERANDS_MAX`] names and nothing
/// else: `None` for 0 or more.
pub struct DepsResolve;

impl DepsResolve {
    /// `--dbpath <BaseRunDb> --cachedir <HelperCacheDir> --logfile /dev/null -Sp --needed --print-format '%r/%n %v %s' -- <1..=256 names>`
    pub fn plan_step(id: &TransactionId, names: &[PackageName]) -> Option<Argv> {
        let mut parts = deps_parts(id, names.len())?;
        parts.extend([
            OsString::from("--logfile"),
            OsString::from("/dev/null"),
            OsString::from("-Sp"),
            OsString::from("--needed"),
            OsString::from("--print-format"),
            OsString::from(PLAN_PRINT_FORMAT),
        ]);
        push_operands(&mut parts, names.iter().map(PackageName::to_string));
        Some(Argv::new_root(Stage::DepsPlan, parts, id))
    }

    /// `--dbpath <BaseRunDb> --cachedir <HelperCacheDir> -Sw --needed --noconfirm --ask 64 -- <the plan's names>`
    pub fn download_step(id: &TransactionId, names: &[PackageName]) -> Option<Argv> {
        let mut parts = deps_parts(id, names.len())?;
        parts.extend([
            OsString::from("-Sw"),
            OsString::from("--needed"),
            OsString::from("--noconfirm"),
            OsString::from("--ask"),
            OsString::from(DOWNLOAD_ASK_ARG),
        ]);
        push_operands(&mut parts, names.iter().map(PackageName::to_string));
        Some(Argv::new_root(Stage::DepsDownload, parts, id))
    }
}

/// `pacman --dbpath <basedb> --cachedir <cache>`, for 1 to
/// [`DEPS_OPERANDS_MAX`] names.
fn deps_parts(id: &TransactionId, count: usize) -> Option<Vec<OsString>> {
    (1..=DEPS_OPERANDS_MAX).contains(&count).then(|| {
        vec![
            OsString::from(PACMAN),
            OsString::from("--dbpath"),
            HelperBaseDb::new(id).as_os_str().to_owned(),
            OsString::from("--cachedir"),
            HelperCacheDir::new(id).as_os_str().to_owned(),
        ]
    })
}

#[cfg(test)]
mod tests;
