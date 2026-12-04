//! The store's cache folder, `$XDG_CACHE_HOME/hyprnux-store/`, behind a
//! seam like `StateDir`: [`CacheDir::real`] panics under `cfg(test)` and is
//! the real folder in every other build, a debug one included, with no
//! flag to override; a test hands a sandbox folder. A refusing seam opens and writes nothing,
//! and never falls back to the real folder.
//!
//! The folder is made and checked by the shared `private_dir` rules
//! (`open_user_folder`: 0700, owned by the effective user, opened without
//! following a link) and held open: every read and write in it is relative
//! to that descriptor. `$XDG_CACHE_HOME` counts only when absolute, else
//! `~/.cache`.

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use crate::private_dir::{open_user_folder, UserFolderError};
use crate::seam::{app_real_decision, RealDecision};

/// The folder's name under the cache base.
const FOLDER: &str = "hyprnux-store";

/// Where the store keeps what it can fetch again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheDir {
    /// `$XDG_CACHE_HOME` (else `~/.cache`), from [`CacheDir::real`] only,
    /// in every build but a test.
    Real,
    /// A base folder standing for `$XDG_CACHE_HOME`, for tests.
    #[cfg(test)]
    Sandbox(PathBuf),
    /// Nothing is opened, read or written.
    Refuse,
}

/// Why the cache folder cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum CacheDirError {
    /// Neither `$XDG_CACHE_HOME` nor a home folder is usable.
    #[error("no cache folder: XDG_CACHE_HOME and HOME are not usable")]
    Unset,
    #[error(transparent)]
    Folder(#[from] UserFolderError),
}

impl CacheDir {
    /// The real cache folder, in every build but a test, which panics
    /// ([`app_real_decision`]).
    pub fn real() -> Self {
        match app_real_decision(cfg!(test)) {
            RealDecision::Panic => {
                panic!("CacheDir::real() in a test: use CacheDir::Refuse or a sandbox")
            }
            RealDecision::Refuse => Self::Refuse,
            RealDecision::Real => Self::Real,
        }
    }

    /// The folder, made if missing and checked; `None` for the refusing
    /// seam.
    pub fn open(&self) -> Result<Option<CacheFolder>, CacheDirError> {
        let uid = rustix::process::geteuid().as_raw();
        let base = match self {
            Self::Real => cache_home().ok_or(CacheDirError::Unset)?,
            #[cfg(test)]
            Self::Sandbox(base) => base.clone(),
            Self::Refuse => return Ok(None),
        };
        CacheFolder::open(&base, uid).map(Some)
    }

    /// Where the folder is, with nothing opened, made or checked: what a
    /// watch follows (every read still goes through [`open`](Self::open)).
    /// `None` for the refusing seam, or when no base is usable.
    pub fn path(&self) -> Option<PathBuf> {
        let base = match self {
            Self::Real => cache_home()?,
            #[cfg(test)]
            Self::Sandbox(base) => base.clone(),
            Self::Refuse => return None,
        };
        hyprnux_appearance::xdg::is_usable(&base).then(|| base.join(FOLDER))
    }
}

/// `$XDG_CACHE_HOME` when absolute, else `~/.cache`.
fn cache_home() -> Option<PathBuf> {
    let value = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    hyprnux_appearance::xdg::base_dir(
        value.as_deref(),
        hyprnux_appearance::xdg::home_dir().as_deref(),
        ".cache",
    )
}

/// The cache folder, checked and held open.
#[derive(Debug)]
pub struct CacheFolder {
    path: PathBuf,
    fd: OwnedFd,
    /// The user the folder and its files must belong to.
    uid: u32,
}

impl CacheFolder {
    fn open(base: &Path, uid: u32) -> Result<Self, CacheDirError> {
        if !hyprnux_appearance::xdg::is_usable(base) {
            return Err(CacheDirError::Unset);
        }
        let (path, fd) = open_user_folder(base, FOLDER, uid)?;
        Ok(Self { path, fd, uid })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn fd(&self) -> &OwnedFd {
        &self.fd
    }

    pub fn uid(&self) -> u32 {
        self.uid
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;
    use crate::private_dir::PrivateDirError;
    use crate::test_support::Scratch;

    #[test]
    #[should_panic(expected = "CacheDir::real() in a test")]
    fn asking_for_the_real_folder_in_a_test_panics() {
        let _ = CacheDir::real();
    }

    #[test]
    fn the_refusing_seam_opens_nothing() {
        assert!(CacheDir::Refuse.open().unwrap().is_none());
    }

    #[test]
    fn the_folder_is_made_private_and_a_missing_base_is_made() {
        let scratch = Scratch::new("cache-made");
        let base = scratch.path().join("deep/cache");
        let folder = CacheDir::Sandbox(base.clone()).open().unwrap().unwrap();
        assert_eq!(folder.path(), base.join(FOLDER));
        assert_eq!(folder.uid(), rustix::process::geteuid().as_raw());
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&base.join(FOLDER)), 0o700);
        assert_eq!(mode(&base), 0o700);
        // The descriptor held is the folder's.
        let held = rustix::fs::fstat(folder.fd()).unwrap();
        let named = fs::metadata(folder.path()).unwrap();
        assert_eq!(held.st_ino, std::os::unix::fs::MetadataExt::ino(&named));
        // Opened again as it is.
        assert!(CacheDir::Sandbox(base).open().unwrap().is_some());
    }

    #[test]
    fn a_link_or_a_relative_base_is_refused() {
        let scratch = Scratch::new("cache-refused");
        let base = scratch.path().join("cache");
        fs::create_dir(&base).unwrap();
        let elsewhere = scratch.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&elsewhere, base.join(FOLDER)).unwrap();
        let err = CacheDir::Sandbox(base).open().unwrap_err();
        assert!(
            matches!(
                err,
                CacheDirError::Folder(UserFolderError::Private(PrivateDirError::NotPrivate { .. }))
            ),
            "{err}"
        );
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        let relative = CacheDir::Sandbox(PathBuf::from("cache")).open();
        assert!(matches!(relative, Err(CacheDirError::Unset)));
    }
}
