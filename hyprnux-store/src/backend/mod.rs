//! Package-manager backends, one module each. Free of iced (design:
//! `docs/architecture.md` section 2a), so a `core` crate can be split out
//! later.
//!
//! - [`traits`]: `Detection`, the `Backend` trait and its optional
//!   capabilities, `Capabilities` (what the UI may offer).
//! - [`types`]: what backends return, the search text, the cancel token and
//!   `BackendError`.
//! - [`transaction`]: a plan as the typed value a person reviews.
//! - [`registry`]: every source's detection, in the user's order.
//! - [`stamp`]: what a file is on disk, for the fingerprint and the caches.
//! - `sim`: an in-memory backend, in debug and test builds only.
//! - `flatpak`: the person's Flatpak installation, with `net` only.

#[cfg(feature = "net")]
pub mod flatpak;
pub mod pacman;
pub mod registry;
#[cfg(any(test, debug_assertions))]
pub mod sim;
pub mod stamp;
pub mod traits;
pub mod transaction;
pub mod types;

use std::fmt;
use std::path::{Component, Path, PathBuf};

use crate::helper::root::HelperRoot;

/// The base every system path the store reads is resolved against: `/` in
/// production, a throwaway folder in tests and QA, so nothing under test
/// ever reads the real `/var/lib/pacman`.
///
/// This is the `Root` seam of section 3. Only an absolute base without `..`
/// exists as a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemRoot(PathBuf);

/// Why a path cannot be a [`SystemRoot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootError {
    NotAbsolute,
    ParentComponent,
}

impl fmt::Display for RootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAbsolute => f.write_str("the system root must be an absolute path"),
            Self::ParentComponent => f.write_str("the system root may not contain `..`"),
        }
    }
}

impl std::error::Error for RootError {}

impl SystemRoot {
    /// The real system. A test that asks for it fails here, before it can
    /// read anything: tests read a [`sandbox`](Self::sandbox) only.
    pub fn real() -> Self {
        if cfg!(test) {
            panic!("a test asked for the real system root; tests read a SystemRoot::sandbox");
        }
        Self(PathBuf::from("/"))
    }

    /// A sandbox folder standing in for `/`. Debug and test builds only,
    /// like the `HYPRNUX_STORE_ROOT` seam of the design.
    #[cfg(any(test, debug_assertions))]
    pub fn sandbox(base: impl Into<PathBuf>) -> Result<Self, RootError> {
        let base = base.into();
        if !base.is_absolute() {
            return Err(RootError::NotAbsolute);
        }
        if base.components().any(|part| part == Component::ParentDir) {
            return Err(RootError::ParentComponent);
        }
        Ok(Self(base.components().collect()))
    }

    /// `/var/lib/pacman` under this root (pacman's default `DBPath`; reading
    /// `pacman-conf DBPath` comes with the exec seam).
    pub fn pacman_db_dir(&self) -> PathBuf {
        self.join("var/lib/pacman")
    }

    /// The system's sync databases: never written by the store outside an
    /// upgrade.
    pub fn pacman_sync_dir(&self) -> PathBuf {
        self.pacman_db_dir().join("sync")
    }

    /// The installed-package database.
    pub fn pacman_local_dir(&self) -> PathBuf {
        self.pacman_db_dir().join("local")
    }

    /// `pacman.conf`: watched for a change of the repository order (the
    /// order itself comes from `pacman-conf`'s dump, which also follows its
    /// `Include`s).
    pub fn pacman_conf(&self) -> PathBuf {
        self.join("etc/pacman.conf")
    }

    /// `/etc/pacman.d`: the mirror lists and the editions' `Include` files.
    pub fn pacman_d_dir(&self) -> PathBuf {
        self.join("etc/pacman.d")
    }

    /// The lock pacman holds while it changes the databases.
    pub fn pacman_lock(&self) -> PathBuf {
        self.pacman_db_dir().join("db.lck")
    }

    /// `/usr/bin/pacman` under this root: detection looks for it.
    pub fn pacman_program(&self) -> PathBuf {
        self.join("usr/bin/pacman")
    }

    /// Whether this is the real system (`/`) and not a sandbox: a program
    /// that reads the real `/etc` (`pacman-conf`) is only run for the former.
    pub fn is_real(&self) -> bool {
        self.0 == Path::new("/")
    }

