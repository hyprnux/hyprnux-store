//! The journal: each action's plan, output and end, kept in the state
//! folder, `$XDG_STATE_HOME/hyprnux-store/transactions/`.
//!
//! # What is kept
//!
//! Two files per action, named by its [`ActionId`]:
//!
//! - `<id>.json`, its [`Record`] (version 1, at most [`RECORD_MAX`] bytes):
//!   the lane, the intent, the plan reviewed as text to show
//!   ([`TransactionRecord`]), the root helper's transaction id, the last
//!   milestone reached and, at the end, the state, the failure word, what
//!   changed and the size of the output kept. An AUR action has no plan of
//!   the app's: its record keeps instead what it installs, whether a node
//!   built with the network, and each run's id ([`AurRecord`]: the build's,
//!   then the install's).
//! - `<id>.out`, the output the app was shown, in JSON Lines (`{"t":"…"}`),
//!   written once at the end, at most [`OUTPUT_MAX`] bytes; when more was
//!   dropped the last line is `{"truncated":true}`.
//!
//! A record is for display only. A [`TransactionRecord`] is text, and
//! nothing turns it back into a [`Transaction`] or a
//! [`Step`](crate::backend::transaction::Step) (only a backend makes those):
//! "Retry" starts from the catalog and a new plan, never from the file.
//!
//! # When
//!
//! Always on the action's thread, never the app's, through its [`Entry`]:
//!
//! | Milestone | Written |
//! |---|---|
//! | `started` | when the action leaves its queue, with the plan reviewed |
//! | `accepted` | on [`Progress::Accepted`], with the helper's id |
//! | `committing` | on [`Progress::Cancellable`]`(false)`, before it is forwarded |
//! | `ended` | at the end: the `.out` first, then the record with how it ended |
//!
//! A milestone never goes back: a second step's `accepted` keeps
//! `committing` and only names the new helper. A milestone is what the
//! action truly reached: a root step held by its refused `committing` write
//! keeps the one it had. Each write is whole or absent: a temporary file
//! made `O_EXCL|O_NOFOLLOW|O_CLOEXEC` 0600 in the folder's descriptor,
//! flushed, renamed over the name, then the folder flushed.
//!
//! # The one write an action waits for
//!
//! On the root lane, the `committing` milestone, with the helper's current
//! id, is on disk (file and folder flushed) before the runner may write
//! what crosses its point of no return: after a crash, a record that never
//! reached `committing` truly changed nothing. When it cannot be written,
//! [`JobContext::progress`](super::job::JobContext::progress) returns
//! [`StoreError::NotRecorded`] and forwards nothing, and the runner stops
//! before the point of no return. Every other failed write is counted
//! ([`Journal::failed_writes`], for Advanced) and the action goes on: a
//! display journal never holds up a system update. A step that runs as the
//! user goes on too. A journal of the refusing seam ([`StateDir::Refuse`], a
//! test's) writes nothing and holds nothing up.
//!
//! # Reading
//!
//! Through the folder's descriptor only, and only the names
//! `<ActionId>.json` and `<ActionId>.out`: opened `O_NOFOLLOW|O_NONBLOCK`,
//! a regular file of ours closed to others, read up to one byte past its
//! cap. Anything else reads as absent: a link, another owner, a file too
//! large, an unknown field, another version, an `id` that is not the file's
//! name, a `helper` that is not a [`TransactionId`], a control character in
//! the plan's text. The output's lines go through the relay's cleaning again
//! (the file is the user's to edit). Reading is file work: the app does it
//! off its thread.
//!
//! # Pruning
//!
//! When the folder is first opened and after each action's end: at most
//! [`RECORDS_KEPT`] actions, [`AGE_MAX_SECS`] old and [`TOTAL_MAX`] bytes in
//! all, the oldest go first; the actions running now are never pruned. Only
//! those names are removed, by name from the descriptor (`unlinkat` removes
//! a link itself, never what it points to), and so are the temporary files
//! of those names another process left (the store runs once per session;
//! this process's own are writes under way).
//!
//! # Instances
//!
//! When the folder is first opened, before anything is written in it, the
//! instance takes a shared `flock` on its descriptor and holds it as long
//! as the process lives: a second instance (another login of the same
//! user) writes its own actions beside the first's. Reading back and
//! settling what an earlier session left ([`recovery`]) turns that lock
//! exclusive, so it only happens while no other instance lives, and an
//! action under way is never taken for an interrupted one. The app does not
//! call [`recovery`] yet: only its tests do.
//!
//! Only a recovery holds the folder exclusive, and not for long, so the
//! opening waits for its shared lock at most [`flock::BRIEF_WAIT`]
//! ([`flock::wait_at_most`], which holds the wait's clock: the journal
//! holds none), never more. Past it the folder is refused
//! this time: each write is a failed write (the root lane's `committing`
//! one stops its step), a read reads nothing, a recovery is
//! [`HeldElsewhere`](recovery::RecoveryError::HeldElsewhere), and the next
//! call tries again. A lock that cannot be taken at all (an errno,
//! not "held elsewhere") is taken by no instance, so no recovery runs:
//! the journal writes, and never reads back.

