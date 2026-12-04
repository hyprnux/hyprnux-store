//! The bounded reader of one sync database, a gzip'd tar of
//! `<name>-<version>/desc`, and its entry points: by path for the user's
//! copy ([`SyncIndex`](super::SyncIndex)) and the helper's package details,
//! by descriptor for the root helper's own databases ([`read_database_in`]).
//!
//! The tar is read with the `tar` crate in raw mode, which applies no
//! extension header, while libarchive (libalpm's reader) applies pax ones. So
//! only the entry types whose size both read alike are accepted; see the
//! module docs of [`super`].

use std::cell::Cell;
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{BorrowedFd, OwnedFd};
use std::path::Path;
use std::rc::Rc;

use hyprnux_policy::owned_and_not_writable;
use rustix::fs::{FileType, Mode, OFlags};
use rustix::io::Errno;
use tar::EntryType;

use super::desc;
use super::{
    Bound, CatalogFacts, DbReadError, DbReadKind, PackageDetails, PackageRecord, Skipped,
    MAX_COMPRESSED_BYTES, MAX_DECOMPRESSED_BYTES, MAX_DESC_BYTES, MAX_ENTRIES, MAX_LIST_ITEMS,
};
use crate::ident::{PackageName, RepoName, RepoPkg};

/// What one database held.
pub struct Database {
    pub records: Vec<PackageRecord>,
    /// Parallel to `records` when read with facts, else empty.
    pub facts: Vec<Option<CatalogFacts>>,
    /// The list items the records hold, against [`MAX_LIST_ITEMS`].
    pub items: usize,
    pub skipped: Skipped,
}

/// Opens and reads one database file: without following a link, a regular
/// file, within [`MAX_COMPRESSED_BYTES`], and within `items` list items.
pub(super) fn read_database(
    path: &Path,
    items: usize,
    with_facts: bool,
) -> Result<Database, DbReadKind> {
    let limits = Limits {
        items,
        ..Limits::default()
    };
    read_gzip_tar_with(open_database(path)?, limits, with_facts)
}

/// The root helper's read of its own `<repo>.db`, by descriptor: `sync` is
/// its `db/sync/` folder ([`RunDir::sync`](crate::helper::run_dir::RunDir::sync)),
/// and the file is opened in it without following a link, a regular file of
/// `owner` that no one else may write. Read as the index reads a database,
/// with each package's [`CatalogFacts`] when `with_facts`.
pub fn read_database_in(
    sync: BorrowedFd<'_>,
    repo: &RepoName,
    owner: u32,
    with_facts: bool,
) -> Result<Database, DbReadError> {
    let name = format!("{repo}.db");
    let read = || {
        let limits = Limits::default();
        read_gzip_tar_with(open_database_at(sync, &name, owner)?, limits, with_facts)
    };
    read().map_err(|kind| DbReadError::new(format!("db/sync/{name}"), kind))
}

/// One package of the root helper's own download-step databases, with its
/// details: `<repo>.db` in `sync`, its run folder's `db/sync/`
/// ([`RunDir::sync`](crate::helper::run_dir::RunDir::sync)), opened as
/// [`read_database_in`] opens it, never the user's copy.
///
/// The whole database is walked with the early check's rules (an unsupported
/// tar, a bound or a name listed twice fails the read, an entry under the
/// wrong folder is skipped); only the wanted package is read in detail, and
/// it must say the same name and version in both readings. `Ok(None)`: the
/// database does not list it in a form that is read here.
pub fn read_helper_package(
    sync: BorrowedFd<'_>,
    package: &RepoPkg,
    owner: u32,
) -> Result<Option<PackageDetails>, DbReadError> {
    let name = format!("{}.db", package.repo());
    let read = || {
        let file = open_database_at(sync, &name, owner)?;
        find_details(file, Limits::default(), package.name())
    };
    read().map_err(|kind| DbReadError::new(format!("db/sync/{name}"), kind))
}

