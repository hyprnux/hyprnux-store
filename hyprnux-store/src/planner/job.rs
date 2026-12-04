//! The channel between a worker thread and the app.
//!
//! [`spawn`] runs one blocking piece of work (a backend call, a plan, an
//! execution) on its own thread. The work reports [`Progress`] through its
//! [`JobContext`] and ends with one [`Event::Done`]. The app takes the
//! receiver with [`JobHandle::into_parts`]: a `futures` `Stream`, which an
//! iced `Task::run` maps to messages, so nothing here knows iced. A stream
//! that ends without `Done` means the work panicked: the app reports
//! [`StoreError::JobLost`].
//!
//! A job is stopped through its [`Cancel`]: a flag the work checks between
//! units, and a descriptor a waiting runner polls beside its own, so a
//! cancel wakes a runner that sleeps in `poll` (no timer, no `try_wait`
//! loop). Once the work reports [`Progress::Cancellable`]`(false)`, a point
//! of no return, the context stops honouring the request.
//!
//! The channel is unbounded: the UI drains it as events come. What can
//! flood it is a command's output, so a job forwards at most
//! [`LINE_BYTES_MAX`] bytes of [`Progress::Line`]s, then one
//! [`Progress::OutputTruncated`].
//!
//! A job may have a [`Recorder`], an action's journal: each report goes
//! through it, on the job's thread, before it is forwarded. A recorder that
//! refuses a report keeps it back, and `progress` returns its error to the
//! work.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use futures_channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use rustix::event::{eventfd, EventfdFlags};

use super::aur_runner::answers::Answers;
use super::{Progress, StoreError};
use crate::backend::types::CancelToken;

/// What a job sends.
#[derive(Debug)]
pub enum Event<T> {
    Progress(Progress),
    /// The last event, sent once.
    Done(Result<T, StoreError>),
}

/// The output one job forwards as [`Progress::Line`]s, in bytes: far more
/// than the Details pane shows live.
pub const LINE_BYTES_MAX: usize = 4 << 20;

type Sink = Arc<dyn Fn(Progress) + Send + Sync>;

/// What sees each report of a job before it is forwarded: an action's
/// journal ([`super::journal::Entry`]).
pub trait Recorder: Send + Sync {
    /// `report` is about to be forwarded. An error keeps it back:
    /// [`JobContext::progress`] returns it and the app never sees the report.
    fn record(&self, report: &Progress) -> Result<(), StoreError>;
}

/// The request to stop one job: the flag of a [`CancelToken`] and an
/// `eventfd` that becomes readable with it.
///
/// A runner that waits adds [`JobContext::cancel_fd`] to the descriptors it
/// polls, so the request wakes it. The descriptor is only ever written, never
/// read: once cancelled it stays readable (any number of waiters wake, before
/// or after the request) and it is closed with the last clone.
#[derive(Debug, Clone)]
pub struct Cancel {
    token: CancelToken,
    wake: Arc<OwnedFd>,
}

impl Cancel {
    pub fn new() -> Result<Self, StoreError> {
        let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
            .map_err(|errno| StoreError::Thread(errno.into()))?;
        Ok(Self {
            token: CancelToken::new(),
            wake: Arc::new(wake),
        })
    }

    /// Asks the work to stop, and wakes whoever polls the descriptor.
    pub fn cancel(&self) {
        // The flag first: a waiter the descriptor wakes finds it set.
        self.token.cancel();
        // The only failure of an eventfd write is a full counter (`EAGAIN`),
        // which means it is readable already: nothing is lost.
        let _ = rustix::io::write(&*self.wake, &1u64.to_ne_bytes());
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// The flag alone, for a backend call that takes a [`CancelToken`].
    pub fn token(&self) -> &CancelToken {
        &self.token
    }

    fn fd(&self) -> BorrowedFd<'_> {
        self.wake.as_fd()
    }
}

