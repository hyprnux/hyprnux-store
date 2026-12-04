//! What root reads out of a `Contained` step's tree (`docs/privileged-helper.md`
//! section 9.3, "How root collects it"), once the step's scope has ended:
//! the only bytes that cross from a container to the host.
//!
//! 1. R, the tree's owner, from the `fstat` of the tree's root folder: a
//!    range nspawn picks ([`container_range`]).
//! 2. `hyprnux/export`, opened from the tree's descriptor with `openat2`
//!    and `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS |
//!    RESOLVE_NO_XDEV`: a folder of R's, 0700.
//! 3. Its names, each in the step's closed set ([`Expect`]); a set that is
//!    not exactly the one expected refuses.
//! 4. Each entry opened `O_RDONLY | O_NOFOLLOW | O_NONBLOCK`: a regular
//!    file of R's, `nlink` 1, within its cap.
//! 5. Each copied as opaque bytes, hashed on the way, into the work or
//!    output folder (`O_CREAT | O_EXCL | O_NOFOLLOW`, root 0644). A fetched
//!    `file-<i>` lands under its declared file name, its recipe sum checked
//!    during the copy. `commit-<i>` and `tree-<i>` are read as a
//!    [`GitObjectId`], nothing more.
//!
//! Root parses nothing else from the tree.

use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::fs::{FileType, Mode, OFlags, ResolveFlags, Stat};
use rustix::io::Errno;
use sha2::{Digest, Sha256, Sha512};

use super::blake2b::Blake2b512;
use super::Stop;
use crate::helper::aur::protocol::{AurReason, AurRefusalCode};
use crate::ident::{GitObjectId, PackageFileName, RecipeFileName, Sha256Hex, SourceSum};

/// The export folder's path in a tree.
pub const EXPORT: &str = super::paths::EXPORT_IN_TREE;

/// The lowest uid range nspawn picks for `--private-users=pick`.
pub const RANGE_FIRST: u32 = 0x0008_0000;
/// The highest.
pub const RANGE_LAST: u32 = 0x6fff_0000;
/// A range's size.
pub const RANGE_SIZE: u32 = 0x0001_0000;

/// A fetched file or bundle's cap.
pub const SOURCE_MAX: u64 = 2 << 30;
/// An evaluation's `.SRCINFO` cap.
pub const SRCINFO_MAX: u64 = 256 << 10;
/// A built package's cap.
pub const PACKAGE_MAX: u64 = 2 << 30;
/// The most packages one `Build` exports.
pub const PACKAGES_MAX: usize = 16;
/// More entries than any export has: 32 remote sources, 3 files for a
/// git one, of which a build has at most 16.
const ENTRIES_MAX: usize = 96;
/// The bytes of one git object name file: 64 hex digits at most.
const OBJECT_MAX: u64 = 64;

const COPY_CHUNK: usize = 1 << 20;

/// A declared remote source of a `Fetch`, by its index in the node's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchSource {
    pub index: usize,
    pub kind: FetchKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchKind {
    /// A tarball: stored as `name`. `sum`: the recipe's own, checked;
    /// `None` for a source the build pins (no sum, `SKIP` or a weak one):
    /// root's sha256 of the copied bytes is then the pin `build_plan`
    /// lists on its own line, under the plan's one confirmation.
    File {
        name: RecipeFileName,
        sum: Option<SourceSum>,
    },
    /// A `-git` source: a bundle, its commit and tree.
    Git,
}

/// What a step may export.
#[derive(Debug, Clone, Copy)]
pub enum Expect<'a> {
    Fetch(&'a [FetchSource]),
    Evaluate,
    Build,
}

/// A fetched source, copied out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    /// `sha256`: of the bytes copied, whatever the recipe's sum (the pin
    /// of a source with none).
    File {
        index: usize,
        bytes: u64,
        sha256: Sha256Hex,
    },
    Git {
        index: usize,
        bundle_sha256: Sha256Hex,
        bundle_bytes: u64,
        commit: GitObjectId,
        tree: GitObjectId,
    },
}

/// A built package, copied out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    pub file: PackageFileName,
    pub sha256: Sha256Hex,
    pub size: u64,
}

/// What a step exported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Collected {
    Fetch(Vec<Fetched>),
    /// `.SRCINFO`'s bytes, for the checker.
    Evaluate(Vec<u8>),
    Build(Vec<Exported>),
}