/// [`read_helper_package`] by path, with no owner check: tests only.
#[cfg(test)]
pub(crate) fn read_helper_package_in(
    sync_dir: &Path,
    package: &RepoPkg,
) -> Result<Option<PackageDetails>, DbReadError> {
    let path = sync_dir.join(format!("{}.db", package.repo()));
    let read = || find_details(open_database(&path)?, Limits::default(), package.name());
    read().map_err(|kind| DbReadError::new(path.clone(), kind))
}

/// The flags a database is opened with: never through a link, never waiting
/// on a pipe or a device.
const DB_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// Opens one database file without following a link or waiting on a pipe:
/// a regular file within [`MAX_COMPRESSED_BYTES`].
fn open_database(path: &Path) -> Result<impl Read, DbReadKind> {
    let fd = rustix::fs::open(path, DB_FLAGS, Mode::empty()).map_err(open_error)?;
    database_file(fd, None)
}

/// [`open_database`] for `name` in the open folder `dir`, also held to
/// `owner` with no group or other write bit.
fn open_database_at(dir: BorrowedFd<'_>, name: &str, owner: u32) -> Result<impl Read, DbReadKind> {
    let fd = rustix::fs::openat(dir, name, DB_FLAGS, Mode::empty()).map_err(open_error)?;
    database_file(fd, Some(owner))
}

fn open_error(errno: Errno) -> DbReadKind {
    match errno {
        Errno::LOOP => DbReadKind::NotRegularFile,
        other => DbReadKind::Io(other.into()),
    }
}

/// The open file, when it is a regular one within [`MAX_COMPRESSED_BYTES`]
/// (and `owner`'s, not writable by others, when one is given), capped at
/// that size.
fn database_file(fd: OwnedFd, owner: Option<u32>) -> Result<impl Read, DbReadKind> {
    let stat = rustix::fs::fstat(&fd).map_err(|errno| DbReadKind::Io(errno.into()))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(DbReadKind::NotRegularFile);
    }
    if let Some(owner) = owner {
        owned_and_not_writable(&stat, owner).map_err(|_| DbReadKind::NotOwned)?;
    }
    if u64::try_from(stat.st_size).unwrap_or(u64::MAX) > MAX_COMPRESSED_BYTES {
        return Err(DbReadKind::Bound(Bound::CompressedBytes));
    }
    // The file may grow after the check: the cap holds anyway.
    Ok(File::from(fd).take(MAX_COMPRESSED_BYTES))
}

/// The bounds a test can lower; the size of one `desc`, of a line and of a
/// list are small enough to be tested at their real value.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub decompressed: u64,
    pub entries: u64,
    /// List items over all the records of the database.
    pub items: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            decompressed: MAX_DECOMPRESSED_BYTES,
            entries: MAX_ENTRIES,
            items: MAX_LIST_ITEMS,
        }
    }
}

/// Reads a database from a stream: gzip by its magic bytes, then a tar read
/// in memory. See the module docs for the rules.
pub(super) fn read_gzip_tar(source: impl Read, limits: Limits) -> Result<Database, DbReadKind> {
    read_gzip_tar_with(source, limits, false)
}

/// [`read_gzip_tar`], also reading each package's [`CatalogFacts`] when
/// `with_facts`. A package whose facts cannot be taken keeps its record and
/// has `None`, counted in [`Skipped::items`].
pub(super) fn read_gzip_tar_with(
    source: impl Read,
    limits: Limits,
    with_facts: bool,
) -> Result<Database, DbReadKind> {
    let mut records: Vec<PackageRecord> = Vec::new();
    let mut facts: Vec<Option<CatalogFacts>> = Vec::new();
    let mut names: HashSet<PackageName> = HashSet::new();
    let mut skipped = Skipped::default();
    let mut items = 0usize;
    walk_gzip_tar(source, limits, |folder, text| {
        let parsed = desc::parse(text).map_err(DbReadKind::Bound)?;
        let parsed = parsed.filter(|parsed| desc::is_folder_of(folder, &parsed.record));
        desc::count(&parsed, &mut skipped);
        if let Some(parsed) = parsed {
            items += parsed.list_items();
            if items > limits.items {
                return Err(DbReadKind::Bound(Bound::ListItems));
            }
            let record = parsed.record;
            if !names.insert(record.name.clone()) {
                return Err(DbReadKind::Duplicate(record.name));
            }
            if with_facts {
                let read = desc::parse_catalog(text);
                if read.is_none() {
                    skipped.items += 1;
                }
                if let Some(read) = &read {
                    items += read.facts.groups.len() + read.facts.licenses.len();
                    if items > limits.items {
                        return Err(DbReadKind::Bound(Bound::ListItems));
                    }
                }
                facts.push(read.map(|read| read.facts));
            }
            records.push(record);
        }
        Ok(())
    })?;
    Ok(Database {
        records,
        facts,
        items,
        skipped,
    })
}

