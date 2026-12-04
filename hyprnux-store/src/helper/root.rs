//! Where the helper's own files are: the system's folders, owned by root,
//! or (debug and test builds only) a sandbox standing in for `/`, owned by
//! whoever runs it.
//!
//! The same descriptor code runs in both; only the starting folder and the
//! expected owner change. A release build has [`HelperRoot::system`] alone:
//! the sandbox constructor and its name are not compiled in
//! (scripts/check-release-no-sim.sh looks for [`SANDBOX_WITNESS`]).

use std::ffi::OsStr;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

use hyprnux_policy::{owned_and_not_writable, Untrusted};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;

#[cfg(any(test, debug_assertions))]
use super::exit::Exit;

/// The owner of everything the helper trusts or makes on the system.
pub const ROOT_UID: u32 = 0;
/// The group of every folder the helper makes on the system.
pub const ROOT_GID: u32 = 0;

/// In every build that has [`HelperRoot::sandbox`]: a release check greps
/// the helper's binaries for it.
#[cfg(any(test, debug_assertions))]
const SANDBOX_WITNESS: &str = "HelperRoot::sandbox: debug-only sandbox compiled in";

/// The folder the helper's absolute paths start from, and the owner (and,
/// for the folders it makes, the group) every folder and file it checks
/// must have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperRoot {
    base: PathBuf,
    owner: u32,
    group: u32,
}

/// Why a sandbox cannot stand in for `/`. Either way nothing is read: the
/// seam refuses, it never falls back to the system.
#[cfg(any(test, debug_assertions))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SandboxRefused {
    /// A sandbox seen as uid 0 (exit 9, like a test variable as root).
    #[error("a sandbox root as uid 0")]
    AsRoot,
    #[error("the sandbox root is not an absolute, normalized path")]
    NotAbsolute,
}

#[cfg(any(test, debug_assertions))]
impl SandboxRefused {
    pub fn exit(self) -> Exit {
        match self {
            Self::AsRoot => Exit::TestVariableAsRoot,
            Self::NotAbsolute => Exit::Internal,
        }
    }
}

/// Why a folder of the helper's was refused, and where.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DirRefused {
    #[error("{0}: no such folder")]
    Missing(PathBuf),
    #[error("{0}: a symbolic link")]
    Symlink(PathBuf),
    #[error("{0}: not a folder")]
    NotADirectory(PathBuf),
    #[error("{0}: {1}")]
    Untrusted(PathBuf, Untrusted),
    #[error("{0}: not an absolute, normalized path")]
    BadPath(PathBuf),
    #[error("{0}: error {1}")]
    Io(PathBuf, i32),
}

impl HelperRoot {
    /// `/`, owned by root, group root.
    pub fn system() -> Self {
        Self {
            base: PathBuf::from("/"),
            owner: ROOT_UID,
            group: ROOT_GID,
        }
    }

    /// Debug and test builds only: `base` stands in for `/`, and the files
    /// and folders below it must belong to `euid`, the process's effective
    /// uid (and the folders it makes to its effective gid). Refused as uid
    /// 0.
    #[cfg(any(test, debug_assertions))]
    pub fn sandbox(base: &Path, euid: u32) -> Result<Self, SandboxRefused> {
        // Kept in the binary whatever the optimizer proves, so the release
        // check can grep for it.
        std::hint::black_box(SANDBOX_WITNESS);
        if euid == ROOT_UID {
            return Err(SandboxRefused::AsRoot);
        }
        if normal_parts(base).is_none() {
            return Err(SandboxRefused::NotAbsolute);
        }
        Ok(Self {
            base: base.to_owned(),
            owner: euid,
            group: rustix::process::getegid().as_raw(),
        })
    }

    /// The sandbox `base` as the effective user's: what the app's seams
    /// (`SystemRoot::trust`, `--qa-editorial-dir`) read root-owned files
    /// under. `None` as uid 0, and always in a release build, where the
    /// sandbox is not compiled in and nothing is read from `base`.
    pub fn sandbox_as_user(base: &Path) -> Option<Self> {
        #[cfg(any(test, debug_assertions))]
        return Self::sandbox(base, rustix::process::geteuid().as_raw()).ok();
        #[cfg(not(any(test, debug_assertions)))]
        {
            let _ = base;
            None
        }
    }

    /// The folder standing in for `/`.
    pub fn base(&self) -> &Path {
        &self.base
    }

    /// The uid every folder and file below [`base`](Self::base) must have.
    pub fn owner(&self) -> u32 {
        self.owner
    }

    /// The gid of the folders the helper makes.
    pub fn group(&self) -> u32 {
        self.group
    }

    /// Opens the folder `path` (absolute, as it is on the system) one part
    /// at a time from [`base`](Self::base), each by `openat` with
    /// `O_DIRECTORY | O_NOFOLLOW` from the descriptor above it, and holds
    /// each one, the base included, to the owner and write-bit rule of
    /// `hyprnux-policy` on its `fstat`. A link anywhere refuses.
    pub fn open_dir(&self, path: &Path) -> Result<OwnedFd, DirRefused> {
        let parts = normal_parts(path).ok_or_else(|| DirRefused::BadPath(path.to_owned()))?;
        let mut here = self.base.clone();
        let mut dir = match rustix::fs::open(&self.base, DIR_FLAGS, Mode::empty()) {
            Ok(fd) => fd,
            Err(errno) => return Err(refused_open(None, self.base.as_os_str(), &here, errno)),
        };
        check_dir(&dir, &here, self.owner)?;
        for part in parts {
            here.push(part);
            dir = open_dir_at(&dir, part, &here)?;
            check_dir(&dir, &here, self.owner)?;
        }
        Ok(dir)
    }
}