/// The export is not what a step exports: `build_failed`, `export`.
fn export_refused() -> Stop {
    Stop::refused(AurRefusalCode::BuildFailed, Some(AurReason::Export))
}

fn failed(reason: AurReason) -> Stop {
    Stop::refused(AurRefusalCode::BuildFailed, Some(reason))
}

fn internal(what: &str, errno: Errno) -> Stop {
    Stop::Internal(format!("{what}: {errno}"))
}

/// Step 1: the tree's owner, a range nspawn picks: at least
/// [`RANGE_FIRST`], at most [`RANGE_LAST`], a multiple of [`RANGE_SIZE`].
pub fn container_range(tree: BorrowedFd<'_>) -> Result<u32, Stop> {
    let stat = rustix::fs::fstat(tree).map_err(|errno| internal("the tree", errno))?;
    check_range(stat.st_uid).ok_or_else(export_refused)
}

pub fn check_range(uid: u32) -> Option<u32> {
    ((RANGE_FIRST..=RANGE_LAST).contains(&uid) && uid.is_multiple_of(RANGE_SIZE)).then_some(uid)
}

/// Steps 2 to 5 for the tree held at `tree`, owned by `owner` (R), into
/// `dest`. `budget` is what is left of the build's cap for this kind
/// (sources or output); it is lowered by what was copied.
pub fn collect(
    tree: BorrowedFd<'_>,
    owner: u32,
    expect: Expect<'_>,
    dest: BorrowedFd<'_>,
    budget: &mut u64,
) -> Result<Collected, Stop> {
    let export = open_export(tree, owner)?;
    let names = names(export.as_fd())?;
    match expect {
        Expect::Fetch(sources) => fetch(export.as_fd(), owner, sources, &names, dest, budget),
        Expect::Evaluate => {
            if names != ["srcinfo"] {
                return Err(export_refused());
            }
            let (file, stat) = open_entry(export.as_fd(), "srcinfo", owner)?;
            if stat.st_size as u64 > SRCINFO_MAX {
                return Err(export_refused());
            }
            let mut bytes = Vec::new();
            (&file)
                .take(SRCINFO_MAX + 1)
                .read_to_end(&mut bytes)
                .map_err(|why| Stop::Internal(format!("the srcinfo: {why}")))?;
            if bytes.len() as u64 != stat.st_size as u64 {
                return Err(export_refused());
            }
            Ok(Collected::Evaluate(bytes))
        }
        Expect::Build => build(export.as_fd(), owner, &names, dest, budget),
    }
}

/// Step 2.
fn open_export(tree: BorrowedFd<'_>, owner: u32) -> Result<OwnedFd, Stop> {
    let resolve = ResolveFlags::BENEATH
        | ResolveFlags::NO_SYMLINKS
        | ResolveFlags::NO_MAGICLINKS
        | ResolveFlags::NO_XDEV;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let export = match rustix::fs::openat2(tree, EXPORT, flags, Mode::empty(), resolve) {
        Ok(fd) => fd,
        Err(Errno::NOENT | Errno::LOOP | Errno::NOTDIR | Errno::XDEV) => {
            return Err(export_refused())
        }
        Err(errno) => return Err(internal("the export", errno)),
    };
    let stat = rustix::fs::fstat(&export).map_err(|errno| internal("the export", errno))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
        || stat.st_uid != owner
        || stat.st_mode & 0o7777 != 0o700
    {
        return Err(export_refused());
    }
    Ok(export)
}

/// Step 3's list, sorted; a name that is not UTF-8 refuses.
fn names(dir: BorrowedFd<'_>) -> Result<Vec<String>, Stop> {
    let mut names = Vec::new();
    let mut entries =
        rustix::fs::Dir::read_from(dir).map_err(|errno| internal("the export", errno))?;
    while let Some(entry) = entries.read() {
        let entry = entry.map_err(|errno| internal("the export", errno))?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        let name = std::str::from_utf8(name).map_err(|_| export_refused())?;
        names.push(name.to_owned());
        // More entries than any step exports: stop reading.
        if names.len() > ENTRIES_MAX {
            return Err(export_refused());
        }
    }
    names.sort();
    Ok(names)
}

