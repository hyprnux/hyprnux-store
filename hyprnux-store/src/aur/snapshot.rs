//! A recipe's snapshot, unpacked in memory for its review
//! (`docs/privileged-helper.md` 9.4, `docs/architecture.md` section 5).
//! Pure: bytes in, files out; nothing is written, run or followed.
//!
//! The AUR serves each recipe as cgit's `tar.gz` of its git repository:
//! an optional pax global header (git's commit comment), the folder named
//! after the base, and the recipe's files directly in it. Anything else is
//! refused whole, never skipped:
//!
//! - **Sizes**: at most [`SNAPSHOT_MAX_BYTES`] of gzip (the download's own
//!   cap) and [`TAR_MAX_BYTES`] once inflated, counted as it inflates (a
//!   gzip bomb stops there); at most [`ENTRIES_MAX`] tar entries,
//!   [`RECIPE_FILES_MAX`] files, [`RECIPE_FILE_MAX_BYTES`] per file and
//!   [`RECIPE_NODE_MAX_BYTES`] together: the build request's own caps.
//! - **Entries**: regular files only, and the base's one folder. A symbolic
//!   or hard link, a device, a fifo, a sparse file, a GNU long name and a
//!   pax header for one entry are refused; a pax global header only as the
//!   first entry, with no data past one block. The tar is read raw: no
//!   extension changes a path or a size.
//! - **Paths**: exactly `<base>/<name>`, with `<name>` a [`RecipeFileName`]
//!   (one plain component: no `/`, no `..`, not absolute, not `.`), no name
//!   twice. A deeper path is a subfolder, refused in v1.
//! - **Required**: a `PKGBUILD` and a `.SRCINFO`.
//!
//! Each file keeps its bytes and their sha256: the review shows the bytes,
//! and the build sends them only while the sha256 still matches.
//!
//! **The commit.** git's global header says which commit the snapshot is
//! (`comment=<40 hex digits>`). It is kept as data ([`Snapshot::commit`]),
//! read strictly (one `comment` record of exactly 40 lowercase hex digits)
//! and only to be noted in the store's own list of installs; a header that
//! is absent or says anything else gives `None`, never a refusal: the
//! snapshot is checked, reviewed and built the same.

use std::cell::Cell;
use std::io::{self, Read};
use std::rc::Rc;

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tar::EntryType;

use crate::helper::aur::protocol::{
    RECIPE_FILES_MAX, RECIPE_FILE_MAX_BYTES, RECIPE_NODE_MAX_BYTES,
};
use crate::ident::{AurBase, CommitId, RecipeFileName, Sha256Hex};

/// The most bytes of a snapshot's `tar.gz` (the download's cap): a recipe
/// holds at most 2 MiB of files, so a larger download is no recipe the
/// build would take.
pub const SNAPSHOT_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// The most tar bytes read out of the gzip: the files' cap, a header block
/// and padding for each entry, the end blocks, and the last record's
/// padding (`git archive` writes 10240-byte records).
pub const TAR_MAX_BYTES: u64 = RECIPE_NODE_MAX_BYTES + (ENTRIES_MAX as u64 + 2) * 1024 + 10240;
/// The most tar entries: the files, the folder and a global header.
pub const ENTRIES_MAX: usize = RECIPE_FILES_MAX + 2;
/// The largest pax global header taken (git writes one 52-byte record).
const GLOBAL_HEADER_MAX: u64 = 512;
/// The files every snapshot holds.
pub const REQUIRED: [&str; 2] = ["PKGBUILD", ".SRCINFO"];

/// One file of a snapshot.
#[derive(Clone, PartialEq, Eq)]
pub struct SnapshotFile {
    pub name: RecipeFileName,
    pub bytes: Vec<u8>,
    pub sha256: Sha256Hex,
}

impl std::fmt::Debug for SnapshotFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SnapshotFile({}, {} bytes)", self.name, self.bytes.len())
    }
}

impl SnapshotFile {
    pub fn new(name: RecipeFileName, bytes: Vec<u8>) -> Self {
        let sha256 = Sha256Hex::from_bytes(Sha256::digest(&bytes).into());
        Self {
            name,
            bytes,
            sha256,
        }
    }
}

/// A snapshot's files, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    files: Vec<SnapshotFile>,
    commit: Option<CommitId>,
}

