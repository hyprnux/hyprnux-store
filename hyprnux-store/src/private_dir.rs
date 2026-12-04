//! A folder private to the user and the files written into it: the folder
//! is opened without following a link and checked (owned by the user, closed
//! to the group and others) before anything is written, and each file is
//! written beside its final name, flushed to disk, and renamed into place.

use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use hyprnux_policy::{owned_and_not_writable, Untrusted};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

/// Why a private folder or a file in it could not be made.
#[derive(Debug)]
pub enum PrivateDirError {
    Io {
        what: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    /// A folder is not what the store made: a link, not a directory, not
    /// ours, or open to others.
    NotPrivate { path: PathBuf },
}

impl PrivateDirError {
    pub(crate) fn io(what: &'static str, path: &Path, source: impl Into<io::Error>) -> Self {
        Self::Io {
            what,
            path: path.to_path_buf(),
            source: source.into(),
        }
    }
}

impl fmt::Display for PrivateDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { what, path, source } => {
                write!(f, "cannot {what} {}: {source}", path.display())
            }
            Self::NotPrivate { path } => write!(
                f,
                "{} is not a private folder of ours (link, wrong owner or open to others)",
                path.display()
            ),
        }
    }
}

impl std::error::Error for PrivateDirError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::NotPrivate { .. } => None,
        }
    }
}

/// Why `$XDG_RUNTIME_DIR` cannot be trusted as the base of the copy.
#[derive(Debug)]
pub enum RuntimeDirError {
    /// Unset or empty.
    Unset,
    NotAbsolute,
    /// Missing, not a directory, or a symbolic link.
    NotADirectory(PathBuf),
    /// Owned by someone else than the current user.
    NotOwned {
        owner: u32,
        expected: u32,
    },
    /// Readable, writable or searchable by the group or others.
    Accessible {
        mode: u32,
    },
    Io(io::Error),
}

impl fmt::Display for RuntimeDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unset => f.write_str("XDG_RUNTIME_DIR is not set"),
            Self::NotAbsolute => f.write_str("XDG_RUNTIME_DIR is not an absolute path"),
            Self::NotADirectory(path) => {
                write!(f, "{} is not a directory (or is a link)", path.display())
            }
            Self::NotOwned { owner, expected } => write!(
                f,
                "XDG_RUNTIME_DIR belongs to uid {owner}, not to uid {expected}"
            ),
            Self::Accessible { mode } => {
                write!(f, "XDG_RUNTIME_DIR is accessible to others (mode {mode:o})")
            }
            Self::Io(err) => write!(f, "XDG_RUNTIME_DIR cannot be read: {err}"),
        }
    }
}

impl std::error::Error for RuntimeDirError {}

/// A verified `$XDG_RUNTIME_DIR`: absolute, a real directory (not a link),
/// owned by the current user, and closed to the group and others. Holds the
/// opened directory, so what was checked is what is used.
#[derive(Debug)]
pub struct RuntimeDir {
    path: PathBuf,
    fd: OwnedFd,
    uid: u32,
}

impl RuntimeDir {
    /// From the process environment, for the current effective user.
    pub fn from_env() -> Result<Self, RuntimeDirError> {
        let value = std::env::var_os("XDG_RUNTIME_DIR");
        Self::from_value(value.as_deref(), rustix::process::geteuid().as_raw())
    }