/// What running work sees: where its progress goes and whether it was asked
/// to stop.
#[derive(Clone)]
pub struct JobContext {
    sink: Sink,
    cancel: Cancel,
    /// A point of no return was reported and not released: Cancel is no
    /// longer honoured. Shared by the clones.
    critical: Arc<AtomicBool>,
    /// Line bytes forwarded so far, shared by the clones; past
    /// [`LINE_BYTES_MAX`] lines are dropped.
    line_bytes: Arc<AtomicUsize>,
    recorder: Option<Arc<dyn Recorder>>,
    /// The person's answers to the questions the work asks mid-run (a
    /// keyring offer): an action of the window's. `None`: nobody can answer
    /// (headless), and the work asks nothing.
    answers: Option<Arc<Answers>>,
}

impl JobContext {
    /// A context whose progress goes through `recorder`, then to `sink`,
    /// stopped by `cancel`: the headless run's (`src/headless/run.rs`).
    pub(crate) fn new(sink: Sink, cancel: Cancel, recorder: Option<Arc<dyn Recorder>>) -> Self {
        Self {
            sink,
            cancel,
            critical: Arc::default(),
            line_bytes: Arc::default(),
            recorder,
            answers: None,
        }
    }

    /// This context, whose work's questions `answers` answers.
    pub fn with_answers(&self, answers: Arc<Answers>) -> Self {
        Self {
            answers: Some(answers),
            ..self.clone()
        }
    }

    /// The answers to the work's questions, when anybody can give them.
    pub fn answers(&self) -> Option<&Answers> {
        self.answers.as_deref()
    }

    /// Reports `progress` to the app: first to the job's [`Recorder`], then
    /// forwarded, both before this returns, so a report made before an
    /// action is recorded and on its way before the action.
    ///
    /// An error is the recorder's: the report was kept back, and the work
    /// stops on it (see [`StepRunner`](super::StepRunner) for
    /// [`Progress::Cancellable`]`(false)`). Every other report is recorded
    /// without fail.
    pub fn progress(&self, progress: Progress) -> Result<(), StoreError> {
        let Some(progress) = self.within_the_cap(progress) else {
            return Ok(());
        };
        if let Some(recorder) = &self.recorder {
            recorder.record(&progress)?;
        }
        // The context's own view of the point of no return, set before the
        // report goes out so that nothing the app does in answer can race it.
        if let Progress::Cancellable(can) = &progress {
            self.critical.store(!can, Ordering::SeqCst);
        }
        (self.sink)(progress);
        Ok(())
    }

