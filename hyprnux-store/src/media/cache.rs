//! The `media/` folder of the user's cache: the screenshots as they were
//! fetched, each under the sha256 of its address (never any part of the
//! address itself), bounded in all.
//!
//! ```text
//! <cache>/hyprnux-store/media/      0700
//!     <64 lowercase hex digits>     0600, the body as fetched (one decoded first)
//! ```
//!
//! A screenshot's address names one picture: a file is never asked about
//! again (no conditional GET), and the cache may be deleted at any time.
//! The folder is made and checked by `ensure_private_dir`; each file is
//! written beside its name (`O_EXCL | O_NOFOLLOW`, 0600), flushed, and
//! renamed over it. A reader makes nothing: the folder and the file are
//! opened without following a link and must be the user's and closed to
//! the group and others, a regular file within [`FILE_MAX`]; anything else
//! reads as a miss. After each write the oldest files go until the folder
//! holds [`TOTAL_MAX`] at most.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;

use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use sha2::{Digest, Sha256};

use crate::cache_dir::CacheFolder;
use crate::net::request::CallKind;
use crate::private_dir::{ensure_private_dir, open_private_dir, PrivateDirError, TempFile};
use crate::url::Url;

/// The folder under the store's cache folder.
pub const FOLDER: &str = "media";
/// The largest file read back: the screenshot kind's own body cap.
pub const FILE_MAX: u64 = CallKind::ThirdPartyMedia.limits().body_max;
/// The most the folder keeps, all files together.
pub const TOTAL_MAX: u64 = 64 * 1024 * 1024;
/// The most files a pass over the folder looks at.
const ENTRIES_MAX: usize = 4096;

/// The file name of `url`: the sha256 of the address fetched, in lowercase
/// hex.
pub fn key(url: &Url) -> String {
    crate::hex::hex(&Sha256::digest(url.to_request_string().as_bytes()))
}

/// Whether `name` is a name [`key`] gives.
fn is_key(name: &[u8]) -> bool {
    name.len() == 64
        && name
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
}

/// The kept body of `key`; `None` for a miss, or anything a reader
/// refuses.
pub fn read(cache: &CacheFolder, key: &str) -> Option<Vec<u8>> {
    let folder = open_private_dir(cache.fd(), FOLDER, cache.uid()).ok()?;
    let fd = rustix::fs::openat(
        &folder,
        key,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let stat = rustix::fs::fstat(&fd).ok()?;
    let regular = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile;
    if !regular
        || stat.st_uid != cache.uid()
        || stat.st_mode & 0o077 != 0
        || stat.st_size as u64 > FILE_MAX
    {
        return None;
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(FILE_MAX + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= FILE_MAX).then_some(bytes)
}

/// Keeps `bytes` (at most [`FILE_MAX`]) as the file of `key`, then drops
/// the oldest files past [`TOTAL_MAX`].
pub fn write(cache: &CacheFolder, key: &str, bytes: &[u8]) -> Result<(), PrivateDirError> {
    if !is_key(key.as_bytes()) || bytes.len() as u64 > FILE_MAX {
        return Ok(());
    }
    let path = cache.path().join(FOLDER);
    let folder = ensure_private_dir(cache.fd(), FOLDER, cache.uid(), &path)?;
    TempFile::create(&folder, key, &path, |file, path| {
        file.write_all(bytes)
            .map_err(|why| PrivateDirError::io("write", path, why))
    })?
    .rename_in()?;
    evict(&folder, TOTAL_MAX);
    Ok(())
}

/// Removes the file of `key`, if any (one a reader refused).
pub fn remove(cache: &CacheFolder, key: &str) {
    if !is_key(key.as_bytes()) {
        return;
    }
    if let Ok(folder) = open_private_dir(cache.fd(), FOLDER, cache.uid()) {
        let _ = rustix::fs::unlinkat(&folder, key, AtFlags::empty());
    }
}

/// Drops the oldest files of `folder` (by their last write, then by name)
/// until those left hold `max` bytes at most. Only the names [`key`]
/// gives are counted or removed; no link is followed.
pub(super) fn evict(folder: &OwnedFd, max: u64) {
    let Ok(listing) = rustix::fs::Dir::read_from(folder) else {
        return;
    };
    let mut kept: Vec<((i64, i64), Vec<u8>, u64)> = Vec::new();
    for entry in listing {
        let Ok(entry) = entry else {
            break;
        };
        if kept.len() == ENTRIES_MAX {
            break;
        }
        let name = entry.file_name().to_bytes();
        if !is_key(name) {
            continue;
        }
        let Ok(stat) = rustix::fs::statat(folder, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW)
        else {
            continue;
        };
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            continue;
        }
        let written = (stat.st_mtime, stat.st_mtime_nsec as i64);
        kept.push((written, name.to_vec(), stat.st_size.max(0) as u64));
    }
    kept.sort();
    let mut total: u64 = kept.iter().map(|(_, _, size)| size).sum();
    for (_, name, size) in kept {
        if total <= max {
            break;
        }
        if rustix::fs::unlinkat(folder, name.as_slice(), AtFlags::empty()).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}