/// The details of `wanted` in a database stream: every entry is read as
/// [`read_gzip_tar`] reads it (so a name listed twice is refused), and the
/// wanted one, folder checked, is read again with
/// [`desc::parse_details`], which must agree on its name and version.
pub(super) fn find_details(
    source: impl Read,
    limits: Limits,
    wanted: &PackageName,
) -> Result<Option<PackageDetails>, DbReadKind> {
    let mut names: HashSet<PackageName> = HashSet::new();
    let mut found = None;
    walk_gzip_tar(source, limits, |folder, text| {
        let Some(parsed) = desc::parse(text)
            .map_err(DbReadKind::Bound)?
            .filter(|parsed| desc::is_folder_of(folder, &parsed.record))
        else {
            return Ok(());
        };
        let record = parsed.record;
        if !names.insert(record.name.clone()) {
            return Err(DbReadKind::Duplicate(record.name));
        }
        if record.name == *wanted {
            found = desc::parse_details(text)
                .map_err(DbReadKind::Bound)?
                .filter(|details| details.name == record.name && details.version == record.version);
        }
        Ok(())
    })?;
    Ok(found)
}

/// The tar walk both readings share: gzip by its magic bytes, the entry
/// types libalpm reads alike, only `<dir>/desc`, each bounded; `on_desc`
/// gets the folder and the bytes of each `desc`. The stream is then read to
/// its end, so a truncated or damaged gzip is caught.
fn walk_gzip_tar(
    mut source: impl Read,
    limits: Limits,
    mut on_desc: impl FnMut(&[u8], &[u8]) -> Result<(), DbReadKind>,
) -> Result<(), DbReadKind> {
    let mut magic = [0u8; 6];
    let have = read_up_to(&mut source, &mut magic).map_err(DbReadKind::Io)?;
    let head = &magic[..have];
    if !head.starts_with(&[0x1f, 0x8b]) {
        return Err(DbReadKind::Unsupported(compression_of(head)));
    }
    let hit = Rc::new(Cell::new(false));
    let decoded = Limited {
        inner: flate2::read::MultiGzDecoder::new(head.chain(source)),
        left: limits.decompressed,
        hit: Rc::clone(&hit),
    };
    let failed = |why: io::Error| {
        if hit.get() {
            DbReadKind::Bound(Bound::DecompressedBytes)
        } else {
            DbReadKind::Corrupt(why)
        }
    };

    let mut archive = tar::Archive::new(decoded);
    let mut entries = 0u64;
    // Raw: the tar crate applies no extension header, and none is accepted
    // (see below), so the path and the size of an entry are the header's own.
    for entry in archive.entries().map_err(failed)?.raw(true) {
        let mut entry = entry.map_err(failed)?;
        entries += 1;
        if entries > limits.entries {
            return Err(DbReadKind::Bound(Bound::Entries));
        }
        let size = entry.size();
        match entry.header().entry_type() {
            EntryType::Regular => {}
            // Libarchive reads no data for a folder or a link whatever the
            // header says and the tar crate skips what it says: with a size,
            // the two would place the next entry apart.
            EntryType::Directory | EntryType::Link | EntryType::Symlink => {
                if size != 0 {
                    return Err(DbReadKind::Unsupported("folder or link with data"));
                }
                continue;
            }
            // GNU long name or link, pax local or global, Solaris `X`, sparse,
            // device, fifo, contiguous, anything unknown: each changes what
            // the next entry is or how long, in ways not applied here.
            _ => return Err(DbReadKind::Unsupported("tar extension or special entry")),
        }
        let path = entry.path_bytes();
        let Some((folder, file)) = split_entry_path(&path) else {
            continue;
        };
        if file != DbFile::Desc {
            // libalpm merges `depends` and `files` into the package; this
            // reader does not, so what they say (a `%REPLACES%`) is unknown.
            return Err(DbReadKind::Unsupported("depends or files entry"));
        }
        if size > MAX_DESC_BYTES {
            return Err(DbReadKind::Bound(Bound::DescBytes));
        }
        let folder = folder.to_vec();
        drop(path);
        let mut text = Vec::with_capacity(size as usize);
        (&mut entry)
            .take(MAX_DESC_BYTES + 1)
            .read_to_end(&mut text)
            .map_err(failed)?;
        on_desc(&folder, &text)?;
    }

    // The tar stops at its end blocks; the rest of the stream is read to its
    // end so that a truncated or damaged gzip (its checksum) is caught, and
    // counted against the decompressed cap.
    io::copy(&mut archive.into_inner(), &mut io::sink()).map_err(failed)?;
    Ok(())
}

