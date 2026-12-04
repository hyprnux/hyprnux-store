//! One round at a time (`net` feature): the private copy's refresh asked
//! by the window from several places at once (its start, the Updates page,
//! a plan, the next plan of a chain) runs once. A call while a round runs
//! does not start another: it waits for that round's end, woken by it (a
//! condition variable, no timer, no polling), and answers what it found.
//! A round that ended without an answer answers no one: the next caller
//! runs its own. So does a round whose caller was cancelled: a
//! cancel belongs to the caller that asked it, never to those that joined.
//! A joiner whose own cancel fires leaves at once, woken by it.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use crate::backend::types::{CancelToken, CancelWake};

#[derive(Debug)]
struct Round<T> {
    running: bool,
    /// Counts the rounds that ended, answered or not.
    ended: u64,
    /// The answer of the last round, `None` while one runs or when it ended
    /// without one.
    last: Option<T>,
    /// The callers waiting for the round that runs.
    joiners: usize,
}

#[derive(Debug)]
struct Shared<T> {
    round: Mutex<Round<T>>,
    changed: Condvar,
}

impl<T> Shared<T> {
    fn lock(&self) -> MutexGuard<'_, Round<T>> {
        self.round.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// See the module docs.
#[derive(Debug)]
pub struct OneRound<T> {
    /// Shared with the wakes the joiners' cancel tokens hold.
    shared: Arc<Shared<T>>,
}

impl<T> Default for OneRound<T> {
    fn default() -> Self {
        Self {
            shared: Arc::new(Shared {
                round: Mutex::new(Round {
                    running: false,
                    ended: 0,
                    last: None,
                    joiners: 0,
                }),
                changed: Condvar::new(),
            }),
        }
    }
}

/// Ends the round when dropped, its work's answer kept or, after a panic
/// or a cancel, none.
struct Ending<'a, T> {
    gate: &'a OneRound<T>,
    answer: Option<T>,
}

impl<T> Drop for Ending<'_, T> {
    fn drop(&mut self) {
        let mut round = self.gate.lock();
        round.running = false;
        round.ended += 1;
        round.last = self.answer.take();
        drop(round);
        self.gate.shared.changed.notify_all();
    }
}

impl<T> OneRound<T> {
    fn lock(&self) -> MutexGuard<'_, Round<T>> {
        self.shared.lock()
    }
}