    /// The report as it goes out: a line past [`LINE_BYTES_MAX`] is
    /// dropped, and the one that first crosses it becomes the
    /// [`Progress::OutputTruncated`] notice. The recorder sees what the app
    /// sees.
    fn within_the_cap(&self, progress: Progress) -> Option<Progress> {
        let Progress::Line(line) = &progress else {
            return Some(progress);
        };
        let len = line.len();
        // A saturating count, so it never wraps back under the cap.
        let before = self
            .line_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                Some(used.saturating_add(len))
            })
            .unwrap_or_else(|used| used);
        if before.saturating_add(len) <= LINE_BYTES_MAX {
            Some(progress)
        } else {
            // Only the line that first crosses the cap says so.
            (before <= LINE_BYTES_MAX).then_some(Progress::OutputTruncated)
        }
    }

    /// The descriptor a waiting runner polls (for `POLLIN`) beside its own:
    /// readable once the app asked to stop. `None` from the moment the work
    /// reported [`Progress::Cancellable`]`(false)` until it reports `true`:
    /// a runner past its point of no return does not watch it, and one that
    /// asks again each time it waits cannot by mistake.
    pub fn cancel_fd(&self) -> Option<BorrowedFd<'_>> {
        (!self.critical.load(Ordering::SeqCst)).then(|| self.cancel.fd())
    }

    /// The flag a planning call (`plan_install`, `plan_update`) takes, set
    /// with the request to stop. Planning comes before any point of no
    /// return, so unlike [`check_cancel`](Self::check_cancel) it never
    /// ignores the request.
    pub fn cancel_token(&self) -> &CancelToken {
        self.cancel.token()
    }

    /// `Err(Cancelled)` once the app asked to stop, unless a point of no
    /// return is crossed: the request is then ignored.
    pub fn check_cancel(&self) -> Result<(), StoreError> {
        if self.cancel.is_cancelled() && !self.critical.load(Ordering::SeqCst) {
            Err(StoreError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// A context whose progress goes nowhere, for running work inline.
    #[cfg(test)]
    pub fn detached() -> Self {
        Self::with_sink(Arc::new(|_| {}))
    }

    /// A context whose progress goes to `sink`, for running work inline.
    #[cfg(test)]
    pub fn with_sink(sink: Sink) -> Self {
        Self::new(sink, Cancel::new().unwrap(), None)
    }

    /// A context whose progress goes through `recorder`, then to `sink`.
    #[cfg(test)]
    pub fn with_recorder(sink: Sink, recorder: Arc<dyn Recorder>) -> Self {
        Self::new(sink, Cancel::new().unwrap(), Some(recorder))
    }

    /// The request to stop this context's work.
    #[cfg(test)]
    pub fn canceller(&self) -> &Cancel {
        &self.cancel
    }
}

/// A running job, as the app holds it.
pub struct JobHandle<T> {
    events: UnboundedReceiver<Event<T>>,
    cancel: Cancel,
    thread: JoinHandle<()>,
}

impl<T> JobHandle<T> {
    /// Asks the work to stop: at its next check, or at once when it waits
    /// on [`JobContext::cancel_fd`].
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// The events as a `Stream`, and the request that cancels the job, for
    /// the app to keep apart. The thread runs on, detached.
    pub fn into_parts(self) -> (UnboundedReceiver<Event<T>>, Cancel) {
        (self.events, self.cancel)
    }

    /// Waits for the work and returns its progress and result. Tests only:
    /// the app never blocks on a job.
    #[cfg(test)]
    pub fn wait(mut self) -> (Vec<Progress>, Result<T, StoreError>) {
        let _ = self.thread.join();
        let mut progress = Vec::new();
        let mut done = None;
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Progress(step) => progress.push(step),
                Event::Done(result) => done = Some(result),
            }
        }
        (progress, done.unwrap_or(Err(StoreError::JobLost)))
    }
}

/// Runs `work` on a new thread and returns its handle at once.
pub fn spawn<T, F>(work: F) -> Result<JobHandle<T>, StoreError>
where
    T: Send + 'static,
    F: FnOnce(&JobContext) -> Result<T, StoreError> + Send + 'static,
{
    spawn_recorded(None, work)
}

