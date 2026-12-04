//! The `appstream/` folder of the user's cache: the verified catalogs, as
//! one tree at a time.
//!
//! ```text
//! <cache>/hyprnux-store/appstream/      0700, held open
//!     current/                          the tree in use
//!         manifest.json                 what it came from (Manifest)
//!         xml/<repo>.xml.gz
//!         icons/archlinux-arch-<repo>/<size>/<name>
//!     previous/                         the tree it replaced
//!     staging-<16 hex>/                 a tree being written
//! ```
//!
//! Every step is relative to the descriptor of `appstream/` (made and
//! checked by `ensure_private_dir`) or of a folder made under it, and never
//! follows a link. A staging folder has a random name and is made by
//! `mkdirat` (which fails when the name exists); its folders are made 0700
//! and its files `O_CREAT | O_EXCL | O_NOFOLLOW`, 0600, by names the caller
//! built itself. A finished tree is flushed (one `syncfs` of the cache's
//! file system writes its files and folders out: one call, where an
//! `fsync` per file costs seconds for Arch's 3,800 icons), then swapped with `current/` in one `renameat2(RENAME_EXCHANGE)` (the
//! first time, renamed to it with `RENAME_NOREPLACE`): a reader sees the old
//! tree or the new one, never a mix. The old one becomes `previous/`. A
//! staging folder that is dropped unfinished is removed, and one a killed
//! run left is removed by the next ([`AppstreamDir::clean_leftovers`]):
//! removal goes down by descriptors and unlinks a link itself, never what it
//! points to.
//!
//! The catalog reads the tree by [`CurrentTree`], which makes nothing:
//! `appstream/`, `current/` and each folder under it opened without
//! following a link and checked the same way, the manifest likewise, all
//! from one descriptor of `current/`, so a swap in between is seen whole or
//! not at all.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::fs::{AtFlags, FileType, Mode, OFlags, RenameFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

use crate::cache_dir::CacheFolder;
use crate::private_dir::{ensure_private_dir, private, PrivateDirError};

/// The folder under the store's cache folder.
pub const FOLDER: &str = "appstream";
/// The tree in use.
pub const CURRENT: &str = "current";
/// The tree the last replacement took out.
pub const PREVIOUS: &str = "previous";
/// What a tree says of itself.
pub const MANIFEST: &str = "manifest.json";
const STAGING_PREFIX: &str = "staging-";
/// The largest manifest read.
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
/// The deepest a removal goes (a tree is `icons/<origin>/<size>/<name>`).
const REMOVE_DEPTH_MAX: usize = 8;

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// What a tree came from: the package's version, file and checksum, the
/// repository and the key that signed it, when it was extracted, and how
/// many files and bytes it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: String,
    pub filename: String,
    pub sha256: String,
    pub repo: String,
    /// The primary key's fingerprint, as gpgv gave it.
    pub fingerprint: String,
    /// Seconds since the epoch.
    pub extracted_at: u64,
    pub files: u64,
    pub bytes: u64,
}

/// `appstream/`, checked and held.
#[derive(Debug)]
pub struct AppstreamDir {
    fd: OwnedFd,
    uid: u32,
}

impl AppstreamDir {
    /// Made if missing, opened without following a link and checked to be
    /// the user's own and closed to others.
    pub fn open(cache: &CacheFolder) -> Result<Self, PrivateDirError> {
        let path = cache.path().join(FOLDER);
        let fd = ensure_private_dir(cache.fd(), FOLDER, cache.uid(), &path)?;
        Ok(Self {
            fd,
            uid: cache.uid(),
        })
    }

    /// Removes every `staging-*` entry: what a killed run left.
    pub fn clean_leftovers(&self) -> io::Result<()> {
        for name in names(self.fd.as_fd())? {
            if name.to_bytes().starts_with(STAGING_PREFIX.as_bytes()) {
                remove_entry(&self.fd, name.as_c_str(), 0)?;
            }
        }
        Ok(())
    }

    /// `current/manifest.json`, when `current/` is a private folder of the
    /// user's and the manifest a regular file of theirs, not writable by
    /// others, within its bound and of the right shape. `None` otherwise.
    pub fn current_manifest(&self) -> Option<Manifest> {
        let current = open_private(&self.fd, CURRENT, self.uid).ok()?;
        read_manifest(&current, self.uid)
    }