mod entry;
mod record;
pub mod recovery;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustix::fs::{AtFlags, FileType, FlockOperation, Mode, OFlags};
use serde::{Deserialize, Serialize};

use super::action::{Intent, Lane};
use super::job::LINE_BYTES_MAX;
use crate::flock::{self, FlockError};
use crate::ident::ActionId;
use crate::private_dir::{
    ensure_private_dir, parse_temp_name, private, temp_name, PrivateDirError, TempFile,
};
use crate::process::{Relay, Relayed, Stream};
use crate::state_dir::{StateDir, StateDirError};

#[cfg(any(test, doc))]
use super::action::{Changed, StoreErrorKind};
#[cfg(any(test, doc))]
use super::engine::Ended;
#[cfg(any(test, doc))]
use super::{Progress, StoreError};
#[cfg(any(test, doc))]
use crate::backend::transaction::Transaction;
#[cfg(any(test, doc))]
use crate::ident::{SourceId, TransactionId};
pub use entry::*;
pub use record::*;

/// The journal's folder, in the state folder.
const FOLDER: &str = "transactions";
/// An output file's size at most: the output the app is shown at most.
pub const OUTPUT_MAX: usize = LINE_BYTES_MAX;
/// The actions kept at most.
pub const RECORDS_KEPT: usize = 200;
/// How old a kept action may be: 90 days, from its files' last change.
pub const AGE_MAX_SECS: u64 = 90 * 24 * 60 * 60;
/// The journal's size at most, every file counted.
pub const TOTAL_MAX: u64 = 64 * 1024 * 1024;

/// One line of `<id>.out`: a line of output, or the mark that more was
/// dropped.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OutLine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    t: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
}

/// An action's output as read back: each line cleaned again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    pub lines: Vec<String>,
    /// More was shown, or more came, than was kept.
    pub truncated: bool,
}

/// The two files of an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Record,
    Output,
}

impl Kind {
    fn suffix(self) -> &'static str {
        match self {
            Self::Record => ".json",
            Self::Output => ".out",
        }
    }

    fn cap(self) -> usize {
        match self {
            Self::Record => RECORD_MAX,
            Self::Output => OUTPUT_MAX,
        }
    }
}

fn file_name(id: &ActionId, kind: Kind) -> String {
    format!("{id}{}", kind.suffix())
}

/// The action and file a name is, or `None` for any other name.
fn parse_name(name: &str) -> Option<(ActionId, Kind)> {
    [Kind::Record, Kind::Output].into_iter().find_map(|kind| {
        let id = name.strip_suffix(kind.suffix())?.parse().ok()?;
        Some((id, kind))
    })
}

