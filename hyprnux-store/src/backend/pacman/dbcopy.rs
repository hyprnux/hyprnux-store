//! The private copy of pacman's sync databases that update computation and
//! display use, so the system's own databases are never refreshed outside an
//! upgrade (refreshing them alone is what makes a later `pacman -S` a
//! partial upgrade).
//!
//! The copy is a pacman `--dbpath` under `$XDG_RUNTIME_DIR/hyprnux-store/
//! pacman/`:
//!
//! ```text
//! <runtime>/hyprnux-store/pacman/      0700, the dbpath
//!     sync/<repo>.db[.sig]             copies, modification times kept
//!     local -> <root>/var/lib/pacman/local
//! ```
//!
//! This is the technique of `checkupdates` (pacman-contrib,
//! `src/checkupdates.sh.in`): a separate `--dbpath` holding its own `sync/`
//! and, made with `ln -s "${DBPath}/local" "$CHECKUPDATES_DB"`, a symlink to
//! the real `local/`, so installed packages are read in place and never
//! copied. `checkupdates` fills `sync/` by running `pacman -Sy` under
//! `fakeroot` against the network; this module seeds it from the system's
//! databases instead (their mtimes kept, so a later conditional GET sends
//! the right `If-Modified-Since`), and the refresh comes later.
//!
//! **A repository the system has no database for** (a fresh install before
//! its first sync) is fetched by the refresh into the copy: the copy then
//! holds a pair the system lacks. [`RuntimeDbCopy::prepare_for_refresh`],
//! the update check's, keeps such a pair while `pacman-conf` lists its
//! repository with `Sync`, and removes it otherwise, or when the order is
//! not known; [`RuntimeDbCopy::prepare`], the plans', keeps it as it is.
//! Once the system has the database, the usual rule applies: the system's
//! newer pair replaces the copy's, an older one leaves it alone.
//!
//! Nothing here writes outside the runtime folder, spawns a process or reads
//! the network (the refresh, `refresh.rs`, hands this module bytes). Every
//! step under the runtime folder is relative to a held directory descriptor
//! and refuses to follow a symbolic link, so a link planted in it (by
//! something running as the same user) cannot redirect a write; each file is
//! written beside its final name, flushed to disk, and renamed into place.
//!
//! **A database and its signature are replaced as a pair.** Both new files
//! are written in full beside their names first (a failure there changes
//! nothing). Then, under an exclusive `flock` on the `pacman/` folder that
//! every writer of the copy takes, the signature is renamed into place,
//! then the database, then the folder is flushed. The only moment between
//! the two renames holds the old database beside the new signature, which
//! pacman refuses (the signature does not match), never a new database
//! beside an old or missing signature, which `DatabaseOptional` would read
//! unverified. A database the refresh takes without a signature (its
//! `SigLevel` asks none, or allows none and the mirror has none) removes
//! the copy's old signature before it comes in. Readers in the store hold
//! the backend's copy lock across preparing and reading, so they see
//! neither moment; a pacman the store runs on the copy reads it under the
//! same `flock`, shared ([`RuntimeDbCopy::hold_for_reading`]), across its
//! run. A writer killed between the two renames leaves its
//! database's temporary file behind: since temporary files exist only while
//! a writer holds the lock, the next `prepare` reads one as an interrupted
//! pair and takes that pair from the system again.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
#[cfg(feature = "net")]
use std::io::Write;
use std::io::{self, Read};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rustix::fs::{AtFlags, Dir, FileType, FlockOperation, Mode, OFlags, Timespec, Timestamps};
use rustix::io::Errno;

use super::argv::{PackageRemove, PlanQuery, RemovePreviewQuery};
use super::conf::RepoOrder;
use super::index::InstallTarget;
use crate::backend::SystemRoot;
use crate::flock;
use crate::ident::RepoName;
use crate::private_dir;
#[cfg(feature = "net")]
use crate::private_dir::private;
use crate::private_dir::{
    ensure_private_dir, temp_name, unlink_if_present, PrivateDirError, RuntimeDir, TempFile,
};

/// The largest database accepted from the system folder. The biggest on a
/// full Arch install is about 9 MB; the cap bounds a corrupted or hostile
/// sandbox, nothing more. The readers' own cap.
pub(super) const MAX_DB_BYTES: u64 = super::syncdb::MAX_COMPRESSED_BYTES;

/// Why the copy could not be made.
#[derive(Debug)]
pub enum DbCopyError {
    Io {
        what: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    /// A folder of the copy is not what the store made: a link, not a
    /// directory, not ours, or open to others.
    NotPrivate {
        path: PathBuf,
    },
    /// A database in the system folder is not a regular file.
    NotRegularFile {
        path: PathBuf,
    },
    TooLarge {
        path: PathBuf,
    },
    /// `local` exists in the copy and is not a link.
    LocalBlocked {
        path: PathBuf,
    },
}

impl DbCopyError {
    fn io(what: &'static str, path: &Path, source: impl Into<io::Error>) -> Self {
        Self::Io {
            what,
            path: path.to_path_buf(),
            source: source.into(),
        }
    }

    /// A fixed word, for a report (the sentence names a path).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Io { .. } => "io",
            Self::NotPrivate { .. } => "not-private",
            Self::NotRegularFile { .. } => "not-regular-file",
            Self::TooLarge { .. } => "too-large",
            Self::LocalBlocked { .. } => "local-blocked",
        }
    }
}

impl From<PrivateDirError> for DbCopyError {
    fn from(err: PrivateDirError) -> Self {
        match err {
            PrivateDirError::Io { what, path, source } => Self::Io { what, path, source },
            PrivateDirError::NotPrivate { path } => Self::NotPrivate { path },
        }
    }
}

impl fmt::Display for DbCopyError {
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
            Self::NotRegularFile { path } => {
                write!(f, "{} is not a regular file", path.display())
            }
            Self::TooLarge { path } => write!(f, "{} is too large", path.display()),
            Self::LocalBlocked { path } => {
                write!(f, "{} exists and is not a link", path.display())
            }
        }
    }
}

impl std::error::Error for DbCopyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The seeded `--dbpath`. Holding one proves the folder exists with the
/// right shape; only [`plan_query`](Self::plan_query) makes a
/// [`PlanQuery`], and only [`remove_query`](Self::remove_query) a
/// [`RemovePreviewQuery`], so a plan can only be aimed at this copy.
///
/// **The network refresh** (`refresh.rs`, `net` feature) runs right after
/// [`prepare_for_refresh`](Self::prepare_for_refresh), on the descriptors
/// it checked: it replaces a pair with [`replace_pair`](Self::replace_pair)
/// and gives the database the answer's `Last-Modified`, or fetches one the
/// copy lacks ([`fetchable`](Self::fetchable)) and then
/// [`adopt`](Self::adopt)s it. `prepare` leaves a copy that is newer than
/// the system's alone, so a refreshed copy survives the next `prepare`.
#[derive(Debug)]
pub struct RuntimeDbCopy {
    path: PathBuf,
    sync_dir: PathBuf,
    repos: Vec<RepoName>,
    skipped: Vec<String>,
    /// The repositories the copy lacks that a refresh may fetch: the
    /// order's `Sync` ones, when prepared for a refresh.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    fetchable: BTreeSet<RepoName>,
    /// `pacman/`, checked and held: the writers' `flock` is taken on it,
    /// and the one a reader in another process is run under.
    pacman: OwnedFd,
    /// `pacman/sync/`, checked and held: every later write goes through it.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    sync: OwnedFd,
    /// The user the folders must belong to, the runtime folder's.
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    uid: u32,
}

/// What [`RuntimeDbCopy::prepare`] does with the copy's pairs the system
/// lacks: the databases a refresh fetched (module docs).
#[derive(Debug, Clone, Copy)]
enum FetchedPairs<'a> {
    /// Kept as they are: a reader that has no order.
    Kept,
    /// Kept while the order refreshes their repository (`Sync`), removed
    /// otherwise or when the order is not known.
    ByOrder(Option<&'a RepoOrder>),
}

/// A new file for [`RuntimeDbCopy::replace_pair`]: its bytes and the
/// modification time it gets.
#[cfg(feature = "net")]
#[derive(Debug, Clone, Copy)]
pub struct NewFile<'a> {
    pub bytes: &'a [u8],
    pub modified: SystemTime,
}

