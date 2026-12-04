//! The helper's run folder, `/run/hyprnux-store/<id>/`, and its result file
//! (`docs/privileged-helper.md` sections 5.2 and 7). Every step goes by
//! descriptor from the one above it, never by a path, and never through a
//! link.
//!
//! - The id ([`new_id`]) is 16 random bytes from `getrandom`, in hex, with
//!   no fallback. The recorded fixtures' id ([`RESERVED_ID`]) is refused.
//! - [`RunBase::open`]: `/run`, then `hyprnux-store` (made 0755 if missing,
//!   the only place an existing folder is accepted), each held to the
//!   owner and write-bit rule, `hyprnux-store` also to its group and to
//!   exactly 0755.
//! - [`RunBase::create`]: `<id>` 0711, never reused, then `db/`, `db/sync/`
//!   and `cache/`, each exactly 0711 whatever the umask, and the `db/local`
//!   link to pacman's local database. The [`RunDir`] keeps every
//!   descriptor; file checks get the `cache/` one ([`RunDir::cache`]).
//! - [`RunDir::write_result`]: `<id>.json`, 0644, written under a temporary
//!   name by `O_CREAT | O_EXCL | O_NOFOLLOW`, then renamed without
//!   replacing anything.
//! - [`RunBase::clean_ended`]: removes the run folders of ended
//!   transactions, with the temporary result a killed helper left.
//! - [`RunDir::remove`]: removes the helper's own `<id>/` once its
//!   transaction ended.
//! - [`RunDir::wait_for_runner`]: after a unit, the helper's run lock made
//!   exclusive, which waits for the runner to let go of `<id>/`.
//! - [`RunBase::reopen`] and [`RunBase::reopen_run`]: the commit runner's
//!   way back to `<id>/`, by the same chain, nothing made.
//! - The files of `<id>/` the helper and the runner exchange
//!   ([`RunDir::write_private`], [`RunDir::create_output`],
//!   [`RunDir::read_private`], [`RunDir::take_plan`]): root 0600, made by
//!   `O_CREAT | O_EXCL | O_NOFOLLOW`, read only as regular files of the
//!   owner at exactly that mode.
//!
//! **The run lock.** A run folder is in use while someone holds a `flock`
//! on a descriptor of it:
//!
//! - the helper takes `LOCK_SH | LOCK_NB` on `<id>/` as soon as it opens it,
//!   before any check, and holds it until its [`RunDir`] is dropped. Once
//!   `systemd-run` returned, however it did (its client may die first), it
//!   makes that lock `LOCK_EX` on the same descriptor
//!   ([`RunDir::wait_for_runner`]): this waits for the runner to let go,
//!   and only then is anything read in `<id>/` or the folder removed. A
//!   keyring install that ended installed makes it shared again
//!   ([`RunDir::share_again`]) for the next unit's runner;
//! - the commit runner, which may outlive the helper, opens `<id>/` by the
//!   same chain and takes `LOCK_SH | LOCK_NB` before reading anything. It
//!   then checks that the name still leads to the folder it holds (same
//!   device and inode) and that its `plan` is there, or refuses. It holds
//!   the lock until it has written the result file;
//! - cleanup takes `LOCK_EX | LOCK_NB` and skips any folder it cannot lock.
//!
//! The runner also refuses before any pacman when `<id>.json` or
//! `.<id>.json.tmp` exists (a plan runs once), never makes the folder again,
//! and passes no lock descriptor on (every descriptor is `O_CLOEXEC`).
//!
//! A folder made and not locked yet can be taken by a cleanup in between:
//! its maker then finds it gone or replaced and refuses, it never goes on
//! in a folder it did not check.

use std::cell::Cell;
use std::ffi::{CString, OsStr};
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, FileType, FlockOperation, Mode, OFlags, RenameFlags, Stat};
use rustix::io::Errno;

use super::protocol::{Detail, Reason, Refusal, RefusalCode};
use super::root::{check_dir, open_dir_at, DirRefused, HelperRoot, DIR_FLAGS};
use crate::ident::TransactionId;
use crate::process::{GpgHome, GpgHomeLeaf};

