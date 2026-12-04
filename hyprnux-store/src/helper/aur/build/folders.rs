//! B2 and B13 (`docs/privileged-helper.md` section 9.2): the build's
//! folders, the machine-wide build lock and the space check; then their
//! removal.
//!
//! Every folder is reached from its parent's descriptor ([`HelperRoot::open_dir`]
//! for the system's own, then `mkdirat`, `openat` with `O_NOFOLLOW` and
//! `fstat`): root's, no group or other write bit, and the build's own
//! folders exactly their mode. A build's `<id>` folders must be new.
//!
//! | Folder | Mode | In |
//! |---|---|---|
//! | run folder `/run/hyprnux-store/<id>/` | [`RunBase::create`]'s | |
//! | work folder `/var/cache/hyprnux-store/build/<id>/` | 0700 | `build/` 0700 |
//! | trees folder `/var/lib/hyprnux-store/aurbuild/trees/<id>/` | 0700 | `trees/` 0700, in `aurbuild/` 0700 |
//! | output folder `/var/cache/hyprnux-store/built/<id>/` | 0755 | `built/` 0700 |
//!
//! Then the lock (`flock` `LOCK_EX | LOCK_NB` on `aurbuild/.lock`, root
//! 0600, held as long as [`Folders`]) and at least [`SPACE_MIN`] free on
//! the trees' and the work folder's file systems.
//!
//! **Removal** ([`Folders::remove`]) goes by descriptor: `unlinkat` from
//! the folder held, a link removed itself and never followed, a mount
//! point never entered, and each `<id>` folder only while its name still
//! leads to the folder held. The output folder stays only for a build
//! that ended with `built`; the run folder always goes, and the build
//! never writes `/run/hyprnux-store/<id>.json`.

use std::ffi::{CString, OsStr};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, FileType, FlockOperation, Mode, OFlags, Stat, StatxFlags};
use rustix::io::Errno;

use super::step::BuildId;
use crate::helper::aur::protocol::{AurDetail, AurReason, AurRefusal, AurRefusalCode};
use crate::helper::root::{check_dir, open_dir_at, DirRefused, HelperRoot, DIR_FLAGS};
use crate::helper::run_dir::{check_mode, RunBase, RunDir, RunDirError};

/// The free space a build needs on each of its file systems (B2).
pub const SPACE_MIN: u64 = 20 << 30;

/// How deep removal goes into a tree; a deeper folder is left (and said).
pub const REMOVE_DEPTH_MAX: usize = 512;

const VAR_CACHE: &str = "/var/cache";
const VAR_LIB: &str = "/var/lib";
const STORE: &str = "hyprnux-store";
const AURBUILD: &str = "aurbuild";
const TREES: &str = "trees";
const WORK: &str = "build";
const BUILT: &str = "built";
const LOCK: &str = super::paths::LOCK_NAME;

/// Why B2 stopped, or B13 left something.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FolderError {
    #[error(transparent)]
    Run(#[from] RunDirError),
    #[error(transparent)]
    Dir(#[from] DirRefused),
    #[error("{0}: already exists")]
    Exists(PathBuf),
    #[error("{0}: replaced while it was used")]
    Replaced(PathBuf),
    #[error("{0}: not the build lock")]
    LockFile(PathBuf),
    #[error("another build holds the lock")]
    Busy,
    #[error("{0}: {1} bytes free")]
    Space(PathBuf, u64),
    #[error("{0}: a mount point")]
    Mount(PathBuf),
    #[error("{0}: deeper than {REMOVE_DEPTH_MAX}")]
    TooDeep(PathBuf),
    #[error("{0}: error {1}")]
    Io(PathBuf, i32),
}

impl FolderError {
    /// The `refused` line: `build_check` for the lock and the space, and
    /// `unsafe_install` with `run_folder` for a folder that cannot be
    /// trusted. `None` for an internal failure, which answers nothing.
    pub fn refusal(&self) -> Option<AurRefusal> {
        let (code, reason) = match self {
            Self::Busy => (AurRefusalCode::BuildCheck, AurReason::Busy),
            Self::Space(..) => (AurRefusalCode::BuildCheck, AurReason::DiskSpace),
            Self::Run(run) => {
                run.refusal()?;
                (AurRefusalCode::UnsafeInstall, AurReason::RunFolder)
            }
            Self::Io(..) | Self::Dir(DirRefused::Io(..)) => return None,
            _ => (AurRefusalCode::UnsafeInstall, AurReason::RunFolder),
        };
        Some(AurRefusal {
            code,
            detail: AurDetail {
                reason: Some(reason),
                ..AurDetail::default()
            },
        })
    }
}

fn io(here: &Path) -> impl Fn(Errno) -> FolderError + '_ {
    move |errno| FolderError::Io(here.to_owned(), errno.raw_os_error())
}