    /// `/usr/share/applications` under this root: the launcher files of the
    /// installed packages.
    pub fn applications_dir(&self) -> PathBuf {
        self.join("usr/share/applications")
    }

    /// The distribution's AppStream catalogs (`<repo>.xml.gz`, from
    /// `archlinux-appstream-data`).
    pub fn swcatalog_xml_dir(&self) -> PathBuf {
        self.join("usr/share/swcatalog/xml")
    }

    /// The catalogs' cached icons (`<origin>/<size>/<name>`), the one folder
    /// catalog icons are read from.
    pub fn swcatalog_icons_dir(&self) -> PathBuf {
        self.join("usr/share/swcatalog/icons")
    }

    /// The administrator's lock file of the store, in the order they are
    /// tried: `/etc` replaces `/usr/lib` as a whole.
    pub fn store_lock_files(&self) -> [PathBuf; 2] {
        [
            self.join("etc/hyprnux/store-locks.json"),
            self.join("usr/lib/hyprnux/store-locks.json"),
        ]
    }

    /// The editorial data, `hyprnux-store-editorial`'s one file. Only this
    /// name is opened, its folder never listed (`catalog::editorial`).
    pub fn editorial_file(&self) -> PathBuf {
        self.join("usr/share/hyprnux-store/editorial/editorial.json")
    }

    /// What root-owned files under this root are read as: the system's
    /// [`HelperRoot`] (every folder and file root's), or, for a sandbox
    /// (debug and test builds only), one owned by the effective user.
    /// `None` when a sandbox cannot be one (as uid 0): nothing is read.
    pub fn trust(&self) -> Option<HelperRoot> {
        if self.is_real() {
            return Some(HelperRoot::system());
        }
        HelperRoot::sandbox_as_user(&self.0)
    }

    /// The base folder itself (tests build the lock files' trust from it;
    /// the AppStream fetch reads a sandbox's trusted files under it).
    #[cfg(any(test, debug_assertions))]
    pub fn base(&self) -> &Path {
        &self.0
    }

    fn join(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.0.join(relative)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_real_root_names_the_real_system_paths() {
        // Built by hand: `real()` refuses a test.
        let root = SystemRoot(PathBuf::from("/"));
        assert_eq!(root.pacman_db_dir(), Path::new("/var/lib/pacman"));
        assert_eq!(root.pacman_sync_dir(), Path::new("/var/lib/pacman/sync"));
        assert_eq!(root.pacman_local_dir(), Path::new("/var/lib/pacman/local"));
        assert_eq!(root.pacman_conf(), Path::new("/etc/pacman.conf"));
        assert_eq!(root.pacman_d_dir(), Path::new("/etc/pacman.d"));
        assert_eq!(root.pacman_lock(), Path::new("/var/lib/pacman/db.lck"));
        assert_eq!(root.pacman_program(), Path::new("/usr/bin/pacman"));
        assert!(root.is_real());
        assert_eq!(
            root.swcatalog_xml_dir(),
            Path::new("/usr/share/swcatalog/xml")
        );
        assert_eq!(
            root.swcatalog_icons_dir(),
            Path::new("/usr/share/swcatalog/icons")
        );
        assert_eq!(
            root.editorial_file(),
            Path::new("/usr/share/hyprnux-store/editorial/editorial.json")
        );
        assert_eq!(root.trust(), Some(HelperRoot::system()));
    }

    #[test]
    #[should_panic(expected = "tests read a SystemRoot::sandbox")]
    fn a_test_that_asks_for_the_real_system_fails() {
        SystemRoot::real();
    }

    #[test]
    fn a_sandbox_moves_every_path_under_its_base() {
        let root = SystemRoot::sandbox("/some/sandbox/").unwrap();
        assert_eq!(
            root.pacman_sync_dir(),
            Path::new("/some/sandbox/var/lib/pacman/sync")
        );
        assert!(!root.is_real());
    }

    #[test]
    fn a_sandbox_must_be_absolute_and_plain() {
        assert_eq!(
            SystemRoot::sandbox("relative/dir"),
            Err(RootError::NotAbsolute)
        );
        assert_eq!(SystemRoot::sandbox(""), Err(RootError::NotAbsolute));
        assert_eq!(
            SystemRoot::sandbox("/a/../etc"),
            Err(RootError::ParentComponent)
        );
    }
}