/// Step 4: `name` (already in the step's closed set) as a regular file of
/// `owner`'s with one link.
fn open_entry(dir: BorrowedFd<'_>, name: &str, owner: u32) -> Result<(std::fs::File, Stat), Stop> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match rustix::fs::openat(dir, name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::LOOP | Errno::NOENT | Errno::NXIO) => return Err(export_refused()),
        Err(errno) => return Err(internal("an export file", errno)),
    };
    let stat = rustix::fs::fstat(&fd).map_err(|errno| internal("an export file", errno))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_uid != owner
        || stat.st_nlink != 1
    {
        return Err(export_refused());
    }
    Ok((std::fs::File::from(fd), stat))
}

/// A fetched file's sha256 and, when the recipe has one, the recipe's sum
/// of the same kind, both computed over the bytes copied.
fn source_sums(
    from: &std::fs::File,
    size: u64,
    dest: BorrowedFd<'_>,
    name: &str,
    want: Option<&SourceSum>,
) -> Result<(Sha256Hex, Option<SourceSum>), Stop> {
    let mut sha256 = Sha256::new();
    let mut sha512 = matches!(want, Some(SourceSum::Sha512(_))).then(Sha512::new);
    let mut b2 = matches!(want, Some(SourceSum::B2(_))).then(Blake2b512::new);
    copy(from, size, dest, name, &mut |bytes| {
        sha256.update(bytes);
        if let Some(hash) = sha512.as_mut() {
            hash.update(bytes);
        }
        if let Some(hash) = b2.as_mut() {
            hash.update(bytes);
        }
    })?;
    let sha256: [u8; 32] = sha256.finalize().into();
    let got = match want {
        None => None,
        Some(SourceSum::Sha256(_)) => Some(SourceSum::Sha256(sha256)),
        Some(SourceSum::Sha512(_)) => sha512.map(|hash| SourceSum::Sha512(hash.finalize().into())),
        Some(SourceSum::B2(_)) => b2.map(|hash| SourceSum::B2(hash.finalize())),
    };
    Ok((Sha256Hex::from_bytes(sha256), got))
}

/// A copy and its sha256.
fn copy_sha256(
    from: &std::fs::File,
    size: u64,
    dest: BorrowedFd<'_>,
    name: &str,
) -> Result<Sha256Hex, Stop> {
    let mut hash = Sha256::new();
    copy(from, size, dest, name, &mut |bytes| hash.update(bytes))?;
    Ok(Sha256Hex::from_bytes(hash.finalize().into()))
}

/// Step 5: `size` bytes of `from` into the new file `name` in `dest`,
/// each piece given to `feed`. A file that is not `size` bytes long
/// refuses.
fn copy(
    mut from: &std::fs::File,
    size: u64,
    dest: BorrowedFd<'_>,
    name: &str,
    feed: &mut dyn FnMut(&[u8]),
) -> Result<(), Stop> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = match rustix::fs::openat(dest, name, flags, Mode::from_raw_mode(0o644)) {
        Ok(fd) => fd,
        // Two exports of one name (two nodes' packages): refused.
        Err(Errno::EXIST | Errno::LOOP) => return Err(export_refused()),
        Err(errno) => return Err(internal("a copy", errno)),
    };
    rustix::fs::fchmod(&fd, Mode::from_raw_mode(0o644)).map_err(|e| internal("a copy", e))?;
    let mut out = std::fs::File::from(fd);
    let mut buf = vec![0u8; COPY_CHUNK];
    let mut copied = 0u64;
    loop {
        let read = from
            .read(&mut buf)
            .map_err(|why| Stop::Internal(format!("reading an export file: {why}")))?;
        if read == 0 {
            break;
        }
        copied += read as u64;
        if copied > size {
            return Err(export_refused());
        }
        feed(&buf[..read]);
        out.write_all(&buf[..read])
            .map_err(|why| Stop::Internal(format!("writing a copy: {why}")))?;
    }
    if copied != size {
        return Err(export_refused());
    }
    Ok(())
}

/// Takes `size` from `budget`, or refuses with `reason`.
fn spend(budget: &mut u64, size: u64, reason: AurReason) -> Result<(), Stop> {
    *budget = budget.checked_sub(size).ok_or_else(|| failed(reason))?;
    Ok(())
}