/// A folder the build made, with the parent that holds its name.
#[derive(Debug)]
pub struct Made {
    parent: OwnedFd,
    name: String,
    dir: OwnedFd,
    here: PathBuf,
}

impl Made {
    pub fn dir(&self) -> BorrowedFd<'_> {
        self.dir.as_fd()
    }

    pub fn path(&self) -> &Path {
        &self.here
    }

    /// Empties the folder, then removes it while its name still leads to
    /// it.
    pub fn remove(self) -> Result<(), FolderError> {
        empty(&self.dir, &self.here, 0)?;
        let held = rustix::fs::fstat(&self.dir).map_err(io(&self.here))?;
        still_there(
            self.parent.as_fd(),
            OsStr::new(&self.name),
            &held,
            &self.here,
        )?;
        rustix::fs::unlinkat(&self.parent, self.name.as_str(), AtFlags::REMOVEDIR)
            .map_err(io(&self.here))
    }
}

/// The build's folders and lock (B2), until [`Folders::remove`].
#[derive(Debug)]
pub struct Folders {
    run: RunDir,
    work: Made,
    trees: Made,
    built: Made,
    /// `aurbuild/.lock`, its `LOCK_EX` held while this lives; `None` only
    /// while B2 has not taken it yet.
    lock: Option<HeldLock>,
}

/// `aurbuild/.lock` with its `LOCK_EX`, unlocked before it is closed: a
/// copy of the descriptor another thread's `fork` holds until its `exec`
/// shares the lock, and closing ours alone would leave it held.
#[derive(Debug)]
struct HeldLock(OwnedFd);

impl Drop for HeldLock {
    fn drop(&mut self) {
        let _ = rustix::fs::flock(&self.0, FlockOperation::Unlock);
    }
}

