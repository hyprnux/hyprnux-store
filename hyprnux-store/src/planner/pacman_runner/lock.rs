//! The wait for pacman's lock before the password is asked: another
//! package manager is changing the system. Cancel stays offered.
//!
//! inotify on the lock's folder and the job's cancel descriptor, in one
//! `poll` with no timeout; never a timer. The lock is looked at again on
//! each folder event, with the update check's rule ([`lock_present`]: doubt
//! counts as held). A lock that appears after this, once pkexec started, is
//! the helper's `refused` (`locked`): [`HelperFailure::Busy`], never tried
//! again on its own.

use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::event::{poll, PollFd, PollFlags};
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use rustix::io::Errno;

use super::HelperFailure;
use crate::backend::pacman::live::lock_present;
use crate::planner::job::JobContext;
use crate::planner::{Progress, StoreError};

/// Returns once `lock` is gone (at once when it is not there);
/// [`StoreError::Cancelled`] when the job is cancelled meanwhile.
/// [`HelperFailure::Busy`] when the wait cannot be set up.
pub fn wait_for_lock(lock: &Path, context: &JobContext) -> Result<(), StoreError> {
    if !lock_present(lock) {
        return Ok(());
    }
    context.progress(Progress::WaitingForLock)?;
    let busy = || StoreError::Helper(HelperFailure::Busy);
    let folder = lock.parent().ok_or_else(busy)?;
    let watch = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).map_err(|_| busy())?;
    inotify::add_watch(
        &watch,
        folder,
        WatchFlags::DELETE
            | WatchFlags::MOVED_FROM
            | WatchFlags::CREATE
            | WatchFlags::MOVED_TO
            | WatchFlags::DELETE_SELF
            | WatchFlags::MOVE_SELF,
    )
    .map_err(|_| busy())?;
    loop {
        // Looked at after the watch is set: a lock gone in between is seen.
        if !lock_present(lock) {
            return Ok(());
        }
        // Before any point of no return: the descriptor is always given.
        let cancel = context.cancel_fd().ok_or_else(busy)?;
        let mut fds = [
            PollFd::new(&cancel, PollFlags::IN),
            PollFd::new(&watch, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(_) => return Err(busy()),
        }
        if !fds[0].revents().is_empty() {
            context.check_cancel()?;
            return Err(StoreError::Cancelled);
        }
        drain_events(&watch);
    }
}

/// Reads every pending inotify event; only their arrival matters.
fn drain_events(watch: &OwnedFd) {
    let mut buffer = [0u8; 4096];
    loop {
        match rustix::io::read(watch, &mut buffer) {
            Ok(0) | Err(Errno::AGAIN) => return,
            Ok(_) | Err(Errno::INTR) => {}
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{mpsc, Arc, Mutex};

    use super::*;
    use crate::test_support::Scratch;

    /// poll and ppoll on x86_64.
    const POLL_SYSCALLS: [&str; 2] = ["7", "271"];

    /// Whether thread `tid` of this process sleeps in `poll` now.
    fn sleeps_in_poll(tid: i32) -> bool {
        let base = format!("/proc/self/task/{tid}");
        let Ok(syscall) = std::fs::read_to_string(format!("{base}/syscall")) else {
            return false;
        };
        let Ok(stat) = std::fs::read_to_string(format!("{base}/stat")) else {
            return false;
        };
        let state = stat
            .rsplit(')')
            .next()
            .and_then(|rest| rest.split_whitespace().next());
        let number = syscall.split_whitespace().next().unwrap_or_default();
        state == Some("S") && POLL_SYSCALLS.contains(&number)
    }

    /// Waits for `tid` to be seen asleep in `poll` `times` samples in a row,
    /// within a bounded number of samples.
    fn seen_asleep(tid: i32, times: usize) -> bool {
        let mut row = 0;
        for _ in 0..2_000_000 {
            if sleeps_in_poll(tid) {
                row += 1;
                if row == times {
                    return true;
                }
            } else {
                row = 0;
            }
            std::thread::yield_now();
        }
        false
    }

    /// A wait on `lock` on its own thread: its tid, its result, the reports.
    fn spawn_wait(
        lock: std::path::PathBuf,
        context: Arc<JobContext>,
    ) -> (i32, mpsc::Receiver<Result<(), StoreError>>) {
        let (tid_tx, tid_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let me = std::fs::read_link("/proc/thread-self").unwrap();
            let tid = me.file_name().unwrap().to_str().unwrap().parse().unwrap();
            tid_tx.send(tid).unwrap();
            done_tx.send(wait_for_lock(&lock, &context)).unwrap();
        });
        (tid_rx.recv().unwrap(), done_rx)
    }

    fn recording() -> (Arc<JobContext>, Arc<Mutex<Vec<Progress>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let context = JobContext::with_sink(Arc::new(move |p| sink.lock().unwrap().push(p)));
        (Arc::new(context), seen)
    }

    #[test]
    fn no_lock_is_no_wait() {
        let scratch = Scratch::new("lock-none");
        let (context, seen) = recording();
        wait_for_lock(&scratch.path().join("db.lck"), &context).unwrap();
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn the_lock_wait_sleeps_in_poll_until_the_lock_goes() {
        let scratch = Scratch::new("lock-wait");
        let lock = scratch.path().join("db.lck");
        std::fs::write(&lock, b"").unwrap();
        let (context, seen) = recording();
        let (tid, done) = spawn_wait(lock.clone(), Arc::clone(&context));
        assert!(seen_asleep(tid, 200), "the wait never slept in poll");
        assert!(
            done.try_recv().is_err(),
            "the wait ended with the lock there"
        );
        // Another file in the folder wakes it, and it waits again.
        std::fs::write(scratch.path().join("other"), b"").unwrap();
        assert!(seen_asleep(tid, 200), "the wait did not go back to poll");
        assert!(done.try_recv().is_err());
        std::fs::remove_file(&lock).unwrap();
        assert!(matches!(done.recv().unwrap(), Ok(())));
        assert_eq!(*seen.lock().unwrap(), [Progress::WaitingForLock]);
    }

    #[test]
    fn a_cancel_wakes_the_lock_wait() {
        let scratch = Scratch::new("lock-cancel");
        let lock = scratch.path().join("db.lck");
        std::fs::write(&lock, b"").unwrap();
        let (context, _) = recording();
        let (tid, done) = spawn_wait(lock.clone(), Arc::clone(&context));
        assert!(seen_asleep(tid, 50));
        context.canceller().cancel();
        // Woken by the cancel, the wait looks at it before the lock: the
        // lock going now changes nothing (a wait that let the cancel by
        // would see it gone and return Ok).
        std::fs::remove_file(&lock).unwrap();
        assert!(matches!(done.recv().unwrap(), Err(StoreError::Cancelled)));
    }

    #[test]
    fn a_job_cancelled_before_the_wait_does_not_wait() {
        let scratch = Scratch::new("lock-report");
        let lock = scratch.path().join("db.lck");
        std::fs::write(&lock, b"").unwrap();
        let context = JobContext::detached();
        context.canceller().cancel();
        // The cancel descriptor is readable already: the first poll ends it.
        assert!(matches!(
            wait_for_lock(&lock, &context),
            Err(StoreError::Cancelled)
        ));
    }
}
