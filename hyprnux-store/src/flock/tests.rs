//! The `flock` calls on a sandbox file, each lock held by another open
//! description as another process would hold it. A wait runs on a thread
//! of its own and is read with a time limit: a wait that never ends fails
//! its test instead of hanging the run.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::mpsc;

use rustix::fs::{Mode, OFlags};

use super::*;
use crate::test_support::Scratch;

/// How long a test waits for a wait before it calls it endless.
const ENDLESS: Duration = Duration::from_secs(30);

/// A file of the sandbox, made empty.
fn lock_file(scratch: &Scratch) -> std::path::PathBuf {
    let path = scratch.path().join("lock");
    File::create(&path).unwrap();
    path
}

/// A new open description of `path`: what another process holds.
fn open(path: &Path) -> OwnedFd {
    rustix::fs::open(path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()).unwrap()
}

/// `wait_at_most` on a thread of its own: what it answered, and when.
fn wait_elsewhere(
    path: &Path,
    operation: FlockOperation,
    bound: Duration,
) -> mpsc::Receiver<(Result<(), FlockError>, Duration, OwnedFd)> {
    let fd = open(path);
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let started = Instant::now();
        let answer = wait_at_most(&fd, operation, bound);
        let _ = sender.send((answer, started.elapsed(), fd));
    });
    receiver
}

#[test]
fn a_lock_held_elsewhere_reads_as_held_and_a_free_one_is_taken() {
    let scratch = Scratch::new("flock-try");
    let path = lock_file(&scratch);
    let holder = open(&path);
    assert_eq!(
        try_lock(&holder, FlockOperation::NonBlockingLockExclusive),
        Ok(true)
    );
    let other = open(&path);
    assert_eq!(
        try_lock(&other, FlockOperation::NonBlockingLockShared),
        Ok(false)
    );
    assert!(!can_take(&path, FlockOperation::NonBlockingLockShared));
    unlock(&holder);
    assert_eq!(
        try_lock(&other, FlockOperation::NonBlockingLockShared),
        Ok(true)
    );
    // Shared beside shared, never exclusive beside it.
    assert!(can_take(&path, FlockOperation::NonBlockingLockShared));
    assert!(!can_take(&path, FlockOperation::NonBlockingLockExclusive));
}

/// A descriptor `flock` refuses outright (`O_PATH`: `EBADF`) is an error,
/// never a lock held elsewhere, and a bounded wait does not wait on it.
#[test]
fn an_errno_other_than_would_block_is_an_error() {
    let scratch = Scratch::new("flock-errno");
    let path = lock_file(&scratch);
    let bare = rustix::fs::open(&path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty()).unwrap();
    for operation in [
        FlockOperation::NonBlockingLockShared,
        FlockOperation::NonBlockingLockExclusive,
    ] {
        assert_eq!(
            try_lock(&bare, operation),
            Err(Errno::BADF),
            "{operation:?}"
        );
        let started = Instant::now();
        assert_eq!(
            wait_at_most(&bare, operation, ENDLESS),
            Err(FlockError::Os(Errno::BADF)),
            "{operation:?}"
        );
        assert!(started.elapsed() < ENDLESS / 2, "{operation:?}");
    }
    assert_eq!(wait(&bare, FlockOperation::LockShared), Err(Errno::BADF));
}

#[test]
fn a_bounded_wait_gives_up_once_its_bound_has_passed() {
    let scratch = Scratch::new("flock-bound");
    let path = lock_file(&scratch);
    let holder = open(&path);
    assert_eq!(
        try_lock(&holder, FlockOperation::NonBlockingLockExclusive),
        Ok(true)
    );
    let bound = Duration::from_millis(200);
    for operation in [
        FlockOperation::NonBlockingLockShared,
        FlockOperation::NonBlockingLockExclusive,
    ] {
        let (answer, waited, _fd) = wait_elsewhere(&path, operation, bound)
            .recv_timeout(ENDLESS)
            .expect("the wait ends by itself");
        assert_eq!(answer, Err(FlockError::TimedOut(bound)), "{operation:?}");
        assert!(waited >= bound, "{operation:?}: {waited:?}");
    }
    // The holder kept its lock all along.
    assert!(!can_take(&path, FlockOperation::NonBlockingLockShared));
}

#[test]
fn a_bounded_wait_takes_the_lock_once_it_is_let_go() {
    let scratch = Scratch::new("flock-freed");
    let path = lock_file(&scratch);
    let holder = open(&path);
    assert_eq!(
        try_lock(&holder, FlockOperation::NonBlockingLockExclusive),
        Ok(true)
    );
    let answer = wait_elsewhere(&path, FlockOperation::NonBlockingLockShared, ENDLESS);
    // Still held: no answer yet.
    assert_eq!(
        answer.recv_timeout(Duration::from_millis(150)).err(),
        Some(mpsc::RecvTimeoutError::Timeout)
    );
    unlock(&holder);
    let (answer, waited, fd) = answer.recv_timeout(ENDLESS).expect("an answer");
    assert_eq!(answer, Ok(()));
    assert!(waited < ENDLESS, "{waited:?}");
    // It holds the lock it waited for, until it lets it go: by name, as a
    // child another test forked meanwhile may hold a copy of `fd` (module
    // docs).
    assert!(!can_take(&path, FlockOperation::NonBlockingLockExclusive));
    unlock(&fd);
    assert!(can_take(&path, FlockOperation::NonBlockingLockExclusive));
}

#[test]
fn a_lock_comes_free_once_the_last_copy_of_its_descriptor_is_closed() {
    let scratch = Scratch::new("flock-comes-free");
    let path = lock_file(&scratch);
    let holder = open(&path);
    assert_eq!(
        try_lock(&holder, FlockOperation::NonBlockingLockExclusive),
        Ok(true)
    );
    // A copy of the descriptor, as a child forked meanwhile keeps one until
    // its exec: closing the holder alone does not let the lock go.
    let copy = holder.try_clone().unwrap();
    drop(holder);
    assert!(!can_take(&path, FlockOperation::NonBlockingLockExclusive));
    let closer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        drop(copy);
    });
    comes_free(&path, FlockOperation::NonBlockingLockExclusive);
    closer.join().unwrap();
    // Let go by name: free for the next taker at once.
    assert!(can_take(&path, FlockOperation::NonBlockingLockExclusive));
}
