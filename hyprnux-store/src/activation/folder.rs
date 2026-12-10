//! The service's folder, `$HOME/.local/state/org.hyprnux.store/activation/`,
//! behind a seam like `StateDir`: [`ActivationDir::real`] panics under
//! `cfg(test)` and is the real folder in every other build; a test hands a
//! sandbox. A refusing seam opens and writes nothing, and never falls back
//! to the real folder.
//!
//! `$HOME`, not `$XDG_STATE_HOME`: the Settings side resolves the folder it
//! grants from the home folder, so the service has to agree with it
//! whatever the environment says.
//!
//! The folder and its parent are made 0700 when missing and checked by the
//! shared `private_dir` rules (owned by the effective user, no link, closed to
//! the group and others), then held open: every read, write and removal is
//! relative to that descriptor. A file is read the way the system's entries
//! are: opened without following a link, a regular file, the user's, not
//! writable by the group or others, and bounded. Whoever else writes there
//! (the page's provider) is the same user and writes a request or a
//! cancellation; what it writes is never trusted.

use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use hyprnux_policy::{owned_and_not_writable, Untrusted};
use rustix::fs::{AtFlags, FileType, FlockOperation, Mode, OFlags};
use rustix::io::Errno;

use crate::flock;
use crate::private_dir::{
    ensure_private_dir, open_user_folder, PrivateDirError, TempFile, UserFolderError,
};
use crate::seam::{app_real_decision, RealDecision};

/// The Store's folder under `~/.local/state`.
pub const PARENT: &str = "org.hyprnux.store";
/// The service's folder in it.
pub const FOLDER: &str = "activation";

/// A page's request: its existence is the request.
pub const REQUEST: &str = "request.json";
/// A page's cancellation of the run that is going on.
pub const CANCEL: &str = "cancel.json";
/// What the service says.
pub const STATE: &str = "state.json";
/// The service's mark of a clean install: an empty file, made just before
/// `done`, that the page's provider removes when it asks Settings to read the
/// pages again (the install may have added one).
pub const RELOAD: &str = "reload.pending";

/// The biggest request or cancellation.
pub const REQUEST_BYTES_MAX: u64 = 512;

/// How a file is opened: never through a link, never waiting on a pipe or a
/// device, never inherited by a child.
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// Where the service keeps its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivationDir {
    /// `$HOME/.local/state`, from [`ActivationDir::real`] only, in every
    /// build but a test.
    Real,
    /// A folder standing for `~/.local/state`, for tests.
    #[cfg(test)]
    Sandbox(PathBuf),
    /// Nothing is opened, read or written.
    Refuse,
}

/// Why the folder or a file in it cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum FolderError {
    #[error("no activation folder: HOME is not usable")]
    NoHome,
    #[error(transparent)]
    Base(#[from] UserFolderError),
    #[error(transparent)]
    Private(#[from] PrivateDirError),
    #[error("cannot lock the activation folder: {0}")]
    Lock(io::Error),
    /// A name that stays: nothing else can be done with it, and a service
    /// that cannot clear a request would meet it again.
    #[error("cannot remove {name} from the activation folder (error {errno})")]
    Remove { name: String, errno: i32 },
}

/// Why a file in the folder is not read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("a symbolic link")]
    Link,
    #[error("not a regular file")]
    NotRegular,
    /// Not the user's, or writable by the group or others.
    #[error("{0}")]
    Untrusted(Untrusted),
    #[error("too large")]
    TooLarge,
    /// An error number.
    #[error("cannot be read (error {0})")]
    Unreadable(i32),
}

/// What a read of a name found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    Absent,
    Refused(Refusal),
    Bytes(Vec<u8>),
}

impl ActivationDir {
    /// The real folder, in every build but a test, which panics
    /// ([`app_real_decision`]).
    pub fn real() -> Self {
        match app_real_decision(cfg!(test)) {
            RealDecision::Panic => {
                panic!("ActivationDir::real() in a test: use ActivationDir::Refuse or a sandbox")
            }
            RealDecision::Refuse => Self::Refuse,
            RealDecision::Real => Self::Real,
        }
    }

    /// The folder, made if missing and checked; `None` for the refusing
    /// seam.
    pub fn open(&self) -> Result<Option<Folder>, FolderError> {
        let uid = rustix::process::geteuid().as_raw();
        let base = match self {
            Self::Real => hyprnux_appearance::xdg::home_dir()
                .ok_or(FolderError::NoHome)?
                .join(".local/state"),
            #[cfg(test)]
            Self::Sandbox(base) => base.clone(),
            Self::Refuse => return Ok(None),
        };
        let (parent_path, parent) = open_user_folder(&base, PARENT, uid)?;
        let path = parent_path.join(FOLDER);
        let fd = ensure_private_dir(&parent, FOLDER, uid, &path)?;
        Ok(Some(Folder { path, fd, uid }))
    }
}

/// The service's folder, checked and held open.
#[derive(Debug)]
pub struct Folder {
    path: PathBuf,
    fd: OwnedFd,
    /// The user the folder and its files must belong to.
    uid: u32,
}

static TAKEN: AtomicU64 = AtomicU64::new(0);

