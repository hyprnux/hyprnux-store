//! The index kept up to date: a thread that rebuilds it when pacman's files
//! change, and the cell it publishes into.
//!
//! **Followed by inotify, never by a timer.** [`WatchTargets`] names what a
//! change of the catalog can come from: the sync and local database folders,
//! `pacman.conf` and the `pacman.d` folder (the editions' `Include` files and
//! the mirror lists), and `db.lck`. The watch is armed before the first
//! build, so a change during it is not missed, and one thread waits on the
//! watch and a stop socket together, without a timeout.
//!
//! **One rebuild per burst, never during a transaction.** After a wake the
//! loop drains the events, lets the burst settle
//! ([`COALESCE`](hyprnux_appearance::file_watch::COALESCE)) and rebuilds. While
//! `db.lck` exists pacman is changing the databases and a read would see them
//! half written: the rebuild waits, and the lock's removal is itself an
//! event that wakes the loop. (`pacman -D --asdeps` rewrites a `desc` in
//! place, which the folder watch does not count; like every pacman run that
//! writes the databases it takes the lock, whose removal wakes the loop.)
//! Events that arrive during a build stay queued, and give one more rebuild.
//! A build that ran while the lock was held (the first one can: it starts
//! with the store; any other can see the lock appear mid-read) is published
//! marked stale, so nothing is qualified from it until the lock's removal
//! brings a clean one. Until a rebuild lands the index may be behind the
//! files; what a target is qualified from is checked against the files
//! themselves, not against this loop (see the index docs).
//!
//! **An orphaned lock is told, never touched.** A lock that stays (pacman was
//! killed) would keep the rebuild waiting for good. Each time the loop looks
//! at the lock it keeps what it saw ([`LockHeld`]: the path and the lock's own
//! modification time, no link followed, nothing read); Advanced builds its
//! line from it ([`LockHeld::text`]), and the choice between "waiting" and
//! "may be left over" is made against the clock when the line is built, so no
//! timer is needed: the lock's time does not move while it is held. The store
//! never offers to remove the file and never removes it.
//!
//! **Asked to rebuild, not polled.** [`IndexWatcher::rebuild`] wakes the loop
//! for one rebuild, for a reader that learned something no file event says
//! (the repository order, which comes from a program, can be read now after
//! it failed at the last build).
//!
//! **A failed rebuild keeps the last index**, marked stale
//! ([`PacmanIndex::marked_stale`]): browsing keeps working and no target is
//! qualified from it. A first build that fails is reported to whoever asks.
//! If the files cannot be followed at all the index is marked stale the same
//! way, since nothing would ever refresh it.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use hyprnux_appearance::file_watch::{TargetsWatch, COALESCE};
use rustix::event::{poll, PollFd, PollFlags};
use rustix::io::Errno;

use super::index::{IndexError, PacmanIndex};
use crate::backend::SystemRoot;
use crate::i18n::{keys, I18n};

#[cfg(test)]
mod tests;

/// What the loop does after it drained a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterDrain {
    Rebuild,
    /// pacman holds its lock: its removal wakes the loop again.
    WaitForUnlock,
}

/// The decision of the loop, alone so that a table can pin it.
pub fn after_drain(lock_present: bool) -> AfterDrain {
    if lock_present {
        AfterDrain::WaitForUnlock
    } else {
        AfterDrain::Rebuild
    }
}

/// How long pacman's lock must have been there for Advanced to say it may be
/// left over. pacman takes the lock for the whole transaction, downloads
/// included, so a long update on a slow line can hold it for many minutes;
/// half an hour is past any such run, and the line only says "may" anyway.
pub const ORPHAN_AFTER: Duration = Duration::from_secs(30 * 60);

/// pacman's lock as the loop last saw it, present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockHeld {
    path: PathBuf,
    /// The lock's own modification time. `None` when it could not be told:
    /// the line then never says the lock is old.
    since: Option<SystemTime>,
}

impl LockHeld {
    /// How long the lock has been there at `now`; `None` when its time
    /// could not be told or is in the future (a clock that moved back).
    pub fn age(&self, now: SystemTime) -> Option<Duration> {
        self.since.and_then(|since| now.duration_since(since).ok())
    }

    /// Whether the lock has been there for [`ORPHAN_AFTER`] at `now`. A lock
    /// dated in the future is not old.
    pub fn looks_orphaned(&self, now: SystemTime) -> bool {
        self.age(now).is_some_and(|age| age >= ORPHAN_AFTER)
    }

