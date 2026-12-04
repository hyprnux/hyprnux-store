//! The base commit's namespaces, from root's side (`docs/privileged-helper.md`
//! section 9.3): the base tree's `proc` and `dev` folders opened for its
//! mounts ([`base_mounts`]), and what must hold once it ended, read from
//! the helper's own (the normal) namespaces ([`left_by_commit`]): no mount
//! under the base, and no regular file at `<Base>/dev/null`.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;

use crate::helper::root::{check_dir, open_dir_at};
use crate::process::BaseMounts;

/// The helper's own mount table.
const MOUNTINFO: &str = "/proc/self/mountinfo";
/// The most of it read: far past a system's; a longer one proves nothing.
const MOUNTINFO_MAX: u64 = 16 * 1024 * 1024;

/// The base's `proc` (0555) and `dev` (0755) folders, made when missing
/// (a new base has neither until pacman installs `filesystem`, with these
/// modes), each opened by descriptor with no link followed and held to the
/// owner and write-bit rule; with a copy of the base's own descriptor and
/// its path, by which the commit's thread finds all three again from its
/// own namespace.
pub(super) fn base_mounts(base: &OwnedFd, here: &Path, owner: u32) -> Result<BaseMounts, String> {
    let folder = |name: &str, mode: u32| {
        let path = here.join(name);
        match rustix::fs::mkdirat(base, name, Mode::from_raw_mode(mode)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(errno) => return Err(format!("{}: {errno}", path.display())),
        }
        let dir = open_dir_at(base, OsStr::new(name), &path).map_err(|why| why.to_string())?;
        check_dir(&dir, &path, owner).map_err(|why| why.to_string())?;
        Ok(dir)
    };
    let proc_dir = folder("proc", 0o555)?;
    let dev_dir = folder("dev", 0o755)?;
    let base = rustix::io::fcntl_dupfd_cloexec(base, 0)
        .map_err(|errno| format!("{}: {errno}", here.display()))?;
    Ok(BaseMounts::new(base, here.to_owned(), proc_dir, dev_dir))
}

/// What the base commit left that it must not, read once it ended: a
/// mount at or under `here` in the helper's mount table, or a regular file
/// at `dev/null` in `base` (`here`). `Ok` when neither.
pub(super) fn left_by_commit(base: &OwnedFd, here: &Path) -> Result<(), String> {
    let mut table = Vec::new();
    File::open(MOUNTINFO)
        .and_then(|file| file.take(MOUNTINFO_MAX + 1).read_to_end(&mut table))
        .map_err(|why| format!("{MOUNTINFO}: {why}"))?;
    if table.len() as u64 > MOUNTINFO_MAX {
        return Err(format!("{MOUNTINFO} is past {MOUNTINFO_MAX} bytes"));
    }
    left_in(&table, base, here)
}

/// [`left_by_commit`] on the mount table `mountinfo`.
pub(super) fn left_in(mountinfo: &[u8], base: &OwnedFd, here: &Path) -> Result<(), String> {
    if let Some(point) = mount_under(mountinfo, here) {
        return Err(format!("a mount is left at {}", point.display()));
    }
    if dev_null_is_regular(base)? {
        return Err(format!(
            "{} is a regular file",
            here.join("dev/null").display()
        ));
    }
    Ok(())
}

/// The first mount point of `mountinfo` (`proc(5)`: its fifth field,
/// octal escapes read) at or under `here`.
pub(super) fn mount_under(mountinfo: &[u8], here: &Path) -> Option<PathBuf> {
    mountinfo
        .split(|&byte| byte == b'\n')
        .filter_map(|line| line.split(|&byte| byte == b' ').nth(4))
        .map(|point| PathBuf::from(OsString::from_vec(unescaped(point))))
        .find(|point| point.starts_with(here))
}

/// A mountinfo field with its `\ooo` escapes (space, tab, newline,
/// backslash) read back.
fn unescaped(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut at = 0;
    while at < field.len() {
        let octal = field
            .get(at + 1..at + 4)
            .filter(|digits| field[at] == b'\\' && digits.iter().all(|d| (b'0'..=b'7').contains(d)))
            .map(|d| (d[0] - b'0') * 64 + (d[1] - b'0') * 8 + (d[2] - b'0'));
        match octal {
            Some(byte) => {
                out.push(byte);
                at += 4;
            }
            None => {
                out.push(field[at]);
                at += 1;
            }
        }
    }
    out
}

/// Whether `dev/null` in `base` is a regular file, nothing followed: a
/// write to `/dev/null` with no `/dev` mounted makes one.
pub(super) fn dev_null_is_regular(base: &OwnedFd) -> Result<bool, String> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dev = match rustix::fs::openat(base, "dev", flags, Mode::empty()) {
        Ok(dev) => dev,
        Err(Errno::NOENT) => return Ok(false),
        Err(errno) => return Err(format!("<Base>/dev: {errno}")),
    };
    match rustix::fs::statat(&dev, "null", AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile),
        Err(Errno::NOENT) => Ok(false),
        Err(errno) => Err(format!("<Base>/dev/null: {errno}")),
    }
}