/// The folder `/run` is, as the system has it.
pub const RUN: &str = "/run";
/// The helper's folder in `/run`.
pub const STORE_DIR: &str = "hyprnux-store";
/// Random bytes in an id: 32 hex digits.
pub const ID_BYTES: usize = 16;
/// The recorded fixtures' id: never drawn, never cleaned.
pub const RESERVED_ID: &str = "00112233445566778899aabbccddeeff";
/// `/run/hyprnux-store`'s mode.
pub const BASE_MODE: u32 = 0o755;
/// The mode of `<id>/` and every folder in it: the download user may
/// cross them, never list or write them.
pub const PRIVATE_MODE: u32 = 0o711;
/// The result file's mode.
pub const RESULT_MODE: u32 = 0o644;
/// The mode of the files in `<id>/`.
pub const FILE_MODE: u32 = 0o600;
/// The mode of the keyring repair's throwaway GnuPG folders: gpg wants its
/// home private.
pub const GPG_HOME_MODE: u32 = 0o700;
/// The largest result file read back.
pub const RESULT_MAX: u64 = 1024 * 1024;
/// The deepest folder cleanup goes into below `<id>/`.
pub const CLEAN_DEPTH_MAX: usize = 8;
/// pacman's local database, which `db/local` links to.
const LOCAL_DB: &str = "var/lib/pacman/local";

/// Why the run folder or the result file could not be made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RunDirError {
    #[error("no random bytes: error {0}")]
    Random(i32),
    #[error("drew the reserved fixture id")]
    ReservedId,
    #[error(transparent)]
    Dir(#[from] DirRefused),
    #[error("{0}: group {1}, not {2}")]
    Group(PathBuf, u32, u32),
    #[error("{0}: mode {1:o}, not {2:o}")]
    Mode(PathBuf, u32, u32),
    #[error("{0}: already exists")]
    Exists(PathBuf),
    #[error("{0}: replaced while it was checked")]
    Replaced(PathBuf),
    #[error("{0}: in use")]
    Locked(PathBuf),
    /// A file of the run that is a link, not a regular file, not the
    /// owner's, of another mode, or too large.
    #[error("{0}: not a file of this run")]
    File(PathBuf),
    /// The run already has a result: a plan runs once.
    #[error("{0}: this run already has a result")]
    Ended(PathBuf),
    #[error("{0}: error {1}")]
    Io(PathBuf, i32),
}

impl RunDirError {
    /// The `refused` line, for a folder the helper cannot trust:
    /// `unsafe_install` with `run_folder` (exit 10). `None` for an internal
    /// failure (no random bytes, an I/O error), which answers nothing.
    pub fn refusal(&self) -> Option<Refusal> {
        match self {
            Self::Random(_) | Self::ReservedId | Self::Io(..) | Self::Dir(DirRefused::Io(..)) => {
                None
            }
            _ => Some(Refusal {
                code: RefusalCode::UnsafeInstall,
                detail: Detail {
                    reason: Some(Reason::RunFolder),
                    ..Detail::default()
                },
            }),
        }
    }
}

/// A new id: 16 bytes from `getrandom`, in hex.
pub fn new_id() -> Result<TransactionId, RunDirError> {
    let mut bytes = [0u8; ID_BYTES];
    let mut filled = 0;
    while filled < bytes.len() {
        match rustix::rand::getrandom(&mut bytes[filled..], rustix::rand::GetRandomFlags::empty()) {
            Ok(0) => return Err(RunDirError::Random(0)),
            Ok(count) => filled += count,
            Err(Errno::INTR) => {}
            Err(errno) => return Err(RunDirError::Random(errno.raw_os_error())),
        }
    }
    id_from_bytes(&bytes)
}

/// `bytes` in hex, unless that is [`RESERVED_ID`].
pub fn id_from_bytes(bytes: &[u8; ID_BYTES]) -> Result<TransactionId, RunDirError> {
    let hex = crate::hex::hex(bytes);
    if hex == RESERVED_ID {
        return Err(RunDirError::ReservedId);
    }
    Ok(hex.parse().expect("32 hex digits are a transaction id"))
}

/// Whether `name` is a run folder's name the helper may have made: 32
/// lowercase hex digits, not [`RESERVED_ID`]. Cleanup touches no other.
pub fn is_run_name(name: &[u8]) -> bool {
    name.len() == 2 * ID_BYTES
        && name
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && name != RESERVED_ID.as_bytes()
}

/// `mode`'s permission bits are exactly `want`.
pub fn check_mode(mode: u32, want: u32, here: &Path) -> Result<(), RunDirError> {
    let mode = mode & 0o7777;
    if mode == want {
        Ok(())
    } else {
        Err(RunDirError::Mode(here.to_owned(), mode, want))
    }
}

fn io(here: &Path) -> impl Fn(Errno) -> RunDirError + '_ {
    move |errno| RunDirError::Io(here.to_owned(), errno.raw_os_error())
}

/// Whether `stat` is the same file as `other`.
fn same_file(stat: &Stat, other: &Stat) -> bool {
    stat.st_dev == other.st_dev && stat.st_ino == other.st_ino
}

/// Checks that `name` in `dir`, not followed, is still the file `held` is.
pub(crate) fn still_there(
    dir: BorrowedFd<'_>,
    name: &OsStr,
    held: &Stat,
    here: &Path,
) -> Result<(), RunDirError> {
    match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(now) if same_file(&now, held) => Ok(()),
        Ok(_) | Err(Errno::NOENT) => Err(RunDirError::Replaced(here.to_owned())),
        Err(errno) => Err(io(here)(errno)),
    }
}