    /// From a value of `XDG_RUNTIME_DIR` and the uid that must own it (a
    /// parameter so the checks can be tested without changing owners).
    pub fn from_value(value: Option<&OsStr>, uid: u32) -> Result<Self, RuntimeDirError> {
        let value = value
            .filter(|v| !v.is_empty())
            .ok_or(RuntimeDirError::Unset)?;
        let path = Path::new(value);
        // The value follows the shared XDG rule; trust (owner, 0700, no
        // link) is checked here.
        if !hyprnux_appearance::xdg::is_usable(path) {
            return Err(RuntimeDirError::NotAbsolute);
        }
        // Components drop a trailing `/`, which would make the kernel
        // follow a final link.
        let path: PathBuf = path.components().collect();
        let fd =
            rustix::fs::open(&path, dir_flags(), Mode::empty()).map_err(|errno| match errno {
                Errno::LOOP | Errno::NOTDIR | Errno::NOENT => {
                    RuntimeDirError::NotADirectory(path.clone())
                }
                other => RuntimeDirError::Io(other.into()),
            })?;
        let stat = rustix::fs::fstat(&fd).map_err(|e| RuntimeDirError::Io(e.into()))?;
        if !private(&stat, uid) {
            return Err(if stat.st_uid != uid {
                RuntimeDirError::NotOwned {
                    owner: stat.st_uid,
                    expected: uid,
                }
            } else {
                RuntimeDirError::Accessible {
                    mode: stat.st_mode & 0o7777,
                }
            });
        }
        Ok(Self { path, fd, uid })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn fd(&self) -> &OwnedFd {
        &self.fd
    }

    pub(crate) fn uid(&self) -> u32 {
        self.uid
    }

    /// The same folder checked against another owner, to test a folder that
    /// is not ours.
    #[cfg(test)]
    pub(crate) fn with_uid(mut self, uid: u32) -> Self {
        self.uid = uid;
        self
    }
}

fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// The one trust rule for the runtime folder and every folder of the copy:
/// owned by `uid` and closed to the group and others.
pub(crate) fn private(stat: &Stat, uid: u32) -> bool {
    stat.st_uid == uid && stat.st_mode & 0o077 == 0
}

/// `name`, a private directory inside `parent`: created 0700 if missing,
/// opened without following a link, and checked to be a directory owned by
/// `uid` and closed to the group and others.
pub(crate) fn ensure_private_dir(
    parent: &OwnedFd,
    name: &str,
    uid: u32,
    path: &Path,
) -> Result<OwnedFd, PrivateDirError> {
    match rustix::fs::mkdirat(parent, name, Mode::from_raw_mode(DIR_MODE)) {
        Ok(()) => {}
        Err(Errno::EXIST) => {}
        Err(errno) => return Err(PrivateDirError::io("create", path, errno)),
    }
    let fd = rustix::fs::openat(parent, name, dir_flags(), Mode::empty()).map_err(|errno| {
        match errno {
            // A link, or something that is not a directory.
            Errno::LOOP | Errno::NOTDIR => PrivateDirError::NotPrivate {
                path: path.to_path_buf(),
            },
            other => PrivateDirError::io("open", path, other),
        }
    })?;
    let stat = rustix::fs::fstat(&fd).map_err(|e| PrivateDirError::io("inspect", path, e))?;
    if !private(&stat, uid) {
        return Err(PrivateDirError::NotPrivate {
            path: path.to_path_buf(),
        });
    }
    Ok(fd)
}

/// `name`, an existing private directory inside `parent`, opened for
/// reading and never made: not a link, a directory owned by `uid` and closed
/// to the group and others ([`private`]).
pub(crate) fn open_private_dir(parent: &OwnedFd, name: &str, uid: u32) -> io::Result<OwnedFd> {
    let fd = rustix::fs::openat(parent, name, dir_flags(), Mode::empty())?;
    let stat = rustix::fs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory || !private(&stat, uid) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(fd)
}

/// Why the store's folder under one of the user's XDG bases (state, cache)
/// cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum UserFolderError {
    #[error("cannot {what} {}: {source}", path.display())]
    Base {
        what: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    /// The base is not the user's, or others may write to it.
    #[error("{} is not a folder of ours ({})", path.display(), untrusted_word(*why))]
    UntrustedBase { path: PathBuf, why: Untrusted },
    #[error(transparent)]
    Private(#[from] PrivateDirError),
}

fn untrusted_word(why: Untrusted) -> &'static str {
    match why {
        Untrusted::Owner => "another owner",
        Untrusted::Writable => "writable by others",
    }
}

fn base_error(base: &Path, what: &'static str, source: io::Error) -> UserFolderError {
    UserFolderError::Base {
        what,
        path: base.to_path_buf(),
        source,
    }
}

/// `base` opened as a directory and checked to be the user's and not
/// writable by others; nothing is made.
fn open_user_base(base: &Path, uid: u32) -> Result<OwnedFd, UserFolderError> {
    let parent = rustix::fs::open(
        base,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| base_error(base, "open", e.into()))?;
    let stat = rustix::fs::fstat(&parent).map_err(|e| base_error(base, "inspect", e.into()))?;
    owned_and_not_writable(&stat, uid).map_err(|why| UserFolderError::UntrustedBase {
        path: base.to_path_buf(),
        why,
    })?;
    Ok(parent)
}

/// Like [`open_user_folder`], but nothing is made: a missing base or
/// folder is `None`. Every check is on a descriptor, so a folder removed
/// meanwhile is `None` too, never made.
pub(crate) fn open_existing_user_folder(
    base: &Path,
    folder: &str,
    uid: u32,
) -> Result<Option<(PathBuf, OwnedFd)>, UserFolderError> {
    let parent = match open_user_base(base, uid) {
        Ok(parent) => parent,
        Err(UserFolderError::Base { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(None)
        }
        Err(other) => return Err(other),
    };
    let path = base.join(folder);
    let fd = match rustix::fs::openat(&parent, folder, dir_flags(), Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        // A link, or something that is not a directory.
        Err(Errno::LOOP | Errno::NOTDIR) => return Err(PrivateDirError::NotPrivate { path }.into()),
        Err(errno) => return Err(PrivateDirError::io("open", &path, errno).into()),
    };
    let stat = rustix::fs::fstat(&fd).map_err(|e| PrivateDirError::io("inspect", &path, e))?;
    if !private(&stat, uid) {
        return Err(PrivateDirError::NotPrivate { path }.into());
    }
    Ok(Some((path, fd)))
}

/// `folder`, the store's private directory in `base`, an XDG base folder
/// of the user's (`~/.local/state`, `~/.cache`): the user's own layout, so
/// it is made 0700 when missing, may be reached through a link, and must
/// be the user's and not writable by the group or others. Then
/// [`ensure_private_dir`]. The folder's path and descriptor.
pub(crate) fn open_user_folder(
    base: &Path,
    folder: &str,
    uid: u32,
) -> Result<(PathBuf, OwnedFd), UserFolderError> {
    // The XDG rule: a missing base is made 0700.
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(base)
        .map_err(|e| base_error(base, "create", e))?;
    let parent = open_user_base(base, uid)?;
    let path = base.join(folder);
    let fd = ensure_private_dir(&parent, folder, uid, &path)?;
    Ok((path, fd))
}

pub(crate) fn unlink_if_present(
    dir: &OwnedFd,
    name: &str,
    path: &Path,
) -> Result<(), PrivateDirError> {
    match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(errno) => Err(PrivateDirError::io("remove", path, errno)),
    }
}

/// A name beside `name` for the file being written: `.<name>.tmp-<pid>`.
/// [`parse_temp_name`] is its one reader.
pub(crate) fn temp_name(name: &str) -> String {
    format!(".{name}.tmp-{}", std::process::id())
}

/// The `name` a [`temp_name`] was written for, or `None` for any other
/// form. Whether `name` is one the caller writes is for the caller to
/// check.
pub(crate) fn parse_temp_name(temp: &str) -> Option<&str> {
    let (name, pid) = temp.strip_prefix('.')?.rsplit_once(".tmp-")?;
    let ours = !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit());
    ours.then_some(name)
}