impl RuntimeDbCopy {
    /// Makes (or brings up to date) the copy under `runtime`, seeded from
    /// the sync databases of `root`.
    ///
    /// - Folders are created 0700, and an existing one that is a link, not
    ///   ours or open to others is refused, never repaired.
    /// - Each `<repo>.db` of the system is replaced atomically in the copy,
    ///   its mtime kept, unless the copy already holds a newer one (a later
    ///   refresh) or an identical one, and no writer was interrupted on
    ///   that pair (see the module docs). When the database is replaced its
    ///   `.sig` is replaced with it, whatever the times say (the pair
    ///   always comes from one place), or removed if the system has none.
    /// - A pair the system lacks (a database a refresh fetched, module
    ///   docs) is kept as it is, unless a writer was interrupted on it;
    ///   [`prepare_for_refresh`](Self::prepare_for_refresh) keeps it only
    ///   while the order refreshes its repository.
    /// - `local` is a link to the system's `local/`.
    /// - A database whose name is not a [`RepoName`] is left out and listed
    ///   in [`RuntimeDbCopy::skipped`].
    ///
    /// The system's files are only read.
    ///
    /// The writers take the copy's `flock`; a reader in another process (a
    /// plan's pacman) is run under it, shared
    /// ([`hold_for_reading`](Self::hold_for_reading)), across the files it
    /// reads.
    pub fn prepare(runtime: &RuntimeDir, root: &SystemRoot) -> Result<Self, DbCopyError> {
        Self::prepare_with(runtime, root, FetchedPairs::Kept)
    }

    /// [`prepare`](Self::prepare) for the update check, which refreshes the
    /// copy with `order` (`None`: it could not be read). A pair the system
    /// lacks stays only while `order` lists its repository with `Sync`, and
    /// the repositories of `order` with `Sync` that the copy then lacks are
    /// the ones a refresh may fetch ([`fetchable`](Self::fetchable)).
    pub fn prepare_for_refresh(
        runtime: &RuntimeDir,
        root: &SystemRoot,
        order: Option<&RepoOrder>,
    ) -> Result<Self, DbCopyError> {
        Self::prepare_with(runtime, root, FetchedPairs::ByOrder(order))
    }

    fn prepare_with(
        runtime: &RuntimeDir,
        root: &SystemRoot,
        fetched: FetchedPairs<'_>,
    ) -> Result<Self, DbCopyError> {
        let uid = runtime.uid();
        let store_path = runtime.path().join("hyprnux-store");
        let store = ensure_private_dir(runtime.fd(), "hyprnux-store", uid, &store_path)?;
        let path = store_path.join("pacman");
        let pacman = ensure_private_dir(&store, "pacman", uid, &path)?;
        let held = CopyLock::take(&pacman, &path, FlockOperation::LockExclusive)?;
        let sync_dir = path.join("sync");
        let sync = ensure_private_dir(&pacman, "sync", uid, &sync_dir)?;

        ensure_local_link(&pacman, &root.pacman_local_dir(), &path.join("local"))?;

        let (system, skipped) = scan_system_sync(&root.pacman_sync_dir())?;
        let interrupted = interrupted_pairs(&sync, &sync_dir)?;
        for (repo, group) in &system {
            let db_name = format!("{repo}.db");
            let sig_name = format!("{db_name}.sig");
            // Both sources are opened and checked before anything changes.
            let db = open_source(&group.db)?;
            let sig = group.sig.as_deref().map(open_source).transpose()?;
            if !interrupted.contains(repo.as_str())
                && copy_is_current(&sync, &db_name, &db, &sync_dir.join(&db_name))?
            {
                // The signature stays with it.
                continue;
            }
            // The signature follows its database, always as a pair, both
            // written in full before either is renamed (module docs).
            let db = db_temp_from_source(db, &sync, &db_name, &sync_dir)?;
            let sig = sig
                .map(|sig| db_temp_from_source(sig, &sync, &sig_name, &sync_dir))
                .transpose()?;
            install_pair(&sync, &sync_dir, &sig_name, db, sig)?;
        }
        let only_copied = copy_only_pairs(&sync, &sync_dir, &system, &interrupted)?;
        let mut repos: BTreeSet<RepoName> = system.into_keys().collect();
        repos.extend(only_copied.into_iter().filter(|repo| match fetched {
            FetchedPairs::Kept => true,
            FetchedPairs::ByOrder(order) => refreshes(order, repo),
        }));
        prune(&sync, &sync_dir, &repos)?;
        drop(held);

        let fetchable = match fetched {
            FetchedPairs::ByOrder(Some(order)) => order
                .repos()
                .filter(|repo| refreshes(Some(order), repo) && !repos.contains(*repo))
                .cloned()
                .collect(),
            _ => BTreeSet::new(),
        };
        Ok(Self {
            path,
            sync_dir,
            repos: repos.into_iter().collect(),
            skipped,
            fetchable,
            pacman,
            sync,
            uid,
        })
    }

    /// The `--dbpath` value: absolute.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The user-run plan of an install, against this copy.
    pub fn plan_query(&self, targets: Vec<InstallTarget>) -> PlanQuery {
        PlanQuery::new(&self.path, targets)
    }

    /// The user-run plan of a removal, against this copy (its `local` is
    /// the system's, read in place).
    pub fn remove_query(&self, remove: &PackageRemove) -> RemovePreviewQuery {
        RemovePreviewQuery::new(&self.path, remove)
    }

    /// The copy's `flock`, shared, until the value is dropped: held across a
    /// run that reads the copy in another process, so no writer replaces a
    /// pair under it (module docs). Blocks while a writer holds it.
    pub fn hold_for_reading(&self) -> Result<CopyLock<'_>, DbCopyError> {
        CopyLock::take(&self.pacman, &self.path, FlockOperation::LockShared)
    }

    /// The copied `sync/` folder.
    pub fn sync_dir(&self) -> &Path {
        &self.sync_dir
    }

    /// The copied `sync/` folder, by the descriptor checked when the copy
    /// was prepared.
    #[cfg(feature = "net")]
    pub fn sync_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.sync.as_fd()
    }

    /// The user the copy's folders and files belong to.
    #[cfg(feature = "net")]
    pub fn uid(&self) -> u32 {
        self.uid
    }

    /// The repositories that were copied, sorted.
    pub fn repos(&self) -> &[RepoName] {
        &self.repos
    }

    /// The `<name>.db` files of the system folder that were **not** copied
    /// because `<name>` is not a [`RepoName`], sorted. The type is narrower
    /// than pacman, which refuses only an empty name, a `/`, `local` and
    /// `options`: a repository called `my+repo` or `team@home` is configured
    /// and works, but is not here. A plan against this copy then lacks its
    /// database, so the planner must refuse (naming it) when `pacman-conf`
    /// lists one of these, instead of letting every plan fail obscurely.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    /// How fresh the copy is: the oldest of its databases, so a repository
    /// left behind by a refresh shows its age (a newer one never hides it).
    pub fn freshness(&self) -> Result<Option<SyncFreshness>, io::Error> {
        oldest_db_time(&self.sync_dir)
    }

    /// Whether a refresh may fetch `repo`, which the copy lacks.
    #[cfg(feature = "net")]
    pub fn fetchable(&self, repo: &RepoName) -> bool {
        self.fetchable.contains(repo)
    }

    /// Takes the repositories a refresh `fetched` into
    /// [`repos`](Self::repos), so the check that fetched them reads them.
    /// A repository that was not [`fetchable`](Self::fetchable) is not
    /// taken.
    #[cfg(feature = "net")]
    pub fn adopt<'a>(&mut self, fetched: impl IntoIterator<Item = &'a RepoName>) {
        for repo in fetched {
            if self.fetchable.remove(repo) {
                self.repos.push(repo.clone());
            }
        }
        self.repos.sort();
    }

    /// The modification time of the copy's `<repo>.db`, or `None` when it is
    /// missing or not a regular file (a link is not followed).
    #[cfg(feature = "net")]
    pub fn db_modified(&self, repo: &RepoName) -> Result<Option<SystemTime>, DbCopyError> {
        let name = format!("{repo}.db");
        db_modified_at(&self.sync, &name, &self.sync_dir.join(&name))
    }

    /// Replaces `<repo>.db` with `db` and `<repo>.db.sig` with `sig` (none:
    /// the copy's signature is removed), as one pair (module docs), when
    /// `still` holds for the copy's database time read under the lock (a
    /// writer in another process may have put a newer one meanwhile).
    /// `Ok(false)`: nothing changed. A repository the copy neither holds
    /// nor may fetch is never written.
    #[cfg(feature = "net")]
    pub fn replace_pair(
        &self,
        repo: &RepoName,
        db: NewFile<'_>,
        sig: Option<NewFile<'_>>,
        still: impl FnOnce(Option<SystemTime>) -> bool,
    ) -> Result<bool, DbCopyError> {
        if !self.repos.contains(repo) && !self.fetchable.contains(repo) {
            return Ok(false);
        }
        // The folders are checked again: what was private at `prepare`
        // must still be.
        for (fd, path) in [(&self.pacman, &self.path), (&self.sync, &self.sync_dir)] {
            let stat = rustix::fs::fstat(fd).map_err(|e| DbCopyError::io("inspect", path, e))?;
            if !private(&stat, self.uid) {
                return Err(DbCopyError::NotPrivate { path: path.clone() });
            }
        }
        let held = CopyLock::take(&self.pacman, &self.path, FlockOperation::LockExclusive)?;
        let db_name = format!("{repo}.db");
        let sig_name = format!("{db_name}.sig");
        let current = db_modified_at(&self.sync, &db_name, &self.sync_dir.join(&db_name))?;
        if !still(current) {
            return Ok(false);
        }
        let db = db_temp_from_bytes(db, &self.sync, &db_name, &self.sync_dir)?;
        let sig = sig
            .map(|sig| db_temp_from_bytes(sig, &self.sync, &sig_name, &self.sync_dir))
            .transpose()?;
        install_pair(&self.sync, &self.sync_dir, &sig_name, db, sig)?;
        drop(held);
        Ok(true)
    }
}

