//! A runner a test drives from outside: the [`StepRunner`] contract, played
//! by a script the test writes down a socket.
//!
//! [`scripted`] makes the runner and its [`Script`]. The runner waits for
//! the script the way the real one waits for its helper: it `poll`s the
//! socket and [`JobContext::cancel_fd`] together, so a cancel wakes it for
//! real, with no timer (a watchdog of a few seconds only turns a test that
//! would hang into one that fails). It runs only the sim steps of its
//! backend and refuses every other, like [`SimRunner`](super::SimRunner).
//!
//! It keeps the contract the real runner will: `cross_pnr` checks for a
//! cancel before it reports the point of no return and stops if the report
//! fails (the journal could not record it), and `finish` refuses to apply a
//! step that did not cross it first.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rustix::event::{poll, PollFd, PollFlags, Timespec};

use super::aur_runner::answers::Reply;
use super::aur_runner::AskId;
use super::job::JobContext;
use super::{PasswordStep, Progress, Refuse, StepEnd, StepRunner, StoreError};
use crate::backend::sim::SimBackend;
use crate::backend::sim::SimStep;
use crate::backend::transaction::{Step, StepCommand};
use crate::ident::TransactionId;

/// How long the runner waits for the script before it calls it stalled: a
/// watchdog so a regression fails instead of hanging, never reached by a
/// working test.
const WATCHDOG: Timespec = Timespec {
    tv_sec: 5,
    tv_nsec: 0,
};

/// What the runner tells the test after the fact.
#[derive(Default)]
struct Seen {
    /// The request to stop had reached the context when the step ended.
    cancel_requested: AtomicBool,
    /// The answers the keyring questions got, in order.
    keyring: Mutex<Vec<Reply>>,
}

/// What the runner reads from the script, a line at a time.
struct Inbox {
    socket: UnixStream,
    pending: Vec<u8>,
}

impl Inbox {
    /// The next whole line the script wrote, if one is waiting.
    fn next_line(&mut self) -> Option<String> {
        let end = self.pending.iter().position(|byte| *byte == b'\n')?;
        let line: Vec<u8> = self.pending.drain(..=end).collect();
        Some(String::from_utf8_lossy(&line[..end]).into_owned())
    }

    /// Waits for the script or for a cancel, whichever comes first, and
    /// reads what the script wrote.
    fn wait(&mut self, context: &JobContext) -> Result<(), StoreError> {
        let mut fds = vec![PollFd::new(&self.socket, PollFlags::IN)];
        if let Some(cancel) = context.cancel_fd() {
            fds.push(PollFd::from_borrowed_fd(cancel, PollFlags::IN));
        }
        let woken = poll(&mut fds, Some(&WATCHDOG)).expect("poll");
        if woken == 0 {
            return Err(StoreError::Refused("the script stalled".into()));
        }
        if fds[0].revents().intersects(PollFlags::IN | PollFlags::HUP) {
            let mut chunk = [0u8; 256];
            return match (&self.socket).read(&mut chunk) {
                Ok(0) => Err(StoreError::Refused("the script was dropped".into())),
                Ok(count) => {
                    self.pending.extend_from_slice(&chunk[..count]);
                    Ok(())
                }
                Err(error) => Err(StoreError::Thread(error)),
            };
        }
        // The cancel woke it: it stops, unless a point of no return was
        // reported since the wait began.
        context.check_cancel()
    }
}

/// The runner. One per action: its script is that action's.
pub struct ScriptedRunner {
    backend: Arc<SimBackend>,
    inbox: Mutex<Inbox>,
    seen: Arc<Seen>,
}

/// The test's end: what it writes the runner reads, in order.
pub struct Script {
    socket: UnixStream,
    seen: Arc<Seen>,
}

/// A runner for `backend`'s sim steps, and the script that drives it.
pub fn scripted(backend: Arc<SimBackend>) -> (Arc<ScriptedRunner>, Script) {
    let (mine, theirs) = UnixStream::pair().expect("a socket pair");
    let seen = Arc::new(Seen::default());
    let runner = ScriptedRunner {
        backend,
        inbox: Mutex::new(Inbox {
            socket: theirs,
            pending: Vec::new(),
        }),
        seen: Arc::clone(&seen),
    };
    (Arc::new(runner), Script { socket: mine, seen })
}

