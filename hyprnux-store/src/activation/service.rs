//! The activation service (`hyprnux-store --activation-service`): one cycle
//! of a user service that the path unit starts when `request.json` appears,
//! and the session starts once. It answers the pages of the entries it
//! loaded (`entries.rs`), through the files of `folder.rs`, and names no
//! package and no action: every id and every operation comes from the
//! entries and the closed grammar of `request.rs`.
//!
//! One cycle:
//!
//! 1. open the folder, take its lock (another service holding it ends this
//!    one at once), recover the state a dead service left (a busy run was
//!    never settled: `failed`, `unsettled`), drop a stale `cancel.json`;
//! 2. while there is anything to do: a request first (it is deleted before
//!    any work, then read, then run), else the plan of an entry not
//!    computed this cycle. One install at a time;
//! 3. leave. The path unit starts the next cycle when `request.json` is
//!    there again.
//!
//! An install runs in this process (`headless::run::install`, the same
//! code as `--install-headless`, with a list of the loaded entries' packages
//! and the rule that holds each to the Hyprnux repositories). Its lines feed
//! the state as they are written ([`Feed`]). While it runs a thread watches
//! the folder by inotify: a cancellation is sent to the install once, and
//! only while the install can still be cancelled; a request that arrives
//! meanwhile is deleted without effect. After a clean end the three
//! activation steps run ([`steps`]).

use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use hyprnux_appearance::file_watch::TargetsWatch;
use rustix::event::{poll, PollFd, PollFlags};
use rustix::io::Errno;

use super::entries::{Entry, EntryId};
use super::feed::{End, Feed};
use super::folder::{
    ActivationDir, Folder, Taken, CANCEL, RELOAD, REQUEST, REQUEST_BYTES_MAX, STATE,
};
use super::plan;
use super::request::{self, Op, Request, RequestError};
use super::state::{Failure, Phase, Plan, Run, State, STATE_BYTES_MAX};
use super::steps::{self, Systemd};
use crate::headless::control::Input;
use crate::headless::list::Allowed;
use crate::headless::run::Out;

/// The install and the plan, as the service asks for them: the real ones
/// are `headless::run::install` and `plan` over the real system
/// ([`RealInstaller`]); a test hands its own seams.
pub trait Installer {
    /// Runs the install of `entry`'s package, its lines written through
    /// `out`, its inputs read from `inputs`; the exit status.
    fn install(
        &self,
        entry: &Entry,
        list: &'static [Allowed],
        out: Out,
        inputs: Receiver<Input>,
    ) -> u8;

    /// The plan line of `entry`'s package (`headless::run::plan`'s text).
    fn plan(&self, entry: &Entry, list: &'static [Allowed]) -> String;
}

/// The list the headless install is held to: one line per loaded entry.
/// Leaked once: it lives for the process, as the install's seam needs.
pub fn allowed_list(entries: &[Entry]) -> &'static [Allowed] {
    Box::leak(
        entries
            .iter()
            .map(Entry::allowed)
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    )
}

/// A stop from outside (SIGTERM, SIGINT): the run that is going on is told
/// once to stop, and no other starts.
#[derive(Clone, Default)]
pub struct Interrupt {
    inner: Arc<InterruptInner>,
}

#[derive(Default)]
struct InterruptInner {
    stopped: Mutex<Stop>,
}

#[derive(Default)]
struct Stop {
    fired: bool,
    run: Option<Sender<Input>>,
}

impl Interrupt {
    /// The signal came.
    pub fn fire(&self) {
        let mut stop = lock(&self.inner.stopped);
        stop.fired = true;
        if let Some(run) = &stop.run {
            let _ = run.send(Input::Signal);
        }
    }

    fn fired(&self) -> bool {
        lock(&self.inner.stopped).fired
    }

    /// A run begins: it hears a signal that came before it too.
    fn attach(&self, run: Sender<Input>) {
        let mut stop = lock(&self.inner.stopped);
        if stop.fired {
            let _ = run.send(Input::Signal);
        }
        stop.run = Some(run);
    }

