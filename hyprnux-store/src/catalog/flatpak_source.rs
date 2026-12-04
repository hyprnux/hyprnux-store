//! The AppStream data of the person's Flatpak remotes, read from their own
//! installation (`<user_dir>/appstream/<remote>/x86_64/active/`), never
//! downloaded here: Flatpak refreshes it (`UpdateAppstream`), the store only
//! reads it.
//!
//! - **Opened by descriptor, no link followed.** The installation's folder
//!   (`$XDG_DATA_HOME/flatpak`, as [`FlatpakUserDir`] gives it, itself not a
//!   link), then `appstream`, the remote's name (a validated [`RemoteName`]:
//!   one plain component), `x86_64`, each one `openat` of the last with
//!   `O_DIRECTORY | O_NOFOLLOW`. The one link followed is `active`, by hand:
//!   one `readlinkat`, whose target must be one hexadecimal commit (64
//!   digits, no `/`, no `..`), then that folder opened the same way relative
//!   to its parent. Nothing the link says is ever joined into a path.
//! - **The person's, closed to others.** Every folder and the file must
//!   belong to the effective user (`owner`) with no group or other write
//!   bit: a folder or a file another account could have changed is not read.
//! - **Bounded.** The file is read by [`swcatalog::read_named`], bounded as
//!   the system's catalogs are (a regular file of at most
//!   [`MAX_COLLECTION_BYTES`](super::swcatalog::MAX_COLLECTION_BYTES) as
//!   stored, the decompressed size capped by the parser), and what it keeps
//!   comes out of the one [`RetainedBudget`] the catalog's
//!   sources share.
//! - **Only what is kept is counted.** The budget is given the language of
//!   the read ([`RetainedBudget::keep_language`]), so the parser drops the
//!   translations the store would not show before it counts, and the
//!   budget is taken from what stays in memory.
//! - **Flathub first.** The remotes share one budget and a read that runs
//!   out leaves the rest of the remotes empty, so Flathub is read before
//!   any other remote, whatever order Flatpak lists them in: a remote the
//!   person added by hand cannot use up the budget Flathub is then read
//!   with (the others keep the order they were given).
//! - **One bad remote costs only itself.** It is listed in
//!   [`FlatpakCatalog::unread`] with why; a remote with no data (Flatpak has
//!   not fetched it yet) is [`FlatpakSourceError::Missing`], not a failure of
//!   the others.
//!
//! The icons of each remote's read are looked up in that read's
//! `active/icons/` only ([`IconTree::Flatpak`], numbered per remote and per
//! read), never in another remote's or an older read's: [`icons`] hands the
//! resolver the folder, already opened and checked, and the resolver opens
//! everything under it beneath that descriptor
//! (`crate::icons::CatalogIcons`). A local icon the data names is kept only
//! under that same folder (`Origin`'s rule); `/home/x/secret.png` is dropped.
//!
//! [`icons`]: FlatpakAppStream::icons

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use hyprnux_flathub_file::FLATHUB_REMOTE_NAME;
use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;

use super::appstream::{Collection, IconDir, IconTree, Origin};
use super::budget::RetainedBudget;
use super::swcatalog::{self, ReadError};
use super::Lang;
use crate::backend::flatpak::FlatpakUserDir;
use crate::ident::RemoteName;

/// The folder of the machine's architecture: Hyprnux is x86_64 only.
const ARCH: &str = "x86_64";
/// The installation's folder of every remote's AppStream data.
const APPSTREAM: &str = "appstream";
/// The link Flatpak moves to the commit it has deployed.
const ACTIVE: &str = "active";
/// The one file of a deployed commit the store reads.
const FILE: &str = "appstream.xml.gz";
/// The commit's icon folder (`64x64/`, `128x128/`).
const ICONS: &str = "icons";
/// The digits of a commit's checksum, the one name `active` may point to.
const COMMIT_DIGITS: usize = 64;

/// The AppStream data of the person's remotes.
#[derive(Debug)]
pub struct FlatpakAppStream {
    user_dir: FlatpakUserDir,
    /// The remotes read, in order: the person's, enabled and checked.
    /// Replaced as a whole by [`FlatpakAppStream::set_remotes`].
    remotes: Mutex<Vec<RemoteName>>,
    /// Whom every folder and file read must belong to.
    owner: u32,
    /// Bumped by each remote read: the number of its icon tree.
    reads: AtomicU64,
    /// The last read's icon folders (`active/icons/`), by read number.
    last: Mutex<Vec<(u64, Arc<OwnedFd>)>>,
}

/// What a read gave: each remote's collection, and the remotes not read.
#[derive(Debug, Default)]
pub struct FlatpakCatalog {
    pub per_remote: Vec<(RemoteName, Collection)>,
    pub unread: Vec<(RemoteName, FlatpakSourceError)>,
}