    /// The Advanced line: the lists wait for another update, and once the
    /// lock is old, that it may be left over from an interrupted one.
    pub fn text(&self, i18n: &I18n, now: SystemTime) -> String {
        if self.looks_orphaned(now) {
            i18n.t_with(
                keys::SOURCES_ADVANCED_LOCK_LEFT_OVER,
                &[("path", &self.path.display().to_string())],
            )
        } else {
            i18n.t(keys::SOURCES_ADVANCED_LOCK_WAITING)
        }
    }
}

/// `lock` as it is now: `None` only when the file is missing, doubt counting
/// as present. Only the lock's own entry is looked at, never what a link
/// points to, and nothing is read from it.
fn lock_held(lock: &Path) -> Option<LockHeld> {
    let held = |since| {
        Some(LockHeld {
            path: lock.to_path_buf(),
            since,
        })
    };
    match std::fs::symlink_metadata(lock) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => held(None),
        Ok(meta) => held(meta.modified().ok()),
    }
}

/// Whether `lock` exists, doubt counting as yes: only a missing file is
/// absent. The one rule for "pacman is changing the databases", also the
/// update check's.
pub(crate) fn lock_present(lock: &Path) -> bool {
    lock_held(lock).is_some()
}

/// The files and folders a rebuild follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchTargets {
    pub files: Vec<PathBuf>,
    pub folders: Vec<PathBuf>,
    /// pacman's lock, also among `files`: a rebuild never starts while it
    /// exists.
    pub lock: PathBuf,
}

impl WatchTargets {
    pub fn of(root: &SystemRoot) -> Self {
        Self {
            files: vec![root.pacman_conf(), root.pacman_lock()],
            folders: vec![
                root.pacman_sync_dir(),
                root.pacman_local_dir(),
                root.pacman_d_dir(),
            ],
            lock: root.pacman_lock(),
        }
    }
}

#[derive(Debug, Default)]
struct CellState {
    current: Option<Arc<PacmanIndex>>,
    /// Why there is no index, until there is one.
    first_error: Option<Arc<IndexError>>,
    /// Counts every publication, good or failed.
    generation: u64,
    /// Counts the rebuilds put off because pacman held its lock.
    deferred: u64,
    /// The lock, when the loop last looked and it was there.
    lock: Option<LockHeld>,
    closed: bool,
}

/// The current index and what changed it. Readers wait for the first build
/// ([`current_blocking`](Self::current_blocking)) and then take whatever is
/// current; the watcher publishes into it.
#[derive(Debug, Default)]
pub struct IndexCell {
    state: Mutex<CellState>,
    changed: Condvar,
}

impl IndexCell {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, CellState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A build's result. A good index replaces the current one; a failure
    /// keeps the current one, marked stale, or is the reason there is none.
    pub fn publish(&self, result: Result<PacmanIndex, IndexError>) {
        let mut state = self.state();
        match result {
            Ok(index) => {
                state.current = Some(Arc::new(index));
                state.first_error = None;
            }
            Err(why) => {
                let why = Arc::new(why);
                match state.current.take() {
                    Some(last) => {
                        state.current = Some(Arc::new(last.marked_stale(why)));
                    }
                    None => state.first_error = Some(why),
                }
            }
        }
        state.generation += 1;
        drop(state);
        self.changed.notify_all();
    }

    fn note_deferred(&self, lock: Option<LockHeld>) {
        let mut state = self.state();
        state.deferred += 1;
        state.lock = lock;
        drop(state);
        self.changed.notify_all();
    }

    /// What the loop saw of the lock when it last looked: a rebuild ends with
    /// the lock as the look after it saw it, one that is put off keeps the
    /// lock it saw.
    fn set_lock(&self, lock: Option<LockHeld>) {
        self.state().lock = lock;
    }

    /// The lock the rebuild is waiting for, as of the loop's last look.
    pub fn lock_held(&self) -> Option<LockHeld> {
        self.state().lock.clone()
    }

    /// Nothing will be published any more.
    pub fn close(&self) {
        self.state().closed = true;
        self.changed.notify_all();
    }

    /// The index as of now, if one was built.
    pub fn current(&self) -> Option<Arc<PacmanIndex>> {
        self.state().current.clone()
    }

    /// The current index, waiting for the first build if there is none yet.
    /// A first build that failed is that error, until a later one works.
    pub fn current_blocking(&self) -> Result<Arc<PacmanIndex>, Arc<IndexError>> {
        self.current_with_generation().map(|(_, index)| index)
    }

