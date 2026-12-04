//! The person's answers to an AUR action's questions, from the app's thread
//! to the action's: one question open at a time, answered once.
//!
//! The runner opens a question ([`Answers::open`]) before it reports it, so
//! an answer that comes at once is never refused, then waits on its
//! `eventfd` ([`Answers::wake`]) in the same `poll` as the helper's output
//! and the job's cancel descriptor, with no timeout. What bounds the wait
//! is the helper's own: it gives up on its `confirm` after its deadline,
//! the runner reads that at once and closes the question, and an answer
//! that comes after is refused.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::{Mutex, PoisonError};

use rustix::event::{eventfd, EventfdFlags};

use super::{AskId, AurAnswer};
use crate::planner::StoreError;

/// What came of a wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// The person confirmed the question.
    Confirm,
    /// The person cancelled the question.
    Cancel,
    /// The action was cancelled (the job's cancel descriptor) while it
    /// waited: the runner's, never [`Answers::take`]'s.
    Cancelled,
}

#[derive(Debug, Default)]
struct Open {
    /// The question waited on, if any.
    waiting: Option<AskId>,
    /// Its answer, once given.
    given: Option<AurAnswer>,
}

/// One action's answers: shared by the engine (which gives them) and the
/// action's thread (which waits for them).
#[derive(Debug)]
pub struct Answers {
    open: Mutex<Open>,
    /// Readable once an answer is given; read back to zero by each wait.
    wake: OwnedFd,
}

impl Answers {
    pub fn new() -> Result<Self, StoreError> {
        let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
            .map_err(|errno| StoreError::Thread(errno.into()))?;
        Ok(Self {
            open: Mutex::default(),
            wake,
        })
    }

    /// Opens `ask`: from now on its answer is taken, and any other refused.
    pub fn open(&self, ask: AskId) {
        let mut open = self.lock();
        open.waiting = Some(ask);
        open.given = None;
        self.drain();
    }

    /// Closes the open question, if any: a later answer is refused.
    pub fn close(&self) {
        let mut open = self.lock();
        open.waiting = None;
        open.given = None;
    }

    /// The person's `answer`. Refused when no question is open, when it
    /// answers another, or when the open one was answered already.
    pub fn give(&self, answer: AurAnswer) -> Result<(), StoreError> {
        let ask = match answer {
            AurAnswer::Confirm(ask) | AurAnswer::Cancel(ask) => ask,
        };
        let mut open = self.lock();
        if open.waiting != Some(ask) || open.given.is_some() {
            return Err(StoreError::Refused(
                "no question of this action waits for that answer".into(),
            ));
        }
        open.given = Some(answer);
        // The only failure of an eventfd write is a full counter (`EAGAIN`),
        // which means it is readable already: nothing is lost.
        let _ = rustix::io::write(&self.wake, &1u64.to_ne_bytes());
        Ok(())
    }

    /// Readable once an answer is given: the runner watches it with the
    /// helper ([`crate::process::HelperProcess::next_watching`]).
    pub fn wake(&self) -> BorrowedFd<'_> {
        self.wake.as_fd()
    }

    /// The open question's answer, if it was given; the question is then
    /// closed. The descriptor is read back to zero first, so an answer
    /// given after this look wakes the next wait.
    pub fn take(&self) -> Option<Reply> {
        self.drain();
        let mut open = self.lock();
        // `give` takes only the open question's answer, once.
        let reply = match open.given? {
            AurAnswer::Confirm(_) => Reply::Confirm,
            AurAnswer::Cancel(_) => Reply::Cancel,
        };
        open.waiting = None;
        open.given = None;
        Some(reply)
    }

    /// Reads the descriptor back to zero (nothing to read is fine).
    fn drain(&self) {
        let mut count = [0u8; 8];
        let _ = rustix::io::read(self.wake.as_fd(), &mut count);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