/// Why a remote's AppStream data was not read.
#[derive(Debug, Clone, thiserror::Error)]
pub enum FlatpakSourceError {
    #[error("the remote has no AppStream data")]
    Missing,
    #[error("a symbolic link")]
    Link,
    #[error("not the person's, or open to others")]
    NotOwned,
    #[error("`active` is not one hexadecimal commit")]
    BadActive,
    #[error("{0}")]
    Read(#[from] ReadError),
}

impl FlatpakAppStream {
    /// The data of `remotes` in `user_dir`, which every folder and file
    /// must belong to `owner` (the effective user) to be read. A test build
    /// refuses a folder outside the test scratch root: no test reads the
    /// real Flatpak folder.
    pub fn new(user_dir: FlatpakUserDir, remotes: Vec<RemoteName>, owner: u32) -> Self {
        #[cfg(test)]
        {
            let scratch = crate::test_support::scratch_root();
            assert!(
                user_dir.path().starts_with(&scratch),
                "a test asked for the real Flatpak folder {}; tests read a sandbox under {}",
                user_dir.path().display(),
                scratch.display()
            );
        }
        Self {
            user_dir,
            remotes: Mutex::new(remotes),
            owner,
            reads: AtomicU64::new(0),
            last: Mutex::new(Vec::new()),
        }
    }

    /// Reads `remotes` from now on, Flathub's first and then the others in
    /// the order given ([`flathub_first`]): the person added or removed
    /// one. One source is shared by the catalog and the icon
    /// resolver, so the remotes change here and nowhere else; the next read
    /// numbers its trees anew, and the icons of the last one stay until it.
    pub fn set_remotes(&self, remotes: Vec<RemoteName>) {
        *self.remotes.lock().unwrap_or_else(PoisonError::into_inner) = remotes;
    }

    /// Reads each remote's `appstream.xml.gz`, in `lang`, within `budget`,
    /// Flathub's first ([`flathub_first`]). The budget counts only the text
    /// kept in `lang` (it is told so here). A remote whose data is missing
    /// or refused is in [`FlatpakCatalog::unread`]; one read after the
    /// budget is spent is read empty and truncated (`Truncation::Budget`).
    /// The icon folders of the previous read are no longer looked up.
    pub fn read(&self, budget: &mut RetainedBudget, lang: &Lang) -> FlatpakCatalog {
        budget.keep_language(lang);
        let mut catalog = FlatpakCatalog::default();
        let mut icons = Vec::new();
        for remote in &flathub_first(self.remotes()) {
            let number = self.reads.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            match self.read_remote(remote, number, budget) {
                Ok((collection, folder)) => {
                    // The parser kept `lang` only: nothing is left to drop.
                    icons.extend(folder.map(|folder| (number, folder)));
                    catalog.per_remote.push((remote.clone(), collection));
                }
                Err(why) => catalog.unread.push((remote.clone(), why)),
            }
        }
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = icons;
        catalog
    }

    /// The folders to follow (inotify): `<user_dir>/appstream/<remote>/x86_64`.
    pub fn watch_dirs(&self) -> Vec<PathBuf> {
        self.remotes()
            .iter()
            .map(|remote| self.arch_path(remote))
            .collect()
    }

    /// The icon folder of the read numbered `read` and its owner, while it
    /// is one of the last read's.
    pub fn icons(&self, read: u64) -> Option<(Arc<OwnedFd>, u32)> {
        let last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, folder) = last.iter().find(|(number, _)| *number == read)?;
        Some((Arc::clone(folder), self.owner))
    }

