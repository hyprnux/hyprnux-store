//! The store's state folder, `$XDG_STATE_HOME/hyprnux-store/`, behind a
//! seam like `Net` and `Exec`: [`StateDir::real`] panics under `cfg(test)`
//! and is the real folder in every other build, a debug one included, with
//! no flag to override; a test hands a sandbox folder. A refusing seam opens and
//! writes nothing, and never falls back to the real folder.
//!
//! The folder is made and checked by the shared `private_dir` rules (0700,
//! owned by the effective user, opened without following a link) and held
//! open: every read and write in it is relative to that descriptor. Its
//! base (`~/.local/state`) is the user's own layout: it is made 0700 when
//! missing, may be reached through a link, and must be the user's and not
//! writable by the group or others.

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::FlockOperation;

use crate::flock;
use crate::private_dir::{open_existing_user_folder, open_user_folder, UserFolderError};
use crate::seam::{app_real_decision, RealDecision};

/// The folder's name under the state base.
const FOLDER: &str = "hyprnux-store";

/// Where the store keeps its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateDir {
    /// `$XDG_STATE_HOME` (else `~/.local/state`), from [`StateDir::real`]
    /// only, in every build but a test.
    Real,
    /// A base folder standing for `$XDG_STATE_HOME`, for tests.
    #[cfg(test)]
    Sandbox(PathBuf),
    /// Nothing is opened, read or written.
    Refuse,
}

/// Why the state folder cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum StateDirError {
    /// Neither `$XDG_STATE_HOME` nor a home folder is usable.
    #[error("no state folder: XDG_STATE_HOME and HOME are not usable")]
    Unset,
    #[error(transparent)]
    Folder(#[from] UserFolderError),
    #[error("cannot lock the state folder: {0}")]
    Lock(io::Error),
}

impl StateDir {
    /// The real state folder, in every build but a test, which panics
    /// ([`app_real_decision`]).
    pub fn real() -> Self {
        match app_real_decision(cfg!(test)) {
            RealDecision::Panic => {
                panic!("StateDir::real() in a test: use StateDir::Refuse or a sandbox")
            }
            RealDecision::Refuse => Self::Refuse,
            RealDecision::Real => Self::Real,
        }
    }

    /// The folder, made if missing and checked; `None` for the refusing
    /// seam.
    pub fn open(&self) -> Result<Option<StateFolder>, StateDirError> {
        let uid = rustix::process::geteuid().as_raw();
        let base = match self {
            Self::Real => hyprnux_appearance::xdg::state_home().ok_or(StateDirError::Unset)?,
            #[cfg(test)]
            Self::Sandbox(base) => base.clone(),
            Self::Refuse => return Ok(None),
        };
        StateFolder::open(&base, uid).map(Some)
    }

    /// The folder only when it already exists, checked like [`open`]:
    /// nothing is made, so a fresh install keeps no folder. `None` for the
    /// refusing seam, an unset base and a missing folder.
    ///
    /// [`open`]: StateDir::open
    pub fn open_existing(&self) -> Result<Option<StateFolder>, StateDirError> {
        let uid = rustix::process::geteuid().as_raw();
        let base = match self {
            Self::Real => hyprnux_appearance::xdg::state_home().ok_or(StateDirError::Unset)?,
            #[cfg(test)]
            Self::Sandbox(base) => base.clone(),
            Self::Refuse => return Ok(None),
        };
        if !hyprnux_appearance::xdg::is_usable(&base) {
            return Err(StateDirError::Unset);
        }
        Ok(
            open_existing_user_folder(&base, FOLDER, uid)?.map(|(path, fd)| StateFolder {
                path,
                fd,
                uid,
            }),
        )
    }
}

/// The state folder, checked and held open.
#[derive(Debug)]
pub struct StateFolder {
    path: PathBuf,
    fd: OwnedFd,
    /// The user the folder and its files must belong to.
    uid: u32,
}

impl StateFolder {
    fn open(base: &Path, uid: u32) -> Result<Self, StateDirError> {
        if !hyprnux_appearance::xdg::is_usable(base) {
            return Err(StateDirError::Unset);
        }
        let (path, fd) = open_user_folder(base, FOLDER, uid)?;
        Ok(Self { path, fd, uid })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn fd(&self) -> &OwnedFd {
        &self.fd
    }

    pub(super) fn uid(&self) -> u32 {
        self.uid
    }

    /// The same folder checked against another owner, to test a file that
    /// is not ours.
    #[cfg(test)]
    pub(super) fn with_uid(mut self, uid: u32) -> Self {
        self.uid = uid;
        self
    }

    /// The writers' exclusive `flock` on the folder, without waiting:
    /// `None` when another check holds it.
    pub fn try_lock(&self) -> Result<Option<StateLock<'_>>, StateDirError> {
        match flock::try_lock(&self.fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(true) => Ok(Some(StateLock(&self.fd))),
            Ok(false) => Ok(None),
            Err(errno) => Err(StateDirError::Lock(errno.into())),
        }
    }
}