/// The `flock` on the copy's `pacman/` folder, released when dropped:
/// exclusive for a writer, shared for a reader.
#[derive(Debug)]
pub struct CopyLock<'a>(&'a OwnedFd);

impl<'a> CopyLock<'a> {
    fn take(dir: &'a OwnedFd, path: &Path, how: FlockOperation) -> Result<Self, DbCopyError> {
        flock::wait(dir, how).map_err(|errno| DbCopyError::io("lock", path, errno))?;
        Ok(Self(dir))
    }
}

impl Drop for CopyLock<'_> {
    fn drop(&mut self) {
        flock::unlock(self.0);
    }
}

/// The copy's `name` modification time, without following a link.
#[cfg(feature = "net")]
fn db_modified_at(
    dir: &OwnedFd,
    name: &str,
    path: &Path,
) -> Result<Option<SystemTime>, DbCopyError> {
    let stat = match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(None),
        Err(errno) => return Err(DbCopyError::io("inspect", path, errno)),
    };
    if !FileType::from_raw_mode(stat.st_mode).is_file() {
        return Ok(None);
    }
    let (Ok(secs), Ok(nanos)) = (
        u64::try_from(stat.st_mtime),
        u32::try_from(stat.st_mtime_nsec),
    ) else {
        // Before 1970: no date a mirror could be compared with.
        return Ok(None);
    };
    Ok(Some(UNIX_EPOCH + std::time::Duration::new(secs, nanos)))
}

/// Makes `local` in the copy a link to `target` (the system's `local/`),
/// replacing a link that points elsewhere atomically.
fn ensure_local_link(pacman: &OwnedFd, target: &Path, path: &Path) -> Result<(), DbCopyError> {
    let wanted = target.as_os_str().as_bytes();
    match rustix::fs::readlinkat(pacman, "local", Vec::new()) {
        Ok(current) if current.as_bytes() == wanted => Ok(()),
        Ok(_) => {
            // Beside the final name, then renamed over the old link.
            let temp = temp_name("local");
            unlink_if_present(pacman, &temp, path)?;
            rustix::fs::symlinkat(target, pacman, &temp)
                .map_err(|e| DbCopyError::io("link", path, e))?;
            rustix::fs::renameat(pacman, &temp, pacman, "local").map_err(|e| {
                let _ = rustix::fs::unlinkat(pacman, &temp, AtFlags::empty());
                DbCopyError::io("replace", path, e)
            })
        }
        Err(Errno::NOENT) => rustix::fs::symlinkat(target, pacman, "local")
            .map_err(|e| DbCopyError::io("link", path, e)),
        // `readlink` on something that is not a link.
        Err(Errno::INVAL) => Err(DbCopyError::LocalBlocked {
            path: path.to_path_buf(),
        }),
        Err(errno) => Err(DbCopyError::io("inspect", path, errno)),
    }
}

/// One repository of the system's sync folder.
struct SystemDb {
    db: PathBuf,
    sig: Option<PathBuf>,
}

/// The databases of the system's sync folder by repository, and the names
/// of the `.db` files that are not a [`RepoName`].
type SystemScan = (BTreeMap<RepoName, SystemDb>, Vec<String>);

/// Reads the system's sync folder: `<repo>.db` and `<repo>.db.sig` with a
/// valid repository name. A `<name>.db` whose name is not valid is listed
/// apart (sorted); anything else is ignored; a recognised name that is not a
/// regular file is refused. Read-only.
///
/// A folder that does not exist holds no database (a fresh install has none
/// until pacman's first sync); a link to nothing, or a folder that cannot be
/// read, is still an error.
fn scan_system_sync(dir: &Path) -> Result<SystemScan, DbCopyError> {
    let mut found: BTreeMap<RepoName, SystemDb> = BTreeMap::new();
    let mut sigs: BTreeMap<RepoName, PathBuf> = BTreeMap::new();
    let mut skipped: Vec<String> = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        // `read_dir` says the same of a dangling link: only a path that is
        // not there at all, link or not, is an empty folder.
        Err(e)
            if e.kind() == io::ErrorKind::NotFound
                && fs::symlink_metadata(dir)
                    .is_err_and(|again| again.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok((found, skipped));
        }
        Err(e) => return Err(DbCopyError::io("read", dir, e)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| DbCopyError::io("read", dir, e))?;
        let file_name = entry.file_name();
        let Some((repo, is_sig)) = file_name.to_str().and_then(parse_db_name) else {
            if file_name.as_bytes().ends_with(b".db") {
                skipped.push(file_name.to_string_lossy().into_owned());
            }
            continue;
        };
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| DbCopyError::io("inspect", &path, e))?;
        if !kind.is_file() {
            return Err(DbCopyError::NotRegularFile { path });
        }
        if is_sig {
            sigs.insert(repo, path);
        } else {
            found.insert(
                repo,
                SystemDb {
                    db: path,
                    sig: None,
                },
            );
        }
    }
    // A signature without its database is nothing.
    for (repo, sig) in sigs {
        if let Some(group) = found.get_mut(&repo) {
            group.sig = Some(sig);
        }
    }
    skipped.sort();
    Ok((found, skipped))
}

/// `core.db` is `(core, false)`, `core.db.sig` is `(core, true)`.
fn parse_db_name(name: &str) -> Option<(RepoName, bool)> {
    if let Some(stem) = name.strip_suffix(".db.sig") {
        return stem.parse().ok().map(|repo| (repo, true));
    }
    let stem = name.strip_suffix(".db")?;
    stem.parse().ok().map(|repo| (repo, false))
}

/// The database or signature a [`temp_name`] was written for, or `None`
/// for any other name. What `prune` removes and what counts as an
/// interrupted pair both come from here.
fn parse_temp_name(temp: &str) -> Option<&str> {
    private_dir::parse_temp_name(temp).filter(|name| parse_db_name(name).is_some())
}

/// A database of the system, opened and checked: what the copy reads from.
struct Source {
    file: File,
    path: PathBuf,
    len: u64,
    modified: Timespec,
}

/// Opens `source` without following a link or waiting on a pipe, and checks
/// that it is a regular file of a sane size.
fn open_source(source: &Path) -> Result<Source, DbCopyError> {
    let file = rustix::fs::open(
        source,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|errno| match errno {
        Errno::LOOP => DbCopyError::NotRegularFile {
            path: source.to_path_buf(),
        },
        other => DbCopyError::io("open", source, other),
    })?;
    let file = File::from(file);
    let meta = file
        .metadata()
        .map_err(|e| DbCopyError::io("inspect", source, e))?;
    if !meta.is_file() {
        return Err(DbCopyError::NotRegularFile {
            path: source.to_path_buf(),
        });
    }
    if meta.len() > MAX_DB_BYTES {
        return Err(DbCopyError::TooLarge {
            path: source.to_path_buf(),
        });
    }
    Ok(Source {
        file,
        path: source.to_path_buf(),
        len: meta.len(),
        modified: Timespec {
            tv_sec: meta.mtime(),
            tv_nsec: meta.mtime_nsec(),
        },
    })
}

/// Whether `dest_dir/name` is a regular file that is newer than `source`,
/// or as old with the same size. A link or anything else is not current: it
/// gets replaced.
fn copy_is_current(
    dest_dir: &OwnedFd,
    name: &str,
    source: &Source,
    path: &Path,
) -> Result<bool, DbCopyError> {
    let stat = match rustix::fs::statat(dest_dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(false),
        Err(errno) => return Err(DbCopyError::io("inspect", path, errno)),
    };
    if !FileType::from_raw_mode(stat.st_mode).is_file() {
        return Ok(false);
    }
    let theirs = (i128::from(stat.st_mtime), i128::from(stat.st_mtime_nsec));
    let ours = (
        i128::from(source.modified.tv_sec),
        i128::from(source.modified.tv_nsec),
    );
    Ok(theirs > ours || (theirs == ours && stat.st_size as u64 == source.len))
}

