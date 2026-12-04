//! `SIGHUP`, `SIGTERM` and `SIGINT` as a readable descriptor
//! (`docs/privileged-helper.md` section 7, the point of no return).
//!
//! Before the point of no return, each of them cancels the transaction like
//! `cancel` does: the helper interrupts the running pacman, answers
//! `cancelled` and removes its run folder. Their default action would kill
//! the helper on the spot, leaving pacman running and the folder behind, so
//! the helper blocks them instead, before it starts any thread, and one
//! thread takes each one with `sigwait` and writes a byte to a pipe. The
//! main loop watches the pipe's reading end in the same `poll` as its other
//! descriptors ([`Signals::fd`]); after the point of no return it stops
//! watching it, so the signals change nothing then.
//!
//! **`unsafe`.** Blocking signals and waiting for them has no safe interface
//! in `std` or in the crate's dependencies: it goes through rustix's
//! `runtime` module (`rt_sigprocmask`, `rt_sigtimedwait`), with the safety
//! argument at each call. A child would inherit the blocked mask (`std`
//! keeps the starting thread's), so the process runner empties it in each
//! child before `exec`, and gives `SIGINT`, `SIGQUIT`, `SIGHUP` and
//! `SIGTERM` back their default action there, should the helper have been
//! started with them ignored (`src/process.rs`, the crate's other
//! `unsafe`): the `SIGINT` that interrupts pacman reaches it.

use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};

use rustix::runtime::{kernel_sigprocmask, kernel_sigwait, How, KernelSigSet, Signal};

/// The signals that cancel a transaction before its point of no return.
pub const CANCELLING: [Signal; 3] = [Signal::HUP, Signal::TERM, Signal::INT];

/// The reading end of the signals' pipe: readable once one came.
#[derive(Debug)]
pub struct Signals {
    reader: PipeReader,
}

impl Signals {
    /// Blocks [`CANCELLING`] in the calling thread and starts the thread
    /// that waits for them. Called once, first thing in `main`, while the
    /// process has a single thread, so every thread started later inherits
    /// the mask and none of them takes these signals in its place.
    pub fn block() -> io::Result<Self> {
        let set = cancelling_set();
        // SAFETY: rustix's conditions for `kernel_sigprocmask`. The set
        // holds `SIGHUP`, `SIGTERM` and `SIGINT` only, none of which glibc
        // reserves for itself (it reserves real-time signals). No code of
        // the helper or of its dependencies relies on receiving them: their
        // default action, ending the process, is what blocking replaces,
        // and the one place that expects them is the thread below. It runs
        // while `main` is the only thread, so the mask is the process's.
        unsafe { kernel_sigprocmask(How::BLOCK, Some(&set)) }?;
        let (reader, writer) = io::pipe()?;
        std::thread::Builder::new()
            .name("signals".into())
            .spawn(move || wait_for_signals(set, writer))?;
        Ok(Self { reader })
    }

    /// A [`Signals`] fed by hand, for tests: the returned end stands in for
    /// the waiting thread, and nothing is blocked.
    #[cfg(test)]
    pub fn by_hand() -> io::Result<(Self, PipeWriter)> {
        let (reader, writer) = io::pipe()?;
        Ok((Self { reader }, writer))
    }

    /// The descriptor to watch: readable once a signal came.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.reader.as_fd()
    }

    /// Takes what a readable [`fd`](Self::fd) holds, so a later `poll` waits
    /// for the next signal. One read: a byte per signal, written by one
    /// thread, so it never blocks once `poll` said it is readable.
    pub fn take(&mut self) {
        let mut bytes = [0u8; 64];
        let _ = self.reader.read(&mut bytes);
    }
}

fn cancelling_set() -> KernelSigSet {
    let mut set = KernelSigSet::empty();
    for signal in CANCELLING {
        set.insert(signal);
    }
    set
}

/// The waiting thread: one byte per signal taken, until the pipe is gone.
fn wait_for_signals(set: KernelSigSet, mut writer: PipeWriter) {
    loop {
        // SAFETY: rustix's conditions for `kernel_sigwait`, as for the
        // mask above: the same three signals, none reserved by glibc, all
        // blocked in every thread, and this thread is the only one that
        // takes them.
        match unsafe { kernel_sigwait(&set) } {
            Ok(_) => {
                if writer.write_all(&[1]).is_err() {
                    return;
                }
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The set is the three documented signals, and nothing else.
    #[test]
    fn the_cancelling_set_is_hup_term_and_int() {
        let set = cancelling_set();
        for signal in CANCELLING {
            assert!(set.contains(signal), "{signal:?}");
        }
        for other in [
            Signal::PIPE,
            Signal::QUIT,
            Signal::USR1,
            Signal::CHILD,
            Signal::ALARM,
        ] {
            assert!(!set.contains(other), "{other:?}");
        }
    }
}