/// `/run/hyprnux-store`, open and checked.
#[derive(Debug)]
pub struct RunBase {
    dir: OwnedFd,
    here: PathBuf,
    owner: u32,
    local_db: PathBuf,
}

impl RunBase {
    /// Opens `/run` under `root` and `hyprnux-store` in it, making the
    /// latter 0755 when it is missing.
    pub fn open(root: &HelperRoot) -> Result<Self, RunDirError> {
        Self::open_or_make(root, true)
    }

    /// The commit runner's [`open`](Self::open): the same chain and checks,
    /// and nothing made.
    pub fn reopen(root: &HelperRoot) -> Result<Self, RunDirError> {
        Self::open_or_make(root, false)
    }

    fn open_or_make(root: &HelperRoot, make: bool) -> Result<Self, RunDirError> {
        let run = root.open_dir(Path::new(RUN))?;
        let here = root.base().join(&RUN[1..]).join(STORE_DIR);
        let made = make
            && match rustix::fs::mkdirat(&run, STORE_DIR, Mode::from_raw_mode(BASE_MODE)) {
                Ok(()) => true,
                Err(Errno::EXIST) => false,
                Err(errno) => return Err(io(&here)(errno)),
            };
        let dir = open_dir_at(&run, OsStr::new(STORE_DIR), &here)?;
        if made {
            // The umask took bits away: set them again on what was opened.
            rustix::fs::fchmod(&dir, Mode::from_raw_mode(BASE_MODE)).map_err(io(&here))?;
        }
        let stat = check_dir(&dir, &here, root.owner())?;
        if stat.st_gid != root.group() {
            return Err(RunDirError::Group(here, stat.st_gid, root.group()));
        }
        check_mode(stat.st_mode, BASE_MODE, &here)?;
        Ok(Self {
            dir,
            here,
            owner: root.owner(),
            local_db: root.base().join(LOCAL_DB),
        })
    }

    /// Makes the run folder `<id>/` and its contents, and holds its run
    /// lock. An existing `<id>` refuses: a folder is never reused.
    pub fn create(&self, id: &TransactionId) -> Result<RunDir, RunDirError> {
        let name = OsStr::new(id.as_str());
        let here = self.here.join(name);
        match rustix::fs::mkdirat(&self.dir, name, Mode::from_raw_mode(PRIVATE_MODE)) {
            Ok(()) => {}
            Err(Errno::EXIST) => return Err(RunDirError::Exists(here)),
            Err(errno) => return Err(io(&here)(errno)),
        }
        let dir = open_dir_at(&self.dir, name, &here)?;
        match rustix::fs::flock(&dir, FlockOperation::NonBlockingLockShared) {
            Ok(()) => {}
            Err(Errno::WOULDBLOCK) => return Err(RunDirError::Locked(here)),
            Err(errno) => return Err(io(&here)(errno)),
        }
        let stat = self.make_private(&dir, &here)?;
        still_there(self.dir.as_fd(), name, &stat, &here)?;
        let db = self.child(&dir, "db", &here)?;
        let sync = self.child(&db, "sync", &here.join("db"))?;
        let cache = self.child(&dir, "cache", &here)?;
        rustix::fs::symlinkat(&self.local_db, &db, "local").map_err(io(&here.join("db/local")))?;
        let base = rustix::io::fcntl_dupfd_cloexec(&self.dir, 0).map_err(io(&self.here))?;
        Ok(RunDir {
            id: id.clone(),
            base,
            here,
            owner: self.owner,
            dir,
            db,
            sync,
            cache,
            left: Cell::new(false),
        })
    }