/// A file written in full beside its final name, flushed to disk, and not
/// yet renamed into place: removed when dropped, unless it was renamed or
/// kept as the mark of an interrupted pair.
pub(crate) struct TempFile<'a> {
    dir: &'a OwnedFd,
    temp: String,
    name: String,
    path: PathBuf,
    done: bool,
}

impl<'a> TempFile<'a> {
    /// Creates the temporary file exclusively and without following a link,
    /// after removing whatever stale entry bore its name, and runs `fill`
    /// on it; on any error it is removed again.
    pub(crate) fn create<E: From<PrivateDirError>>(
        dir: &'a OwnedFd,
        name: &str,
        dir_path: &Path,
        fill: impl FnOnce(&mut File, &Path) -> Result<(), E>,
    ) -> Result<Self, E> {
        let path = dir_path.join(name);
        let temp = temp_name(name);
        unlink_if_present(dir, &temp, &path)?;
        let fd = rustix::fs::openat(
            dir,
            &temp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(FILE_MODE),
        )
        .map_err(|e| PrivateDirError::io("create", &path, e))?;
        let file = Self {
            dir,
            temp,
            name: name.to_string(),
            path,
            done: false,
        };
        let mut out = File::from(fd);
        fill(&mut out, &file.path)?;
        out.sync_all()
            .map_err(|e| PrivateDirError::io("flush", &file.path, e))?;
        Ok(file)
    }