    /// [`current_blocking`](Self::current_blocking), with the generation the
    /// index was published at, both taken under one lock: a caller that
    /// waits for the next change ([`wait_change`](Self::wait_change)) from
    /// this generation misses none.
    pub fn current_with_generation(&self) -> Result<(u64, Arc<PacmanIndex>), Arc<IndexError>> {
        let mut state = self.state();
        loop {
            if let Some(index) = &state.current {
                return Ok((state.generation, Arc::clone(index)));
            }
            if let Some(why) = &state.first_error {
                return Err(Arc::clone(why));
            }
            if state.closed {
                return Err(Arc::new(IndexError::Stopped));
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// How many results were published.
    pub fn generation(&self) -> u64 {
        self.state().generation
    }

    /// Blocks until a result newer than generation `seen` is published or
    /// `woken()` is true, and returns the generation as of then. `woken` is
    /// asked under the cell's lock, and [`wake`](Self::wake) makes the
    /// waiter ask again, so a caller that changes what `woken` reads and
    /// then wakes is never missed. A closed cell waits for `woken` alone.
    /// No timeout.
    pub fn wait_change_or(&self, seen: u64, woken: impl Fn() -> bool) -> u64 {
        let mut state = self.state();
        loop {
            if state.generation > seen || woken() {
                return state.generation;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Makes every [`wait_change_or`](Self::wait_change_or) ask its `woken`
    /// again.
    pub fn wake(&self) {
        let state = self.state();
        drop(state);
        self.changed.notify_all();
    }

    /// Blocks until a result newer than generation `seen` is published, and
    /// returns its generation; `None` once none will come (the thread
    /// ended). No timeout: a publication or the close wakes it.
    pub fn wait_change(&self, seen: u64) -> Option<u64> {
        let mut state = self.state();
        loop {
            if state.generation > seen {
                return Some(state.generation);
            }
            if state.closed {
                return None;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Blocks until `ready` holds, or `deadline` passes: a failure guard for
    /// tests, which wait for an event and never sleep.
    #[cfg(test)]
    fn wait_until(
        &self,
        deadline: Duration,
        ready: impl Fn(&CellState) -> bool,
    ) -> Option<MutexGuard<'_, CellState>> {
        let (state, _) = self
            .changed
            .wait_timeout_while(self.state(), deadline, |state| !ready(state))
            .unwrap_or_else(PoisonError::into_inner);
        ready(&state).then_some(state)
    }

    /// The generation once it passes `seen`; `None` at the deadline.
    #[cfg(test)]
    pub fn wait_beyond(&self, seen: u64, deadline: Duration) -> Option<u64> {
        self.wait_until(deadline, |state| state.generation > seen)
            .map(|state| state.generation)
    }

    /// How many rebuilds were put off, once more than `seen`; `None` at the
    /// deadline.
    #[cfg(test)]
    pub fn wait_deferred_beyond(&self, seen: u64, deadline: Duration) -> Option<u64> {
        self.wait_until(deadline, |state| state.deferred > seen)
            .map(|state| state.deferred)
    }

    #[cfg(test)]
    pub fn deferred(&self) -> u64 {
        self.state().deferred
    }

    /// Whether the thread ended, by the deadline.
    #[cfg(test)]
    pub fn wait_closed(&self, deadline: Duration) -> bool {
        self.wait_until(deadline, |state| state.closed).is_some()
    }
}

/// What the thread builds with: reads the databases and returns the index.
pub type Build = Box<dyn FnMut() -> Result<PacmanIndex, IndexError> + Send>;

/// Builds, and marks the result stale when pacman held its lock before or
/// after the build: what was read may be half written. Also returns the lock
/// as the look after the build saw it, so what is said of the lock and the
/// stale reason come from the same look.
fn build_unlocked(
    build: &mut Build,
    lock: &Path,
) -> (Result<PacmanIndex, IndexError>, Option<LockHeld>) {
    let held_before = lock_present(lock);
    let built = build();
    let held_after = lock_held(lock);
    let result = match built {
        Ok(index) if held_before || held_after.is_some() => {
            Ok(index.marked_stale(Arc::new(IndexError::Locked)))
        }
        other => other,
    };
    (result, held_after)
}

/// A build, published together with the lock it ended with.
fn rebuild(cell: &IndexCell, build: &mut Build, lock: &Path) {
    let (result, held) = build_unlocked(build, lock);
    cell.set_lock(held);
    cell.publish(result);
}

/// Closes the cell when the thread ends, however it ends, so no reader waits
/// for a build that will not come.
struct Closing(Arc<IndexCell>);

impl Drop for Closing {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// The thread that follows the files and rebuilds. Dropping it asks the
/// thread to stop (it ends by itself, without being waited for);
/// [`stop_and_join`](Self::stop_and_join) waits.
#[derive(Debug)]
pub struct IndexWatcher {
    stop: UnixStream,
    /// Written to ask for one rebuild (see [`rebuild`](Self::rebuild)).
    nudge: UnixStream,
    thread: Option<JoinHandle<()>>,
}

impl IndexWatcher {
    /// Starts the thread: it arms the watch, builds once and publishes into
    /// `cell`, then rebuilds on each change.
    pub fn spawn(targets: WatchTargets, cell: Arc<IndexCell>, build: Build) -> io::Result<Self> {
        let (stop, stopped) = UnixStream::pair()?;
        let (nudge, nudged) = UnixStream::pair()?;
        // Neither end may block: a full buffer is a rebuild already asked
        // for, and the thread reads only what is there.
        nudge.set_nonblocking(true)?;
        nudged.set_nonblocking(true)?;
        let thread = thread::Builder::new()
            .name("hyprnux-store-pacman-index".to_string())
            .spawn(move || run(targets, cell, build, stopped, nudged))?;
        Ok(Self {
            stop,
            nudge,
            thread: Some(thread),
        })
    }

    /// Asks for one rebuild, even though no watched file changed. Requests
    /// that come while one is pending give that one rebuild. It still waits
    /// while pacman holds its lock.
    pub fn rebuild(&self) {
        // A full buffer means one is already pending; a hung-up thread has
        // nothing left to wake.
        let _ = (&self.nudge).write(&[1]);
    }

    fn ask_to_stop(&self) {
        // The thread sees the other end hang up.
        let _ = self.stop.shutdown(std::net::Shutdown::Both);
    }

    /// Stops the thread and waits for it (a build in progress finishes
    /// first).
    pub fn stop_and_join(mut self) {
        self.ask_to_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for IndexWatcher {
    fn drop(&mut self) {
        self.ask_to_stop();
    }
}

enum Ready {
    Changes,
    Nudge,
    Stop,
}

/// Blocks until the watch has events, a rebuild was asked for, or the stop
/// socket hangs up.
fn wait_ready(watch: &TargetsWatch, stop: &UnixStream, nudge: &UnixStream) -> io::Result<Ready> {
    loop {
        let mut fds = [
            PollFd::new(watch, PollFlags::IN),
            PollFd::new(stop, PollFlags::IN),
            PollFd::new(nudge, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(errno) => return Err(errno.into()),
        }
        if !fds[1].revents().is_empty() {
            return Ok(Ready::Stop);
        }
        if !fds[0].revents().is_empty() {
            return Ok(Ready::Changes);
        }
        if !fds[2].revents().is_empty() {
            return Ok(Ready::Nudge);
        }
    }
}

/// Reads the requests that are there, however many.
fn take_nudges(mut nudge: &UnixStream) {
    let mut sink = [0u8; 64];
    loop {
        match nudge.read(&mut sink) {
            Ok(n) if n > 0 => {}
            // Empty, closed or failed: nothing more to take.
            _ => return,
        }
    }
}

/// Blocks until asked to stop.
fn wait_for_stop(stop: &UnixStream) {
    loop {
        let mut fds = [PollFd::new(stop, PollFlags::IN)];
        match poll(&mut fds, None) {
            Err(Errno::INTR) => continue,
            _ => return,
        }
    }
}

fn run(
    targets: WatchTargets,
    cell: Arc<IndexCell>,
    mut build: Build,
    stop: UnixStream,
    nudge: UnixStream,
) {
    let _closing = Closing(Arc::clone(&cell));
    // Armed before the first build: a change during it stays queued.
    let mut watch = match TargetsWatch::with_folders(targets.files.clone(), targets.folders.clone())
    {
        Ok(watch) => watch,
        Err(why) => {
            eprintln!("hyprnux-store: cannot follow the package databases: {why}");
            rebuild(&cell, &mut build, &targets.lock);
            // Nothing will refresh it: say so.
            cell.publish(Err(IndexError::Follow(why.kind())));
            wait_for_stop(&stop);
            return;
        }
    };
    rebuild(&cell, &mut build, &targets.lock);
    loop {
        let followed = match wait_ready(&watch, &stop, &nudge) {
            Ok(Ready::Stop) => return,
            Ok(Ready::Changes) => {
                take_nudges(&nudge);
                watch.drain().and_then(|changed| {
                    if changed {
                        watch.settle(COALESCE)?;
                    }
                    Ok(changed)
                })
            }
            Ok(Ready::Nudge) => {
                take_nudges(&nudge);
                Ok(true)
            }
            Err(why) => Err(why),
        };
        match followed {
            Ok(false) => {}
            Ok(true) => {
                let held = lock_held(&targets.lock);
                match after_drain(held.is_some()) {
                    AfterDrain::Rebuild => rebuild(&cell, &mut build, &targets.lock),
                    AfterDrain::WaitForUnlock => cell.note_deferred(held),
                }
            }
            Err(why) => {
                eprintln!("hyprnux-store: the package databases are no longer followed: {why}");
                cell.publish(Err(IndexError::Follow(why.kind())));
                wait_for_stop(&stop);
                return;
            }
        }
    }
}