    /// A new, empty staging folder.
    pub fn staging(&self) -> io::Result<Staging<'_>> {
        let name = format!("{STAGING_PREFIX}{}", random_hex()?);
        rustix::fs::mkdirat(&self.fd, name.as_str(), Mode::from_raw_mode(DIR_MODE))?;
        let root = match open_private(&self.fd, &name, self.uid) {
            Ok(root) => root,
            Err(why) => {
                let _ = remove_entry(&self.fd, &name, 0);
                return Err(why);
            }
        };
        Ok(Staging {
            parent: self,
            name,
            root,
            dirs: BTreeMap::new(),
            done: false,
        })
    }
}

/// The tree in use, opened for reading: `current/` held, and its manifest.
#[derive(Debug)]
pub struct CurrentTree {
    fd: OwnedFd,
    uid: u32,
    manifest: Manifest,
}

impl CurrentTree {
    /// `appstream/current/` of `cache` and its manifest, each checked as
    /// [`AppstreamDir::current_manifest`] does; nothing is made. `None` when
    /// there is none, or anything is refused.
    pub fn open(cache: &CacheFolder) -> Option<Self> {
        let uid = cache.uid();
        let appstream = open_private(cache.fd(), FOLDER, uid).ok()?;
        let fd = open_private(&appstream, CURRENT, uid).ok()?;
        let manifest = read_manifest(&fd, uid)?;
        Some(Self { fd, uid, manifest })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The user the tree belongs to.
    pub fn uid(&self) -> u32 {
        self.uid
    }

    /// `xml/`, the catalogs, opened and checked like the tree; `None` when
    /// it is missing or refused.
    pub fn xml(&self) -> Option<OwnedFd> {
        open_private(&self.fd, "xml", self.uid).ok()
    }

    /// `icons/`, their cached icons, the same way.
    pub fn icons(&self) -> Option<OwnedFd> {
        open_private(&self.fd, "icons", self.uid).ok()
    }
}

/// The manifest of the tree `current`: a regular file of `uid`'s, not
/// writable by others, within its bound and of the right shape.
fn read_manifest(current: &OwnedFd, uid: u32) -> Option<Manifest> {
    let fd = rustix::fs::openat(
        current,
        MANIFEST,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let stat = rustix::fs::fstat(&fd).ok()?;
    let regular = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile;
    if !regular || stat.st_uid != uid || stat.st_mode & 0o022 != 0 {
        return None;
    }
    let mut text = Vec::new();
    File::from(fd)
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut text)
        .ok()?;
    if text.len() as u64 > MAX_MANIFEST_BYTES {
        return None;
    }
    serde_json::from_slice(&text).ok()
}

/// Opens the folder `name` in `dir` without following a link, and checks
/// it is `uid`'s and closed to others.
fn open_private(dir: impl AsFd, name: &str, uid: u32) -> io::Result<OwnedFd> {
    let fd = rustix::fs::openat(dir, name, dir_flags(), Mode::empty())?;
    let stat = rustix::fs::fstat(&fd)?;
    if !private(&stat, uid) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(fd)
}

/// A tree being written. Dropped before [`commit`](Self::commit), it is
/// removed.
pub struct Staging<'a> {
    parent: &'a AppstreamDir,
    name: String,
    root: OwnedFd,
    /// The folders made in it, by their path in the tree.
    dirs: BTreeMap<String, OwnedFd>,
    done: bool,
}

