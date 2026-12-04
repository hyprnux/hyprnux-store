//! The build's output folder, `/var/cache/hyprnux-store/built/<id>/`, as
//! `install_aur` checks it before anything reads a byte of a package
//! (`docs/privileged-helper.md` section 9.7, step 4).
//!
//! Root reads only metadata here, by descriptor: the folder chain from `/`
//! (owner and write bits at each step, never through a link), each file by
//! `openat` with `O_NOFOLLOW | O_NONBLOCK` and its `fstat`, and the
//! record, `build.json`, as closed JSON ([`BuildRecord`]). The packages'
//! bytes are hashed, never parsed: the checker parses them, without root.
//!
//! Refusals, in the order they are checked:
//!
//! - the folder is gone: `build_check`, `expired` (an output is removed
//!   after its install or once it expired);
//! - the folder, the record or a file is a link, not a folder or regular
//!   file, not the expected owner's, of another mode (the record and the
//!   packages exactly 0644), with another link count than 1, or the folder
//!   holds another name than the record and its files: `unsafe_install`;
//! - the record does not read: `unsafe_install`;
//! - the record is another person's: `build_check`, `other_user`;
//! - the record's time or the folder's is more than
//!   [`OUTPUT_MAX_AGE_SECS`] old, or ahead of now: `build_check`,
//!   `expired`;
//! - a requested file is not in the record, or its sha256 (the request's,
//!   the record's, and the one computed here) differs: `changed`;
//! - a file over [`OUTPUT_FILE_MAX_BYTES`], the files over
//!   [`OUTPUT_MAX_BYTES`] in all, or a file that does not read to its end:
//!   `unsafe_install` (the build never exports one);
//! - a size other than the record's: `changed`.

use std::ffi::OsStr;
use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use sha2::{Digest, Sha256};

use super::protocol::{
    AurDetail, AurReason, AurRefusal, AurRefusalCode, OUTPUT_FILE_MAX_BYTES, OUTPUT_MAX_BYTES,
};
use super::record::{BuildRecord, OUTPUT_MAX_AGE_SECS, RECORD_FILE, RECORD_MAX_BYTES};
use super::request::BuiltFile;
use crate::backend::pacman::argv::BUILT_DIR;
use crate::helper::root::{check_dir, open_dir_at, DirRefused, HelperRoot};
use crate::helper::run_dir::{names, still_there};
use crate::ident::{PackageFileName, Sha256Hex, TransactionId};

/// The mode of every file in the output folder.
pub const OUTPUT_FILE_MODE: u32 = 0o644;

/// One requested file, checked: its descriptor (read again from its start
/// by the checker), its computed sha256 and size.
#[derive(Debug)]
pub struct OutputFile {
    pub name: PackageFileName,
    pub fd: OwnedFd,
    pub sha256: Sha256Hex,
    pub size: u64,
}

/// The checked output folder: its descriptor, the record, and the
/// requested files in the request's order.
#[derive(Debug)]
pub struct Output {
    pub id: TransactionId,
    dir: OwnedFd,
    /// `built/`, which holds `<id>/`.
    parent: OwnedFd,
    here: PathBuf,
    pub record: BuildRecord,
    pub files: Vec<OutputFile>,
}

fn refusal(
    code: AurRefusalCode,
    reason: Option<AurReason>,
    file: Option<usize>,
) -> Box<AurRefusal> {
    Box::new(AurRefusal {
        code,
        detail: AurDetail {
            reason,
            file: file.and_then(|file| u32::try_from(file).ok()),
            ..AurDetail::default()
        },
    })
}

fn unsafe_install(file: Option<usize>) -> Box<AurRefusal> {
    refusal(AurRefusalCode::UnsafeInstall, None, file)
}

fn build_check(reason: AurReason, file: Option<usize>) -> Box<AurRefusal> {
    refusal(AurRefusalCode::BuildCheck, Some(reason), file)
}

fn changed(file: Option<usize>) -> Box<AurRefusal> {
    refusal(AurRefusalCode::Changed, None, file)
}

/// How a file of the output folder is opened: read only, never through a
/// link, never blocking (a FIFO put there must not hang root), never
/// inherited.
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

/// Opens `name` in `dir` and holds it to the output's file rule: a regular
/// file of `owner`, exactly [`OUTPUT_FILE_MODE`], one link.
fn open_file(dir: impl AsFd, name: &str, owner: u32) -> Result<(OwnedFd, Stat), ()> {
    let fd = rustix::fs::openat(dir, name, FILE_FLAGS, Mode::empty()).map_err(drop)?;
    let stat = rustix::fs::fstat(&fd).map_err(drop)?;
    let good = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
        && stat.st_uid == owner
        && stat.st_mode & 0o7777 == OUTPUT_FILE_MODE
        && stat.st_nlink == 1;
    if good {
        Ok((fd, stat))
    } else {
        Err(())
    }
}

/// The sha256 of what `fd` holds from its start, reading at most `max`
/// bytes; `None` past it or on a read error.
fn sha256_of(fd: &OwnedFd, max: u64) -> Option<(Sha256Hex, u64)> {
    let mut file = std::fs::File::from(fd.try_clone().ok()?);
    rustix::fs::seek(&file, rustix::fs::SeekFrom::Start(0)).ok()?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(why) if why.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        total += n as u64;
        if total > max {
            return None;
        }
        hash.update(&buf[..n]);
    }
    Some((Sha256Hex::from_bytes(hash.finalize().into()), total))
}