/// [`spawn`], with each report going through `recorder` first.
pub fn spawn_recorded<T, F>(
    recorder: Option<Arc<dyn Recorder>>,
    work: F,
) -> Result<JobHandle<T>, StoreError>
where
    T: Send + 'static,
    F: FnOnce(&JobContext) -> Result<T, StoreError> + Send + 'static,
{
    let (sender, events): (UnboundedSender<Event<T>>, _) = mpsc::unbounded();
    let cancel = Cancel::new()?;
    let progress_sender = sender.clone();
    // A send fails only once the app dropped the receiver: nobody is
    // listening, and the work goes on to its end regardless.
    let context = JobContext::new(
        Arc::new(move |progress| {
            let _ = progress_sender.unbounded_send(Event::Progress(progress));
        }),
        cancel.clone(),
        recorder,
    );
    let thread = std::thread::Builder::new()
        .name("hyprnux-store-job".into())
        .spawn(move || {
            let result = work(&context);
            let _ = sender.unbounded_send(Event::Done(result));
        })
        .map_err(StoreError::Thread)?;
    Ok(JobHandle {
        events,
        cancel,
        thread,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    use rustix::event::{poll, PollFd, PollFlags, Timespec};

    use super::*;
    use crate::planner::Phase;

    /// How long a test's wait may last before it calls the wake-up broken:
    /// a watchdog so a regression fails instead of hanging, never reached by
    /// a working one.
    const WATCHDOG: Timespec = Timespec {
        tv_sec: 5,
        tv_nsec: 0,
    };

    /// A runner's wait, as the contract has it: poll the work's own
    /// descriptor (`idle`, a peer's pipe) and the cancel descriptor together.
    /// Returns `Ok` when `idle` has something to read, the cancel as an
    /// error when the request woke it (and was honoured), and
    /// `Refused` if nothing woke it.
    fn wait_like_a_runner(context: &JobContext, idle: &UnixStream) -> Result<(), StoreError> {
        loop {
            let mut fds = vec![PollFd::new(idle, PollFlags::IN)];
            if let Some(cancel) = context.cancel_fd() {
                fds.push(PollFd::from_borrowed_fd(cancel, PollFlags::IN));
            }
            let woken = poll(&mut fds, Some(&WATCHDOG)).expect("poll");
            if woken == 0 {
                return Err(StoreError::Refused("nothing woke the wait".into()));
            }
            if fds[0].revents().contains(PollFlags::IN) {
                return Ok(());
            }
            context.check_cancel()?;
        }
    }

    /// Blocks until the peer writes a byte: the test's own barrier, a
    /// socket and no sleep.
    fn read_byte(mut socket: &UnixStream) {
        let mut byte = [0u8];
        socket.read_exact(&mut byte).unwrap();
    }

    fn write_byte(mut socket: &UnixStream) {
        socket.write_all(&[1]).unwrap();
    }

    #[test]
    fn a_job_reports_its_progress_then_its_result() {
        let job = spawn(|context| {
            context.progress(Progress::Phase(Phase::Preparing))?;
            context.progress(Progress::Line("hello".into()))?;
            Ok(7)
        })
        .unwrap();
        let (progress, result) = job.wait();
        assert_eq!(
            progress,
            vec![
                Progress::Phase(Phase::Preparing),
                Progress::Line("hello".into())
            ]
        );
        assert_eq!(result.unwrap(), 7);
    }

    #[test]
    fn a_cancelled_job_stops_at_its_next_check() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let job = spawn(move |context| {
            wait.recv().unwrap();
            context.check_cancel()?;
            Ok(())
        })
        .unwrap();
        job.cancel();
        go.send(()).unwrap();
        assert!(matches!(job.wait().1, Err(StoreError::Cancelled)));
    }

    #[test]
    fn a_job_that_panics_is_reported_lost() {
        let job = spawn(|_| -> Result<(), StoreError> { panic!("the work broke") }).unwrap();
        assert!(matches!(job.wait().1, Err(StoreError::JobLost)));
    }

    #[test]
    fn output_past_the_cap_is_dropped_with_one_notice() {
        let job = spawn(|context| {
            let half = "x".repeat(LINE_BYTES_MAX / 2);
            for _ in 0..2 {
                context.progress(Progress::Line(half.clone()))?;
            }
            // The cap is reached exactly: the next byte is too many.
            context.progress(Progress::Line("y".into()))?;
            context.progress(Progress::Line("z".into()))?;
            // Everything else still gets through.
            context.progress(Progress::Phase(Phase::Finishing))?;
            Ok(())
        })
        .unwrap();
        let (progress, result) = job.wait();
        result.unwrap();
        let lines = progress
            .iter()
            .filter(|step| matches!(step, Progress::Line(_)))
            .count();
        assert_eq!(lines, 2);
        assert_eq!(
            &progress[2..],
            &[Progress::OutputTruncated, Progress::Phase(Phase::Finishing)]
        );
    }

    #[test]
    fn the_events_are_a_stream_that_ends_after_done() {
        let job = spawn(|context| {
            context.progress(Progress::Cancellable(false))?;
            Ok("x")
        })
        .unwrap();
        let (mut events, cancel) = job.into_parts();
        // Too late to matter: the work never checks it.
        cancel.cancel();
        // The sender side closes when the thread ends; collect what came.
        let mut seen = Vec::new();
        loop {
            match events.try_recv() {
                Ok(event) => seen.push(event),
                Err(error) if error.is_closed() => break,
                Err(_) => std::thread::yield_now(),
            }
        }
        assert!(matches!(
            seen.as_slice(),
            [
                Event::Progress(Progress::Cancellable(false)),
                Event::Done(Ok("x"))
            ]
        ));
    }

    #[test]
    fn a_cancel_wakes_a_runner_blocked_in_poll() {
        let (idle_here, idle_there) = UnixStream::pair().unwrap();
        let (ready_here, ready_there) = UnixStream::pair().unwrap();
        let job = spawn(move |context| {
            write_byte(&ready_there);
            // Nothing is ever written to `idle`: only the cancel wakes this.
            wait_like_a_runner(context, &idle_there)
        })
        .unwrap();
        read_byte(&ready_here);
        job.cancel();
        assert!(matches!(job.wait().1, Err(StoreError::Cancelled)));
        drop(idle_here);
    }

    /// The descriptor stays readable: a cancel asked before the runner
    /// reaches its wait still wakes it, and so does a second waiter.
    #[test]
    fn a_cancel_asked_before_the_wait_still_wakes_it() {
        let (idle_here, idle_there) = UnixStream::pair().unwrap();
        let context = JobContext::detached();
        context.canceller().cancel();
        context.canceller().cancel();
        for _ in 0..2 {
            assert!(matches!(
                wait_like_a_runner(&context, &idle_there),
                Err(StoreError::Cancelled)
            ));
        }
        drop(idle_here);
    }

    #[test]
    fn a_wait_with_no_cancel_ends_on_its_own_descriptor() {
        let (idle_here, idle_there) = UnixStream::pair().unwrap();
        let context = JobContext::detached();
        write_byte(&idle_here);
        assert!(wait_like_a_runner(&context, &idle_there).is_ok());
    }

    /// Past the point of no return the runner does not watch the cancel and
    /// ignores the request; it finishes on its own descriptor.
    #[test]
    fn a_cancel_after_the_point_of_no_return_is_ignored() {
        let (idle_here, idle_there) = UnixStream::pair().unwrap();
        let (crossed_here, crossed_there) = UnixStream::pair().unwrap();
        let job = spawn(move |context| {
            context.progress(Progress::Cancellable(false))?;
            write_byte(&crossed_there);
            // The cancel comes now, while the runner is past the point.
            wait_like_a_runner(context, &idle_there)?;
            // Still ignored at its next check, and not offered to watch.
            context.check_cancel()?;
            assert!(context.cancel_fd().is_none());
            Ok("finished")
        })
        .unwrap();
        read_byte(&crossed_here);
        job.cancel();
        write_byte(&idle_here);
        let (progress, result) = job.wait();
        assert_eq!(result.unwrap(), "finished");
        assert_eq!(progress, vec![Progress::Cancellable(false)]);
    }

    /// The keyring step's release makes the cancel honest again.
    #[test]
    fn releasing_the_point_of_no_return_honours_the_cancel_again() {
        let context = JobContext::detached();
        context.canceller().cancel();
        assert!(context.cancel_fd().is_some());
        assert!(matches!(context.check_cancel(), Err(StoreError::Cancelled)));

        context.progress(Progress::Cancellable(false)).unwrap();
        assert!(context.cancel_fd().is_none());
        assert!(context.check_cancel().is_ok());

        context.progress(Progress::Cancellable(true)).unwrap();
        assert!(context.cancel_fd().is_some());
        assert!(matches!(context.check_cancel(), Err(StoreError::Cancelled)));
    }

    /// A report is in the channel when `progress` returns: the order a
    /// runner makes its reports and its writes in is the order the app
    /// sees them.
    #[test]
    fn a_report_is_forwarded_before_progress_returns() {
        let (reports, kept) = std::sync::mpsc::channel();
        let context = JobContext::with_sink(Arc::new(move |report| {
            reports.send(report).unwrap();
        }));
        context.progress(Progress::Cancellable(false)).unwrap();
        // Nothing waited for: it is already there.
        assert_eq!(kept.try_recv().unwrap(), Progress::Cancellable(false));
    }
}
