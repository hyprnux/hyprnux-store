//! The app's `flock` calls, in one place: a lock taken without waiting
//! ([`try_lock`]), waited for ([`wait`]), or waited for no longer than a
//! bound ([`wait_at_most`]), each tried again when a signal interrupts it,
//! and let go ([`unlock`]).
//!
//! Only "would block" (`EWOULDBLOCK`, which is `EAGAIN` on Linux) means
//! "held elsewhere": any other errno is an error of its own, never taken
//! for a lock someone holds.
//!
//! A blocking `flock` ends only when the lock is free or a signal comes, so
//! a bounded wait is not one: it tries without waiting, then again after a
//! pause that doubles from [`FIRST_PAUSE`] to [`LONGEST_PAUSE`], until the
//! bound has passed. These are tries on a lock, a handful a second, never
//! a watch on a file. The bound a caller passes is [`BRIEF_WAIT`] unless a
//! test says less: the wait and its clock stay here, so a clock-free
//! caller (the planner's journal) passes a bound and holds no clock.
//!
//! A lock lives as long as any copy of its descriptor does: a child forked
//! in another thread holds one until its `exec`. A lock that must be free
//! once its owner is done is let go by [`unlock`], never only by closing
//! the descriptor.

use std::os::fd::AsFd;
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::FlockOperation;
use rustix::io::Errno;

/// The longest wait for a lock its holders keep only for a moment (a
/// recovery reading the journal back): past it, the lock is taken for
/// stuck, and the caller refuses instead of waiting for ever.
pub const BRIEF_WAIT: Duration = Duration::from_secs(5);

/// The first pause of a bounded wait.
const FIRST_PAUSE: Duration = Duration::from_millis(5);
/// The longest pause of a bounded wait.
const LONGEST_PAUSE: Duration = Duration::from_millis(100);

/// Why a bounded wait did not take the lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FlockError {
    /// Another open description still held it when the bound had passed.
    #[error("the lock was still held elsewhere after {0:?}")]
    TimedOut(Duration),
    /// The lock cannot be taken at all (not "held elsewhere").
    #[error("the lock cannot be taken: {0}")]
    Os(Errno),
}

/// `operation`, a `NonBlocking…` one, without waiting: `false` when
/// another open description holds the lock.
pub fn try_lock(fd: impl AsFd, operation: FlockOperation) -> rustix::io::Result<bool> {
    let fd = fd.as_fd();
    loop {
        match rustix::fs::flock(fd, operation) {
            Ok(()) => return Ok(true),
            Err(Errno::WOULDBLOCK) => return Ok(false),
            Err(Errno::INTR) => continue,
            Err(errno) => return Err(errno),
        }
    }
}

/// `operation`, a blocking one, waiting for the lock as long as it takes:
/// for a lock its holders only keep for a step of their own.
pub fn wait(fd: impl AsFd, operation: FlockOperation) -> rustix::io::Result<()> {
    let fd = fd.as_fd();
    loop {
        match rustix::fs::flock(fd, operation) {
            Err(Errno::INTR) => continue,
            done => return done,
        }
    }
}

/// `operation`, a `NonBlocking…` one, tried until it is taken or `bound`
/// has passed (module docs).
pub fn wait_at_most(
    fd: impl AsFd,
    operation: FlockOperation,
    bound: Duration,
) -> Result<(), FlockError> {
    debug_assert!(matches!(
        operation,
        FlockOperation::NonBlockingLockShared | FlockOperation::NonBlockingLockExclusive
    ));
    let fd = fd.as_fd();
    let deadline = Instant::now() + bound;
    let mut pause = FIRST_PAUSE;
    loop {
        if try_lock(fd, operation).map_err(FlockError::Os)? {
            return Ok(());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(FlockError::TimedOut(bound));
        }
        thread::sleep(pause.min(left));
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

/// Lets the lock go. It never waits, and a failure leaves nothing to do:
/// the lock goes with the last copy of the descriptor.
pub fn unlock(fd: impl AsFd) {
    let _ = rustix::fs::flock(fd, FlockOperation::Unlock);
}

/// Whether a new open description of `path` (a file or a folder) takes
/// `operation`, a `NonBlocking…` one, now: another process's view of the
/// locks on it. Any errno but "would block" fails the test. A lock it took
/// is let go by name, never left to a copy of its descriptor.
#[cfg(test)]
pub fn can_take(path: &std::path::Path, operation: FlockOperation) -> bool {
    use rustix::fs::{Mode, OFlags};
    let fd = rustix::fs::open(path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())
        .unwrap_or_else(|errno| panic!("{}: {errno}", path.display()));
    let taken = try_lock(&fd, operation)
        .unwrap_or_else(|errno| panic!("{}: flock: {errno}", path.display()));
    if taken {
        unlock(&fd);
    }
    taken
}

/// How long [`comes_free`] waits before it fails the test.
#[cfg(test)]
const FREE_WAIT: Duration = Duration::from_secs(10);

/// Waits until a new open description of `path` takes `operation`, a
/// `NonBlocking…` one, then lets it go by name. For a lock whose holder
/// only closed its descriptor: a child forked in another thread keeps a
/// copy until its `exec`, so a single try right after may find it held.
/// Once this returns, no copy of that holder's descriptor holds the lock,
/// nor any copy of this one's. Fails the test past [`FREE_WAIT`].
#[cfg(test)]
pub fn comes_free(path: &std::path::Path, operation: FlockOperation) {
    use rustix::fs::{Mode, OFlags};
    let fd = rustix::fs::open(path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())
        .unwrap_or_else(|errno| panic!("{}: {errno}", path.display()));
    wait_at_most(&fd, operation, FREE_WAIT)
        .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    unlock(&fd);
}

#[cfg(test)]
mod tests;