    /// The commit runner's way into `<id>/`: opened from this folder's
    /// descriptor, its run lock taken (`LOCK_SH | LOCK_NB`) before anything
    /// is read, then held to the owner rule and exactly [`PRIVATE_MODE`],
    /// its name checked to still lead to it, and `db/`, `db/sync/` and
    /// `cache/` opened and checked the same way. A run that already has a
    /// result file, or a temporary one, refuses: a plan runs once. Nothing
    /// is made.
    pub fn reopen_run(&self, id: &TransactionId) -> Result<RunDir, RunDirError> {
        let name = OsStr::new(id.as_str());
        let here = self.here.join(name);
        let dir = open_dir_at(&self.dir, name, &here)?;
        match rustix::fs::flock(&dir, FlockOperation::NonBlockingLockShared) {
            Ok(()) => {}
            Err(Errno::WOULDBLOCK) => return Err(RunDirError::Locked(here)),
            Err(errno) => return Err(io(&here)(errno)),
        }
        let stat = check_dir(&dir, &here, self.owner)?;
        check_mode(stat.st_mode, PRIVATE_MODE, &here)?;
        still_there(self.dir.as_fd(), name, &stat, &here)?;
        for ended in [format!("{id}.json"), temporary_name(id)] {
            match rustix::fs::statat(&self.dir, ended.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Err(Errno::NOENT) => {}
                Ok(_) => return Err(RunDirError::Ended(self.here.join(ended))),
                Err(errno) => return Err(io(&here)(errno)),
            }
        }
        let db = self.existing(&dir, "db", &here)?;
        let sync = self.existing(&db, "sync", &here.join("db"))?;
        let cache = self.existing(&dir, "cache", &here)?;
        let base = rustix::io::fcntl_dupfd_cloexec(&self.dir, 0).map_err(io(&self.here))?;
        Ok(RunDir {
            id: id.clone(),
            base,
            here,
            owner: self.owner,
            dir,
            db,
            sync,
            cache,
            left: Cell::new(false),
        })
    }

    /// Opens the folder `name` in `parent`, which must exist, and holds it
    /// to the owner rule and exactly [`PRIVATE_MODE`].
    fn existing(&self, parent: &OwnedFd, name: &str, above: &Path) -> Result<OwnedFd, RunDirError> {
        let here = above.join(name);
        let dir = open_dir_at(parent, OsStr::new(name), &here)?;
        let stat = check_dir(&dir, &here, self.owner)?;
        check_mode(stat.st_mode, PRIVATE_MODE, &here)?;
        still_there(parent.as_fd(), OsStr::new(name), &stat, &here)?;
        Ok(dir)
    }

    /// Makes `name` in `parent`, a new folder, exactly [`PRIVATE_MODE`].
    fn child(&self, parent: &OwnedFd, name: &str, above: &Path) -> Result<OwnedFd, RunDirError> {
        let here = above.join(name);
        match rustix::fs::mkdirat(parent, name, Mode::from_raw_mode(PRIVATE_MODE)) {
            Ok(()) => {}
            Err(Errno::EXIST) => return Err(RunDirError::Exists(here)),
            Err(errno) => return Err(io(&here)(errno)),
        }
        let dir = open_dir_at(parent, OsStr::new(name), &here)?;
        let stat = self.make_private(&dir, &here)?;
        still_there(parent.as_fd(), OsStr::new(name), &stat, &here)?;
        Ok(dir)
    }

    /// Sets `dir` to [`PRIVATE_MODE`] whatever the umask, then holds it to
    /// the owner and write-bit rule and to exactly that mode.
    fn make_private(&self, dir: &OwnedFd, here: &Path) -> Result<Stat, RunDirError> {
        rustix::fs::fchmod(dir, Mode::from_raw_mode(PRIVATE_MODE)).map_err(io(here))?;
        let stat = check_dir(dir, here, self.owner)?;
        check_mode(stat.st_mode, PRIVATE_MODE, here)?;
        Ok(stat)
    }

    /// Reads the result file of the run `id`, ended or not, as the helper
    /// reads its own ([`RunDir::read_result`]): what the app reads back of
    /// a run an earlier session left. Nothing is made, locked or removed.
    pub fn read_result(&self, id: &TransactionId) -> Result<Option<Vec<u8>>, RunDirError> {
        read_result_in(self.dir.as_fd(), &self.here, self.owner, id)
    }

    /// Removes the run folders of ended transactions: each entry whose name
    /// is a run folder's ([`is_run_name`]), opened from this folder's
    /// descriptor without following a link, a folder of the expected
    /// owner, whose run lock it can take exclusively. Anything else is left
    /// as it is. Entries inside are removed by `unlinkat`, links themselves
    /// and never what they point to, down to [`CLEAN_DEPTH_MAX`].
    pub fn clean_ended(&self) -> Result<Cleaned, RunDirError> {
        let mut cleaned = Cleaned::default();
        for name in names(self.dir.as_fd()).map_err(io(&self.here))? {
            if !is_run_name(name.as_bytes()) {
                continue;
            }
            let Ok(id) = name.to_string_lossy().parse::<TransactionId>() else {
                continue;
            };
            match self.clean_one(&id) {
                Ok(()) => cleaned.removed.push(id.to_string()),
                Err(skip) => cleaned.skipped.push((id.to_string(), skip)),
            }
        }
        Ok(cleaned)
    }