    /// Renames it over its final name: that replaces a link at the name
    /// itself, never what the link points to.
    pub(crate) fn rename_in(mut self) -> Result<(), PrivateDirError> {
        rustix::fs::renameat(self.dir, &self.temp, self.dir, &self.name)
            .map_err(|e| PrivateDirError::io("replace", &self.path, e))?;
        self.done = true;
        Ok(())
    }

    /// Like [`rename_in`](Self::rename_in), but when the rename fails the
    /// temporary file stays where it is: the caller reads it as the mark of
    /// an interrupted write.
    pub(crate) fn rename_in_or_keep(mut self) -> Result<(), PrivateDirError> {
        let renamed = rustix::fs::renameat(self.dir, &self.temp, self.dir, &self.name)
            .map_err(|e| PrivateDirError::io("replace", &self.path, e));
        // Renamed, or the mark of an interrupted write.
        self.done = true;
        renamed
    }
}

impl Drop for TempFile<'_> {
    fn drop(&mut self) {
        if !self.done {
            let _ = rustix::fs::unlinkat(self.dir, &self.temp, AtFlags::empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;
    use crate::test_support::Scratch;

    fn uid() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    #[test]
    fn the_runtime_dir_is_refused_unless_trustworthy() {
        let scratch = Scratch::new("runtime-checks");
        let base = scratch.path();
        let good = base.join("good");
        fs::create_dir(&good).unwrap();
        fs::set_permissions(&good, fs::Permissions::from_mode(0o700)).unwrap();

        assert!(matches!(
            RuntimeDir::from_value(None, uid()),
            Err(RuntimeDirError::Unset)
        ));
        assert!(matches!(
            RuntimeDir::from_value(Some(OsStr::new("")), uid()),
            Err(RuntimeDirError::Unset)
        ));
        assert!(matches!(
            RuntimeDir::from_value(Some(OsStr::new("run/user/1000")), uid()),
            Err(RuntimeDirError::NotAbsolute)
        ));
        assert!(matches!(
            RuntimeDir::from_value(Some(base.join("missing").as_os_str()), uid()),
            Err(RuntimeDirError::NotADirectory(_))
        ));
        let file = base.join("file");
        fs::write(&file, b"x").unwrap();
        assert!(matches!(
            RuntimeDir::from_value(Some(file.as_os_str()), uid()),
            Err(RuntimeDirError::NotADirectory(_))
        ));
        // A link to a good directory, with and without a trailing slash.
        let link = base.join("link");
        symlink(&good, &link).unwrap();
        assert!(matches!(
            RuntimeDir::from_value(Some(link.as_os_str()), uid()),
            Err(RuntimeDirError::NotADirectory(_))
        ));
        let slashed = format!("{}/", link.display());
        assert!(matches!(
            RuntimeDir::from_value(Some(OsStr::new(&slashed)), uid()),
            Err(RuntimeDirError::NotADirectory(_))
        ));
        // Someone else's.
        assert!(matches!(
            RuntimeDir::from_value(Some(good.as_os_str()), uid() + 1),
            Err(RuntimeDirError::NotOwned { .. })
        ));
        // Open to the group or others, in any bit.
        for mode in [0o750, 0o770, 0o701, 0o705, 0o740, 0o755, 0o777] {
            fs::set_permissions(&good, fs::Permissions::from_mode(mode)).unwrap();
            assert!(
                matches!(
                    RuntimeDir::from_value(Some(good.as_os_str()), uid()),
                    Err(RuntimeDirError::Accessible { .. })
                ),
                "{mode:o}"
            );
        }
        fs::set_permissions(&good, fs::Permissions::from_mode(0o700)).unwrap();
        let ok = RuntimeDir::from_value(Some(good.as_os_str()), uid()).unwrap();
        assert_eq!(ok.path(), good);
        // The same with a trailing slash.
        let slashed = format!("{}/", good.display());
        assert!(RuntimeDir::from_value(Some(OsStr::new(&slashed)), uid()).is_ok());
    }

    /// `from_env` is `from_value` over the process's own variable.
    #[test]
    fn the_runtime_dir_can_come_from_the_environment() {
        let value = std::env::var_os("XDG_RUNTIME_DIR");
        match (
            RuntimeDir::from_env(),
            RuntimeDir::from_value(value.as_deref(), uid()),
        ) {
            (Ok(a), Ok(b)) => assert_eq!(a.path(), b.path()),
            (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string()),
            (a, b) => panic!("{a:?} against {b:?}"),
        }
    }

    #[test]
    fn temp_names_read_back_whatever_the_name_and_nothing_else_reads_as_one() {
        for name in ["core.db", "extra.db.sig", "notes", "local"] {
            assert_eq!(parse_temp_name(&temp_name(name)), Some(name));
        }
        for other in [
            ".core.db.tmp-",
            ".core.db.tmp-12a",
            "core.db.tmp-1",
            ".core.db.new",
        ] {
            assert_eq!(parse_temp_name(other), None, "{other}");
        }
    }

    /// A rename that works leaves the final file; one that fails leaves the
    /// temporary file in place (the mark of an interrupted write), where a
    /// plain drop would have removed it.
    #[test]
    fn rename_in_or_keep_renames_or_keeps_the_temporary_file() {
        use std::io::Write;

        let scratch = Scratch::new("rename-or-keep");
        let base = scratch.path().join("dir");
        fs::create_dir(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
        let dir = RuntimeDir::from_value(Some(base.as_os_str()), uid()).unwrap();
        let write = |name: &str| {
            TempFile::create::<PrivateDirError>(dir.fd(), name, &base, |out, path| {
                out.write_all(b"bytes")
                    .map_err(|e| PrivateDirError::io("write", path, e))
            })
            .unwrap()
        };

        write("good").rename_in_or_keep().unwrap();
        assert_eq!(fs::read(base.join("good")).unwrap(), b"bytes");
        assert!(!base.join(temp_name("good")).exists());

        // A non-empty folder at the final name cannot be replaced.
        fs::create_dir_all(base.join("blocked/inside")).unwrap();
        let err = write("blocked").rename_in_or_keep().unwrap_err();
        assert!(
            matches!(
                err,
                PrivateDirError::Io {
                    what: "replace",
                    ..
                }
            ),
            "{err}"
        );
        assert_eq!(fs::read(base.join(temp_name("blocked"))).unwrap(), b"bytes");

        // The plain rename removes the temporary file on the same failure.
        let err = write("blocked").rename_in().unwrap_err();
        assert!(
            matches!(
                err,
                PrivateDirError::Io {
                    what: "replace",
                    ..
                }
            ),
            "{err}"
        );
        assert!(!base.join(temp_name("blocked")).exists());
    }
}