impl Staging<'_> {
    /// The folder `path` of the tree (`xml`, `icons/<origin>/<size>`), each
    /// part made 0700 when it is not yet.
    fn dir(&mut self, path: &str) -> io::Result<BorrowedFd<'_>> {
        let mut made = String::new();
        for part in path.split('/') {
            let above = made.clone();
            if !made.is_empty() {
                made.push('/');
            }
            made.push_str(part);
            if self.dirs.contains_key(&made) {
                continue;
            }
            let parent = match self.dirs.get(&above) {
                Some(fd) => fd.as_fd(),
                None => self.root.as_fd(),
            };
            rustix::fs::mkdirat(parent, part, Mode::from_raw_mode(DIR_MODE))?;
            let fd = open_private(parent, part, self.parent.uid)?;
            self.dirs.insert(made.clone(), fd);
        }
        Ok(self.dirs[path].as_fd())
    }

    /// A new file `name` in the folder `path` of the tree (`""` for the
    /// top): created exclusively, without following a link, 0600.
    pub fn create_file(&mut self, path: &str, name: &str) -> io::Result<File> {
        let dir = if path.is_empty() {
            self.root.as_fd()
        } else {
            self.dir(path)?
        };
        let fd = rustix::fs::openat(
            dir,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(FILE_MODE),
        )?;
        Ok(File::from(fd))
    }

    /// Writes the manifest, flushes the tree, and swaps it in as
    /// `current/`; the old one becomes `previous/` (the one before is
    /// removed first).
    pub fn commit(mut self, manifest: &Manifest) -> io::Result<()> {
        let text = serde_json::to_vec_pretty(manifest)?;
        let mut file = self.create_file("", MANIFEST)?;
        io::Write::write_all(&mut file, &text)?;
        drop(file);
        rustix::fs::syncfs(&self.root)?;
        let parent = &self.parent.fd;
        remove_entry(parent, PREVIOUS, 0)?;
        match rustix::fs::renameat_with(
            parent,
            self.name.as_str(),
            parent,
            CURRENT,
            RenameFlags::EXCHANGE,
        ) {
            Ok(()) => {
                // The staging name now holds the old tree.
                self.done = true;
                let kept = rustix::fs::renameat_with(
                    parent,
                    self.name.as_str(),
                    parent,
                    PREVIOUS,
                    RenameFlags::NOREPLACE,
                );
                if kept.is_err() {
                    remove_entry(parent, &self.name, 0)?;
                }
            }
            Err(Errno::NOENT) => {
                rustix::fs::renameat_with(
                    parent,
                    self.name.as_str(),
                    parent,
                    CURRENT,
                    RenameFlags::NOREPLACE,
                )?;
                self.done = true;
            }
            Err(errno) => return Err(errno.into()),
        }
        rustix::fs::fsync(parent)?;
        Ok(())
    }
}

impl Drop for Staging<'_> {
    fn drop(&mut self) {
        if !self.done {
            let _ = remove_entry(&self.parent.fd, &self.name, 0);
        }
    }
}

/// 16 hex digits from `getrandom`.
fn random_hex() -> io::Result<String> {
    let mut bytes = [0u8; 8];
    let mut filled = 0;
    while filled < bytes.len() {
        match rustix::rand::getrandom(&mut bytes[filled..], rustix::rand::GetRandomFlags::empty()) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            Ok(count) => filled += count,
            Err(Errno::INTR) => {}
            Err(errno) => return Err(errno.into()),
        }
    }
    Ok(crate::hex::hex(&bytes))
}

/// The names in `dir`, `.` and `..` left out, read before anything is
/// removed.
fn names(dir: BorrowedFd<'_>) -> io::Result<Vec<CString>> {
    let mut names = Vec::new();
    let mut entries = rustix::fs::Dir::read_from(dir)?;
    while let Some(entry) = entries.read() {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_bytes() != b"." && name.to_bytes() != b".." {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

/// Removes `name` from `dir` when it is there: a folder is opened without
/// following a link, emptied, then removed; anything else, a link included,
/// is unlinked itself. At most [`REMOVE_DEPTH_MAX`] folders deep.
fn remove_entry(
    dir: &OwnedFd,
    name: impl rustix::path::Arg + Copy,
    depth: usize,
) -> io::Result<()> {
    if depth >= REMOVE_DEPTH_MAX {
        return Err(io::Error::other("too deep"));
    }
    let stat = match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(()),
        Err(errno) => return Err(errno.into()),
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(errno) => Err(errno.into()),
        };
    }
    let sub = rustix::fs::openat(dir, name, dir_flags(), Mode::empty())?;
    let held = rustix::fs::fstat(&sub)?;
    if (held.st_dev, held.st_ino) != (stat.st_dev, stat.st_ino) {
        return Err(io::Error::other("replaced while removed"));
    }
    for child in names(sub.as_fd())? {
        remove_entry(&sub, child.as_c_str(), depth + 1)?;
    }
    rustix::fs::unlinkat(dir, name, AtFlags::REMOVEDIR)?;
    Ok(())
}