impl<T: Clone + Send + 'static> OneRound<T> {
    /// Runs `work` when no round runs; else waits for the one that runs and
    /// answers its answer. `None` when `cancel` fired while it waited.
    pub fn run_or_join(&self, cancel: &CancelToken, work: impl FnOnce() -> T) -> Option<T> {
        let mut round = self.lock();
        // Kept alive while it waits: its cancel wakes it.
        let _wake = round.running.then(|| self.wake_on(cancel));
        while round.running {
            let seen = round.ended;
            round.joiners += 1;
            self.shared.changed.notify_all();
            while round.ended == seen && !cancel.is_cancelled() {
                round = self
                    .shared
                    .changed
                    .wait(round)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            round.joiners -= 1;
            // `None` while a round runs: left on its cancel.
            if let Some(answer) = &round.last {
                return Some(answer.clone());
            }
            if cancel.is_cancelled() {
                return None;
            }
        }
        round.running = true;
        round.last = None;
        drop(round);
        self.shared.changed.notify_all();
        let mut ending = Ending {
            gate: self,
            answer: None,
        };
        let answer = work();
        if !cancel.is_cancelled() {
            ending.answer = Some(answer.clone());
        }
        Some(answer)
    }

    /// A wake for `cancel`: it notifies under the lock, so a joiner between
    /// its check of the flag and its wait does not miss it.
    fn wake_on(&self, cancel: &CancelToken) -> Arc<CancelWake> {
        let shared = Arc::clone(&self.shared);
        let wake: Arc<CancelWake> = Arc::new(move || {
            drop(shared.lock());
            shared.changed.notify_all();
        });
        cancel.wake_on_cancel(&wake);
        wake
    }

    /// Waits until `seen` holds of the round (whether one runs, how many
    /// wait for it), woken by each change; `false` after `guard` without
    /// it, so a broken test fails instead of hanging.
    #[cfg(test)]
    pub fn wait_until(
        &self,
        seen: impl Fn(bool, usize) -> bool,
        guard: std::time::Duration,
    ) -> bool {
        let round = self.lock();
        let (round, _) = self
            .shared
            .changed
            .wait_timeout_while(round, guard, |round| !seen(round.running, round.joiners))
            .unwrap_or_else(PoisonError::into_inner);
        seen(round.running, round.joiners)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    use super::*;

    const GUARD: Duration = Duration::from_secs(20);

    /// A call while a round runs waits for it and answers its answer: the
    /// work runs once. Fails on a second run, or a joiner that does not
    /// wait for the end.
    #[test]
    fn a_call_while_a_round_runs_joins_it() {
        let gate = Arc::new(OneRound::<u32>::default());
        let runs = Arc::new(AtomicUsize::new(0));
        let (release, released) = mpsc::channel::<()>();
        let first = {
            let (gate, runs) = (Arc::clone(&gate), Arc::clone(&runs));
            std::thread::spawn(move || {
                gate.run_or_join(&CancelToken::new(), || {
                    runs.fetch_add(1, Ordering::SeqCst);
                    released.recv_timeout(GUARD).expect("released");
                    7
                })
            })
        };
        assert!(
            gate.wait_until(|running, _| running, GUARD),
            "the first runs"
        );
        let second = {
            let (gate, runs) = (Arc::clone(&gate), Arc::clone(&runs));
            std::thread::spawn(move || {
                gate.run_or_join(&CancelToken::new(), || {
                    runs.fetch_add(1, Ordering::SeqCst);
                    8
                })
            })
        };
        assert!(
            gate.wait_until(|_, joiners| joiners == 1, GUARD),
            "the second waits"
        );
        release.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Some(7));
        assert_eq!(
            second.join().unwrap(),
            Some(7),
            "the joiner answers the round's answer"
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1, "one round");
        // Once over, the next call runs a round of its own.
        assert_eq!(gate.run_or_join(&CancelToken::new(), || 9), Some(9));
    }

    /// A round whose work panicked answers no one: its joiner runs its own,
    /// and nothing stays "running". Fails on a joiner that hangs or takes a
    /// stale answer.
    #[test]
    fn a_round_that_panicked_lets_the_next_caller_run() {
        let gate = Arc::new(OneRound::<u32>::default());
        assert_eq!(gate.run_or_join(&CancelToken::new(), || 1), Some(1));
        let (release, released) = mpsc::channel::<()>();
        let first = {
            let gate = Arc::clone(&gate);
            std::thread::spawn(move || {
                gate.run_or_join(&CancelToken::new(), || {
                    released.recv_timeout(GUARD).expect("released");
                    panic!("the work failed");
                })
            })
        };
        assert!(gate.wait_until(|running, _| running, GUARD));
        let second = {
            let gate = Arc::clone(&gate);
            std::thread::spawn(move || gate.run_or_join(&CancelToken::new(), || 2))
        };
        assert!(gate.wait_until(|_, joiners| joiners == 1, GUARD));
        release.send(()).unwrap();
        assert!(first.join().is_err());
        assert_eq!(second.join().unwrap(), Some(2));
        assert!(gate.wait_until(|running, joiners| !running && joiners == 0, GUARD));
    }

    /// The round of a caller cancelled while it ran answers no one: its
    /// joiner, not cancelled, runs its own. Fails on a joiner
    /// given the other's cancelled answer.
    #[test]
    fn a_cancelled_round_lets_its_joiner_run_its_own() {
        let gate = Arc::new(OneRound::<u32>::default());
        let closed = CancelToken::new();
        let (release, released) = mpsc::channel::<()>();
        let first = {
            let (gate, closed) = (Arc::clone(&gate), closed.clone());
            std::thread::spawn(move || {
                gate.run_or_join(&closed, || {
                    released.recv_timeout(GUARD).expect("released");
                    0
                })
            })
        };
        assert!(gate.wait_until(|running, _| running, GUARD));
        let second = {
            let gate = Arc::clone(&gate);
            std::thread::spawn(move || gate.run_or_join(&CancelToken::new(), || 2))
        };
        assert!(gate.wait_until(|_, joiners| joiners == 1, GUARD));
        closed.cancel();
        release.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Some(0), "the runner keeps its own");
        assert_eq!(second.join().unwrap(), Some(2), "the joiner's own round");
        assert!(gate.wait_until(|running, joiners| !running && joiners == 0, GUARD));
    }

    /// A joiner whose own cancel fires leaves at once, woken by it, while
    /// the round goes on. Fails on a joiner held until the round ends.
    #[test]
    fn a_joiner_cancelled_while_it_waits_leaves() {
        let gate = Arc::new(OneRound::<u32>::default());
        let (release, released) = mpsc::channel::<()>();
        let first = {
            let gate = Arc::clone(&gate);
            std::thread::spawn(move || {
                gate.run_or_join(&CancelToken::new(), || {
                    released.recv_timeout(GUARD).expect("released");
                    1
                })
            })
        };
        assert!(gate.wait_until(|running, _| running, GUARD));
        let closed = CancelToken::new();
        let (sent, left) = mpsc::channel();
        {
            let (gate, closed) = (Arc::clone(&gate), closed.clone());
            std::thread::spawn(move || {
                let _ = sent.send(gate.run_or_join(&closed, || 2));
            });
        }
        assert!(gate.wait_until(|_, joiners| joiners == 1, GUARD));
        closed.cancel();
        assert_eq!(left.recv_timeout(GUARD), Ok(None), "it left");
        assert!(
            gate.wait_until(|running, _| running, GUARD),
            "still running"
        );
        release.send(()).unwrap();
        assert_eq!(first.join().unwrap(), Some(1));
        // A token cancelled before the call does not join either.
        let gate2 = Arc::clone(&gate);
        let (release, released) = mpsc::channel::<()>();
        let runner = std::thread::spawn(move || {
            gate2.run_or_join(&CancelToken::new(), || {
                released.recv_timeout(GUARD).expect("released");
                3
            })
        });
        assert!(gate.wait_until(|running, _| running, GUARD));
        assert_eq!(gate.run_or_join(&closed, || 4), None);
        release.send(()).unwrap();
        assert_eq!(runner.join().unwrap(), Some(3));
    }
}