    fn clean_one(&self, id: &TransactionId) -> Result<(), Skip> {
        let name = id.as_str();
        let os = OsStr::new(name);
        let here = self.here.join(os);
        let dir = match rustix::fs::openat(&self.dir, name, DIR_FLAGS, Mode::empty()) {
            Ok(dir) => dir,
            Err(Errno::LOOP | Errno::NOTDIR) => return Err(Skip::NotAFolder),
            Err(Errno::NOENT) => return Err(Skip::Gone),
            Err(errno) => return Err(Skip::Io(errno.raw_os_error())),
        };
        let stat = rustix::fs::fstat(&dir).map_err(|e| Skip::Io(e.raw_os_error()))?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            return Err(Skip::NotAFolder);
        }
        if stat.st_uid != self.owner {
            return Err(Skip::Owner);
        }
        match rustix::fs::flock(&dir, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(Errno::WOULDBLOCK) => return Err(Skip::InUse),
            Err(errno) => return Err(Skip::Io(errno.raw_os_error())),
        }
        if still_there(self.dir.as_fd(), os, &stat, &here).is_err() {
            return Err(Skip::Gone);
        }
        empty(&dir, 0)?;
        rustix::fs::unlinkat(&self.dir, name, AtFlags::REMOVEDIR)
            .map_err(|e| Skip::Io(e.raw_os_error()))?;
        // The temporary result a helper killed before its rename left: the
        // link or file itself, never what it leads to. `<id>.json` stays.
        match rustix::fs::unlinkat(&self.dir, temporary_name(id).as_str(), AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(errno) => Err(Skip::Io(errno.raw_os_error())),
        }
    }
}

/// What [`RunBase::clean_ended`] did, by folder name.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cleaned {
    pub removed: Vec<String>,
    pub skipped: Vec<(String, Skip)>,
}

/// Why cleanup left a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// A link, a file or anything but a folder.
    NotAFolder,
    /// Not the expected owner's.
    Owner,
    /// Its run lock is held.
    InUse,
    /// Gone or replaced while it was looked at.
    Gone,
    /// Deeper than [`CLEAN_DEPTH_MAX`].
    TooDeep,
    Io(i32),
}

/// The names in `dir`, `.` and `..` left out, read before anything is
/// removed.
pub(crate) fn names(dir: BorrowedFd<'_>) -> Result<Vec<CString>, Errno> {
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

/// Removes everything in `dir`: a folder is opened without following a
/// link, emptied, then removed; anything else (a link included) is
/// unlinked itself.
fn empty(dir: &OwnedFd, depth: usize) -> Result<(), Skip> {
    if depth >= CLEAN_DEPTH_MAX {
        return Err(Skip::TooDeep);
    }
    let names = names(dir.as_fd()).map_err(|e| Skip::Io(e.raw_os_error()))?;
    for name in names {
        let stat = match rustix::fs::statat(dir, &*name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => continue,
            Err(errno) => return Err(Skip::Io(errno.raw_os_error())),
        };
        if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            let sub = rustix::fs::openat(dir, &*name, DIR_FLAGS, Mode::empty())
                .map_err(|e| Skip::Io(e.raw_os_error()))?;
            let held = rustix::fs::fstat(&sub).map_err(|e| Skip::Io(e.raw_os_error()))?;
            if !same_file(&held, &stat) {
                return Err(Skip::Gone);
            }
            empty(&sub, depth + 1)?;
            rustix::fs::unlinkat(dir, &*name, AtFlags::REMOVEDIR)
        } else {
            rustix::fs::unlinkat(dir, &*name, AtFlags::empty())
        }
        .map_err(|e| Skip::Io(e.raw_os_error()))?;
    }
    Ok(())
}

/// A run folder, made and checked, with its run lock held until it is
/// dropped.
#[derive(Debug)]
pub struct RunDir {
    id: TransactionId,
    /// `/run/hyprnux-store`, for the result file.
    base: OwnedFd,
    here: PathBuf,
    /// The owner every file of the run must have.
    owner: u32,
    /// `<id>/`, which holds the run lock.
    dir: OwnedFd,
    db: OwnedFd,
    sync: OwnedFd,
    cache: OwnedFd,
    /// Set when a unit's end could not leave `<id>/` held by this
    /// descriptor, under its name ([`wait_for_runner`](Self::wait_for_runner),
    /// [`share_again`](Self::share_again)): the folder is no longer this
    /// run's to touch, and [`remove`](Self::remove) leaves it.
    left: Cell<bool>,
}

impl RunDir {
    pub fn id(&self) -> &TransactionId {
        &self.id
    }

    /// `<id>/` as the system names it, for pacman's options.
    pub fn path(&self) -> &Path {
        &self.here
    }

