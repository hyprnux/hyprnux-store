//! The `aur/` folder of the user's cache: the AUR's metadata archive as it
//! was fetched, and when.
//!
//! ```text
//! <cache>/hyprnux-store/aur/                 0700
//!     packages-meta-ext-v1.json.gz           0600, the archive (read whole before written)
//!     state.json                             0600, its entity-tag and when it was fetched
//! ```
//!
//! The folder is made and checked by `ensure_private_dir`; each file is
//! written beside its name (`O_EXCL | O_NOFOLLOW`, 0600), flushed, and
//! renamed over it, the archive first: a reader sees the old archive or the
//! new one, never half of one. A reader makes nothing: the folder and each
//! file are opened without following a link and must be the user's and
//! closed to others, a regular file within its bound. Anything else reads
//! as no cache, though one kept is told from none ([`archive_present`]).
//!
//! Only the fetch writes here, and only it reads `state.json`: that half is
//! built with the `net` feature (its writer in tests too, which keep
//! archives without it). It holds the folder's `flock` while it runs
//! ([`lock`]), so two fetches never run at once, from one process or two.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::PathBuf;

use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;

use super::archive::MAX_COMPRESSED_BYTES;
use crate::cache_dir::{CacheDir, CacheFolder};
use crate::private_dir::open_private_dir;

#[cfg(any(feature = "net", test))]
pub(super) use kept::write;
#[cfg(feature = "net")]
pub(super) use kept::write_state;
#[cfg(any(feature = "net", test))]
pub use kept::FetchState;
#[cfg(feature = "net")]
pub use kept::{lock, read_state};

/// The folder under the store's cache folder.
pub const FOLDER: &str = "aur";
/// The archive, under the name the AUR gives it.
pub const ARCHIVE: &str = "packages-meta-ext-v1.json.gz";

/// What a read archive file was, to tell a new one from the one read
/// before without reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    dev: u64,
    ino: u64,
    size: i64,
    mtime: (i64, i64),
}

/// The archive's path, with nothing opened or made: the name the fetch
/// renames in, which the catalog's watch follows. `None` when the seam
/// refuses or no cache folder is usable.
pub fn archive_path(dir: &CacheDir) -> Option<PathBuf> {
    Some(dir.path()?.join(FOLDER).join(ARCHIVE))
}