fn fetch(
    export: BorrowedFd<'_>,
    owner: u32,
    sources: &[FetchSource],
    names: &[String],
    dest: BorrowedFd<'_>,
    budget: &mut u64,
) -> Result<Collected, Stop> {
    // The names this step must export, exactly.
    let mut want: Vec<String> = Vec::new();
    for source in sources {
        let i = source.index;
        match source.kind {
            FetchKind::File { .. } => want.push(format!("file-{i}")),
            FetchKind::Git => want.extend([
                format!("bundle-{i}"),
                format!("commit-{i}"),
                format!("tree-{i}"),
            ]),
        }
    }
    want.sort();
    if names.iter().any(|name| !want.contains(name)) {
        return Err(export_refused());
    }
    let mut fetched = Vec::with_capacity(sources.len());
    for source in sources {
        let i = source.index;
        match &source.kind {
            FetchKind::File { name, sum } => {
                if !names.contains(&format!("file-{i}")) {
                    return Err(failed(AurReason::FetchFailed));
                }
                let (file, stat) = open_entry(export, &format!("file-{i}"), owner)?;
                let size = stat.st_size as u64;
                if size > SOURCE_MAX {
                    return Err(failed(AurReason::SourceTooLarge));
                }
                spend(budget, size, AurReason::SourceTooLarge)?;
                let (sha256, got) = source_sums(&file, size, dest, name.as_str(), sum.as_ref())?;
                if got != *sum {
                    return Err(failed(AurReason::SourceChecksum));
                }
                fetched.push(Fetched::File {
                    index: i,
                    bytes: size,
                    sha256,
                });
            }
            FetchKind::Git => {
                let bundle = format!("bundle-{i}");
                if [&bundle, &format!("commit-{i}"), &format!("tree-{i}")]
                    .iter()
                    .any(|name| !names.contains(name))
                {
                    return Err(failed(AurReason::GitFetchFailed));
                }
                let commit = object(export, &format!("commit-{i}"), owner)?;
                let tree = object(export, &format!("tree-{i}"), owner)?;
                if !commit.same_format(&tree) {
                    return Err(export_refused());
                }
                let (file, stat) = open_entry(export, &bundle, owner)?;
                let size = stat.st_size as u64;
                if size > SOURCE_MAX {
                    return Err(failed(AurReason::SourceTooLarge));
                }
                spend(budget, size, AurReason::SourceTooLarge)?;
                let bundle_sha256 = copy_sha256(&file, size, dest, &bundle)?;
                fetched.push(Fetched::Git {
                    index: i,
                    bundle_sha256,
                    bundle_bytes: size,
                    commit,
                    tree,
                });
            }
        }
    }
    Ok(Collected::Fetch(fetched))
}

/// Step 5's `commit-<i>` and `tree-<i>`: a [`GitObjectId`], nothing more.
fn object(export: BorrowedFd<'_>, name: &str, owner: u32) -> Result<GitObjectId, Stop> {
    let (file, stat) = open_entry(export, name, owner)?;
    if stat.st_size as u64 > OBJECT_MAX {
        return Err(export_refused());
    }
    let mut bytes = Vec::new();
    (&file)
        .take(OBJECT_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|why| Stop::Internal(format!("{name}: {why}")))?;
    std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(export_refused)
}

fn build(
    export: BorrowedFd<'_>,
    owner: u32,
    names: &[String],
    dest: BorrowedFd<'_>,
    budget: &mut u64,
) -> Result<Collected, Stop> {
    if names.is_empty() || names.len() > PACKAGES_MAX {
        return Err(export_refused());
    }
    let mut exported = Vec::with_capacity(names.len());
    for name in names {
        let file: PackageFileName = name.parse().map_err(|_| export_refused())?;
        if !name.ends_with(".pkg.tar.zst") {
            return Err(export_refused());
        }
        let (from, stat) = open_entry(export, name, owner)?;
        let size = stat.st_size as u64;
        if size > PACKAGE_MAX {
            return Err(export_refused());
        }
        spend(budget, size, AurReason::Export)?;
        let sha256 = copy_sha256(&from, size, dest, name)?;
        exported.push(Exported { file, sha256, size });
    }
    Ok(Collected::Build(exported))
}

#[cfg(test)]
mod tests;