/// Whether `name` is a temporary file of one of our names that another
/// process left: this process's own are writes under way.
fn stale_temp(name: &str) -> bool {
    parse_temp_name(name)
        .is_some_and(|target| parse_name(target).is_some() && name != temp_name(target))
}

/// Why a write did not happen. Counted, never shown.
#[derive(Debug, thiserror::Error)]
enum WriteError {
    #[error(transparent)]
    State(#[from] StateDirError),
    #[error(transparent)]
    Folder(#[from] PrivateDirError),
    #[error("the state folder is refused")]
    NoFolder,
    /// The folder's shared lock was not taken in time (module docs).
    #[error("the journal's folder is held: {0}")]
    Lock(#[from] FlockError),
    #[error("the file would be larger than its cap")]
    TooLarge,
    #[error(transparent)]
    Encode(#[from] serde_json::Error),
    #[cfg(test)]
    #[error("refused by the test")]
    Refused,
}

/// The journal of a session's actions. Cheap to clone; opens nothing until
/// an action writes or a caller reads. See the [module](self) docs.
#[derive(Clone)]
pub struct Journal {
    /// `None` for the refusing seam: nothing is kept.
    shared: Option<Arc<Shared>>,
}

struct Shared {
    dir: StateDir,
    folder: Mutex<Option<Arc<Folder>>>,
    failed_writes: AtomicUsize,
    /// The actions under way: pruning leaves them.
    live: Mutex<BTreeSet<ActionId>>,
    /// The milestones whose writes the test refuses.
    #[cfg(test)]
    refused: Mutex<BTreeSet<Milestone>>,
    /// The owner files are checked against, when a test says another.
    #[cfg(test)]
    owner: Mutex<Option<u32>>,
    /// What the test runs once a recovery has listed the folder.
    #[cfg(test)]
    listed: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// How long the folder's lock is waited for, when a test says less
    /// than [`flock::BRIEF_WAIT`].
    #[cfg(test)]
    lock_wait: Mutex<Option<Duration>>,
}

/// `transactions/`, checked and held open.
struct Folder {
    path: PathBuf,
    fd: OwnedFd,
    uid: u32,
    /// This process holds its shared `flock` on the folder (module docs):
    /// false when the lock could not be taken, and then it never reads back
    /// nor settles anything.
    alive: AtomicBool,
    /// How many times the folder was flushed, for the tests to see it.
    #[cfg(test)]
    flushes: AtomicUsize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Seconds since the epoch, by the wall clock; 0 before it.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

impl Journal {
    /// The journal in `dir`'s `transactions/`; inactive for
    /// [`StateDir::Refuse`]. Nothing is opened yet.
    pub fn new(dir: StateDir) -> Self {
        let shared = (dir != StateDir::Refuse).then(|| {
            Arc::new(Shared {
                dir,
                folder: Mutex::new(None),
                failed_writes: AtomicUsize::new(0),
                live: Mutex::new(BTreeSet::new()),
                #[cfg(test)]
                refused: Mutex::new(BTreeSet::new()),
                #[cfg(test)]
                owner: Mutex::new(None),
                #[cfg(test)]
                listed: Mutex::new(None),
                #[cfg(test)]
                lock_wait: Mutex::new(None),
            })
        });
        Self { shared }
    }

    /// Whether actions are kept: false for the refusing seam.
    pub fn is_active(&self) -> bool {
        self.shared.is_some()
    }

    /// The state folder this session writes to, for what else the app keeps
    /// there: [`StateDir::Refuse`] when the journal is the refusing seam, so
    /// a build that keeps nothing writes nothing.
    pub fn state_dir(&self) -> StateDir {
        self.shared
            .as_ref()
            .map_or(StateDir::Refuse, |shared| shared.dir.clone())
    }

    /// How many writes failed this session, for Advanced.
    pub fn failed_writes(&self) -> usize {
        self.shared
            .as_ref()
            .map_or(0, |shared| shared.failed_writes.load(Ordering::Relaxed))
    }

    /// The recorder of a starting action, `None` when nothing is kept. No
    /// file is touched: the entry writes on the action's thread.
    pub fn entry(&self, id: &ActionId, lane: Lane, intent: &Intent) -> Option<Arc<Entry>> {
        let shared = self.shared.as_ref()?;
        lock(&shared.live).insert(id.clone());
        Some(Arc::new(Entry {
            shared: Arc::clone(shared),
            id: id.clone(),
            lane,
            intent: IntentKind::from(intent),
            state: Mutex::new(EntryState::default()),
        }))
    }

    /// Prunes the folder (module docs), opening it first if need be: the
    /// store's start does this off the app's thread.
    pub fn prune(&self) {
        if let Some(shared) = &self.shared {
            if let Ok(folder) = shared.folder() {
                shared.prune(&folder);
            }
        }
    }

    /// One action's record, or `None` when it is absent or refused.
    pub fn read(&self, id: &ActionId) -> Option<Record> {
        let shared = self.shared.as_ref()?;
        let folder = shared.folder().ok()?;
        shared.read_record(&folder, id)
    }

    /// Every record that reads, the latest started first. For display: a
    /// folder that cannot be opened or listed shows no record (a
    /// [`recovery`](Self::recovery) says why instead).
    pub fn records(&self) -> Vec<Record> {
        let Some(shared) = &self.shared else {
            return Vec::new();
        };
        let Ok(folder) = shared.folder() else {
            return Vec::new();
        };
        let Ok(ids) = record_ids(&folder) else {
            return Vec::new();
        };
        let mut records: Vec<Record> = ids
            .iter()
            .filter_map(|id| shared.read_record(&folder, id))
            .collect();
        latest_first(&mut records);
        records
    }

    /// One action's output, each line cleaned again, or `None` when it is
    /// absent or refused.
    pub fn output(&self, id: &ActionId) -> Option<Output> {
        let shared = self.shared.as_ref()?;
        let folder = shared.folder().ok()?;
        let bytes = shared.read_file(&folder, id, Kind::Output)?;
        let mut output = Output::default();
        let mut relay = Relay::default();
        for line in bytes.split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            // Nothing follows the mark.
            if output.truncated {
                return None;
            }
            match serde_json::from_slice::<OutLine>(line).ok()? {
                OutLine {
                    t: Some(text),
                    truncated: false,
                } => {
                    // The file is the user's to edit: its text is cleaned
                    // as the relay cleans a command's output.
                    let relayed = relay.push(Stream::Stdout, text.as_bytes());
                    let ended = relay.push(Stream::Stdout, b"\n");
                    output
                        .lines
                        .extend(relayed.into_iter().chain(ended).filter_map(
                            |relayed| match relayed {
                                Relayed::Line { text, .. } => Some(text),
                                Relayed::Stopped => None,
                            },
                        ));
                }
                OutLine {
                    t: None,
                    truncated: true,
                } => output.truncated = true,
                _ => return None,
            }
        }
        Some(output)
    }

    /// Refuses the writes of these milestones from now on (the output's
    /// write is `Ended`'s): the failure the journal meets on a full disk,
    /// with nothing written instead.
    #[cfg(test)]
    pub fn refuse_writes(&self, milestones: &[Milestone]) {
        let shared = self.shared.as_ref().expect("an active journal");
        lock(&shared.refused).extend(milestones.iter().copied());
    }

    /// Checks the files against another owner from now on, to test files
    /// that are not ours.
    #[cfg(test)]
    pub fn expect_owner(&self, uid: u32) {
        let shared = self.shared.as_ref().expect("an active journal");
        *lock(&shared.owner) = Some(uid);
    }

    /// Waits for the folder's lock at most `bound` from now on, not
    /// [`flock::BRIEF_WAIT`].
    #[cfg(test)]
    pub fn wait_for_the_lock_at_most(&self, bound: Duration) {
        let shared = self.shared.as_ref().expect("an active journal");
        *lock(&shared.lock_wait) = Some(bound);
    }

    /// How many times the folder was flushed after a write.
    #[cfg(test)]
    pub fn folder_flushes(&self) -> usize {
        let shared = self.shared.as_ref().expect("an active journal");
        shared
            .folder()
            .map_or(0, |folder| folder.flushes.load(Ordering::SeqCst))
    }
}

impl Shared {
    /// `transactions/`, opened from the state folder's descriptor by the
    /// shared private-folder rules (0700, ours, not a link) and held; the
    /// first opening prunes it.
    fn folder(&self) -> Result<Arc<Folder>, WriteError> {
        let mut held = lock(&self.folder);
        if let Some(folder) = &*held {
            return Ok(Arc::clone(folder));
        }
        let state = self.dir.open()?.ok_or(WriteError::NoFolder)?;
        let path = state.path().join(FOLDER);
        let fd = ensure_private_dir(state.fd(), FOLDER, state.uid(), &path)?;
        // Before anything is written, kept with the descriptor for the
        // process's life; waited for while a recovery holds the folder
        // alone, never past the bound (module docs).
        let alive =
            match flock::wait_at_most(&fd, FlockOperation::NonBlockingLockShared, self.lock_wait())
            {
                Ok(()) => true,
                Err(FlockError::Os(_)) => false,
                Err(held) => return Err(WriteError::Lock(held)),
            };
        let folder = Arc::new(Folder {
            path,
            fd,
            uid: state.uid(),
            alive: AtomicBool::new(alive),
            #[cfg(test)]
            flushes: AtomicUsize::new(0),
        });
        *held = Some(Arc::clone(&folder));
        drop(held);
        self.prune(&folder);
        Ok(folder)
    }

    /// How long the folder's lock is waited for at most.
    fn lock_wait(&self) -> Duration {
        #[cfg(test)]
        if let Some(bound) = *lock(&self.lock_wait) {
            return bound;
        }
        flock::BRIEF_WAIT
    }

    /// The owner the files must have.
    fn owner(&self, folder: &Folder) -> u32 {
        #[cfg(test)]
        if let Some(uid) = *lock(&self.owner) {
            return uid;
        }
        folder.uid
    }

    /// Writes `bytes` as `id`'s file of `kind`, whole or not at all, and
    /// flushes the file and the folder.
    fn write(
        &self,
        id: &ActionId,
        kind: Kind,
        milestone: Milestone,
        bytes: &[u8],
    ) -> Result<(), WriteError> {
        #[cfg(test)]
        if lock(&self.refused).contains(&milestone) {
            return Err(WriteError::Refused);
        }
        // Read by the test's seam only.
        let _ = milestone;
        if bytes.len() > kind.cap() {
            return Err(WriteError::TooLarge);
        }
        let folder = self.folder()?;
        let name = file_name(id, kind);
        let temp =
            TempFile::create::<PrivateDirError>(&folder.fd, &name, &folder.path, |out, path| {
                out.write_all(bytes)
                    .map_err(|e| PrivateDirError::io("write", path, e))
            })?;
        temp.rename_in()?;
        flush(&folder)?;
        Ok(())
    }

    /// Writes `record` as its `<id>.json`, whole or not at all: an action's
    /// own writes and the settling of an interrupted one.
    fn write_record(&self, record: &Record, milestone: Milestone) -> Result<(), WriteError> {
        let mut bytes = serde_json::to_vec(record)?;
        bytes.push(b'\n');
        self.write(&record.id, Kind::Record, milestone, &bytes)
    }

    fn read_record(&self, folder: &Folder, id: &ActionId) -> Option<Record> {
        let bytes = self.read_file(folder, id, Kind::Record)?;
        let record: Record = serde_json::from_slice(&bytes).ok()?;
        record.valid(id).then_some(record)
    }

    /// The bytes of `id`'s file of `kind`, when it is a regular file of
    /// ours, closed to others, within its cap; opened from the folder's
    /// descriptor without following a link or waiting on a fifo.
    fn read_file(&self, folder: &Folder, id: &ActionId, kind: Kind) -> Option<Vec<u8>> {
        let cap = kind.cap();
        let fd = rustix::fs::openat(
            &folder.fd,
            file_name(id, kind).as_str(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let stat = rustix::fs::fstat(&fd).ok()?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || !private(&stat, self.owner(folder))
            || usize::try_from(stat.st_size).map_or(true, |size| size > cap)
        {
            return None;
        }
        let mut bytes = Vec::new();
        File::from(fd)
            .take(cap as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() <= cap).then_some(bytes)
    }

    /// Prunes the folder (module docs). Best effort: what cannot be read or
    /// removed stays.
    fn prune(&self, folder: &Folder) {
        let Ok(names) = names(folder.fd.as_fd()) else {
            return;
        };
        #[derive(Default)]
        struct Files {
            names: Vec<String>,
            bytes: u64,
            changed: u64,
        }
        let mut actions: BTreeMap<ActionId, Files> = BTreeMap::new();
        for name in names {
            let Ok(name) = name.into_string() else {
                continue;
            };
            if let Some((id, _)) = parse_name(&name) {
                // The entry itself: a link is a link, never what it names.
                let Ok(stat) =
                    rustix::fs::statat(&folder.fd, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)
                else {
                    continue;
                };
                let files = actions.entry(id).or_default();
                files.bytes = files
                    .bytes
                    .saturating_add(u64::try_from(stat.st_size).unwrap_or(0));
                files.changed = files.changed.max(u64::try_from(stat.st_mtime).unwrap_or(0));
                files.names.push(name);
            } else if stale_temp(&name) {
                let _ = rustix::fs::unlinkat(&folder.fd, name.as_str(), AtFlags::empty());
            }
        }
        // Read after the listing: an action that wrote files before it was
        // listed is in it unless it has ended.
        let live = lock(&self.live).clone();
        let mut newest_first: Vec<_> = actions.into_iter().collect();
        newest_first.sort_by(|(a_id, a), (b_id, b)| (b.changed, b_id).cmp(&(a.changed, a_id)));
        let now = now();
        let (mut kept, mut bytes, mut full) = (0usize, 0u64, false);
        for (id, files) in newest_first {
            let fits = kept < RECORDS_KEPT
                && now.saturating_sub(files.changed) <= AGE_MAX_SECS
                && bytes.saturating_add(files.bytes) <= TOTAL_MAX;
            // Once one does not fit, every older one goes too.
            full |= !fits;
            if full && !live.contains(&id) {
                for name in &files.names {
                    let _ = rustix::fs::unlinkat(&folder.fd, name.as_str(), AtFlags::empty());
                }
                continue;
            }
            kept += 1;
            bytes = bytes.saturating_add(files.bytes);
        }
    }
}

/// Flushes the folder, so a rename in it survives a crash.
fn flush(folder: &Folder) -> Result<(), PrivateDirError> {
    rustix::fs::fsync(&folder.fd).map_err(|e| PrivateDirError::io("flush", &folder.path, e))?;
    #[cfg(test)]
    folder.flushes.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

/// The actions whose record the folder lists, read or not.
fn record_ids(folder: &Folder) -> rustix::io::Result<Vec<ActionId>> {
    Ok(names(folder.fd.as_fd())?
        .iter()
        .filter_map(|name| match parse_name(name.to_str().ok()?)? {
            (id, Kind::Record) => Some(id),
            (_, Kind::Output) => None,
        })
        .collect())
}

/// Sorts records the latest started first.
fn latest_first(records: &mut [Record]) {
    records.sort_by(|a, b| (b.started_at, &b.id).cmp(&(a.started_at, &a.id)));
}

/// The names in `dir`, `.` and `..` left out.
fn names(dir: BorrowedFd<'_>) -> rustix::io::Result<Vec<CString>> {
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

#[cfg(test)]
mod tests;
