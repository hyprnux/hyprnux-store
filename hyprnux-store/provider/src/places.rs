//! Where the provider looks, behind a seam, and how far it trusts what it
//! finds there.
//!
//! Two places, and no other:
//!
//! - the system's entries, `/usr/share/hyprnux/store/activation.d`, opened
//!   one level at a time from `/` without following a link. `/usr` is bound
//!   read-only into the sandbox, so no grant is needed. Each level and the
//!   file must be writable by nobody but their owner, and must not be the
//!   person's: root's files show as the overflow user (65534) in the
//!   sandbox, so the rule is "not the current user", never "root". The
//!   sandbox's own `/` is a mount of the person's: it is exempt from the
//!   owner rule alone. This is defense in depth. The service, outside the
//!   sandbox, checks again that the owner is root and is the barrier that
//!   counts;
//! - the activation folder, found through `/proc/self/mountinfo`
//!   ([`crate::mountinfo`]) and opened the same way.
//!
//! [`Places::real`] is the real system; a test hands a [`Places::sandbox`].
//! A seam that cannot be applied (a base or a `mountinfo` that is not an
//! absolute path) opens nothing and never falls back to the real places.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags};

use crate::folder::Folder;
use crate::mountinfo::{self, Found};
use crate::refusal::Refusal;

/// The entries' folder below `/`.
pub const ENTRIES: [&str; 5] = ["usr", "share", "hyprnux", "store", "activation.d"];

/// The mounts of the sandbox, as the kernel lists them.
pub const MOUNTINFO: &str = "/proc/self/mountinfo";

/// The folder `watch` names, as Settings reads it: written `~/…`, so it
/// needs no home and is valid before the folder exists. The page's
/// `access.write` is this same text.
pub const WATCH: &str = "~/.local/state/org.hyprnux.store/activation";

/// How a folder is opened: never through a link.
pub const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// How a file is opened: never through a link, never waiting on a pipe or
/// a device, never inherited by a child.
pub const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// Whose the system's folders and files must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// Anyone but this user (the sandbox shows root as 65534).
    NotUser(u32),
    /// This user alone: a test, whose files are its own.
    #[cfg(test)]
    Is(u32),
}

impl Owner {
    /// Whether a folder or file owned by `owner` is accepted; `base` is the
    /// sandbox's own root, exempt from [`Owner::NotUser`].
    pub fn accepts(self, owner: u32, base: bool) -> bool {
        match self {
            Self::NotUser(user) => base || owner != user,
            #[cfg(test)]
            Self::Is(wanted) => owner == wanted,
        }
    }
}

/// Where the provider looks.
#[derive(Debug, Clone)]
pub struct Places {
    /// Stands for `/`.
    base: PathBuf,
    mountinfo: PathBuf,
    owner: Owner,
    /// The current user: the activation folder is theirs.
    uid: u32,
    /// A seam that could not be applied: nothing is opened.
    refused: bool,
}

impl Places {
    /// The real system. Never in a test, which panics: a test hands a
    /// [`Places::sandbox`].
    pub fn real() -> Self {
        if cfg!(test) {
            panic!("Places::real() in a test: use Places::sandbox");
        }
        let uid = rustix::process::geteuid().as_raw();
        Self {
            base: PathBuf::from("/"),
            mountinfo: PathBuf::from(MOUNTINFO),
            owner: Owner::NotUser(uid),
            uid,
            refused: false,
        }
    }

    /// A test's places: `base` stands for `/` (the entries are in
    /// `base/usr/share/…`), `mountinfo` is a file in the kernel's format.
    /// The files are the test's own, so they are accepted when the test
    /// owns them; [`Places::owned_by`] changes whose they must be.
    #[cfg(test)]
    pub fn sandbox(base: &Path, mountinfo: &Path) -> Self {
        let uid = rustix::process::geteuid().as_raw();
        Self {
            base: base.to_path_buf(),
            mountinfo: mountinfo.to_path_buf(),
            owner: Owner::Is(uid),
            uid,
            // A relative path would be read against whatever the test's
            // directory is: not a place to look.
            refused: !base.is_absolute() || !mountinfo.is_absolute(),
        }
    }

    #[cfg(test)]
    pub fn owned_by(mut self, owner: Owner) -> Self {
        self.owner = owner;
        self
    }

    #[cfg(test)]
    pub fn folder_user(mut self, uid: u32) -> Self {
        self.uid = uid;
        self
    }

    /// The entries' folder, every level checked.
    pub fn entries_dir(&self) -> Result<OwnedFd, Refusal> {
        if self.refused {
            return Err(Refusal::Seam);
        }
        let mut dir =
            rustix::fs::open(&self.base, DIR_FLAGS, Mode::empty()).map_err(Refusal::of_open)?;
        self.check_level(&dir, true)?;
        for name in ENTRIES {
            dir = rustix::fs::openat(&dir, name, DIR_FLAGS, Mode::empty())
                .map_err(Refusal::of_open)?;
            self.check_level(&dir, false)?;
        }
        Ok(dir)
    }

    /// The activation folder: `None` when no mount of the sandbox is it
    /// (the service has not made it yet).
    pub fn folder(&self) -> Result<Option<Folder>, Refusal> {
        if self.refused {
            return Err(Refusal::Seam);
        }
        match mountinfo::find(&read_bounded(&self.mountinfo)?) {
            Found::None => Ok(None),
            Found::Many => Err(Refusal::Ambiguous),
            Found::One(path) => Folder::open(&path, self.uid).map(Some),
        }
    }

    pub fn owner(&self) -> Owner {
        self.owner
    }

    fn check_level(&self, dir: &OwnedFd, base: bool) -> Result<(), Refusal> {
        let stat = rustix::fs::fstat(dir).map_err(Refusal::io)?;
        if stat.st_mode & 0o022 != 0 {
            return Err(Refusal::Writable);
        }
        if !self.owner.accepts(stat.st_uid, base) {
            return Err(Refusal::Owner);
        }
        Ok(())
    }
}

/// `path` read, at most [`mountinfo::MAX_BYTES`].
fn read_bounded(path: &Path) -> Result<Vec<u8>, Refusal> {
    let file = File::open(path).map_err(|why| Refusal::of_std(&why))?;
    let mut bytes = Vec::new();
    file.take(mountinfo::MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| Refusal::of_std(&why))?;
    if bytes.len() as u64 > mountinfo::MAX_BYTES {
        return Err(Refusal::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests;