/// The files of an entry folder that libalpm reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DbFile {
    Desc,
    /// `depends` (the pre-merge format) and `files`: merged into the package
    /// by libalpm.
    Split,
}

/// The folder and the file of a tar path that is exactly `<dir>/<file>`
/// with `<file>` one libalpm reads and `<dir>` one plain component: not
/// empty, not `.` or `..`, no control character. Absolute (`/etc/desc`),
/// parent (`../x/desc`) and nested (`a/b/desc`) paths, and any other file
/// name, are `None`.
fn split_entry_path(path: &[u8]) -> Option<(&[u8], DbFile)> {
    let slash = path.iter().position(|byte| *byte == b'/')?;
    let (dir, rest) = (&path[..slash], &path[slash + 1..]);
    let file = match rest {
        b"desc" => DbFile::Desc,
        b"depends" | b"files" => DbFile::Split,
        _ => return None,
    };
    let plain = !dir.is_empty()
        && dir != b"."
        && dir != b".."
        && !dir.iter().any(|byte| byte.is_ascii_control());
    plain.then_some((dir, file))
}

/// The compression a header starts with, by its magic bytes.
fn compression_of(head: &[u8]) -> &'static str {
    if head.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        "zstd"
    } else if head.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0x00]) {
        "xz"
    } else if head.starts_with(b"BZh") {
        "bzip2"
    } else {
        "unknown"
    }
}

/// Reads until `buf` is full or the stream ends; how many bytes came.
fn read_up_to(source: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut have = 0;
    while have < buf.len() {
        match source.read(&mut buf[have..]) {
            Ok(0) => break,
            Ok(n) => have += n,
            Err(why) if why.kind() == io::ErrorKind::Interrupted => {}
            Err(why) => return Err(why),
        }
    }
    Ok(have)
}

/// A reader that fails, and says so in `hit`, when more than `left` bytes
/// come out of it. The flag is how the cause is told after the tar crate
/// has wrapped the error.
struct Limited<R> {
    inner: R,
    left: u64,
    hit: Rc<Cell<bool>>,
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            // Exactly at the cap is fine; one more byte is not.
            return match self.inner.read(&mut [0u8; 1])? {
                0 => Ok(0),
                _ => {
                    self.hit.set(true);
                    Err(io::Error::other("the decompressed size is over its bound"))
                }
            };
        }
        let room = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.inner.read(&mut buf[..room])?;
        self.left -= n as u64;
        Ok(n)
    }
}