    pub fn dir(&self) -> BorrowedFd<'_> {
        self.dir.as_fd()
    }

    pub fn db(&self) -> BorrowedFd<'_> {
        self.db.as_fd()
    }

    pub fn sync(&self) -> BorrowedFd<'_> {
        self.sync.as_fd()
    }

    /// `cache/`: the file checks read the downloaded files from it.
    pub fn cache(&self) -> BorrowedFd<'_> {
        self.cache.as_fd()
    }

    /// Removes `<id>/` and everything in it, as cleanup does: by
    /// `unlinkat` from the descriptors this folder holds, a link itself and
    /// never what it leads to (`db/local` included), at most
    /// [`CLEAN_DEPTH_MAX`] deep, and `<id>` itself only while its name
    /// still leads to the folder held. The run lock goes with the folder.
    /// Used when the transaction ends before its commit (a refusal, a
    /// cancel), so nothing it downloaded stays, and after a unit once
    /// [`wait_for_runner`](Self::wait_for_runner) holds it. A folder a
    /// unit's end left (see there) is not touched.
    pub fn remove(self) -> Result<(), RunDirError> {
        if self.left.get() {
            return Ok(());
        }
        let skipped = |skip: Skip| match skip {
            Skip::Io(errno) => RunDirError::Io(self.here.clone(), errno),
            _ => RunDirError::Replaced(self.here.clone()),
        };
        empty(&self.dir, 0).map_err(skipped)?;
        let held = rustix::fs::fstat(&self.dir).map_err(io(&self.here))?;
        let name = OsStr::new(self.id.as_str());
        still_there(self.base.as_fd(), name, &held, &self.here)?;
        rustix::fs::unlinkat(&self.base, name, AtFlags::REMOVEDIR).map_err(io(&self.here))
    }

    /// After a unit, however `systemd-run` returned: this descriptor's run
    /// lock made `LOCK_EX`, which blocks until the runner let go of its
    /// `LOCK_SH` (at its end, after its result file). The same descriptor:
    /// a second open of `<id>/` would wait on this one's own shared lock.
    /// `waiting` is called first when the runner still holds the folder.
    ///
    /// **No timer, on purpose.** A commit is never cut, so nothing bounds
    /// this wait but the runner's end: as long as pacman and its hooks
    /// take, not only until the runner's inactivity watchdog. Signals are
    /// blocked in the helper; only `SIGKILL` ends it, and the runner goes
    /// on without it.
    ///
    /// The upgrade is not atomic (flock(2): the shared lock goes first),
    /// and cleanup could take the folder in between. So once `LOCK_EX` is
    /// held, `<id>` must still lead to the folder held. `Err` when it does
    /// not, or when the lock fails: the folder is then left as it is, and
    /// nothing in it is read, unlinked or removed.
    pub fn wait_for_runner(&self, waiting: impl FnOnce()) -> Result<(), RunDirError> {
        let held = self
            .lock_exclusive(waiting)
            .and_then(|()| self.still_named());
        if held.is_err() {
            self.left.set(true);
        }
        held
    }

    fn lock_exclusive(&self, waiting: impl FnOnce()) -> Result<(), RunDirError> {
        match rustix::fs::flock(&self.dir, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(()),
            Err(Errno::WOULDBLOCK) => waiting(),
            Err(errno) => return Err(io(&self.here)(errno)),
        }
        loop {
            match rustix::fs::flock(&self.dir, FlockOperation::LockExclusive) {
                Ok(()) => return Ok(()),
                Err(Errno::INTR) => {}
                Err(errno) => return Err(io(&self.here)(errno)),
            }
        }
    }

    /// After [`wait_for_runner`](Self::wait_for_runner), when the
    /// transaction goes on in `<id>/` (a keyring install that ended
    /// installed): the run lock made shared again on the same descriptor,
    /// so the next unit's runner can take its own, and `<id>` checked to
    /// still lead to the folder held. `Err`: the folder is left, as there.
    pub fn share_again(&self) -> Result<(), RunDirError> {
        let held = match rustix::fs::flock(&self.dir, FlockOperation::NonBlockingLockShared) {
            Ok(()) => self.still_named(),
            Err(Errno::WOULDBLOCK) => Err(RunDirError::Locked(self.here.clone())),
            Err(errno) => Err(io(&self.here)(errno)),
        };
        if held.is_err() {
            self.left.set(true);
        }
        held
    }

    /// `<id>` in `/run/hyprnux-store` still leads to the folder held.
    fn still_named(&self) -> Result<(), RunDirError> {
        let held = rustix::fs::fstat(&self.dir).map_err(io(&self.here))?;
        still_there(
            self.base.as_fd(),
            OsStr::new(self.id.as_str()),
            &held,
            &self.here,
        )
    }

    /// Writes `bytes` to the new file `<id>/name`, root 0600 whatever the
    /// umask, made by `O_CREAT | O_EXCL | O_NOFOLLOW`, and syncs it.
    pub fn write_private(&self, name: &str, bytes: &[u8]) -> Result<(), RunDirError> {
        let here = self.here.join(name);
        let fd = self.create_file(name, OFlags::WRONLY)?;
        let mut file = std::fs::File::from(fd);
        let written = file
            .write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| RunDirError::Io(here, e.raw_os_error().unwrap_or(0)));
        if written.is_err() {
            let _ = rustix::fs::unlinkat(&self.dir, name, AtFlags::empty());
        }
        written
    }

    /// Makes the new, empty folder `<id>/<leaf>` by `mkdirat` (one already
    /// there refuses), root and exactly [`GPG_HOME_MODE`] whatever the
    /// umask, checked on its descriptor and still under its name: the
    /// throwaway home of the keyring repair's `gpg --show-keys`. It goes
    /// with the run folder.
    pub fn make_gpg_home(&self, leaf: GpgHomeLeaf) -> Result<GpgHome, RunDirError> {
        let name = leaf.name();
        let here = self.here.join(name);
        match rustix::fs::mkdirat(&self.dir, name, Mode::from_raw_mode(GPG_HOME_MODE)) {
            Ok(()) => {}
            Err(Errno::EXIST) => return Err(RunDirError::Exists(here)),
            Err(errno) => return Err(io(&here)(errno)),
        }
        let dir = open_dir_at(&self.dir, OsStr::new(name), &here)?;
        rustix::fs::fchmod(&dir, Mode::from_raw_mode(GPG_HOME_MODE)).map_err(io(&here))?;
        let stat = check_dir(&dir, &here, self.owner)?;
        check_mode(stat.st_mode, GPG_HOME_MODE, &here)?;
        still_there(self.dir.as_fd(), OsStr::new(name), &stat, &here)?;
        Ok(GpgHome::of(&self.id, leaf))
    }

    /// Makes the new, empty file `<id>/name`, root 0600, for the unit to
    /// write into, and gives a descriptor that reads it without blocking.
    pub fn create_output(&self, name: &str) -> Result<OwnedFd, RunDirError> {
        self.create_file(name, OFlags::RDONLY.union(OFlags::NONBLOCK))
    }

    fn create_file(&self, name: &str, access: OFlags) -> Result<OwnedFd, RunDirError> {
        let here = self.here.join(name);
        let flags = access
            .union(OFlags::CREATE)
            .union(OFlags::EXCL)
            .union(OFlags::NOFOLLOW)
            .union(OFlags::CLOEXEC);
        let fd = match rustix::fs::openat(&self.dir, name, flags, Mode::RUSR | Mode::WUSR) {
            Ok(fd) => fd,
            Err(Errno::EXIST | Errno::LOOP) => return Err(RunDirError::Exists(here)),
            Err(errno) => return Err(io(&here)(errno)),
        };
        if let Err(errno) = rustix::fs::fchmod(&fd, Mode::from_raw_mode(FILE_MODE)) {
            let _ = rustix::fs::unlinkat(&self.dir, name, AtFlags::empty());
            return Err(io(&here)(errno));
        }
        Ok(fd)
    }

    /// Reads `<id>/name`: a regular file of the owner, exactly 0600, at
    /// most `max` bytes, never through a link. `None` when it is not there.
    pub fn read_private(&self, name: &str, max: u64) -> Result<Option<Vec<u8>>, RunDirError> {
        Ok(self.read_checked(name, max)?.map(|(bytes, _)| bytes))
    }

    /// Reads `<id>/plan` as [`read_private`](Self::read_private) does, then
    /// unlinks it while its name still leads to the file read: a plan is
    /// read once. A missing plan refuses.
    pub fn take_plan(&self, name: &str, max: u64) -> Result<Vec<u8>, RunDirError> {
        let here = self.here.join(name);
        let (bytes, stat) = self
            .read_checked(name, max)?
            .ok_or_else(|| RunDirError::File(here.clone()))?;
        still_there(self.dir.as_fd(), OsStr::new(name), &stat, &here)?;
        rustix::fs::unlinkat(&self.dir, name, AtFlags::empty()).map_err(io(&here))?;
        Ok(bytes)
    }

    fn read_checked(&self, name: &str, max: u64) -> Result<Option<(Vec<u8>, Stat)>, RunDirError> {
        let here = self.here.join(name);
        let flags = OFlags::RDONLY
            .union(OFlags::NOFOLLOW)
            .union(OFlags::CLOEXEC)
            .union(OFlags::NONBLOCK);
        let fd = match rustix::fs::openat(&self.dir, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::LOOP) => return Err(RunDirError::File(here)),
            Err(errno) => return Err(io(&here)(errno)),
        };
        let stat = rustix::fs::fstat(&fd).map_err(io(&here))?;
        let bytes = read_file(fd, &stat, self.owner, FILE_MODE, max)
            .ok_or_else(|| RunDirError::File(here.clone()))?;
        Ok(Some((bytes, stat)))
    }

    /// Unlinks `<id>/name` itself, if it is there.
    pub fn unlink(&self, name: &str) -> Result<(), RunDirError> {
        match rustix::fs::unlinkat(&self.dir, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(errno) => Err(io(&self.here.join(name))(errno)),
        }
    }

    /// Reads the result file `<id>.json` back ([`read_result_in`]). `None`
    /// when the runner wrote none.
    pub fn read_result(&self) -> Result<Option<Vec<u8>>, RunDirError> {
        let store = self.here.parent().unwrap_or(&self.here);
        read_result_in(self.base.as_fd(), store, self.owner, &self.id)
    }

    /// Writes `bytes` to `/run/hyprnux-store/<id>.json`, mode 0644: under a
    /// temporary name made by `O_CREAT | O_EXCL | O_NOFOLLOW`, synced, then
    /// renamed without replacing anything. A name already taken refuses.
    pub fn write_result(&self, bytes: &[u8]) -> Result<(), RunDirError> {
        let name = result_name(&self.id);
        let temporary = temporary_name(&self.id);
        let here = self.here.with_file_name(&temporary);
        let fd = match rustix::fs::openat(
            &self.base,
            temporary.as_str(),
            RESULT_FLAGS,
            Mode::RUSR | Mode::WUSR,
        ) {
            Ok(fd) => fd,
            Err(Errno::EXIST | Errno::LOOP) => return Err(RunDirError::Exists(here)),
            Err(errno) => return Err(io(&here)(errno)),
        };
        let written = rustix::fs::fchmod(&fd, Mode::from_raw_mode(RESULT_MODE))
            .map_err(io(&here))
            .and_then(|()| {
                let mut file = std::fs::File::from(fd);
                file.write_all(bytes)
                    .and_then(|()| file.sync_all())
                    .map_err(|e| RunDirError::Io(here.clone(), e.raw_os_error().unwrap_or(0)))
            })
            .and_then(|()| {
                let target = self.here.with_file_name(&name);
                match rustix::fs::renameat_with(
                    &self.base,
                    temporary.as_str(),
                    &self.base,
                    name.as_str(),
                    RenameFlags::NOREPLACE,
                ) {
                    Ok(()) => Ok(()),
                    Err(Errno::EXIST) => Err(RunDirError::Exists(target)),
                    Err(errno) => Err(io(&target)(errno)),
                }
            });
        if written.is_err() {
            let _ = rustix::fs::unlinkat(&self.base, temporary.as_str(), AtFlags::empty());
        }
        written
    }
}