/// A copy of `source` with its modification time. A source that
/// changed while it was read (it grew, or was written) is an error,
/// never a silently truncated copy.
fn db_temp_from_source<'a>(
    source: Source,
    dir: &'a OwnedFd,
    name: &str,
    dir_path: &Path,
) -> Result<TempFile<'a>, DbCopyError> {
    let Source {
        file: src,
        path: source_path,
        len,
        modified,
    } = source;
    TempFile::create(dir, name, dir_path, |out, path| {
        let copied = io::copy(&mut (&src).take(len), out)
            .map_err(|e| DbCopyError::io("copy to", path, e))?;
        let after = src
            .metadata()
            .map_err(|e| DbCopyError::io("inspect", &source_path, e))?;
        let unchanged = copied == len
            && after.len() == len
            && (after.mtime(), after.mtime_nsec()) == (modified.tv_sec, modified.tv_nsec);
        if !unchanged {
            return Err(DbCopyError::io(
                "copy to",
                path,
                io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the source changed while read",
                ),
            ));
        }
        set_modified(out, modified, path)
    })
}

/// `new`'s bytes, with its modification time.
#[cfg(feature = "net")]
fn db_temp_from_bytes<'a>(
    new: NewFile<'_>,
    dir: &'a OwnedFd,
    name: &str,
    dir_path: &Path,
) -> Result<TempFile<'a>, DbCopyError> {
    let modified = new.modified.duration_since(UNIX_EPOCH).map_err(|_| {
        DbCopyError::io(
            "date",
            &dir_path.join(name),
            io::Error::from(io::ErrorKind::InvalidInput),
        )
    })?;
    let modified = Timespec {
        tv_sec: i64::try_from(modified.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(modified.subsec_nanos()),
    };
    TempFile::create(dir, name, dir_path, |out, path| {
        out.write_all(new.bytes)
            .map_err(|e| DbCopyError::io("write", path, e))?;
        set_modified(out, modified, path)
    })
}

fn set_modified(out: &File, modified: Timespec, path: &Path) -> Result<(), DbCopyError> {
    rustix::fs::futimens(
        out.as_fd(),
        &Timestamps {
            last_access: modified,
            last_modification: modified,
        },
    )
    .map_err(|e| DbCopyError::io("date", path, e))
}

/// Puts a pair in place, both files already written (module docs): the
/// signature first (or the copy's own removed when there is none), then the
/// database, then the folder flushed. When the database cannot be renamed
/// after its signature was, its temporary file stays as the mark of an
/// interrupted pair.
fn install_pair(
    dir: &OwnedFd,
    dir_path: &Path,
    sig_name: &str,
    db: TempFile<'_>,
    sig: Option<TempFile<'_>>,
) -> Result<(), DbCopyError> {
    match sig {
        Some(sig) => sig.rename_in()?,
        None => unlink_if_present(dir, sig_name, &dir_path.join(sig_name))?,
    }
    // Renamed, or kept as the mark of an interrupted pair.
    db.rename_in_or_keep()?;
    rustix::fs::fsync(dir).map_err(|e| DbCopyError::io("flush", dir_path, e))
}

/// The repositories whose pair a writer left half done: a temporary file
/// of `<repo>.db` or `<repo>.db.sig` is still there. Temporary files only
/// exist while a writer holds the lock, which the caller does.
fn interrupted_pairs(sync: &OwnedFd, sync_path: &Path) -> Result<BTreeSet<String>, DbCopyError> {
    let dir = Dir::read_from(sync).map_err(|e| DbCopyError::io("read", sync_path, e))?;
    let mut found = BTreeSet::new();
    for entry in dir {
        let entry = entry.map_err(|e| DbCopyError::io("read", sync_path, e))?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if let Some((repo, _)) = parse_temp_name(name).and_then(parse_db_name) {
            found.insert(repo.as_str().to_string());
        }
    }
    Ok(found)
}

/// The repositories whose `<repo>.db` is in the copy, a regular file, but
/// not in the system (`system`), and whose pair no writer left half done
/// (`interrupted`): the databases a refresh fetched (module docs).
fn copy_only_pairs(
    sync: &OwnedFd,
    sync_path: &Path,
    system: &BTreeMap<RepoName, SystemDb>,
    interrupted: &BTreeSet<String>,
) -> Result<BTreeSet<RepoName>, DbCopyError> {
    let dir = Dir::read_from(sync).map_err(|e| DbCopyError::io("read", sync_path, e))?;
    let mut found = BTreeSet::new();
    for entry in dir {
        let entry = entry.map_err(|e| DbCopyError::io("read", sync_path, e))?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        let Some((repo, false)) = parse_db_name(name) else {
            continue;
        };
        if system.contains_key(&repo) || interrupted.contains(repo.as_str()) {
            continue;
        }
        let stat = match rustix::fs::statat(sync, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(errno) => return Err(DbCopyError::io("inspect", &sync_path.join(name), errno)),
        };
        if FileType::from_raw_mode(stat.st_mode).is_file() {
            found.insert(repo);
        }
    }
    Ok(found)
}

/// Whether `order` refreshes `repo` (its usage has `Sync`); never when the
/// order is not known.
fn refreshes(order: Option<&RepoOrder>, repo: &RepoName) -> bool {
    order
        .and_then(|order| order.usage(repo))
        .is_some_and(|usage| usage.serves_sync())
}

/// Removes from the copy the pairs of repositories not `wanted` (a repo
/// turned off) and the temporary files of interrupted runs.
fn prune(sync: &OwnedFd, sync_path: &Path, wanted: &BTreeSet<RepoName>) -> Result<(), DbCopyError> {
    let dir = Dir::read_from(sync).map_err(|e| DbCopyError::io("read", sync_path, e))?;
    let mut doomed = Vec::new();
    for entry in dir {
        let entry = entry.map_err(|e| DbCopyError::io("read", sync_path, e))?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        let stale_temp = parse_temp_name(name).is_some();
        let stale_copy = parse_db_name(name).is_some_and(|(repo, _)| !wanted.contains(&repo));
        if stale_temp || stale_copy {
            doomed.push(name.to_string());
        }
    }
    for name in doomed {
        unlink_if_present(sync, &name, &sync_path.join(&name))?;
    }
    Ok(())
}

/// How recent the sync databases are, for "Up to date as of <date>". It is
/// the oldest modification time among them: every repository is at least
/// that recent, so a repository a refresh left behind is never hidden by a
/// newer one (a repository that rarely changes keeps an old date after a
/// sync, a 304 leaving it as it was).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncFreshness(SystemTime);

impl SyncFreshness {
    pub fn new(as_of: SystemTime) -> Self {
        Self(as_of)
    }

    pub fn as_of(self) -> SystemTime {
        self.0
    }

    /// The UTC date as `YYYY-MM-DD`; localized formatting comes later.
    pub fn iso_date(self) -> String {
        let secs = self
            .0
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let (year, month, day) = crate::calendar::civil_from_days((secs / 86_400) as i64);
        format!("{year:04}-{month:02}-{day:02}")
    }
}

/// The freshness of the system's own databases, read-only: what an offline
/// run reports. `None` when there is no database.
pub fn system_freshness(root: &SystemRoot) -> Result<Option<SyncFreshness>, io::Error> {
    oldest_db_time(&root.pacman_sync_dir())
}

/// The oldest modification time of the `<repo>.db` files of `dir` (regular
/// files only; signatures and other names are not databases).
fn oldest_db_time(dir: &Path) -> Result<Option<SyncFreshness>, io::Error> {
    let mut oldest: Option<SystemTime> = None;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let is_db = entry
            .file_name()
            .to_str()
            .and_then(parse_db_name)
            .is_some_and(|(_, is_sig)| !is_sig);
        if !is_db || !entry.file_type()?.is_file() {
            continue;
        }
        let modified = entry.metadata()?.modified()?;
        oldest = Some(oldest.map_or(modified, |best| best.min(modified)));
    }
    Ok(oldest.map(SyncFreshness))
}