    fn remotes(&self) -> Vec<RemoteName> {
        self.remotes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// `<user_dir>/appstream/<remote>/x86_64`, by name only.
    fn arch_path(&self, remote: &RemoteName) -> PathBuf {
        self.user_dir
            .path()
            .join(APPSTREAM)
            .join(remote.as_str())
            .join(ARCH)
    }

    /// One remote: its collection and, when it has one that is the
    /// person's, its icon folder, both of the same commit folder, held open.
    fn read_remote(
        &self,
        remote: &RemoteName,
        number: u64,
        budget: &mut RetainedBudget,
    ) -> Result<(Collection, Option<Arc<OwnedFd>>), FlatpakSourceError> {
        let active = self.open_active(remote)?;
        let origin = self.origin(remote, number);
        let collection = swcatalog::read_named(&active, FILE, &origin, self.owner, budget)
            .map_err(file_error)?;
        // No icon folder is no icon, never a failure of the remote.
        let icons = open_folder(&active, ICONS, self.owner).ok().map(Arc::new);
        Ok((collection, icons))
    }

    /// The folder `remote`'s `active` points to, opened and checked.
    fn open_active(&self, remote: &RemoteName) -> Result<OwnedFd, FlatpakSourceError> {
        let mut folder = open_user_dir(self.user_dir.path(), self.owner)?;
        for name in [APPSTREAM, remote.as_str(), ARCH] {
            folder = open_folder(&folder, name, self.owner)?;
        }
        let target = rustix::fs::readlinkat(&folder, ACTIVE, Vec::new()).map_err(|errno| {
            match errno {
                Errno::NOENT => FlatpakSourceError::Missing,
                // `active` is a folder or a file, not the link Flatpak makes.
                Errno::INVAL => FlatpakSourceError::BadActive,
                other => FlatpakSourceError::Read(other.into()),
            }
        })?;
        let commit = target
            .to_str()
            .ok()
            .filter(|name| is_commit(name))
            .ok_or(FlatpakSourceError::BadActive)?;
        open_folder(&folder, commit, self.owner)
    }

    /// What the caller knows of the remote's collection, never read from
    /// it: its icons are in this read's tree, and a local icon is kept only
    /// under the remote's `active/icons/`. Flathub's alone has its
    /// `<provides><id>` read, for the link.
    fn origin(&self, remote: &RemoteName, number: u64) -> Origin {
        let icons = self.arch_path(remote).join(ACTIVE).join(ICONS);
        let dir = icons.to_str().and_then(|text| IconDir::new(text).ok());
        let origin = Origin::new(dir).in_tree(IconTree::Flatpak(number));
        if remote.as_str() == FLATHUB_REMOTE_NAME {
            origin.with_provides()
        } else {
            origin
        }
    }
}

/// `remotes` with Flathub, when it is there, in front: the order of the
/// others is kept.
fn flathub_first(mut remotes: Vec<RemoteName>) -> Vec<RemoteName> {
    // Stable: `false` sorts before `true`.
    remotes.sort_by_key(|remote| remote.as_str() != FLATHUB_REMOTE_NAME);
    remotes
}

/// Whether `name` is a commit's checksum: the one form `active` may point
/// to, with no `/` or `.` to be a path.
fn is_commit(name: &str) -> bool {
    name.len() == COMMIT_DIGITS && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The flags of every folder: never a link, never kept by a child.
fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// The installation's folder, opened without following a link as its last
/// component and checked. The path above it is the person's own layout (a
/// moved home or data folder may be reached through a link).
fn open_user_dir(path: &Path, owner: u32) -> Result<OwnedFd, FlatpakSourceError> {
    let fd = rustix::fs::open(path, dir_flags(), Mode::empty())
        .map_err(|errno| step_error(errno, || rustix::fs::lstat(path)))?;
    checked(fd, owner)
}

/// Folder `name` of `parent`, opened without following a link and checked.
fn open_folder(parent: &OwnedFd, name: &str, owner: u32) -> Result<OwnedFd, FlatpakSourceError> {
    let fd = rustix::fs::openat(parent, name, dir_flags(), Mode::empty()).map_err(|errno| {
        step_error(errno, || {
            rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
        })
    })?;
    checked(fd, owner)
}

/// `fd`, a folder, when it is `owner`'s and no group or other can write it.
fn checked(fd: OwnedFd, owner: u32) -> Result<OwnedFd, FlatpakSourceError> {
    let stat =
        rustix::fs::fstat(&fd).map_err(|errno| FlatpakSourceError::Read(ReadError::from(errno)))?;
    owned_and_not_writable(&stat, owner).map_err(|_| FlatpakSourceError::NotOwned)?;
    Ok(fd)
}

/// Why one folder did not open. `O_DIRECTORY` with `O_NOFOLLOW` says
/// `ENOTDIR` for a link as for a file: `lstat`, the link itself, tells
/// which (nothing is opened by it); a file where a folder should be is no
/// data.
fn step_error(
    errno: Errno,
    lstat: impl FnOnce() -> rustix::io::Result<Stat>,
) -> FlatpakSourceError {
    match errno {
        Errno::NOENT => FlatpakSourceError::Missing,
        Errno::LOOP => FlatpakSourceError::Link,
        Errno::NOTDIR => match lstat() {
            Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink => {
                FlatpakSourceError::Link
            }
            _ => FlatpakSourceError::Missing,
        },
        other => FlatpakSourceError::Read(other.into()),
    }
}

/// A file's refusal as the remote's: the file is where the checks that are
/// the folders' own also apply.
fn file_error(why: ReadError) -> FlatpakSourceError {
    match why {
        ReadError::Link => FlatpakSourceError::Link,
        ReadError::NotOwned => FlatpakSourceError::NotOwned,
        ReadError::Io(io::ErrorKind::NotFound) => FlatpakSourceError::Missing,
        other => FlatpakSourceError::Read(other),
    }
}

#[cfg(test)]
mod tests;