impl Script {
    /// A runner that already ended its step (a refused journal write ends
    /// it at the crossing, before the script's next word) has closed its
    /// end: the word is moot, the action's own state tells what happened.
    /// Any other write error is a broken bench.
    fn say(&self, command: &str) {
        match (&self.socket).write_all(format!("{command}\n").as_bytes()) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {}
            Err(error) => panic!("the runner is listening: {error}"),
        }
    }

    /// The runner started the privilege prompt.
    pub fn ask_password(&self) {
        self.say("ask");
    }

    /// The helper answered: the password was given.
    pub fn give_password(&self) {
        self.say("give");
    }

    /// The person closed the password dialog: the step ends so.
    pub fn dismiss(&self) {
        self.say("dismiss");
    }

    /// The runner reports its point of no return (after a last check for a
    /// cancel, and only if it passes).
    pub fn cross_pnr(&self) {
        self.say("cross");
    }

    /// The runner reports the keyring's install as its point of no return.
    pub fn cross_keyring(&self) {
        self.say("cross_keyring");
    }

    /// The runner reports the point of no return released.
    pub fn release_pnr(&self) {
        self.say("release");
    }

    /// The helper offers the keyring's update: the runner asks `ask` of the
    /// action's answers, as the pacman runner does, and waits for the
    /// answer or a cancel; a confirm goes on, anything else stops.
    pub fn offer_keyring(&self, ask: AskId) {
        self.say(&format!("keyring {}", ask.0));
    }

    /// The answers the keyring questions got, in order.
    pub fn keyring_replies(&self) -> Vec<Reply> {
        self.seen.keyring.lock().unwrap().clone()
    }

    /// The root helper accepted the plan and named its transaction.
    pub fn accept(&self, id: &TransactionId) {
        self.say(&format!("accept {id}"));
    }

    /// One line of the command's output.
    pub fn line(&self, text: &str) {
        self.say(&format!("line {text}"));
    }

    /// The step fails, whatever it did so far.
    pub fn fail(&self) {
        self.say("fail");
    }

    /// The step applies its change to the backend and ends well.
    pub fn finish(&self) {
        self.say("finish");
    }

    /// The step waits until the request to stop reaches it, then applies
    /// its change and ends well: a step whose last write was already under
    /// way when the cancel came (a cancel is not a rollback).
    pub fn finish_after_cancel(&self) {
        self.say("finish_after_cancel");
    }

    /// The runner's thread panics.
    pub fn panic(&self) {
        self.say("panic");
    }

    /// Whether the request to stop had reached the runner's context when
    /// its step ended: false when the app never sent one. Read after the
    /// action ended.
    pub fn cancel_requested(&self) -> bool {
        self.seen.cancel_requested.load(Ordering::SeqCst)
    }
}

impl ScriptedRunner {
    /// The step's change, which only a step past its crossing may apply.
    fn apply(&self, sim: &SimStep, crossed: bool) -> Result<(), StoreError> {
        if !crossed {
            return Err(StoreError::Refused(
                "the script applied a step before its point of no return".into(),
            ));
        }
        Ok(self.backend.apply(sim)?)
    }

    fn drive(&self, step: &Step, context: &JobContext) -> Result<(), StoreError> {
        let StepCommand::Sim(sim) = step.command() else {
            return Refuse.run(step, context).map(|_| ());
        };
        let mut inbox = self
            .inbox
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut crossed = false;
        loop {
            while let Some(line) = inbox.next_line() {
                match line.as_str() {
                    "ask" => context.progress(Progress::Password(PasswordStep::Asked))?,
                    "give" => context.progress(Progress::Password(PasswordStep::Given))?,
                    "dismiss" => return Err(StoreError::PasswordDismissed),
                    "cross" | "cross_keyring" => {
                        // The contract: look, then report, so a cancel that
                        // came earlier is not taken as too late.
                        context.check_cancel()?;
                        if line == "cross_keyring" {
                            context.progress(Progress::KeyringInstall)?;
                        }
                        // A crossing the journal could not record stops
                        // the step here: nothing is applied.
                        context.progress(Progress::Cancellable(false))?;
                        crossed = true;
                    }
                    "release" => context.progress(Progress::Cancellable(true))?,
                    "fail" => return Err(StoreError::Refused("the script failed".into())),
                    "finish_after_cancel" => {
                        while !context.canceller().is_cancelled() {
                            let Some(cancel) = context.cancel_fd() else {
                                return Err(StoreError::Refused(
                                    "no cancel can reach a critical step".into(),
                                ));
                            };
                            let mut fds = [PollFd::from_borrowed_fd(cancel, PollFlags::IN)];
                            if poll(&mut fds, Some(&WATCHDOG)).expect("poll") == 0 {
                                return Err(StoreError::Refused("no cancel came".into()));
                            }
                        }
                        return self.apply(sim, crossed);
                    }
                    "finish" => return self.apply(sim, crossed),
                    "panic" => panic!("the script broke the runner"),
                    other => {
                        if let Some(Ok(ask)) = other.strip_prefix("keyring ").map(str::parse) {
                            let reply = ask_keyring(AskId(ask), context)?;
                            self.seen.keyring.lock().unwrap().push(reply);
                            if reply != Reply::Confirm {
                                return Err(StoreError::Cancelled);
                            }
                        } else if let Some(text) = other.strip_prefix("line ") {
                            context.progress(Progress::Line(text.to_string()))?;
                        } else if let Some(Ok(id)) = other.strip_prefix("accept ").map(str::parse) {
                            context.progress(Progress::Accepted(id))?;
                        } else {
                            return Err(StoreError::Refused(format!("unknown {other:?}")));
                        }
                    }
                }
            }
            inbox.wait(context)?;
        }
    }
}