/// Seconds since the epoch as a `SystemTime` (tests build dates with it).
#[cfg(test)]
fn at_unix(secs: u64, nanos: u32) -> SystemTime {
    UNIX_EPOCH + std::time::Duration::new(secs, nanos)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;
    use crate::backend::pacman::index::InstallTarget;
    use crate::test_support::{
        conf_dump, fixture_copy, runtime_fixture, system_fixture, write_with_time, Scratch, T_CORE,
        T_EXTRA,
    };

    fn uid() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    /// `pacman-conf`'s order: each repository with its `Usage` values.
    fn order_of(repos: &[(&str, &[&str])]) -> RepoOrder {
        RepoOrder::parse(conf_dump(repos).as_bytes()).unwrap()
    }

    /// The copy as a refresh leaves it after fetching `multilib`, which the
    /// system has no database for.
    fn fetched_multilib(copy: &RuntimeDbCopy) {
        let sync = copy.sync_dir();
        write_with_time(&sync.join("multilib.db"), b"fetched", T_EXTRA + 50, 0);
        write_with_time(
            &sync.join("multilib.db.sig"),
            b"fetched sig",
            T_EXTRA + 50,
            0,
        );
    }

    fn holds_multilib(copy: &RuntimeDbCopy) -> bool {
        let sync = copy.sync_dir();
        let held = copy.repos().iter().any(|repo| repo.as_str() == "multilib");
        let files = [sync.join("multilib.db"), sync.join("multilib.db.sig")].map(|f| f.exists());
        assert_eq!(files, [held, held], "the pair and repos() agree");
        held
    }

    /// Everything in a tree: relative path, kind, bytes, mtime in ns, mode.
    fn snapshot(dir: &Path) -> Vec<String> {
        fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
            let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let meta = fs::symlink_metadata(&path).unwrap();
                let rel = path.strip_prefix(base).unwrap().display().to_string();
                let detail = if meta.is_dir() {
                    String::from("dir")
                } else if meta.file_type().is_symlink() {
                    format!("link -> {}", fs::read_link(&path).unwrap().display())
                } else {
                    format!("file {:?}", fs::read(&path).unwrap())
                };
                out.push(format!(
                    "{rel} {detail} mtime={}.{:09} mode={:o}",
                    meta.mtime(),
                    meta.mtime_nsec(),
                    meta.mode()
                ));
                if meta.is_dir() {
                    walk(base, &path, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out
    }

    fn mtime_of(path: &Path) -> (i64, i64) {
        let meta = fs::symlink_metadata(path).unwrap();
        (meta.mtime(), meta.mtime_nsec())
    }

    #[test]
    fn prepare_seeds_the_copy_with_content_and_mtimes() {
        let (_scratch, copy) = fixture_copy("seed");
        let sync = copy.sync_dir();
        assert_eq!(
            fs::read(sync.join("core.db")).unwrap(),
            b"core database bytes"
        );
        assert_eq!(
            fs::read(sync.join("extra.db")).unwrap(),
            b"extra database bytes"
        );
        assert_eq!(
            fs::read(sync.join("extra.db.sig")).unwrap(),
            b"extra signature"
        );
        assert_eq!(
            mtime_of(&sync.join("core.db")),
            (T_CORE as i64, 123_456_789)
        );
        assert_eq!(mtime_of(&sync.join("extra.db")), (T_EXTRA as i64, 7));
        assert_eq!(mtime_of(&sync.join("extra.db.sig")), (T_EXTRA as i64, 7));
        // Only databases: the README is not one.
        assert!(!sync.join("README.txt").exists());
        let names: Vec<&str> = copy.repos().iter().map(RepoName::as_str).collect();
        assert_eq!(names, ["core", "extra"]);
    }

    #[test]
    fn prepare_makes_private_folders_and_links_the_real_local() {
        let scratch = Scratch::new("shape");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();

        assert_eq!(copy.path(), runtime.path().join("hyprnux-store/pacman"));
        for dir in [
            runtime.path().join("hyprnux-store"),
            copy.path().to_path_buf(),
            copy.sync_dir().to_path_buf(),
        ] {
            let meta = fs::symlink_metadata(&dir).unwrap();
            assert!(meta.is_dir(), "{}", dir.display());
            assert_eq!(meta.mode() & 0o7777, 0o700, "{}", dir.display());
        }
        let local = copy.path().join("local");
        assert!(fs::symlink_metadata(&local)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&local).unwrap(), root.pacman_local_dir());
        // Reading through the link reaches the real installed database.
        assert!(local.join("vlc-3.0-1").is_dir());
        // The copied files are private too.
        let meta = fs::metadata(copy.sync_dir().join("core.db")).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
    }

    #[test]
    fn preparing_never_touches_the_system_databases() {
        let scratch = Scratch::new("system-untouched");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let system_dir = root.pacman_db_dir();
        // Read-only folders: any write into them would fail loudly too.
        for dir in [root.pacman_sync_dir(), root.pacman_db_dir()] {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        }
        let before = snapshot(&system_dir);
        assert!(before
            .iter()
            .any(|line| line.starts_with("sync/core.db file")));

        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        // Planning: build every argv the module can, and prepare again.
        let query = copy.plan_query(vec![InstallTarget::pinned_for_test(
            "extra/vlc".parse().unwrap(),
        )]);
        let _ = query.argv();
        let _ = super::super::argv::SyncInstall::new(vec![InstallTarget::pinned_for_test(
            "extra/vlc".parse().unwrap(),
        )])
        .argv();
        let _ = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let _ = system_freshness(&root).unwrap();
        let _ = copy.freshness().unwrap();

        assert_eq!(snapshot(&system_dir), before, "bytes, mtimes and modes");
        // And no lock or temporary file appeared beside them.
        assert_eq!(fs::read_dir(root.pacman_sync_dir()).unwrap().count(), 4);
    }

    /// What another open of the copy's folder can take now, without waiting:
    /// the view of a writer or a reader in another process.
    fn can_take(copy: &RuntimeDbCopy, how: FlockOperation) -> bool {
        flock::can_take(copy.path(), how)
    }

    #[test]
    fn a_reader_holds_writers_off_and_lets_readers_in() {
        let (scratch, copy) = fixture_copy("read-lock");
        assert!(can_take(&copy, FlockOperation::NonBlockingLockExclusive));
        let held = copy.hold_for_reading().unwrap();
        assert!(!can_take(&copy, FlockOperation::NonBlockingLockExclusive));
        assert!(can_take(&copy, FlockOperation::NonBlockingLockShared));
        drop(held);
        assert!(can_take(&copy, FlockOperation::NonBlockingLockExclusive));

        // A writer of this process waits for the reader too: `prepare`
        // returns only once the reader let go.
        let runtime = runtime_fixture(&scratch);
        let root = SystemRoot::sandbox(scratch.path().join("system")).unwrap();
        let held = copy.hold_for_reading().unwrap();
        let (sent, prepared) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let _ = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
            sent.send(()).unwrap();
        });
        assert!(prepared
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err());
        drop(held);
        prepared
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap();
        writer.join().unwrap();
    }

    #[test]
    fn a_second_prepare_changes_nothing() {
        let scratch = Scratch::new("idempotent");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let first = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let before = snapshot(first.path());
        let again = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(snapshot(again.path()), before);
    }

    #[test]
    fn a_newer_system_database_replaces_the_copy_atomically() {
        let scratch = Scratch::new("replace");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let inode = |p: &Path| fs::metadata(p).unwrap().ino();
        let core = copy.sync_dir().join("core.db");
        let old_inode = inode(&core);

        write_with_time(
            &root.pacman_sync_dir().join("core.db"),
            b"a newer core database",
            T_CORE + 50,
            0,
        );
        RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(fs::read(&core).unwrap(), b"a newer core database");
        assert_eq!(mtime_of(&core), ((T_CORE + 50) as i64, 0));
        // A new file renamed into place, not the old one rewritten.
        assert_ne!(inode(&core), old_inode);
        // No temporary file is left behind.
        let leftovers: Vec<_> = fs::read_dir(copy.sync_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn a_copy_newer_than_the_system_survives_prepare() {
        let scratch = Scratch::new("keep-newer");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        // A refresh (later step) made the copy newer than the system.
        let core = copy.sync_dir().join("core.db");
        write_with_time(&core, b"refreshed from the network", T_EXTRA + 9_000, 0);
        RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(fs::read(&core).unwrap(), b"refreshed from the network");
        assert_eq!(mtime_of(&core), ((T_EXTRA + 9_000) as i64, 0));
        // The freshness is the oldest database: the copy's is now its
        // `extra.db`, `core.db` having been refreshed; the system's is still
        // its `core.db`.
        assert_eq!(
            copy.freshness().unwrap().unwrap().as_of(),
            at_unix(T_EXTRA, 7)
        );
        assert_eq!(
            system_freshness(&root).unwrap().unwrap().as_of(),
            at_unix(T_CORE, 123_456_789)
        );
    }

    #[test]
    fn a_signature_follows_its_database() {
        let scratch = Scratch::new("sig");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let sig = copy.sync_dir().join("extra.db.sig");
        // The system drops the signature and updates the database.
        fs::remove_file(root.pacman_sync_dir().join("extra.db.sig")).unwrap();
        write_with_time(
            &root.pacman_sync_dir().join("extra.db"),
            b"extra v2",
            T_EXTRA + 5,
            0,
        );
        RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(
            fs::read(copy.sync_dir().join("extra.db")).unwrap(),
            b"extra v2"
        );
        assert!(
            !sig.exists(),
            "an old signature must not outlive its database"
        );
    }

    #[test]
    fn databases_the_system_no_longer_has_are_pruned() {
        // The update check's preparation, with an order that has no `extra`
        // any more.
        let order = order_of(&[("core", &["All"])]);
        let scratch = Scratch::new("prune");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        fs::remove_file(root.pacman_sync_dir().join("extra.db")).unwrap();
        fs::remove_file(root.pacman_sync_dir().join("extra.db.sig")).unwrap();
        // A stale temporary file of an interrupted run, too.
        fs::write(copy.sync_dir().join(".core.db.tmp-1"), b"half").unwrap();
        // And a file that is none of ours stays.
        fs::write(copy.sync_dir().join("notes"), b"keep").unwrap();
        let copy = RuntimeDbCopy::prepare_for_refresh(&runtime, &root, Some(&order)).unwrap();
        assert!(!copy.sync_dir().join("extra.db").exists());
        assert!(!copy.sync_dir().join("extra.db.sig").exists());
        assert!(!copy.sync_dir().join(".core.db.tmp-1").exists());
        assert!(copy.sync_dir().join("core.db").exists());
        assert!(copy.sync_dir().join("notes").exists());
    }

    #[test]
    fn a_planted_link_for_a_folder_is_refused_and_not_followed() {
        for planted in [
            "hyprnux-store",
            "hyprnux-store/pacman",
            "hyprnux-store/pacman/sync",
        ] {
            let scratch = Scratch::new("planted-dir");
            let root = system_fixture(&scratch);
            let runtime = runtime_fixture(&scratch);
            let attacker = scratch.path().join("attacker");
            fs::create_dir_all(attacker.join("pacman/sync")).unwrap();
            // Private and ours all the way down, so only the refusal to
            // follow a link can stop the write, not the mode check.
            for dir in [
                attacker.clone(),
                attacker.join("pacman"),
                attacker.join("pacman/sync"),
            ] {
                fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
            }
            // Create the parents, then a link where the folder should be.
            let at = runtime.path().join(planted);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            symlink(&attacker, &at).unwrap();

            let err = RuntimeDbCopy::prepare(&runtime, &root).unwrap_err();
            assert!(
                matches!(err, DbCopyError::NotPrivate { .. }),
                "{planted}: {err}"
            );
            // Nothing was written through the link.
            assert_eq!(
                fs::read_dir(attacker.join("pacman/sync")).unwrap().count(),
                0,
                "{planted}"
            );
            assert!(!attacker.join("local").exists(), "{planted}");
        }
    }

    #[test]
    fn folders_open_to_others_or_not_ours_are_refused_not_repaired() {
        let scratch = Scratch::new("open-dir");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let store = runtime.path().join("hyprnux-store");
        fs::create_dir(&store).unwrap();
        fs::set_permissions(&store, fs::Permissions::from_mode(0o755)).unwrap();
        let err = RuntimeDbCopy::prepare(&runtime, &root).unwrap_err();
        assert!(matches!(err, DbCopyError::NotPrivate { .. }), "{err}");
        assert_eq!(
            fs::metadata(&store).unwrap().mode() & 0o777,
            0o755,
            "left as found"
        );

        // The same check against another owner (the uid is a parameter).
        let other = RuntimeDir::from_value(Some(runtime.path().as_os_str()), uid())
            .unwrap()
            .with_uid(uid() + 1);
        fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
        let err = RuntimeDbCopy::prepare(&other, &root).unwrap_err();
        assert!(matches!(err, DbCopyError::NotPrivate { .. }), "{err}");
    }

    #[test]
    fn a_planted_link_for_a_database_is_replaced_not_written_through() {
        let scratch = Scratch::new("planted-db");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let victim = scratch.path().join("victim");
        fs::write(&victim, b"precious").unwrap();

        // The database name itself is a link to the victim...
        let core = copy.sync_dir().join("core.db");
        fs::remove_file(&core).unwrap();
        symlink(&victim, &core).unwrap();
        // ...and so is the temporary name the next write will use.
        let temp = copy
            .sync_dir()
            .join(format!(".core.db.tmp-{}", std::process::id()));
        symlink(&victim, &temp).unwrap();

        RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"precious");
        let meta = fs::symlink_metadata(&core).unwrap();
        assert!(meta.is_file() && !meta.file_type().is_symlink());
        assert_eq!(fs::read(&core).unwrap(), b"core database bytes");
        assert!(!temp.exists());
    }

    #[test]
    fn the_local_link_is_made_repointed_and_never_a_directory() {
        let scratch = Scratch::new("local-link");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let local = copy.path().join("local");

        // Pointing somewhere else (a sandbox moved): repointed.
        fs::remove_file(&local).unwrap();
        symlink("/somewhere/else", &local).unwrap();
        RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(fs::read_link(&local).unwrap(), root.pacman_local_dir());
        assert!(!copy
            .path()
            .join(format!(".local.tmp-{}", std::process::id()))
            .exists());

        // A real directory is not ours to remove.
        fs::remove_file(&local).unwrap();
        fs::create_dir(&local).unwrap();
        let err = RuntimeDbCopy::prepare(&runtime, &root).unwrap_err();
        assert!(matches!(err, DbCopyError::LocalBlocked { .. }), "{err}");
        assert!(local.is_dir());
    }

    #[test]
    fn odd_system_entries_are_refused_or_ignored() {
        // A database that is a link (to anywhere) is refused, never read through.
        let scratch = Scratch::new("odd-system");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let other = scratch.path().join("other.db");
        fs::write(&other, b"elsewhere").unwrap();
        let extra = root.pacman_sync_dir().join("extra.db");
        fs::remove_file(&extra).unwrap();
        symlink(&other, &extra).unwrap();
        let err = RuntimeDbCopy::prepare(&runtime, &root).unwrap_err();
        assert!(matches!(err, DbCopyError::NotRegularFile { .. }), "{err}");

        // A directory named like a database too.
        fs::remove_file(&extra).unwrap();
        fs::create_dir(&extra).unwrap();
        let err = RuntimeDbCopy::prepare(&runtime, &root).unwrap_err();
        assert!(matches!(err, DbCopyError::NotRegularFile { .. }), "{err}");

        // Names that are not repositories are ignored.
        fs::remove_dir(&extra).unwrap();
        write_with_time(&extra, b"extra", T_EXTRA, 0);
        for name in [
            "local.db",
            ".hidden.db",
            "-x.db",
            "a b.db",
            "sig.db.sig.sig",
        ] {
            fs::write(root.pacman_sync_dir().join(name), b"x").unwrap();
        }
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let names: Vec<&str> = copy.repos().iter().map(RepoName::as_str).collect();
        assert_eq!(names, ["core", "extra"]);
    }

    /// A `.db` whose name is not a repository is left out of the copy but
    /// not forgotten: the planner can say a database was skipped.
    #[test]
    fn databases_with_an_odd_name_are_listed_as_skipped() {
        let scratch = Scratch::new("skipped");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        for name in ["a+b.db", "-x.db", "a b.db", "notes.txt", "x.db.sig.sig"] {
            fs::write(root.pacman_sync_dir().join(name), b"x").unwrap();
        }
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(copy.skipped(), ["-x.db", "a b.db", "a+b.db"]);
        let names: Vec<&str> = copy.repos().iter().map(RepoName::as_str).collect();
        assert_eq!(names, ["core", "extra"]);
        assert!(!copy.sync_dir().join("a+b.db").exists());
        // A system with only good names skips nothing.
        let (_scratch, clean) = fixture_copy("skipped-none");
        assert!(clean.skipped().is_empty());
    }

    /// The pair comes from one place: a new database brings its own
    /// signature, and the copy never holds the old one beside it.
    #[test]
    fn a_database_and_its_signature_are_replaced_together() {
        let scratch = Scratch::new("pair");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let sync = root.pacman_sync_dir();
        write_with_time(&sync.join("extra.db"), b"extra v2", T_EXTRA + 5, 0);
        write_with_time(&sync.join("extra.db.sig"), b"signature v2", T_EXTRA + 5, 0);
        RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(
            fs::read(copy.sync_dir().join("extra.db")).unwrap(),
            b"extra v2"
        );
        assert_eq!(
            fs::read(copy.sync_dir().join("extra.db.sig")).unwrap(),
            b"signature v2"
        );
        // A signature that changes alone, beside a database as old as the
        // copy's, is not copied: the copy is current as a pair.
        write_with_time(&sync.join("extra.db.sig"), b"signature v3", T_EXTRA + 6, 0);
        RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(
            fs::read(copy.sync_dir().join("extra.db.sig")).unwrap(),
            b"signature v2"
        );
    }

    /// A writer killed between its two renames leaves the new signature
    /// beside the old database, and the database's temporary file: the next
    /// `prepare` takes that pair from the system again.
    #[test]
    fn an_interrupted_pair_is_taken_from_the_system_again() {
        let scratch = Scratch::new("interrupted");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let sync = copy.sync_dir().to_owned();
        fs::write(sync.join("extra.db.sig"), b"a newer signature").unwrap();
        fs::write(sync.join(".extra.db.tmp-4242"), b"a newer database").unwrap();
        let core_before = mtime_of(&sync.join("core.db"));
        RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(
            fs::read(sync.join("extra.db")).unwrap(),
            b"extra database bytes"
        );
        assert_eq!(
            fs::read(sync.join("extra.db.sig")).unwrap(),
            b"extra signature"
        );
        assert!(!sync.join(".extra.db.tmp-4242").exists());
        // The other pair was current and is left alone.
        assert_eq!(mtime_of(&sync.join("core.db")), core_before);
    }

    #[test]
    fn temp_names_read_back_and_nothing_else_reads_as_one() {
        for name in ["core.db", "extra.db.sig", "hyprnux-core.db"] {
            assert_eq!(parse_temp_name(&temp_name(name)), Some(name));
        }
        for other in [
            ".notes.tmp-1",
            ".core.db.tmp-",
            ".core.db.tmp-12a",
            "core.db.tmp-1",
            ".local.tmp-1",
            ".core.db.new",
        ] {
            assert_eq!(parse_temp_name(other), None, "{other}");
        }
    }

    /// A dot file that only looks like a temporary name is not ours: it is
    /// neither removed nor taken for an interrupted pair.
    #[test]
    fn a_name_that_is_not_ours_is_neither_pruned_nor_an_interrupted_pair() {
        let scratch = Scratch::new("not-ours");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let sync = copy.sync_dir().to_owned();
        fs::write(sync.join("extra.db.sig"), b"the copy's own signature").unwrap();
        let foreign = [".extra.db.tmp-abc", ".extra.db.tmp-", ".notes.tmp-7"];
        for name in foreign {
            fs::write(sync.join(name), b"not ours").unwrap();
        }
        RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        for name in foreign {
            assert!(sync.join(name).exists(), "{name} was removed");
        }
        assert_eq!(
            fs::read(sync.join("extra.db.sig")).unwrap(),
            b"the copy's own signature"
        );
    }

    /// Same modification time, other size: not the same file.
    #[test]
    fn a_database_with_the_same_date_and_another_size_replaces_the_copy() {
        let scratch = Scratch::new("same-mtime");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        write_with_time(
            &root.pacman_sync_dir().join("core.db"),
            b"a longer core database than before",
            T_CORE,
            123_456_789,
        );
        RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert_eq!(
            fs::read(copy.sync_dir().join("core.db")).unwrap(),
            b"a longer core database than before"
        );
    }

    #[test]
    fn a_database_over_the_cap_is_refused_not_copied() {
        let scratch = Scratch::new("too-large");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        // Sparse: no disk is used.
        let core = fs::OpenOptions::new()
            .write(true)
            .open(root.pacman_sync_dir().join("core.db"))
            .unwrap();
        core.set_len(MAX_DB_BYTES + 1).unwrap();
        drop(core);
        let err = RuntimeDbCopy::prepare(&runtime, &root).unwrap_err();
        assert!(matches!(err, DbCopyError::TooLarge { .. }), "{err}");
    }

    /// A fresh install has no sync folder until pacman's first sync: the
    /// copy is made, with no database.
    #[test]
    fn a_missing_system_sync_folder_is_an_empty_copy() {
        let scratch = Scratch::new("no-sync");
        let base = scratch.path().join("empty-system");
        fs::create_dir_all(&base).unwrap();
        let root = SystemRoot::sandbox(base).unwrap();
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert!(copy.repos().is_empty());
        assert!(copy.skipped().is_empty());
        assert_eq!(fs::read_dir(copy.sync_dir()).unwrap().count(), 0);
        assert_eq!(
            fs::read_link(copy.path().join("local")).unwrap(),
            root.pacman_local_dir()
        );
        assert_eq!(copy.freshness().unwrap(), None);
        // Nothing was made on the system's side.
        assert!(!root.pacman_db_dir().exists());
        assert!(system_freshness(&root).is_err());
    }

    /// The system's sync folder going away empties the copy, as a
    /// repository turned off prunes its own: here the update check's
    /// preparation, whose order no longer lists them.
    #[test]
    fn a_sync_folder_gone_after_a_copy_empties_the_copy() {
        let scratch = Scratch::new("sync-gone");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert!(copy.sync_dir().join("core.db").exists());
        fs::remove_dir_all(root.pacman_sync_dir()).unwrap();

        let order = order_of(&[("vendor", &["All"])]);
        let copy = RuntimeDbCopy::prepare_for_refresh(&runtime, &root, Some(&order)).unwrap();
        assert!(copy.repos().is_empty());
        for name in ["core.db", "extra.db", "extra.db.sig"] {
            assert!(!copy.sync_dir().join(name).exists(), "{name}");
        }
        assert_eq!(copy.freshness().unwrap(), None);
    }

    /// Only a sync folder that is not there reads as empty: one that is a
    /// file stays the error it was.
    #[test]
    fn a_sync_path_that_is_a_file_is_an_error() {
        let scratch = Scratch::new("sync-file");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let sync = root.pacman_sync_dir();
        fs::remove_dir_all(&sync).unwrap();
        fs::write(&sync, b"not a folder").unwrap();
        let err = RuntimeDbCopy::prepare(&runtime, &root).unwrap_err();
        assert!(
            matches!(
                &err,
                DbCopyError::Io { what: "read", path, source }
                    if *path == sync
                        && source.raw_os_error() == Some(Errno::NOTDIR.raw_os_error())
            ),
            "{err}"
        );
    }

    /// A link to nothing at the sync folder's place is not a missing
    /// folder: it stays an error. Once it leads to a folder, it is read
    /// through as before.
    #[test]
    fn a_dangling_link_for_the_sync_folder_is_an_error() {
        let scratch = Scratch::new("sync-dangling");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let sync = root.pacman_sync_dir();
        let elsewhere = scratch.path().join("elsewhere");
        fs::remove_dir_all(&sync).unwrap();
        symlink(&elsewhere, &sync).unwrap();
        let err = RuntimeDbCopy::prepare(&runtime, &root).unwrap_err();
        assert!(
            matches!(
                &err,
                DbCopyError::Io { what: "read", path, source }
                    if *path == sync && source.kind() == io::ErrorKind::NotFound
            ),
            "{err}"
        );

        fs::create_dir(&elsewhere).unwrap();
        write_with_time(&elsewhere.join("core.db"), b"core via a link", T_CORE, 0);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        let names: Vec<&str> = copy.repos().iter().map(RepoName::as_str).collect();
        assert_eq!(names, ["core"]);
        assert_eq!(
            fs::read(copy.sync_dir().join("core.db")).unwrap(),
            b"core via a link"
        );
    }

    #[test]
    fn freshness_is_the_oldest_database_date() {
        let scratch = Scratch::new("freshness");
        let root = system_fixture(&scratch);
        let sync = root.pacman_sync_dir();
        // Older than every database, and none of them a database: a
        // signature, a signature without its database, a foreign file.
        write_with_time(&sync.join("core.db.sig"), b"core signature", T_CORE - 10, 0);
        write_with_time(&sync.join("gone.db.sig"), b"no database", T_CORE - 20, 0);
        write_with_time(&sync.join("README.txt"), b"not a database", T_CORE - 30, 0);
        let freshness = system_freshness(&root).unwrap().unwrap();
        // core.db (not the newer extra.db, nor a .sig, nor the README).
        assert_eq!(freshness.as_of(), at_unix(T_CORE, 123_456_789));
        assert_eq!(freshness.iso_date(), "2026-09-21");
        // The copy says the same of its own databases.
        let copy = RuntimeDbCopy::prepare(&runtime_fixture(&scratch), &root).unwrap();
        write_with_time(
            &copy.sync_dir().join("notes"),
            b"none of ours",
            T_CORE - 40,
            0,
        );
        assert_eq!(
            copy.freshness().unwrap().unwrap().as_of(),
            at_unix(T_CORE, 123_456_789)
        );

        let empty = scratch.path().join("empty/var/lib/pacman/sync");
        fs::create_dir_all(&empty).unwrap();
        let none = SystemRoot::sandbox(scratch.path().join("empty")).unwrap();
        assert_eq!(system_freshness(&none).unwrap(), None);
    }

    /// A database the system lacks, fetched into the copy, is
    /// kept by the plans' `prepare` and by the update check's while its
    /// order refreshes the repository; pruned once the order lists it
    /// without `Sync`, no longer lists it, or is not known.
    #[test]
    fn a_fetched_database_survives_prepare_while_the_order_refreshes_it() {
        let scratch = Scratch::new("fetched-kept");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let synced = order_of(&[("core", &[]), ("extra", &[]), ("multilib", &["Sync"])]);
        let copy = RuntimeDbCopy::prepare_for_refresh(&runtime, &root, Some(&synced)).unwrap();
        assert!(!holds_multilib(&copy));
        fetched_multilib(&copy);
        let system_before = snapshot(&root.base().join("var/lib/pacman"));

        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        assert!(holds_multilib(&copy), "the plans keep it");
        let copy = RuntimeDbCopy::prepare_for_refresh(&runtime, &root, Some(&synced)).unwrap();
        assert!(holds_multilib(&copy), "the check keeps it");
        assert_eq!(
            fs::read(copy.sync_dir().join("multilib.db")).unwrap(),
            b"fetched"
        );
        assert_eq!(
            mtime_of(&copy.sync_dir().join("multilib.db")),
            ((T_EXTRA + 50) as i64, 0)
        );

        let searched = order_of(&[("core", &[]), ("extra", &[]), ("multilib", &["Search"])]);
        let without = order_of(&[("core", &[]), ("extra", &[])]);
        for (order, label) in [
            (Some(&searched), "no Sync"),
            (Some(&without), "not listed"),
            (None, "no order"),
        ] {
            fetched_multilib(&copy);
            let copy = RuntimeDbCopy::prepare_for_refresh(&runtime, &root, order).unwrap();
            assert!(!holds_multilib(&copy), "{label}");
            // The system's pairs are never pruned for that.
            assert_eq!(copy.repos().len(), 2, "{label}");
        }
        // Nothing of this was on the system's side.
        assert_eq!(snapshot(&root.base().join("var/lib/pacman")), system_before);
    }

    /// The repositories a refresh may fetch are the order's
    /// `Sync` ones the copy lacks, only for the check's preparation; one
    /// it fetched joins `repos()`.
    #[cfg(feature = "net")]
    #[test]
    fn the_order_says_what_may_be_fetched_and_a_fetched_one_is_adopted() {
        let scratch = Scratch::new("fetchable");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let repo = |name: &str| -> RepoName { name.parse().unwrap() };
        let order = order_of(&[
            ("core", &[]),
            ("multilib", &["Sync"]),
            ("lookup", &["Search"]),
        ]);
        let mut copy = RuntimeDbCopy::prepare_for_refresh(&runtime, &root, Some(&order)).unwrap();
        assert!(copy.fetchable(&repo("multilib")));
        for not in ["core", "extra", "lookup", "other"] {
            assert!(!copy.fetchable(&repo(not)), "{not}");
        }
        for plain in [
            RuntimeDbCopy::prepare(&runtime, &root).unwrap(),
            RuntimeDbCopy::prepare_for_refresh(&runtime, &root, None).unwrap(),
        ] {
            assert!(!plain.fetchable(&repo("multilib")));
        }

        let new = |bytes: &'static [u8]| NewFile {
            bytes,
            modified: at_unix(T_EXTRA + 50, 0),
        };
        assert!(copy
            .replace_pair(&repo("multilib"), new(b"fetched"), None, |now| now
                .is_none())
            .unwrap());
        assert!(!copy
            .replace_pair(&repo("lookup"), new(b"never"), None, |_| true)
            .unwrap());
        assert!(!copy.sync_dir().join("lookup.db").exists());
        copy.adopt([&repo("multilib"), &repo("lookup")]);
        let names: Vec<&str> = copy.repos().iter().map(RepoName::as_str).collect();
        assert_eq!(names, ["core", "extra", "multilib"]);
        assert!(!copy.fetchable(&repo("multilib")));
    }

    /// Once the system has the database too, the usual rule:
    /// its newer pair replaces the fetched one, an older one leaves it.
    #[test]
    fn a_fetched_database_then_synced_by_the_system_follows_the_dates() {
        let order = order_of(&[("core", &[]), ("extra", &[]), ("multilib", &[])]);
        for (system_time, system_wins) in [(T_EXTRA + 90, true), (T_EXTRA + 10, false)] {
            let scratch = Scratch::new("fetched-then-synced");
            let root = system_fixture(&scratch);
            let runtime = runtime_fixture(&scratch);
            let copy = RuntimeDbCopy::prepare_for_refresh(&runtime, &root, Some(&order)).unwrap();
            fetched_multilib(&copy);
            let copy = RuntimeDbCopy::prepare_for_refresh(&runtime, &root, Some(&order)).unwrap();
            assert!(holds_multilib(&copy));

            // Root's sync brings the system's own, with no signature.
            let system_db = root.pacman_sync_dir().join("multilib.db");
            write_with_time(&system_db, b"from the system", system_time, 0);
            let copy = RuntimeDbCopy::prepare_for_refresh(&runtime, &root, Some(&order)).unwrap();
            let sync = copy.sync_dir();
            if system_wins {
                assert_eq!(
                    fs::read(sync.join("multilib.db")).unwrap(),
                    b"from the system"
                );
                assert!(
                    !sync.join("multilib.db.sig").exists(),
                    "the pair is the system's"
                );
            } else {
                assert_eq!(fs::read(sync.join("multilib.db")).unwrap(), b"fetched");
                assert_eq!(
                    fs::read(sync.join("multilib.db.sig")).unwrap(),
                    b"fetched sig"
                );
            }
            assert_eq!(fs::read(&system_db).unwrap(), b"from the system");
        }
    }

    /// A fetched pair a writer left half done is not kept: the
    /// system has nothing to take it from again, the next refresh fetches
    /// it.
    #[test]
    fn an_interrupted_fetched_pair_is_pruned() {
        let order = order_of(&[("core", &[]), ("extra", &[]), ("multilib", &[])]);
        let scratch = Scratch::new("fetched-interrupted");
        let root = system_fixture(&scratch);
        let runtime = runtime_fixture(&scratch);
        let copy = RuntimeDbCopy::prepare(&runtime, &root).unwrap();
        fetched_multilib(&copy);
        fs::write(copy.sync_dir().join(".multilib.db.tmp-7"), b"newer").unwrap();
        for copy in [
            RuntimeDbCopy::prepare(&runtime, &root).unwrap(),
            RuntimeDbCopy::prepare_for_refresh(&runtime, &root, Some(&order)).unwrap(),
        ] {
            assert!(!holds_multilib(&copy));
            assert!(!copy.sync_dir().join(".multilib.db.tmp-7").exists());
        }
    }

    /// The guard: the root helper never reads the private copy
    /// (it syncs its own databases), so no source of the helper or of
    /// another binary names it.
    #[test]
    fn no_helper_or_binary_source_names_the_private_copy() {
        fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    out.push(path);
                }
            }
        }
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        sources(&src.join("helper"), &mut files);
        sources(&src.join("bin"), &mut files);
        assert!(files.len() > 20, "the helper's sources were found");
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            for name in [
                "dbcopy",
                "RuntimeDbCopy",
                "hyprnux-store/pacman",
                "pacman::refresh",
            ] {
                assert!(!text.contains(name), "{} names {name}", file.display());
            }
        }
    }

    #[test]
    fn iso_dates_are_right() {
        let date = |secs| SyncFreshness::new(at_unix(secs, 0)).iso_date();
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(86_399), "1970-01-01");
        assert_eq!(date(86_400), "1970-01-02");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_709_164_800), "2024-02-29");
        assert_eq!(date(1_709_251_200), "2024-03-01");
        assert_eq!(date(1_798_675_199), "2026-12-30");
        assert_eq!(date(1_798_675_200), "2026-12-31");
        assert_eq!(date(1_798_761_599), "2026-12-31");
        assert_eq!(date(1_798_761_600), "2027-01-01");
        assert_eq!(date(1_798_848_000), "2027-01-02");
        assert_eq!(date(4_102_444_800), "2100-01-01");
        // Before the epoch clamps to it.
        let before = SyncFreshness::new(UNIX_EPOCH - std::time::Duration::from_secs(10));
        assert_eq!(before.iso_date(), "1970-01-01");
    }
}