    fn detach(&self) {
        lock(&self.inner.stopped).run = None;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn trace(what: &str) {
    eprintln!("hyprnux-store: activation: {what}");
}

/// What the state holds while a run goes on: the state and the reading of
/// the install's lines, behind one lock, so a line, a cancellation and a
/// write never interleave.
struct Inner {
    state: State,
    feed: Feed,
    /// The cancellation was sent: once only.
    cancel_sent: bool,
    /// Where a cancellation goes.
    input: Option<Sender<Input>>,
}

/// The state of the service, shared with the install's output and the
/// watcher.
struct Live {
    folder: Arc<Folder>,
    inner: Mutex<Inner>,
}

impl Live {
    fn new(folder: Arc<Folder>, state: State) -> Self {
        Self {
            folder,
            inner: Mutex::new(Inner {
                state,
                feed: Feed::new(),
                cancel_sent: false,
                input: None,
            }),
        }
    }

    /// One more write of `state.json`: a failure is traced, never fatal (the
    /// page keeps the last state it read).
    fn publish(&self, inner: &mut Inner) {
        inner.state.seq += 1;
        if let Err(why) = self.folder.write(STATE, &inner.state.render()) {
            trace(&format!("state.json was not written: {why}"));
        }
    }

    /// `change` applied to the state, then written.
    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut inner = lock(&self.inner);
        change(&mut inner.state);
        self.publish(&mut inner);
    }

    /// One line of the install's stream.
    fn line(&self, line: &[u8]) {
        let mut inner = lock(&self.inner);
        let Inner { state, feed, .. } = &mut *inner;
        let Some(run) = state.run.as_mut() else {
            return;
        };
        if feed.line(line, run) {
            self.publish(&mut inner);
        }
    }

    /// A cancellation: sent to the install once, and only while it can
    /// still be cancelled. `true` when it was sent.
    fn cancel(&self) -> bool {
        let mut inner = lock(&self.inner);
        let cancellable = inner.state.run.as_ref().is_some_and(|run| run.cancellable);
        if !cancellable || inner.cancel_sent {
            return false;
        }
        let Some(input) = inner.input.clone() else {
            return false;
        };
        inner.cancel_sent = true;
        input.send(Input::Cancel).is_ok()
    }
}

/// The folder watch of a run: wakes on each change, reads what a page left
/// (a cancellation counts, anything else is deleted unread by effect).
struct Watcher {
    stop: UnixStream,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    fn start(live: Arc<Live>, entries: Arc<Vec<Entry>>, running: EntryId) -> io::Result<Self> {
        // Armed before the thread starts, and before the first look: a file
        // that comes in between is seen by one or the other.
        let mut watch =
            TargetsWatch::with_folders(Vec::new(), vec![live.folder.path().to_path_buf()])?;
        let (stop, stopped) = UnixStream::pair()?;
        let thread = std::thread::Builder::new()
            .name("hyprnux-store-activation-watch".into())
            .spawn(move || {
                handle_pending(&live, &entries, &running);
                loop {
                    match wait_ready(&watch, &stopped) {
                        Ok(Ready::Stop) => return,
                        Ok(Ready::Changes) => match watch.drain() {
                            Ok(true) => handle_pending(&live, &entries, &running),
                            Ok(false) => {}
                            Err(why) => {
                                trace(&format!("the folder is no longer followed ({why})"));
                                return;
                            }
                        },
                        Err(why) => {
                            trace(&format!("the folder is no longer followed ({why})"));
                            return;
                        }
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    /// Ends the thread and waits for it.
    fn stop(mut self) {
        let _ = self.stop.shutdown(std::net::Shutdown::Both);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

enum Ready {
    Changes,
    Stop,
}

/// Blocks until the watch has events or the stop socket hangs up.
fn wait_ready(watch: &TargetsWatch, stop: &UnixStream) -> io::Result<Ready> {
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
            return Ok(Ready::Stop);
        }
        if !fds[0].revents().is_empty() {
            return Ok(Ready::Changes);
        }
    }
}

/// During a run: `cancel.json` and `request.json` are each taken (deleted)
/// and read. A cancellation of the running entry (or of none named) is
/// sent to the install; whatever else comes, an install, a plan, a refused
/// text, is dropped: one run at a time, and the page asks again after it.
fn handle_pending(live: &Live, entries: &[Entry], running: &EntryId) {
    for name in [CANCEL, REQUEST] {
        match live.folder.take(name, REQUEST_BYTES_MAX) {
            Ok(Taken::Absent) => {}
            Ok(Taken::Refused(why)) => trace(&format!("{name} dropped during a run: {why}")),
            Ok(Taken::Bytes(bytes)) => match request::parse(&bytes, entries, Some(running)) {
                Ok(Request {
                    op: Op::Cancel,
                    entry: _,
                }) => {
                    live.cancel();
                }
                Ok(other) => trace(&format!(
                    "{name} dropped during a run: a {} while another entry runs",
                    other.op.word()
                )),
                Err(why) => trace(&format!("{name} dropped during a run: {why}")),
            },
            Err(why) => trace(&format!("{name} cannot be cleared: {why}")),
        }
    }
}

/// Everything one cycle runs with.
pub struct Service<'a> {
    pub dir: ActivationDir,
    pub entries: Arc<Vec<Entry>>,
    pub list: &'static [Allowed],
    pub installer: &'a dyn Installer,
    pub systemd: &'a dyn Systemd,
    /// `$XDG_CONFIG_HOME`, else `$HOME/.config`: where the key is written.
    pub config_home: Option<PathBuf>,
    pub interrupt: Interrupt,
}

impl Service<'_> {
    /// The previous state of the folder, `None` when it is not one of ours.
    fn previous(folder: &Folder) -> State {
        match folder.read(STATE, STATE_BYTES_MAX) {
            Taken::Bytes(bytes) => State::parse(&bytes).unwrap_or_default(),
            Taken::Absent => State::default(),
            Taken::Refused(why) => {
                trace(&format!("state.json is not read: {why}"));
                State::default()
            }
        }
    }

    /// `--activation-service --settle`: only the crash recovery. A busy run
    /// whose service is gone is `failed`, `unsettled`. Nothing is done while
    /// another service holds the folder (it is alive, and its run is its).
    pub fn settle(&self) -> u8 {
        let folder = match self.dir.open() {
            Ok(Some(folder)) => Arc::new(folder),
            Ok(None) => return 0,
            Err(why) => {
                trace(&format!("{why}"));
                return 1;
            }
        };
        let _lock = match folder.try_lock() {
            Ok(Some(lock)) => lock,
            Ok(None) => return 0,
            Err(why) => {
                trace(&format!("{why}"));
                return 1;
            }
        };
        let mut state = Self::previous(&folder);
        if state.settle() {
            state.seq += 1;
            if let Err(why) = folder.write(STATE, &state.render()) {
                trace(&format!("state.json was not written: {why}"));
                return 1;
            }
        }
        0
    }

    /// One cycle (module docs); the exit status of the service.
    pub fn cycle(&self) -> u8 {
        let folder = match self.dir.open() {
            Ok(Some(folder)) => Arc::new(folder),
            Ok(None) => return 0,
            Err(why) => {
                trace(&format!("{why}"));
                return 1;
            }
        };
        let _lock = match folder.try_lock() {
            Ok(Some(lock)) => lock,
            Ok(None) => {
                trace("another service holds the folder: nothing to do here");
                return 0;
            }
            Err(why) => {
                trace(&format!("{why}"));
                return 1;
            }
        };
        let live = Arc::new(Live::new(Arc::clone(&folder), Self::previous(&folder)));
        let ids: Vec<EntryId> = self.entries.iter().map(|entry| entry.id.clone()).collect();
        live.update(|state| {
            state.settle();
            state.align(&ids);
        });
        // A cancellation left behind belongs to no run.
        if let Err(why) = folder.remove(CANCEL) {
            trace(&format!("{why}"));
            return 1;
        }
        // Computed after every request: the plans are the last thing a cycle
        // does, one at a time, a request always first.
        let mut pending = ids;
        pending.reverse();
        let mut status = 0;
        while !self.interrupt.fired() {
            match folder.take(REQUEST, REQUEST_BYTES_MAX) {
                Err(why) => {
                    trace(&format!("{why}"));
                    status = 1;
                    break;
                }
                Ok(Taken::Absent) => {}
                Ok(Taken::Refused(why)) => {
                    trace(&format!("request.json refused: {why}"));
                    live.update(|state| state.run = Some(Run::failed(None, Failure::Failed)));
                    continue;
                }
                Ok(Taken::Bytes(bytes)) => {
                    self.serve(&live, &bytes, &mut pending);
                    continue;
                }
            }
            match pending.pop() {
                Some(id) => self.compute(&live, &id),
                None => break,
            }
        }
        status
    }

    /// One request read from `request.json`, already deleted.
    fn serve(&self, live: &Arc<Live>, bytes: &[u8], pending: &mut Vec<EntryId>) {
        match request::parse(bytes, &self.entries, None) {
            Ok(Request {
                op: Op::Install,
                entry: Some(id),
            }) => {
                // Its plan is computed after an install that went through;
                // after any other end it stays to be computed at the end.
                if self.install(live, &id) {
                    pending.retain(|pending| pending != &id);
                }
            }
            Ok(Request {
                op: Op::Plan,
                entry: Some(id),
            }) => {
                pending.retain(|pending| pending != &id);
                live.update(|state| {
                    state.plans.insert(id.clone(), Plan::LOADING);
                });
                self.compute(live, &id);
            }
            // A cancellation with nothing to cancel: nothing to do.
            Ok(Request { op: Op::Cancel, .. }) | Err(RequestError::NotRunning) => {}
            // `parse` gives an entry to each install and plan.
            Ok(Request { entry: None, .. }) => {}
            Err(why) => {
                trace(&format!("request.json refused: {why}"));
                live.update(|state| state.run = Some(Run::failed(None, Failure::Failed)));
            }
        }
    }

    fn entry(&self, id: &EntryId) -> Option<&Entry> {
        self.entries.iter().find(|entry| &entry.id == id)
    }

    /// The plan of `id`, written to the state.
    fn compute(&self, live: &Live, id: &EntryId) {
        let Some(entry) = self.entry(id) else {
            return;
        };
        let line = self.installer.plan(entry, self.list);
        let plan = plan::read(&line);
        live.update(|state| {
            state.plans.insert(id.clone(), plan);
        });
    }

    /// The install of `id`, then its three steps (module docs); `true` when
    /// the entry is on.
    fn install(&self, live: &Arc<Live>, id: &EntryId) -> bool {
        let Some(entry) = self.entry(id) else {
            return false;
        };
        let (input, inputs) = mpsc::channel::<Input>();
        {
            let mut inner = lock(&live.inner);
            inner.feed = Feed::new();
            inner.cancel_sent = false;
            inner.input = Some(input.clone());
            inner.state.run = Some(Run::started(id.clone()));
            live.publish(&mut inner);
        }
        self.interrupt.attach(input);
        let watcher = match Watcher::start(Arc::clone(live), Arc::clone(&self.entries), id.clone())
        {
            Ok(watcher) => Some(watcher),
            Err(why) => {
                // The run goes on: it cannot be cancelled from the page.
                trace(&format!("the folder is not followed: {why}"));
                None
            }
        };
        let out: Out = {
            let live = Arc::clone(live);
            Arc::new(move |line: &[u8]| live.line(line))
        };
        let exit = self.installer.install(entry, self.list, out, inputs);
        if let Some(watcher) = watcher {
            watcher.stop();
        }
        self.interrupt.detach();
        let end = {
            let mut inner = lock(&live.inner);
            inner.input = None;
            inner.feed.end()
        };
        trace(&format!("the install of {} ended ({exit})", id.as_str()));
        match end {
            End::Done => self.activate(live, entry),
            End::Cancelled => {
                live.update(|state| {
                    state.run = Some(Run {
                        entry: Some(id.clone()),
                        phase: Phase::Cancelled,
                        cancellable: false,
                        error: None,
                    });
                });
                false
            }
            End::Failed(failure) => {
                live.update(|state| {
                    state.run = Some(Run::failed(Some(id.clone()), failure));
                });
                false
            }
        }
    }

    /// The three steps, then `done` and the plan again, or `activate-failed`.
    fn activate(&self, live: &Live, entry: &Entry) -> bool {
        let id = &entry.id;
        live.update(|state| {
            state.run = Some(Run {
                entry: Some(id.clone()),
                phase: Phase::Activating,
                cancellable: false,
                error: None,
            });
        });
        match steps::activate(entry, self.config_home.as_deref(), self.systemd) {
            Ok(()) => {
                // Before `done`: the page's snapshot that the write of
                // `done` calls for finds the mark. The page is the one that
                // removes it; a failure to write it is traced, never fatal.
                if let Err(why) = live.folder.write(RELOAD, b"") {
                    trace(&format!("{RELOAD} was not written: {why}"));
                }
                live.update(|state| {
                    state.run = Some(Run {
                        entry: Some(id.clone()),
                        phase: Phase::Done,
                        cancellable: false,
                        error: None,
                    });
                });
                self.compute(live, id);
                true
            }
            Err(why) => {
                trace(&format!("{}: {why}", id.as_str()));
                live.update(|state| {
                    state.run = Some(Run::failed(Some(id.clone()), Failure::ActivateFailed));
                });
                false
            }
        }
    }
}

/// The real side: the real folder, entries, session bus and install.
pub fn run_real(settle: bool, signals: Option<crate::helper::signals::Signals>) -> u8 {
    if rustix::process::geteuid().is_root() {
        trace("the service runs as the user, never as root");
        return 1;
    }
    let interrupt = Interrupt::default();
    match signals {
        Some(signals) => {
            let interrupt = interrupt.clone();
            let _ = std::thread::Builder::new()
                .name("activation-signals".into())
                .spawn(move || {
                    let mut bytes = [0u8; 64];
                    // One byte per signal; the pipe gone or broken, no more.
                    while let Ok(1..) = rustix::io::read(signals.fd(), &mut bytes) {
                        interrupt.fire();
                    }
                });
        }
        None => trace("the signals could not be blocked"),
    }
    let entries = super::entries::read(&crate::backend::SystemRoot::real());
    let list = allowed_list(&entries);
    let installer = RealInstaller;
    let systemd = steps::UserManager::new(crate::bus::Bus::session());
    Service {
        dir: ActivationDir::real(),
        entries: Arc::new(entries),
        list,
        installer: &installer,
        systemd: &systemd,
        config_home: crate::i18n::language::user_config_home(),
        interrupt,
    }
    .run(settle)
}

impl Service<'_> {
    /// `--activation-service` and `--activation-service --settle`.
    pub fn run(&self, settle: bool) -> u8 {
        if settle {
            self.settle()
        } else {
            self.cycle()
        }
    }
}

/// The install and the plan over the real system, as `--install-headless`
/// and `--plan` run them.
pub struct RealInstaller;

impl Installer for RealInstaller {
    fn install(
        &self,
        entry: &Entry,
        list: &'static [Allowed],
        out: Out,
        inputs: Receiver<Input>,
    ) -> u8 {
        use crate::{elevation, headless, planner, runners, sources, state_dir};
        let system = sources::System::real();
        #[cfg(feature = "net")]
        let network = sources::updates::SystemNetwork;
        let seams = headless::run::Seams {
            list,
            store_version: env!("CARGO_PKG_VERSION"),
            runtime: crate::private_dir::RuntimeDir::from_env().ok(),
            backend: Box::new(move || crate::headless_backend(&system)),
            #[cfg(feature = "net")]
            network: &network,
            runner: Box::new(|backend| {
                // The window's own decision: a test stand-in only in a debug
                // build, never a fallback to the real prompt.
                match runners::Runners::with_helper(
                    elevation::Elevation::from_env(),
                    elevation::helper_installed,
                ) {
                    runners::Runners::Real(elevation) => Ok(Arc::new(
                        planner::pacman_runner::PacmanRunner::new(Arc::clone(backend), elevation),
                    )
                        as Arc<dyn planner::StepRunner>),
                    runners::Runners::NoHelper => Err(headless::line::Code::NotInstalled),
                    _ => Err(headless::line::Code::Internal),
                }
            }),
            journal: planner::journal::Journal::new(state_dir::StateDir::real()),
            out,
            plan_cap: headless::PLAN_CAP,
        };
        headless::run::install(&entry.package, seams, inputs)
    }

    fn plan(&self, entry: &Entry, list: &'static [Allowed]) -> String {
        use crate::{headless, sources};
        let system = sources::System::real();
        headless::run::plan(
            &entry.package,
            headless::run::PlanSeams {
                list,
                backend: Box::new(move || crate::headless_backend(&system)),
                plan_cap: headless::PLAN_CAP,
            },
        )
        .0
    }
}

#[cfg(test)]
mod tests;