/// Asks `ask` of the action's answers, then waits for the answer or the
/// action's cancel.
fn ask_keyring(ask: AskId, context: &JobContext) -> Result<Reply, StoreError> {
    let Some(answers) = context.answers() else {
        return Err(StoreError::Refused("nobody can answer this run".into()));
    };
    answers.open(ask);
    context.progress(Progress::KeyringOffer { ask, repair: false })?;
    loop {
        if let Some(reply) = answers.take() {
            return Ok(reply);
        }
        if context.check_cancel().is_err() {
            answers.close();
            return Ok(Reply::Cancelled);
        }
        let mut fds = vec![PollFd::from_borrowed_fd(answers.wake(), PollFlags::IN)];
        if let Some(cancel) = context.cancel_fd() {
            fds.push(PollFd::from_borrowed_fd(cancel, PollFlags::IN));
        }
        if poll(&mut fds, Some(&WATCHDOG)).expect("poll") == 0 {
            answers.close();
            return Err(StoreError::Refused("no answer came".into()));
        }
    }
}

impl StepRunner for ScriptedRunner {
    fn run(&self, step: &Step, context: &JobContext) -> Result<StepEnd, StoreError> {
        let result = self.drive(step, context).map(|()| StepEnd::default());
        self.seen
            .cancel_requested
            .store(context.canceller().is_cancelled(), Ordering::SeqCst);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::sim::fixtures::{name, pacman_like};
    use crate::backend::sim::SimCapabilities;
    use crate::backend::traits::{Backend, Installer};
    use crate::backend::types::CancelToken;
    use crate::planner::job::Cancel;
    use std::sync::OnceLock;

    fn install_plan(backend: &SimBackend) -> Step {
        backend
            .plan_install(&[name("vlc")], &CancelToken::new())
            .unwrap()
            .steps()[0]
            .clone()
    }

    /// The contract's check: a cancel that came before the crossing (here,
    /// raised by the report of the line before it) stops the step, the
    /// point of no return is never reported, and nothing is changed.
    #[test]
    fn the_runner_looks_for_a_cancel_before_it_reports_the_point_of_no_return() {
        let backend = Arc::new(pacman_like(SimCapabilities::ALL));
        let step = install_plan(&backend);
        let (runner, script) = scripted(Arc::clone(&backend));
        let cancel = Arc::new(OnceLock::<Cancel>::new());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let context = {
            let cancel = Arc::clone(&cancel);
            let seen = Arc::clone(&seen);
            JobContext::with_sink(Arc::new(move |report| {
                if matches!(report, Progress::Line(_)) {
                    cancel.get().unwrap().cancel();
                }
                seen.lock().unwrap().push(report);
            }))
        };
        cancel.set(context.canceller().clone()).unwrap();
        // All of it is waiting before the runner reads a word.
        script.line("downloading");
        script.cross_pnr();
        script.finish();
        let result = runner.run(&step, &context);
        assert!(matches!(result, Err(StoreError::Cancelled)));
        assert_eq!(
            *seen.lock().unwrap(),
            vec![Progress::Line("downloading".into())]
        );
        assert_eq!(backend.installed().unwrap().len(), 2);
        assert!(script.cancel_requested());
    }

    #[test]
    fn a_step_applied_without_crossing_is_refused_and_changes_nothing() {
        let backend = Arc::new(pacman_like(SimCapabilities::ALL));
        let step = install_plan(&backend);
        let (runner, script) = scripted(Arc::clone(&backend));
        script.finish();
        let result = runner.run(&step, &JobContext::detached());
        assert!(matches!(result, Err(StoreError::Refused(_))));
        assert_eq!(backend.installed().unwrap().len(), 2);
    }

    #[test]
    fn a_step_that_is_not_a_sim_step_is_refused() {
        let backend = Arc::new(pacman_like(SimCapabilities::ALL));
        let (runner, script) = scripted(backend);
        script.finish();
        let step = crate::backend::sim::fixtures::pacman_step();
        let result = runner.run(&step, &JobContext::detached());
        assert!(matches!(result, Err(StoreError::Refused(why)) if why.contains("-Syu")));
    }

    #[test]
    fn a_dropped_script_ends_the_wait() {
        let backend = Arc::new(pacman_like(SimCapabilities::ALL));
        let step = install_plan(&backend);
        let (runner, script) = scripted(backend);
        drop(script);
        let result = runner.run(&step, &JobContext::detached());
        assert!(matches!(result, Err(StoreError::Refused(why)) if why.contains("dropped")));
    }
}