/// Reads the result file `<id>.json` from `base`, `/run/hyprnux-store`
/// open and checked (`here` names it in errors): a regular file of `owner`,
/// exactly [`RESULT_MODE`], at most [`RESULT_MAX`] bytes, never through a
/// link. `None` when there is none. The one check of a result file, for the
/// helper after its unit and for the app after a crash
/// ([`RunBase::read_result`]); `id` is a checked [`TransactionId`], so the
/// name never leaves `base`.
fn read_result_in(
    base: BorrowedFd<'_>,
    here: &Path,
    owner: u32,
    id: &TransactionId,
) -> Result<Option<Vec<u8>>, RunDirError> {
    let name = result_name(id);
    let here = here.join(&name);
    let flags = OFlags::RDONLY
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC)
        .union(OFlags::NONBLOCK);
    let fd = match rustix::fs::openat(base, name.as_str(), flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(RunDirError::File(here)),
        Err(errno) => return Err(io(&here)(errno)),
    };
    let stat = rustix::fs::fstat(&fd).map_err(io(&here))?;
    read_file(fd, &stat, owner, RESULT_MODE, RESULT_MAX)
        .map(Some)
        .ok_or(RunDirError::File(here))
}

/// The bytes of an open file whose `stat` is a regular file of `owner`, at
/// exactly `mode`, of at most `max` bytes; `None` otherwise or when it
/// grew past `max` while read.
pub(crate) fn read_file(
    fd: OwnedFd,
    stat: &Stat,
    owner: u32,
    mode: u32,
    max: u64,
) -> Option<Vec<u8>> {
    use std::io::Read;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_uid != owner
        || stat.st_mode & 0o7777 != mode
        || stat.st_size as u64 > max
    {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::from(fd)
        .take(max + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

/// The result file's name, `<id>.json`, made from a checked id only.
pub fn result_name(id: &TransactionId) -> String {
    format!("{id}.json")
}

/// `.<id>.json.tmp`, made from a checked id only.
fn temporary_name(id: &TransactionId) -> String {
    format!(".{id}.json.tmp")
}

/// How the result file's temporary name is made: a new file only, never
/// through a link, never inherited by a child.
pub const RESULT_FLAGS: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[cfg(test)]
mod tests;