/// The build lock held by a verb that is not a build, for as long as it
/// sweeps ([`idle_lock`]).
#[derive(Debug)]
pub struct IdleLock(#[allow(dead_code)] HeldLock);

/// The build lock, when no build holds it and there is one to take: what a
/// verb that is not a build holds while it sweeps what a killed helper left.
/// With the lock held, no build runs, so nothing it finds is a live build's.
/// `None` when a build holds it (its traces are then not to be touched), and
/// when there is no `aurbuild` folder (no build ever ran) or it cannot be
/// trusted: nothing is made here, and nothing then needs sweeping.
pub fn idle_lock(root: &HelperRoot) -> Option<IdleLock> {
    let lib_here = root.base().join(&VAR_LIB[1..]).join(STORE);
    let store = root.open_dir(&Path::new(VAR_LIB).join(STORE)).ok()?;
    let aurbuild_here = lib_here.join(AURBUILD);
    let aurbuild = open_dir_at(&store, OsStr::new(AURBUILD), &aurbuild_here).ok()?;
    check_dir(&aurbuild, &aurbuild_here, root.owner()).ok()?;
    take_lock(&aurbuild, &aurbuild_here.join(LOCK), root.owner())
        .ok()
        .map(|lock| IdleLock(HeldLock(lock)))
}

impl Folders {
    /// B2: the four folders, then the lock, then the space.
    pub fn make(root: &HelperRoot, id: &BuildId) -> Result<Self, FolderError> {
        Self::make_with(root, id, free_space)
    }

    /// [`make`](Self::make) with the free space read by `free`.
    pub fn make_with(
        root: &HelperRoot,
        id: &BuildId,
        free: impl Fn(BorrowedFd<'_>, &Path) -> Result<u64, FolderError>,
    ) -> Result<Self, FolderError> {
        let owner = root.owner();
        let run = RunBase::open(root)?.create(id.transaction())?;
        let made = (|| {
            let cache = shared(root, VAR_CACHE, STORE)?;
            let lib = shared(root, VAR_LIB, STORE)?;
            let cache_here = root.base().join(&VAR_CACHE[1..]).join(STORE);
            let lib_here = root.base().join(&VAR_LIB[1..]).join(STORE);
            let work_parent = own(&cache, WORK, 0o700, &cache_here, owner)?;
            let work = new(
                work_parent,
                id.as_str(),
                0o700,
                &cache_here.join(WORK),
                owner,
            )?;
            let aurbuild_here = lib_here.join(AURBUILD);
            let aurbuild = own(&lib, AURBUILD, 0o700, &lib_here, owner)?;
            let trees_parent = own(&aurbuild, TREES, 0o700, &aurbuild_here, owner)?;
            let trees = new(
                trees_parent,
                id.as_str(),
                0o700,
                &aurbuild_here.join(TREES),
                owner,
            )?;
            let built_parent = own(&cache, BUILT, 0o700, &cache_here, owner)?;
            let built = new(
                built_parent,
                id.as_str(),
                0o755,
                &cache_here.join(BUILT),
                owner,
            );
            let built = match built {
                Ok(built) => built,
                Err(why) => {
                    let _ = work.remove();
                    let _ = trees.remove();
                    return Err(why);
                }
            };
            Ok((work, trees, built, aurbuild, aurbuild_here))
        })();
        let (work, trees, built, aurbuild, aurbuild_here) = match made {
            Ok(made) => made,
            Err(why) => {
                let _ = run.remove();
                return Err(why);
            }
        };
        let mut folders = Folders {
            run,
            work,
            trees,
            built,
            lock: None,
        };
        match take_lock(&aurbuild, &aurbuild_here.join(LOCK), owner) {
            Ok(lock) => folders.lock = Some(HeldLock(lock)),
            Err(why) => {
                // Without the lock: the `<id>` folders are this build's
                // alone all the same.
                let _ = folders.remove(false);
                return Err(why);
            }
        }
        let space = [
            (folders.trees.dir(), folders.trees.path()),
            (folders.work.dir(), folders.work.path()),
        ]
        .into_iter()
        .try_for_each(|(dir, here)| {
            let available = free(dir, here)?;
            if available < SPACE_MIN {
                Err(FolderError::Space(here.to_owned(), available))
            } else {
                Ok(())
            }
        });
        if let Err(why) = space {
            let _ = folders.remove(false);
            return Err(why);
        }
        Ok(folders)
    }

    /// The run folder `/run/hyprnux-store/<id>/`: the stage plans and the
    /// namespaces.
    pub fn run(&self) -> &RunDir {
        &self.run
    }

    pub fn work(&self) -> &Made {
        &self.work
    }

    pub fn trees(&self) -> &Made {
        &self.trees
    }

    pub fn built(&self) -> &Made {
        &self.built
    }

    /// B13: the trees, the work folder and the run folder removed, and the
    /// output folder unless `keep_output` (a build that ended with
    /// `built`). Every removal is tried; what failed is listed, for the
    /// log. The lock goes last.
    pub fn remove(self, keep_output: bool) -> Vec<FolderError> {
        let Folders {
            run,
            work,
            trees,
            built,
            lock,
        } = self;
        let mut failed = Vec::new();
        for made in [Some(trees), Some(work), (!keep_output).then_some(built)]
            .into_iter()
            .flatten()
        {
            if let Err(why) = made.remove() {
                failed.push(why);
            }
        }
        if let Err(why) = run.remove() {
            failed.push(why.into());
        }
        drop(lock);
        failed
    }
}

/// `install_local`'s copy folder, `/var/cache/hyprnux-store/built/<id>/`:
/// root 0700 in `built/` 0700, made new by the same descriptor chain as a
/// build's output folder. No run folder, no lock: the install's own.
pub fn local_copy(root: &HelperRoot, id: &str) -> Result<Made, FolderError> {
    let owner = root.owner();
    let cache = shared(root, VAR_CACHE, STORE)?;
    let cache_here = root.base().join(&VAR_CACHE[1..]).join(STORE);
    let built_parent = own(&cache, BUILT, 0o700, &cache_here, owner)?;
    new(built_parent, id, 0o700, &cache_here.join(BUILT), owner)
}

/// `parent`/`name` under `root`: a shared folder of the system (made
/// 0755 when missing), root's and not writable by others, any such mode.
fn shared(root: &HelperRoot, parent: &str, name: &str) -> Result<OwnedFd, FolderError> {
    let parent_fd = root.open_dir(Path::new(parent))?;
    let parent_here = root.base().join(&parent[1..]);
    ensure(&parent_fd, name, 0o755, &parent_here, root.owner(), None)
}

/// `name` in `parent`: a folder of the build's (made when missing), its
/// mode exactly `mode`.
fn own(
    parent: &OwnedFd,
    name: &str,
    mode: u32,
    parent_here: &Path,
    owner: u32,
) -> Result<OwnedFd, FolderError> {
    ensure(parent, name, mode, parent_here, owner, Some(mode))
}

fn ensure(
    parent: &OwnedFd,
    name: &str,
    mode: u32,
    parent_here: &Path,
    owner: u32,
    exact: Option<u32>,
) -> Result<OwnedFd, FolderError> {
    let here = parent_here.join(name);
    let made = match rustix::fs::mkdirat(parent, name, Mode::from_raw_mode(mode)) {
        Ok(()) => true,
        Err(Errno::EXIST) => false,
        Err(errno) => return Err(io(&here)(errno)),
    };
    let dir = open_dir_at(parent, OsStr::new(name), &here)?;
    if made {
        // The umask took bits away: set them again on what was opened.
        rustix::fs::fchmod(&dir, Mode::from_raw_mode(mode)).map_err(io(&here))?;
    }
    let stat = check_dir(&dir, &here, owner)?;
    if let Some(want) = exact {
        check_mode(stat.st_mode, want, &here)?;
    }
    Ok(dir)
}

/// `name` in `parent`, which must not exist yet.
fn new(
    parent: OwnedFd,
    name: &str,
    mode: u32,
    parent_here: &Path,
    owner: u32,
) -> Result<Made, FolderError> {
    let here = parent_here.join(name);
    match rustix::fs::mkdirat(&parent, name, Mode::from_raw_mode(mode)) {
        Ok(()) => {}
        Err(Errno::EXIST) => return Err(FolderError::Exists(here)),
        Err(errno) => return Err(io(&here)(errno)),
    }
    let made = Made {
        dir: open_dir_at(&parent, OsStr::new(name), &here)?,
        parent,
        name: name.to_owned(),
        here,
    };
    let checked = (|| {
        rustix::fs::fchmod(&made.dir, Mode::from_raw_mode(mode)).map_err(io(&made.here))?;
        let stat = check_dir(&made.dir, &made.here, owner)?;
        check_mode(stat.st_mode, mode, &made.here)?;
        still_there(made.parent.as_fd(), OsStr::new(name), &stat, &made.here)
    })();
    match checked {
        Ok(()) => Ok(made),
        Err(why) => {
            let _ = made.remove();
            Err(why)
        }
    }
}

/// `aurbuild/.lock`: a regular root 0600 file, never through a link,
/// locked `LOCK_EX | LOCK_NB`.
fn take_lock(aurbuild: &OwnedFd, here: &Path, owner: u32) -> Result<OwnedFd, FolderError> {
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = match rustix::fs::openat(aurbuild, LOCK, flags, Mode::RUSR | Mode::WUSR) {
        Ok(fd) => fd,
        Err(Errno::LOOP) => return Err(FolderError::LockFile(here.to_owned())),
        Err(errno) => return Err(io(here)(errno)),
    };
    let stat = rustix::fs::fstat(&fd).map_err(io(here))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_uid != owner
        || stat.st_mode & 0o7777 != 0o600
    {
        return Err(FolderError::LockFile(here.to_owned()));
    }
    match rustix::fs::flock(&fd, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(fd),
        Err(Errno::WOULDBLOCK) => Err(FolderError::Busy),
        Err(errno) => Err(io(here)(errno)),
    }
}

/// The bytes an unprivileged writer could still use on `dir`'s file
/// system (`fstatvfs`: `f_bavail` blocks of `f_frsize`).
pub fn free_space(dir: BorrowedFd<'_>, here: &Path) -> Result<u64, FolderError> {
    let vfs = rustix::fs::fstatvfs(dir).map_err(io(here))?;
    Ok(vfs.f_bavail.saturating_mul(vfs.f_frsize))
}

/// Removes the folder `name` in `parent` as [`Folders::remove`] removes
/// the build's own: not followed, no mount point, emptied by descriptor,
/// then unlinked while its name still leads to the folder emptied. `Ok`
/// when there is none; anything there but a folder is refused. The AUR
/// build's base tree, deleted at B4.
pub(super) fn remove_dir_at(
    parent: BorrowedFd<'_>,
    name: &str,
    here: &Path,
) -> Result<(), FolderError> {
    let stat = match rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(()),
        Err(errno) => return Err(io(here)(errno)),
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Err(FolderError::Replaced(here.to_owned()));
    }
    let cname = CString::new(name).map_err(|_| FolderError::Replaced(here.to_owned()))?;
    if mount_root(parent, &cname, here)? {
        return Err(FolderError::Mount(here.to_owned()));
    }
    let dir = rustix::fs::openat(parent, name, DIR_FLAGS, Mode::empty()).map_err(io(here))?;
    let held = rustix::fs::fstat(&dir).map_err(io(here))?;
    if !same_file(&held, &stat) {
        return Err(FolderError::Replaced(here.to_owned()));
    }
    empty(&dir, here, 0)?;
    still_there(parent, OsStr::new(name), &held, here)?;
    rustix::fs::unlinkat(parent, name, AtFlags::REMOVEDIR).map_err(io(here))
}

/// Whether `stat` is the same file as `other`.
fn same_file(stat: &Stat, other: &Stat) -> bool {
    stat.st_dev == other.st_dev && stat.st_ino == other.st_ino
}

/// Checks that `name` in `dir`, not followed, is still the file `held` is.
fn still_there(
    dir: BorrowedFd<'_>,
    name: &OsStr,
    held: &Stat,
    here: &Path,
) -> Result<(), FolderError> {
    match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(now) if same_file(&now, held) => Ok(()),
        Ok(_) | Err(Errno::NOENT) => Err(FolderError::Replaced(here.to_owned())),
        Err(errno) => Err(io(here)(errno)),
    }
}