/// Opens the file `name` of `aur/` as a reader may: no link followed, a
/// regular file of `uid`'s that others cannot write, within `max` bytes.
fn open_file(folder: &OwnedFd, name: &str, uid: u32, max: u64) -> Option<(File, Stamp)> {
    let fd = rustix::fs::openat(
        folder,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let stat = rustix::fs::fstat(&fd).ok()?;
    let regular = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile;
    if !regular || stat.st_uid != uid || stat.st_mode & 0o022 != 0 || stat.st_size as u64 > max {
        return None;
    }
    let stamp = Stamp {
        dev: stat.st_dev,
        ino: stat.st_ino,
        size: stat.st_size,
        mtime: (stat.st_mtime, stat.st_mtime_nsec as i64),
    };
    Some((File::from(fd), stamp))
}

/// Reads at most `max` bytes of `file`; `None` past them.
fn read_bounded(file: File, max: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

/// Whether an archive is kept that a reader would take (nothing read).
pub fn archive_kept(cache: &CacheFolder) -> bool {
    open_private_dir(cache.fd(), FOLDER, cache.uid())
        .ok()
        .and_then(|folder| open_file(&folder, ARCHIVE, cache.uid(), MAX_COMPRESSED_BYTES))
        .is_some()
}

/// The kept archive's stamp, and its bytes unless the stamp is `known`
/// (then `None`: the same file). `None` for both when there is none, or it
/// is refused.
pub fn read_archive(cache: &CacheFolder, known: Option<Stamp>) -> Option<(Stamp, Option<Vec<u8>>)> {
    let folder = open_private_dir(cache.fd(), FOLDER, cache.uid()).ok()?;
    let (file, stamp) = open_file(&folder, ARCHIVE, cache.uid(), MAX_COMPRESSED_BYTES)?;
    if known == Some(stamp) {
        return Some((stamp, None));
    }
    Some((stamp, Some(read_bounded(file, MAX_COMPRESSED_BYTES)?)))
}

/// Whether something is under the archive's name, a reader takes it or
/// not: `aur/` there and not openable as the reader opens it, or an entry
/// of it named as the archive. Nothing is opened past the folder, and no
/// link is followed. What tells a kept archive [`read_archive`] refuses
/// from none at all.
pub fn archive_present(cache: &CacheFolder) -> bool {
    match open_private_dir(cache.fd(), FOLDER, cache.uid()) {
        Ok(folder) => !matches!(
            rustix::fs::statat(&folder, ARCHIVE, AtFlags::SYMLINK_NOFOLLOW),
            Err(Errno::NOENT)
        ),
        Err(why) => why.kind() != std::io::ErrorKind::NotFound,
    }
}

/// The fetch's half: when it last fetched, and the writes.
#[cfg(any(feature = "net", test))]
mod kept {
    use std::io::{self, Write};
    use std::os::fd::OwnedFd;
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    #[cfg(feature = "net")]
    use rustix::fs::FlockOperation;

    #[cfg(feature = "net")]
    use super::{open_file, read_bounded};
    use super::{ARCHIVE, FOLDER};
    use crate::cache_dir::CacheFolder;
    #[cfg(feature = "net")]
    use crate::flock;
    #[cfg(feature = "net")]
    use crate::private_dir::open_private_dir;
    use crate::private_dir::{ensure_private_dir, PrivateDirError, TempFile};

    /// What the last fetch left: [`FetchState`].
    pub const STATE: &str = "state.json";
    /// The largest state file read.
    #[cfg(feature = "net")]
    const MAX_STATE_BYTES: u64 = 4 * 1024;

    /// When the archive was last fetched, and the version the AUR named.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct FetchState {
        /// The `ETag` of the archive kept, for the next conditional GET.
        pub etag: Option<String>,
        /// Seconds since the epoch: the last answer, a fresh archive or a 304.
        pub fetched_at: u64,
    }

    /// `aur/` of `cache`, made if missing and checked.
    fn ensure(cache: &CacheFolder) -> Result<OwnedFd, PrivateDirError> {
        ensure_private_dir(cache.fd(), FOLDER, cache.uid(), &folder_path(cache))
    }

    fn folder_path(cache: &CacheFolder) -> PathBuf {
        cache.path().join(FOLDER)
    }

    /// `aur/`'s exclusive `flock`, waited for: one fetch at a time,
    /// whichever process runs it (the timer's check or the window's). It
    /// goes with the process, and is let go when dropped.
    #[cfg(feature = "net")]
    pub fn lock(cache: &CacheFolder) -> Result<FetchLock, PrivateDirError> {
        let folder = ensure(cache)?;
        flock::wait(&folder, FlockOperation::LockExclusive)
            .map_err(|errno| PrivateDirError::io("lock", &folder_path(cache), errno))?;
        Ok(FetchLock(folder))
    }

    /// The fetch's `flock` on `aur/`, let go when dropped.
    #[cfg(feature = "net")]
    #[derive(Debug)]
    pub struct FetchLock(OwnedFd);

    #[cfg(feature = "net")]
    impl Drop for FetchLock {
        fn drop(&mut self) {
            flock::unlock(&self.0);
        }
    }

    /// What the last fetch left; `None` when nothing was, or it is refused.
    #[cfg(feature = "net")]
    pub fn read_state(cache: &CacheFolder) -> Option<FetchState> {
        let folder = open_private_dir(cache.fd(), FOLDER, cache.uid()).ok()?;
        let (file, _) = open_file(&folder, STATE, cache.uid(), MAX_STATE_BYTES)?;
        serde_json::from_slice(&read_bounded(file, MAX_STATE_BYTES)?).ok()
    }

    /// Writes `bytes` as the file `name` of `folder`: beside it, flushed,
    /// renamed over it.
    fn replace(
        folder: &OwnedFd,
        name: &str,
        path: &Path,
        bytes: &[u8],
    ) -> Result<(), PrivateDirError> {
        TempFile::create(folder, name, path, |file, path| {
            file.write_all(bytes)
                .map_err(|why| PrivateDirError::io("write", path, why))
        })?
        .rename_in()
    }

    /// Keeps `archive` (already read whole) and then `state`.
    pub fn write(
        cache: &CacheFolder,
        archive: &[u8],
        state: &FetchState,
    ) -> Result<(), PrivateDirError> {
        let folder = ensure(cache)?;
        let path = folder_path(cache);
        replace(&folder, ARCHIVE, &path, archive)?;
        write_state_in(&folder, &path, state)
    }

    /// Keeps `state` alone (a 304: the archive stands).
    #[cfg(feature = "net")]
    pub fn write_state(cache: &CacheFolder, state: &FetchState) -> Result<(), PrivateDirError> {
        let folder = ensure(cache)?;
        write_state_in(&folder, &folder_path(cache), state)
    }

    fn write_state_in(
        folder: &OwnedFd,
        path: &Path,
        state: &FetchState,
    ) -> Result<(), PrivateDirError> {
        let text = serde_json::to_vec(state).map_err(|why| {
            PrivateDirError::io("encode", &path.join(STATE), io::Error::other(why))
        })?;
        replace(folder, STATE, path, &text)
    }
}