/// How the helper opens a folder: for reading its entries, never through a
/// link, never inherited by a child.
pub const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Opens `name` inside `dir` with [`DIR_FLAGS`]; `here` names it in errors.
pub fn open_dir_at(dir: impl AsFd, name: &OsStr, here: &Path) -> Result<OwnedFd, DirRefused> {
    let dir = dir.as_fd();
    rustix::fs::openat(dir, name, DIR_FLAGS, Mode::empty())
        .map_err(|errno| refused_open(Some(dir), name, here, errno))
}

/// What a failed open means. With `O_NOFOLLOW`, a link reads as `ELOOP` or,
/// with `O_DIRECTORY`, as `ENOTDIR`: a `statat` that never follows says
/// which (the open has already failed either way).
pub fn refused_open(
    dir: Option<std::os::fd::BorrowedFd<'_>>,
    name: &OsStr,
    here: &Path,
    errno: Errno,
) -> DirRefused {
    let here = here.to_owned();
    match errno {
        Errno::NOENT => DirRefused::Missing(here),
        Errno::LOOP => DirRefused::Symlink(here),
        Errno::NOTDIR => {
            let stat = match dir {
                Some(dir) => rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW),
                None => rustix::fs::lstat(name),
            };
            if stat.is_ok_and(|st| FileType::from_raw_mode(st.st_mode) == FileType::Symlink) {
                DirRefused::Symlink(here)
            } else {
                DirRefused::NotADirectory(here)
            }
        }
        errno => DirRefused::Io(here, errno.raw_os_error()),
    }
}

/// The `fstat` of an open folder: a folder, owned by `owner`, with no group
/// or other write bit.
pub fn check_dir(dir: impl AsFd, here: &Path, owner: u32) -> Result<Stat, DirRefused> {
    let stat =
        rustix::fs::fstat(dir).map_err(|e| DirRefused::Io(here.to_owned(), e.raw_os_error()))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Err(DirRefused::NotADirectory(here.to_owned()));
    }
    owned_and_not_writable(&stat, owner)
        .map_err(|why| DirRefused::Untrusted(here.to_owned(), why))?;
    Ok(stat)
}

/// The parts of an absolute path with no empty, `.` or `..` part, no
/// trailing slash and no NUL; `None` for any other path. `/` has none.
pub fn normal_parts(path: &Path) -> Option<Vec<&std::ffi::OsStr>> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    let rest = bytes.strip_prefix(b"/")?;
    if rest.is_empty() {
        return Some(Vec::new());
    }
    rest.split(|&b| b == b'/')
        .map(|part| {
            let bad = part.is_empty() || part == b"." || part == b".." || part.contains(&0);
            (!bad).then(|| std::ffi::OsStr::from_bytes(part))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_root_is_slash_owned_by_root() {
        let root = HelperRoot::system();
        assert_eq!(root.base(), Path::new("/"));
        assert_eq!((root.owner(), root.group()), (0, 0));
    }

    /// The packaged build: the owner every check expects is root.
    #[cfg(not(debug_assertions))]
    #[test]
    fn a_release_build_expects_root() {
        assert_eq!(HelperRoot::system().owner(), ROOT_UID);
        assert_eq!(HelperRoot::system().group(), ROOT_GID);
        assert_eq!((ROOT_UID, ROOT_GID), (0, 0));
    }

    #[test]
    fn a_sandbox_is_refused_as_root_or_relative() {
        assert_eq!(
            HelperRoot::sandbox(Path::new("/srv/sandbox"), 0),
            Err(SandboxRefused::AsRoot)
        );
        for bad in ["srv", "", "/srv/../etc", "/srv//x", "/srv/", "/srv/./x"] {
            assert_eq!(
                HelperRoot::sandbox(Path::new(bad), 1000),
                Err(SandboxRefused::NotAbsolute),
                "{bad:?}"
            );
        }
        // As root, the exit of a test variable seen as root.
        assert_eq!(SandboxRefused::AsRoot.exit().code(), 9);
        assert_eq!(SandboxRefused::NotAbsolute.exit(), Exit::Internal);
        let root = HelperRoot::sandbox(Path::new("/srv/sandbox"), 1000).unwrap();
        assert_eq!(
            (root.base(), root.owner()),
            (Path::new("/srv/sandbox"), 1000)
        );
    }

    /// The sandbox as the effective user's: the user's own uid, never root's.
    #[cfg(any(test, debug_assertions))]
    #[test]
    fn a_sandbox_as_user_is_the_effective_users_and_never_root() {
        let euid = rustix::process::geteuid().as_raw();
        let root = HelperRoot::sandbox_as_user(Path::new("/srv/sandbox"));
        if euid == ROOT_UID {
            assert_eq!(root, None);
        } else {
            assert_eq!(
                root,
                Some(HelperRoot::sandbox(Path::new("/srv/sandbox"), euid).unwrap())
            );
        }
        assert_eq!(HelperRoot::sandbox_as_user(Path::new("srv")), None);
    }

    #[test]
    fn normal_parts_reads_absolute_normalized_paths_only() {
        assert_eq!(normal_parts(Path::new("/")), Some(Vec::new()));
        assert_eq!(
            normal_parts(Path::new("/usr/lib")),
            Some(vec![
                std::ffi::OsStr::new("usr"),
                std::ffi::OsStr::new("lib")
            ])
        );
        for bad in ["", "usr", "//usr", "/usr/", "/a/./b", "/a/../b"] {
            assert_eq!(normal_parts(Path::new(bad)), None, "{bad:?}");
        }
    }
}