/// Whether a time in seconds since the epoch is within
/// [`OUTPUT_MAX_AGE_SECS`] before `now`, and not after it.
fn fresh(time: u64, now: u64) -> bool {
    time <= now && now - time <= OUTPUT_MAX_AGE_SECS
}

/// Checks the output folder of build `id` for `caller`'s install of
/// `request`, at `now` (seconds since the epoch).
pub fn check(
    root: &HelperRoot,
    id: &TransactionId,
    request: &[BuiltFile],
    caller: u32,
    now: u64,
) -> Result<Output, Box<AurRefusal>> {
    let built_here = root.base().join(BUILT_DIR.trim_start_matches('/'));
    let parent = match root.open_dir(Path::new(BUILT_DIR)) {
        Ok(dir) => dir,
        Err(DirRefused::Missing(_)) => return Err(build_check(AurReason::Expired, None)),
        Err(_) => return Err(unsafe_install(None)),
    };
    let here = built_here.join(id.as_str());
    let dir = match open_dir_at(&parent, OsStr::new(id.as_str()), &here) {
        Ok(dir) => dir,
        Err(DirRefused::Missing(_)) => return Err(build_check(AurReason::Expired, None)),
        Err(_) => return Err(unsafe_install(None)),
    };
    let dir_stat = check_dir(&dir, &here, root.owner()).map_err(|_| unsafe_install(None))?;

    let (record_fd, record_stat) =
        open_file(&dir, RECORD_FILE, root.owner()).map_err(|()| unsafe_install(None))?;
    if record_stat.st_size < 0 || record_stat.st_size as u64 > RECORD_MAX_BYTES {
        return Err(unsafe_install(None));
    }
    let mut bytes = Vec::new();
    std::fs::File::from(record_fd)
        .take(RECORD_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unsafe_install(None))?;
    let record = BuildRecord::parse(&bytes).map_err(|_| unsafe_install(None))?;

    // The name set: the record and its files, nothing else.
    let mut want: Vec<&str> = record.files().map(PackageFileName::as_str).collect();
    want.push(RECORD_FILE);
    want.sort_unstable();
    let mut have = names(dir.as_fd()).map_err(|_| unsafe_install(None))?;
    have.sort_unstable();
    let same = have.len() == want.len()
        && have
            .iter()
            .zip(&want)
            .all(|(have, want)| have.to_bytes() == want.as_bytes());
    if !same {
        return Err(unsafe_install(None));
    }

    if record.uid != caller {
        return Err(build_check(AurReason::OtherUser, None));
    }
    let dir_time = u64::try_from(dir_stat.st_mtime).unwrap_or(u64::MAX);
    if !fresh(record.time, now) || !fresh(dir_time, now) {
        return Err(build_check(AurReason::Expired, None));
    }

    let mut files = Vec::with_capacity(request.len());
    let mut total: u64 = 0;
    for (index, wanted) in request.iter().enumerate() {
        let file = Some(index);
        let Some((_, package)) = record.package(&wanted.name) else {
            return Err(changed(file));
        };
        if package.sha256 != wanted.sha256 {
            return Err(changed(file));
        }
        let (fd, stat) = open_file(&dir, wanted.name.as_str(), root.owner())
            .map_err(|()| unsafe_install(file))?;
        let size = u64::try_from(stat.st_size).map_err(|_| unsafe_install(file))?;
        total = total.saturating_add(size);
        if size > OUTPUT_FILE_MAX_BYTES || total > OUTPUT_MAX_BYTES {
            return Err(unsafe_install(file));
        }
        if size != package.size {
            return Err(changed(file));
        }
        let Some((sha256, read)) = sha256_of(&fd, size) else {
            return Err(unsafe_install(file));
        };
        if read != size || sha256 != wanted.sha256 {
            return Err(changed(file));
        }
        files.push(OutputFile {
            name: wanted.name.clone(),
            fd,
            sha256,
            size,
        });
    }
    Ok(Output {
        id: id.clone(),
        dir,
        parent,
        here,
        record,
        files,
    })
}

impl Output {
    /// Removes the output folder after the install's result (step 10):
    /// each entry unlinked by name from the folder held (none is a folder:
    /// the check found only regular files), then the folder itself while
    /// `<id>` still leads to it. `Err` leaves what is left as it is.
    pub fn remove(self) -> Result<(), Errno> {
        drop(self.files);
        for name in names(self.dir.as_fd())? {
            match rustix::fs::unlinkat(&self.dir, &*name, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(errno) => return Err(errno),
            }
        }
        let held = rustix::fs::fstat(&self.dir)?;
        let name = OsStr::new(self.id.as_str());
        still_there(self.parent.as_fd(), name, &held, &self.here).map_err(|_| Errno::STALE)?;
        rustix::fs::unlinkat(&self.parent, name, AtFlags::REMOVEDIR)
    }
}

#[cfg(test)]
mod tests;