impl Snapshot {
    /// Sorted by name, each once.
    pub fn files(&self) -> &[SnapshotFile] {
        &self.files
    }

    pub fn file(&self, name: &str) -> Option<&SnapshotFile> {
        self.files.iter().find(|file| file.name.as_str() == name)
    }

    /// The commit git's global header names, when it names exactly one.
    pub fn commit(&self) -> Option<CommitId> {
        self.commit
    }

    /// The `.SRCINFO`'s bytes (there is always one).
    pub fn srcinfo(&self) -> &[u8] {
        self.file(".SRCINFO").map_or(&[], |file| &file.bytes)
    }

    /// `files` as a snapshot, sorted, with none of [`unpack`]'s checks.
    #[cfg(test)]
    pub fn of_files(mut files: Vec<SnapshotFile>) -> Self {
        files.sort_by(|a, b| a.name.cmp(&b.name));
        Self {
            files,
            commit: None,
        }
    }

    #[cfg(test)]
    pub fn at_commit(mut self, commit: CommitId) -> Self {
        self.commit = Some(commit);
        self
    }
}

/// Why a snapshot was refused whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotRefusal {
    #[error("the download is over its cap")]
    CompressedTooLarge,
    #[error("the archive inflates past its cap")]
    TooLarge,
    #[error("not gzip, or a broken stream")]
    Gzip,
    #[error("a broken tar")]
    Tar,
    #[error("too many entries")]
    TooManyEntries,
    #[error("too many files")]
    TooManyFiles,
    #[error("a file over its cap")]
    FileTooLarge,
    #[error("the files together over their cap")]
    RecipeTooLarge,
    #[error("a symbolic or hard link")]
    Link,
    #[error("a subfolder")]
    Subfolder,
    #[error("a path outside the base's folder")]
    Path,
    #[error("a file name the build does not take")]
    Name,
    #[error("an entry that is not a file or a folder")]
    Kind,
    #[error("a file given twice")]
    Duplicate,
    #[error("no PKGBUILD or no .SRCINFO")]
    Missing,
}

/// Unpacks `gz`, the snapshot of `base` (see the module docs).
pub fn unpack(gz: &[u8], base: &AurBase) -> Result<Snapshot, SnapshotRefusal> {
    if gz.len() as u64 > SNAPSHOT_MAX_BYTES {
        return Err(SnapshotRefusal::CompressedTooLarge);
    }
    if !gz.starts_with(&[0x1f, 0x8b]) {
        return Err(SnapshotRefusal::Gzip);
    }
    let stop = Rc::new(Cell::new(None));
    let inflated = Limited {
        inner: GzDecoder::new(gz),
        left: TAR_MAX_BYTES,
        stop: Rc::clone(&stop),
    };
    // An error the inflating reader set says why; any other is the tar's.
    let failed = |_: io::Error| stop.get().unwrap_or(SnapshotRefusal::Tar);
    let mut archive = tar::Archive::new(inflated);
    let mut files: Vec<SnapshotFile> = Vec::new();
    let mut total = 0u64;
    let mut entries = 0usize;
    let mut commit = None;
    for entry in archive.entries().map_err(failed)?.raw(true) {
        let mut entry = entry.map_err(failed)?;
        entries += 1;
        if entries > ENTRIES_MAX {
            return Err(SnapshotRefusal::TooManyEntries);
        }
        let size = entry.size();
        match entry.header().entry_type() {
            EntryType::Regular => {}
            EntryType::XGlobalHeader if entries == 1 && size <= GLOBAL_HEADER_MAX => {
                let mut record = Vec::with_capacity(size as usize);
                (&mut entry)
                    .take(size)
                    .read_to_end(&mut record)
                    .map_err(failed)?;
                commit = commit_of(&record);
                continue;
            }
            EntryType::Directory => {
                if size != 0 {
                    return Err(SnapshotRefusal::Kind);
                }
                match place(&entry.path_bytes(), base)? {
                    Place::Folder => continue,
                    Place::File(_) => return Err(SnapshotRefusal::Subfolder),
                }
            }
            EntryType::Link | EntryType::Symlink => return Err(SnapshotRefusal::Link),
            _ => return Err(SnapshotRefusal::Kind),
        }
        let name = match place(&entry.path_bytes(), base)? {
            Place::File(name) => name,
            Place::Folder => return Err(SnapshotRefusal::Kind),
        };
        if files.iter().any(|file| file.name == name) {
            return Err(SnapshotRefusal::Duplicate);
        }
        if files.len() == RECIPE_FILES_MAX {
            return Err(SnapshotRefusal::TooManyFiles);
        }
        if size > RECIPE_FILE_MAX_BYTES {
            return Err(SnapshotRefusal::FileTooLarge);
        }
        total += size;
        if total > RECIPE_NODE_MAX_BYTES {
            return Err(SnapshotRefusal::RecipeTooLarge);
        }
        let mut bytes = Vec::with_capacity(size as usize);
        (&mut entry)
            .take(size)
            .read_to_end(&mut bytes)
            .map_err(failed)?;
        if bytes.len() as u64 != size {
            return Err(SnapshotRefusal::Tar);
        }
        files.push(SnapshotFile::new(name, bytes));
    }
    // The rest of the stream is read to its end, so that a truncated or
    // damaged gzip (its checksum) is caught, within the cap.
    io::copy(&mut archive.into_inner(), &mut io::sink()).map_err(failed)?;
    if REQUIRED
        .iter()
        .any(|required| !files.iter().any(|file| file.name.as_str() == *required))
    {
        return Err(SnapshotRefusal::Missing);
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Snapshot { files, commit })
}