/// The names in `dir`, `.` and `..` left out, read before anything is
/// removed.
fn names(dir: BorrowedFd<'_>, here: &Path) -> Result<Vec<CString>, FolderError> {
    let mut names = Vec::new();
    let mut entries = rustix::fs::Dir::read_from(dir).map_err(io(here))?;
    while let Some(entry) = entries.read() {
        let entry = entry.map_err(io(here))?;
        let name = entry.file_name();
        if name.to_bytes() != b"." && name.to_bytes() != b".." {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

/// Whether `name` in `dir` is the root of a mount (`STATX_ATTR_MOUNT_ROOT`;
/// unlike `st_dev`, a btrfs subvolume is not one).
fn mount_root(dir: BorrowedFd<'_>, name: &CString, here: &Path) -> Result<bool, FolderError> {
    let statx = rustix::fs::statx(
        dir,
        name.as_c_str(),
        AtFlags::SYMLINK_NOFOLLOW,
        StatxFlags::BASIC_STATS,
    )
    .map_err(io(here))?;
    let known = statx
        .stx_attributes_mask
        .contains(rustix::fs::StatxAttributes::MOUNT_ROOT);
    if !known {
        // A kernel that cannot say: refuse to enter, never guess.
        return Ok(true);
    }
    Ok(statx
        .stx_attributes
        .contains(rustix::fs::StatxAttributes::MOUNT_ROOT))
}

/// Removes everything in `dir`: a folder is opened without following a
/// link, checked to be no mount point, emptied, then removed; anything
/// else (a link included) is unlinked itself.
fn empty(dir: &OwnedFd, here: &Path, depth: usize) -> Result<(), FolderError> {
    if depth >= REMOVE_DEPTH_MAX {
        return Err(FolderError::TooDeep(here.to_owned()));
    }
    for name in names(dir.as_fd(), here)? {
        let path = here.join(OsStr::from_bytes(name.to_bytes()));
        let stat = match rustix::fs::statat(dir, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => continue,
            Err(errno) => return Err(io(&path)(errno)),
        };
        if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            if mount_root(dir.as_fd(), &name, &path)? {
                return Err(FolderError::Mount(path));
            }
            let sub = rustix::fs::openat(dir, name.as_c_str(), DIR_FLAGS, Mode::empty())
                .map_err(io(&path))?;
            let held = rustix::fs::fstat(&sub).map_err(io(&path))?;
            if !same_file(&held, &stat) {
                return Err(FolderError::Replaced(path));
            }
            empty(&sub, &path, depth + 1)?;
            rustix::fs::unlinkat(dir, name.as_c_str(), AtFlags::REMOVEDIR)
        } else {
            rustix::fs::unlinkat(dir, name.as_c_str(), AtFlags::empty())
        }
        .map_err(io(&path))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