/// The state folder's `flock`, released when dropped.
#[derive(Debug)]
pub struct StateLock<'a>(&'a OwnedFd);

impl Drop for StateLock<'_> {
    fn drop(&mut self) {
        flock::unlock(self.0);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;
    use crate::private_dir::PrivateDirError;
    use crate::test_support::Scratch;
    use hyprnux_policy::Untrusted;

    #[test]
    #[should_panic(expected = "StateDir::real() in a test")]
    fn asking_for_the_real_folder_in_a_test_panics() {
        let _ = StateDir::real();
    }

    #[test]
    fn the_refusing_seam_opens_nothing() {
        assert!(StateDir::Refuse.open().unwrap().is_none());
    }

    #[test]
    fn open_existing_makes_nothing_and_refuses_a_link() {
        assert!(StateDir::Refuse.open_existing().unwrap().is_none());
        let scratch = Scratch::new("state-existing");
        let base = scratch.path().join("state");
        let dir = StateDir::Sandbox(base.clone());
        // No base: nothing is made.
        assert!(dir.open_existing().unwrap().is_none());
        assert!(!base.exists());
        // A base without the folder: still none, base left empty.
        fs::create_dir(&base).unwrap();
        assert!(dir.open_existing().unwrap().is_none());
        assert_eq!(fs::read_dir(&base).unwrap().count(), 0);
        // The folder, once made.
        dir.open().unwrap().unwrap();
        let folder = dir.open_existing().unwrap().unwrap();
        assert_eq!(folder.path(), base.join(FOLDER));
        // A link at the folder's name is refused, its target untouched.
        fs::remove_dir(base.join(FOLDER)).unwrap();
        let elsewhere = scratch.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&elsewhere, base.join(FOLDER)).unwrap();
        let err = dir.open_existing().unwrap_err();
        assert!(
            matches!(
                err,
                StateDirError::Folder(UserFolderError::Private(PrivateDirError::NotPrivate { .. }))
            ),
            "{err}"
        );
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn the_folder_is_made_private_and_a_missing_base_is_made() {
        let scratch = Scratch::new("state-made");
        let base = scratch.path().join("deep/state");
        let folder = StateDir::Sandbox(base.clone()).open().unwrap().unwrap();
        assert_eq!(folder.path(), base.join(FOLDER));
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&base.join(FOLDER)), 0o700);
        assert_eq!(mode(&base), 0o700);
    }

    #[test]
    fn a_link_or_an_open_folder_is_refused() {
        let scratch = Scratch::new("state-refused");
        let base = scratch.path().join("state");
        fs::create_dir(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        // A link planted at the folder's name, to a private folder.
        let elsewhere = scratch.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&elsewhere, base.join(FOLDER)).unwrap();
        let err = StateDir::Sandbox(base.clone()).open().unwrap_err();
        assert!(
            matches!(
                err,
                StateDirError::Folder(UserFolderError::Private(PrivateDirError::NotPrivate { .. }))
            ),
            "{err}"
        );
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        // The folder itself, open to its group.
        fs::remove_file(base.join(FOLDER)).unwrap();
        fs::create_dir(base.join(FOLDER)).unwrap();
        fs::set_permissions(base.join(FOLDER), fs::Permissions::from_mode(0o770)).unwrap();
        let err = StateDir::Sandbox(base.clone()).open().unwrap_err();
        assert!(
            matches!(
                err,
                StateDirError::Folder(UserFolderError::Private(PrivateDirError::NotPrivate { .. }))
            ),
            "{err}"
        );
        // A base others may write to.
        fs::set_permissions(base.join(FOLDER), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o775)).unwrap();
        let err = StateDir::Sandbox(base.clone()).open().unwrap_err();
        assert!(
            matches!(
                err,
                StateDirError::Folder(UserFolderError::UntrustedBase {
                    why: Untrusted::Writable,
                    ..
                })
            ),
            "{err}"
        );
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(StateDir::Sandbox(base).open().unwrap().is_some());
    }

    #[test]
    fn a_second_holder_of_the_lock_is_told_it_is_busy() {
        let scratch = Scratch::new("state-lock");
        let dir = StateDir::Sandbox(scratch.path().join("state"));
        let first = dir.open().unwrap().unwrap();
        let second = dir.open().unwrap().unwrap();
        let held = first.try_lock().unwrap().expect("the first lock is free");
        assert!(second.try_lock().unwrap().is_none());
        // Let go by name (`StateLock::drop`): a copy of the descriptor that a
        // child forked meanwhile keeps until its exec holds nothing.
        drop(held);
        assert!(second.try_lock().unwrap().is_some());
    }
}