impl Folder {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The same folder checked against another owner, to test a file that
    /// is not the user's.
    #[cfg(test)]
    pub fn with_uid(mut self, uid: u32) -> Self {
        self.uid = uid;
        self
    }

    /// The exclusive `flock` on the folder, without waiting: `None` when
    /// another service holds it.
    pub fn try_lock(&self) -> Result<Option<Lock<'_>>, FolderError> {
        match flock::try_lock(&self.fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(true) => Ok(Some(Lock(&self.fd))),
            Ok(false) => Ok(None),
            Err(errno) => Err(FolderError::Lock(errno.into())),
        }
    }

    /// Whether `name` is there, a link counting as there (it is not
    /// followed).
    pub fn exists(&self, name: &str) -> bool {
        rustix::fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW).is_ok()
    }

    /// `name` read, at most `max` bytes, and left where it is.
    pub fn read(&self, name: &str, max: u64) -> Taken {
        read_in(&self.fd, name, self.uid, max)
    }

    /// `name` read and gone, at most `max` bytes: the file is renamed to a
    /// name of ours first, so a new one written under `name` meanwhile is
    /// neither read nor removed, and removed whatever it turns out to be (a
    /// link, a folder, a file that is too big or not the user's). `Err` only
    /// when it cannot be removed.
    pub fn take(&self, name: &str, max: u64) -> Result<Taken, FolderError> {
        let mine = format!(
            ".{name}.taken-{}-{}",
            std::process::id(),
            TAKEN.fetch_add(1, Ordering::Relaxed)
        );
        match rustix::fs::renameat(&self.fd, name, &self.fd, &mine) {
            Ok(()) => {}
            Err(Errno::NOENT) => return Ok(Taken::Absent),
            // It stays where it is, and the caller would meet it again.
            Err(errno) => {
                return Err(FolderError::Remove {
                    name: name.to_string(),
                    errno: errno.raw_os_error(),
                })
            }
        }
        let taken = read_in(&self.fd, &mine, self.uid, max);
        self.remove_any(&mine)?;
        Ok(taken)
    }

    /// `name` removed: a file, a link, or an empty folder. Missing is fine.
    pub fn remove(&self, name: &str) -> Result<(), FolderError> {
        self.remove_any(name)
    }

    fn remove_any(&self, name: &str) -> Result<(), FolderError> {
        let stuck = |errno: Errno| FolderError::Remove {
            name: name.to_string(),
            errno: errno.raw_os_error(),
        };
        match rustix::fs::unlinkat(&self.fd, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            // Whatever is there is not a file: an empty folder goes too.
            Err(Errno::ISDIR | Errno::PERM) => {
                match rustix::fs::unlinkat(&self.fd, name, AtFlags::REMOVEDIR) {
                    Ok(()) | Err(Errno::NOENT) => Ok(()),
                    Err(errno) => Err(stuck(errno)),
                }
            }
            Err(errno) => Err(stuck(errno)),
        }
    }

    /// `name` made, or replaced, with `bytes`: written in full beside it
    /// with mode 0600, flushed to disk, renamed into place, and the folder
    /// flushed. A reader sees the old file or the new one, never a part.
    pub fn write(&self, name: &str, bytes: &[u8]) -> Result<(), FolderError> {
        TempFile::create(&self.fd, name, &self.path, |file, path| {
            file.write_all(bytes)
                .map_err(|why| PrivateDirError::io("write", path, why))
        })?
        .rename_in()?;
        // The rename made durable: a failure leaves the file in place.
        let _ = rustix::fs::fsync(&self.fd);
        Ok(())
    }
}

/// The folder's `flock`, released when dropped.
#[derive(Debug)]
pub struct Lock<'a>(&'a OwnedFd);

impl Drop for Lock<'_> {
    fn drop(&mut self) {
        flock::unlock(self.0);
    }
}

/// `name` of `dir`, opened and checked, then read up to `max` bytes.
fn read_in(dir: &OwnedFd, name: &str, uid: u32, max: u64) -> Taken {
    let fd = match rustix::fs::openat(dir, name, FILE_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Taken::Absent,
        Err(Errno::LOOP) => return Taken::Refused(Refusal::Link),
        Err(errno) => return Taken::Refused(Refusal::Unreadable(errno.raw_os_error())),
    };
    let stat = match rustix::fs::fstat(&fd) {
        Ok(stat) => stat,
        Err(errno) => return Taken::Refused(Refusal::Unreadable(errno.raw_os_error())),
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Taken::Refused(Refusal::NotRegular);
    }
    if let Err(why) = owned_and_not_writable(&stat, uid) {
        return Taken::Refused(Refusal::Untrusted(why));
    }
    if u64::try_from(stat.st_size).unwrap_or(u64::MAX) > max {
        return Taken::Refused(Refusal::TooLarge);
    }
    // The file may grow after the check: the cap holds anyway.
    let mut bytes = Vec::new();
    let read = std::fs::File::from(fd)
        .take(max + 1)
        .read_to_end(&mut bytes);
    match read {
        Ok(_) if bytes.len() as u64 > max => Taken::Refused(Refusal::TooLarge),
        Ok(_) => Taken::Bytes(bytes),
        Err(why) => Taken::Refused(Refusal::Unreadable(why.raw_os_error().unwrap_or(0))),
    }
}

#[cfg(test)]
mod tests;