/// The commit a pax global header names: its records are `<length> <key>=
/// <value>\n`, and exactly one is `comment`, whose value is 40 lowercase hex
/// digits (git's SHA-1 commit id). Anything else is `None`.
fn commit_of(header: &[u8]) -> Option<CommitId> {
    let mut rest = header;
    let mut comment: Option<&[u8]> = None;
    while !rest.is_empty() {
        let space = rest.iter().position(|byte| *byte == b' ')?;
        let digits = &rest[..space];
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let length: usize = std::str::from_utf8(digits).ok()?.parse().ok()?;
        if length <= space + 1 || length > rest.len() {
            return None;
        }
        let record = rest[space + 1..length].strip_suffix(b"\n")?;
        rest = &rest[length..];
        if let Some(value) = record.strip_prefix(b"comment=") {
            if comment.replace(value).is_some() {
                return None;
            }
        }
    }
    let text = std::str::from_utf8(comment?).ok()?;
    if text.len() != 40 {
        return None;
    }
    text.parse().ok()
}

/// Where a tar path is.
enum Place {
    /// `<base>/`, or `<base>` alone.
    Folder,
    File(RecipeFileName),
}

/// `<base>/` or `<base>/<name>`, and nothing else.
fn place(path: &[u8], base: &AurBase) -> Result<Place, SnapshotRefusal> {
    let path = std::str::from_utf8(path).map_err(|_| SnapshotRefusal::Path)?;
    if path.starts_with('/') {
        return Err(SnapshotRefusal::Path);
    }
    let mut parts = path.split('/');
    if parts.next() != Some(base.as_str()) {
        return Err(SnapshotRefusal::Path);
    }
    let rest: Vec<&str> = parts.collect();
    match rest.as_slice() {
        [] | [""] => Ok(Place::Folder),
        [name] | [name, ""] if *name == ".." || *name == "." => Err(SnapshotRefusal::Path),
        [name] => name
            .parse()
            .map(Place::File)
            .map_err(|_| SnapshotRefusal::Name),
        [_, ""] => Err(SnapshotRefusal::Subfolder),
        more if more.contains(&"..") => Err(SnapshotRefusal::Path),
        _ => Err(SnapshotRefusal::Subfolder),
    }
}

/// The gzip reader, which fails when more than `left` bytes come out of it
/// or when the stream is broken, and says which in `stop`.
struct Limited<R> {
    inner: R,
    left: u64,
    stop: Rc<Cell<Option<SnapshotRefusal>>>,
}

impl<R: Read> Limited<R> {
    fn inflate(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf).inspect_err(|_| {
            self.stop.set(Some(SnapshotRefusal::Gzip));
        })
    }
}

impl<R: Read> Read for Limited<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return match self.inflate(&mut [0u8; 1])? {
                0 => Ok(0),
                _ => {
                    self.stop.set(Some(SnapshotRefusal::TooLarge));
                    Err(io::Error::other("the inflated size is over its bound"))
                }
            };
        }
        let room = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.inflate(&mut buf[..room])?;
        self.left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests;
