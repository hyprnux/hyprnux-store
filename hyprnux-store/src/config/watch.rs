//! The config kept up to date: a thread that re-reads when `store.json` or a
//! lock file changes, and the cell it publishes into.
//!
//! **Followed by inotify, never by a timer.** The watch is armed before the
//! first read, so a change during it is not missed, and one thread waits on
//! the watch and a stop socket together, without a timeout. Each file sits
//! on the deepest folder that exists and moves down as the missing ones
//! appear (`/etc/hyprnux` need not exist yet).
//!
//! **One read per burst.** After a wake the loop drains the events, lets the
//! burst settle ([`COALESCE`]) and reads everything again: both lock files
//! and `store.json`, so a changed lock is applied to the person's values at
//! once, and a removed one hands them back. A read that gives what the cell
//! already holds publishes nothing.
//!
//! If the files can no longer be followed the cell keeps its last value and
//! says so ([`ConfigCell::is_following`]).

use std::io;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
#[cfg(test)]
use std::time::Duration;

use hyprnux_appearance::file_watch::{TargetsWatch, COALESCE};
use rustix::event::{poll, PollFd, PollFlags};
use rustix::io::Errno;

use super::load::ConfigSource;
use super::{EffectiveConfig, LockState};

#[cfg(test)]
mod tests;

struct CellState {
    current: Arc<EffectiveConfig>,
    /// Counts every publication.
    generation: u64,
    following: bool,
    /// The thread ended: nothing will be published any more.
    closed: bool,
}

/// The current config and what changed it.
pub struct ConfigCell {
    state: Mutex<CellState>,
    changed: Condvar,
}

impl ConfigCell {
    fn new(first: EffectiveConfig) -> Self {
        Self {
            state: Mutex::new(CellState {
                current: Arc::new(first),
                generation: 0,
                following: true,
                closed: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, CellState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The config as of now. Never empty: the first read is made before the
    /// cell is handed out.
    pub fn current(&self) -> Arc<EffectiveConfig> {
        Arc::clone(&self.state().current)
    }

    /// How many configs were published after the first.
    pub fn generation(&self) -> u64 {
        self.state().generation
    }

    /// Whether the files are still followed.
    pub fn is_following(&self) -> bool {
        self.state().following
    }

    /// Blocks until a config newer than generation `seen` is published, and
    /// returns its generation; `None` once none will come (the files are no
    /// longer followed, or the thread ended). No timeout: the watch thread's
    /// publication wakes it.
    pub fn wait_beyond(&self, seen: u64) -> Option<u64> {
        let mut state = self.state();
        loop {
            if state.generation > seen {
                return Some(state.generation);
            }
            if !state.following || state.closed {
                return None;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Replaces the config when `next` differs from it.
    fn publish(&self, next: EffectiveConfig) {
        let mut state = self.state();
        if *state.current == next {
            return;
        }
        report_unusable(&next, Some(&state.current.locks));
        state.current = Arc::new(next);
        state.generation += 1;
        drop(state);
        self.changed.notify_all();
    }

    fn stop_following(&self) {
        self.state().following = false;
        self.changed.notify_all();
    }

    fn close(&self) {
        self.state().closed = true;
        self.changed.notify_all();
    }

    /// Blocks until `ready` holds for the current config, or `deadline`
    /// passes: a failure guard for tests, which wait for an event and never
    /// sleep.
    #[cfg(test)]
    pub fn wait_for(
        &self,
        deadline: Duration,
        ready: impl Fn(&EffectiveConfig) -> bool,
    ) -> Option<Arc<EffectiveConfig>> {
        let (state, _) = self
            .changed
            .wait_timeout_while(self.state(), deadline, |state| !ready(&state.current))
            .unwrap_or_else(PoisonError::into_inner);
        ready(&state.current).then(|| Arc::clone(&state.current))
    }
}

/// One line on stderr when a lock file becomes unusable, or unusable for
/// another reason: the person at a terminal can then see why everything is locked.
fn report_unusable(next: &EffectiveConfig, before: Option<&LockState>) {
    if let LockState::Unusable(error) = &next.locks {
        if before != Some(&next.locks) {
            eprintln!("hyprnux-store: the administrator's locks cannot be used, every setting is locked to its default: {error}");
        }
    }
}

/// The thread that follows the files. Dropping it asks the thread to stop
/// (it ends by itself, without being waited for);
/// [`stop_and_join`](Self::stop_and_join) waits.
#[derive(Debug)]
pub struct ConfigWatcher {
    cell: Arc<ConfigCell>,
    stop: UnixStream,
    #[cfg_attr(not(test), expect(dead_code))] // joined by `stop_and_join`, which only tests call
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for ConfigCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigCell").finish_non_exhaustive()
    }
}

impl ConfigWatcher {
    /// Arms the watch, reads once and starts the thread. An error means the
    /// files cannot be followed at all: the caller then keeps
    /// [`ConfigSource::load`]'s one-off result, and that is only as fresh as
    /// the moment it was read.
    pub fn spawn(source: ConfigSource) -> io::Result<Self> {
        let watch = TargetsWatch::new(source.watched())?;
        let (stop, stopped) = UnixStream::pair()?;
        let first = source.load();
        report_unusable(&first, None);
        let cell = Arc::new(ConfigCell::new(first));
        let thread = {
            let cell = Arc::clone(&cell);
            thread::Builder::new()
                .name("hyprnux-store-config".to_string())
                .spawn(move || {
                    let _closing = Closing(Arc::clone(&cell));
                    run(source, &cell, watch, &stopped);
                })?
        };
        Ok(Self {
            cell,
            stop,
            thread: Some(thread),
        })
    }

    pub fn cell(&self) -> Arc<ConfigCell> {
        Arc::clone(&self.cell)
    }

    fn ask_to_stop(&self) {
        // The thread sees the other end hang up.
        let _ = self.stop.shutdown(std::net::Shutdown::Both);
    }

    /// Stops the thread and waits for it.
    #[cfg_attr(not(test), expect(dead_code))]
    pub fn stop_and_join(mut self) {
        self.ask_to_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ConfigWatcher {
    fn drop(&mut self) {
        self.ask_to_stop();
    }
}

/// Closes the cell when the thread ends, however it ends, so no one waits
/// for a config that will not come.
struct Closing(Arc<ConfigCell>);

impl Drop for Closing {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Blocks until the watch has events or the stop socket hangs up; `true` for
/// events.
fn wait_ready(watch: &TargetsWatch, stop: &UnixStream) -> io::Result<bool> {
    loop {
        let mut fds = [
            PollFd::new(watch, PollFlags::IN),
            PollFd::new(stop, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(errno) => return Err(errno.into()),
        }
        if !fds[1].revents().is_empty() {
            return Ok(false);
        }
        if !fds[0].revents().is_empty() {
            return Ok(true);
        }
    }
}

fn run(source: ConfigSource, cell: &ConfigCell, mut watch: TargetsWatch, stop: &UnixStream) {
    loop {
        let followed = match wait_ready(&watch, stop) {
            Ok(true) => watch.drain().and_then(|changed| {
                if changed {
                    watch.settle(COALESCE)?;
                }
                Ok(changed)
            }),
            Ok(false) => return,
            Err(why) => Err(why),
        };
        match followed {
            Ok(false) => {}
            Ok(true) => cell.publish(source.load()),
            Err(why) => {
                eprintln!("hyprnux-store: the settings files are no longer followed: {why}");
                // One last read, then the last value stands.
                cell.publish(source.load());
                cell.stop_following();
                return;
            }
        }
    }
}
