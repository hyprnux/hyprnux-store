//! The parsed [`SyncIndex`], kept between two reads of the same copy.
//!
//! Reading the databases decompresses about 36 MB and builds the index
//! again, and the copy only changes when a refresh replaces a database. The
//! cache holds the last index with the **key** of the files it was read
//! from, and hands the same [`Arc`] back while the key is the same.
//!
//! **The key is what the copy is on disk.** The identity of the `sync/`
//! folder (device and inode: another copy is never served), then for each
//! repository of the copy its name and, of the opened file, its identity,
//! size, modification time and change time in nanoseconds. The change time
//! is the kernel's own: `dbcopy` gives the copy the system file's
//! modification time, but nothing can set its change time back (the kernel
//! may stamp it at a coarse tick, so an in-place rewrite within the tick of a
//! read is seen at the next change; the worst is a stale early warning).
//! Each file is opened relative to the held folder without following a link
//! and read through `fstat`, as `dbcopy` writes them: a [`FileStamp`], the
//! same one a plan's fingerprint hashes. A refresh replaces a database by
//! rename, so its inode changes with its time and size; a repository added
//! or removed changes the list.
//!
//! **Doubt is never cached.** If the key cannot be taken (a file missing, a
//! link or a folder in place of a database, any I/O error) the databases are
//! read without caching, and the reader says why they cannot be. The key is
//! taken before the read and again after it: an index is kept only when the
//! files did not change meanwhile. A read error is returned, never kept.

use std::os::fd::OwnedFd;
use std::sync::Arc;

use rustix::fs::{open, Mode, OFlags};

use super::{DbReadError, SyncIndex};
use crate::backend::pacman::dbcopy::RuntimeDbCopy;
use crate::backend::stamp::{FileStamp, Identity};
use crate::ident::RepoName;

/// What a copy was on disk: the folder and each database in it, by
/// repository.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SyncKey {
    dir: Identity,
    files: Vec<(RepoName, FileStamp)>,
}

impl SyncKey {
    /// The key of `copy` as it is now, or `None` when any part of it cannot
    /// be told (nothing is guessed).
    fn of(copy: &RuntimeDbCopy) -> Option<Self> {
        let dir: OwnedFd = open(
            copy.sync_dir(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let dir_id = Identity::of(&dir).ok()?;
        let mut files = Vec::with_capacity(copy.repos().len());
        for repo in copy.repos() {
            let stamp = FileStamp::at(&dir, &format!("{repo}.db")).ok()?;
            files.push((repo.clone(), stamp));
        }
        Some(Self { dir: dir_id, files })
    }
}

/// The last [`SyncIndex`] read, with the key of the copy it came from.
///
/// Reading takes `&mut self`, so two callers sharing one cache (behind a
/// `Mutex`) wait for each other and the databases are read once, not twice.
#[derive(Debug, Default)]
pub struct SyncIndexCache {
    last: Option<(SyncKey, Arc<SyncIndex>)>,
}

impl SyncIndexCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// The index of `copy`: the kept one when the copy is as it was when
    /// that was read, else [`SyncIndex::read`] anew. The answer is the same
    /// either way; only the work differs.
    pub fn read(&mut self, copy: &RuntimeDbCopy) -> Result<Arc<SyncIndex>, DbReadError> {
        let Some(before) = SyncKey::of(copy) else {
            return SyncIndex::read(copy).map(Arc::new);
        };
        if let Some((key, index)) = &self.last {
            if *key == before {
                return Ok(Arc::clone(index));
            }
        }
        let index = Arc::new(SyncIndex::read(copy)?);
        if SyncKey::of(copy).as_ref() == Some(&before) {
            self.last = Some((before, Arc::clone(&index)));
        }
        Ok(index)
    }
}

#[cfg(test)]
mod tests;
