//! The engine, driven by sim backends and scripted runners: no pacman, no
//! pkexec, no network. A test plays the app: it queues clicks, reads each
//! action's events off its stream and hands them to the engine in order,
//! and it writes what the runner does into the action's script.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use futures_lite::StreamExt;

use super::*;
use crate::backend::sim::fixtures::{entry, name, pacman_like, two_step_plan};
use crate::backend::sim::{SimBackend, SimCapabilities};
use crate::backend::traits::{Installer, Remover, UpdateScope, Updater};
use crate::helper::protocol::RemoveMode;
use std::sync::Mutex;

use crate::backend::transaction::{Privilege, Step, StepCommand};
use crate::backend::types::{CancelToken, InstalledPackage};
use crate::ident::{SourceId, TransactionId};
use crate::planner::action::{Changed, Failure};
use crate::planner::journal::{EndState, Milestone};
use crate::planner::test_runner::{scripted, Script};
use crate::planner::{Progress, SimRunner, StepEnd, StepRunner, StoreError};
use crate::state_dir::StateDir;
use crate::test_support::Scratch;

use ActionState as S;

fn root_backend() -> Arc<SimBackend> {
    Arc::new(pacman_like(SimCapabilities::ALL))
}

/// A source whose steps run as the user: its own lane, and no password.
fn user_backend() -> Arc<SimBackend> {
    Arc::new(
        SimBackend::new(SourceId::Flatpak, SimCapabilities::ALL).with_catalog(vec![entry(
            SourceId::Flatpak,
            "vlc",
            "3.0.21",
        )]),
    )
}

fn install_vlc() -> Intent {
    Intent::Install(vec![name("vlc")])
}

fn update_all() -> Intent {
    Intent::Update(UpdateScope::All)
}

fn plan(backend: &SimBackend, intent: &Intent) -> Transaction {
    let cancel = CancelToken::new();
    match intent {
        Intent::Install(targets) => backend.plan_install(targets, &cancel),
        Intent::Remove(targets, mode) => backend.plan_remove(targets, *mode, &cancel),
        Intent::Update(scope) => backend.plan_update(scope, &cancel),
    }
    .unwrap()
}

/// The second step of [`two_step_plan`] was applied.
fn gimp_upgraded(backend: &SimBackend) -> bool {
    backend
        .installed()
        .unwrap()
        .iter()
        .any(|package| package.name == name("gimp") && package.version == "3.0.4-2")
}

fn has(backend: &SimBackend, package: &str) -> bool {
    backend
        .installed()
        .unwrap()
        .iter()
        .any(|installed: &InstalledPackage| installed.name == name(package))
}

/// The app's side of the engine.
struct Bench {
    engine: Engine,
    streams: HashMap<ActionId, Events>,
    /// The actions that started, in order.
    started: Vec<ActionId>,
    /// How many times the engine asked to show the dialog.
    asked_to_close: usize,
    /// How many times the engine asked to close the window.
    closed: usize,
    /// How many times the engine withdrew the question.
    dropped: usize,
}

impl Bench {
    /// An engine whose journal keeps nothing, as in a debug build.
    fn new() -> Self {
        Self::with_journal(Journal::new(StateDir::Refuse))
    }

    fn with_journal(journal: Journal) -> Self {
        Self {
            engine: Engine::new(journal),
            streams: HashMap::new(),
            started: Vec::new(),
            asked_to_close: 0,
            closed: 0,
            dropped: 0,
        }
    }

    /// A click: plans `intent` on `backend` now, as the review screen did,
    /// and queues it with a runner of its own.
    fn click(&mut self, backend: &Arc<SimBackend>, intent: Intent) -> (ActionId, Script) {
        let reviewed = plan(backend, &intent);
        self.click_with(backend, intent, reviewed)
    }

    fn click_with(
        &mut self,
        backend: &Arc<SimBackend>,
        intent: Intent,
        reviewed: Transaction,
    ) -> (ActionId, Script) {
        let (runner, script) = scripted(Arc::clone(backend));
        let (id, effects) = self
            .engine
            .enqueue(intent, reviewed, backend.clone(), runner)
            .unwrap();
        self.run(effects);
        (id, script)
    }

    fn run(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Start(started) => {
                    self.started.push(started.id.clone());
                    self.streams.insert(started.id, started.events);
                }
                Effect::AskToClose => self.asked_to_close += 1,
                Effect::DropQuestion => self.dropped += 1,
                Effect::CloseWindow => self.closed += 1,
            }
        }
        self.check();
    }

    /// What must hold after every step: at most one action at work in a
    /// lane, and no input the table refused.
    fn check(&self) {
        let view = self.engine.view();
        let mut working: HashMap<Lane, usize> = HashMap::new();
        for action in view.actions() {
            let state = action.state();
            if !state.is_final() && *state != S::Queued {
                *working.entry(action.lane()).or_default() += 1;
            }
        }
        assert!(
            working.values().all(|count| *count <= 1),
            "two actions at work in a lane: {working:?}"
        );
        assert_eq!(view.refused(), 0);
    }

    fn state(&self, id: &ActionId) -> ActionState {
        self.engine.view().action(id).unwrap().state().clone()
    }

    /// The next event of the action, read and not yet handed to the engine.
    fn next_event(&mut self, id: &ActionId) -> Event<Ended> {
        let stream = self.streams.get_mut(id).expect("the action started");
        futures_lite::future::block_on(stream.next()).expect("an event")
    }

    fn feed(&mut self, id: &ActionId, event: Event<Ended>) {
        let effects = self.engine.on_event(id, event);
        self.run(effects);
    }

    fn pump(&mut self, id: &ActionId) {
        let event = self.next_event(id);
        self.feed(id, event);
    }

    fn pump_until(&mut self, id: &ActionId, wanted: ActionState) {
        while self.state(id) != wanted {
            self.pump(id);
        }
    }

    fn pump_to_end(&mut self, id: &ActionId) {
        while !self.state(id).is_final() {
            self.pump(id);
        }
    }

    /// Up to the password prompt.
    fn reach_password(&mut self, id: &ActionId, script: &Script) {
        script.ask_password();
        self.pump_until(id, S::WaitingForPassword);
    }

    /// Up to a step that is running and can still be cancelled.
    fn reach_running(&mut self, id: &ActionId, script: &Script) {
        self.reach_password(id, script);
        script.give_password();
        self.pump_until(id, S::Running { critical: false });
    }

    /// Up to the point of no return.
    fn reach_critical(&mut self, id: &ActionId, script: &Script) {
        self.reach_running(id, script);
        script.cross_pnr();
        self.pump_until(id, S::Running { critical: true });
    }

    /// A root action to its end: the change is applied.
    fn finish_root(&mut self, id: &ActionId, script: &Script) {
        self.reach_critical(id, script);
        script.finish();
        self.pump_to_end(id);
    }

    /// A user action's step is running: no password came first. `Running`
    /// is reported before the thread's last look at the request to stop (the
    /// one before a step): a cancel that came in between ends the action
    /// without its script ever being run. The step's own report comes after
    /// that look, so the script is listening once it is read.
    fn reach_user_running(&mut self, id: &ActionId) {
        self.pump_until(id, S::Running { critical: false });
        loop {
            let event = self.next_event(id);
            let entered = matches!(event, Event::Progress(Progress::Step { .. }));
            self.feed(id, event);
            if entered {
                break;
            }
        }
        assert_eq!(self.state(id), S::Running { critical: false });
    }

    fn finish_user(&mut self, id: &ActionId, script: &Script) {
        self.reach_user_running(id);
        script.cross_pnr();
        script.finish();
        self.pump_to_end(id);
    }
}

fn done() -> ActionState {
    S::Done { problems: false }
}

fn cancelled_nothing() -> ActionState {
    S::Cancelled {
        changed: Changed::Nothing,
    }
}

#[test]
fn one_mutation_at_a_time_per_lane() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (first, first_script) = bench.click(&backend, install_vlc());
    let (second, second_script) = bench.click(&backend, update_all());
    let (third, third_script) = bench.click(&backend, install_vlc());
    assert_eq!(bench.state(&first), S::Planning);
    assert_eq!(bench.state(&second), S::Queued);
    assert_eq!(bench.state(&third), S::Queued);
    assert_eq!(bench.started, vec![first.clone()]);

    // While the first works the others wait, however far it gets.
    bench.reach_critical(&first, &first_script);
    assert_eq!(bench.state(&second), S::Queued);
    first_script.finish();
    bench.pump_to_end(&first);
    assert_eq!(bench.state(&first), done());

    // Its end gave the lane to the next click, and only to it.
    assert_eq!(bench.started, vec![first, second.clone()]);
    assert_eq!(bench.state(&second), S::Planning);
    assert_eq!(bench.state(&third), S::Queued);
    bench.finish_root(&second, &second_script);
    assert_eq!(bench.state(&second), done());

    assert_eq!(bench.started.len(), 3);
    assert_eq!(bench.started[2], third);
    drop(third_script);
    assert!(has(&backend, "vlc"));
}

#[test]
fn two_lanes_run_side_by_side() {
    let (pacman, flatpak) = (root_backend(), user_backend());
    let mut bench = Bench::new();
    let (root, root_script) = bench.click(&pacman, install_vlc());
    let (user, user_script) = bench.click(&flatpak, install_vlc());
    assert_ne!(
        bench.engine.view().action(&root).unwrap().lane(),
        bench.engine.view().action(&user).unwrap().lane()
    );
    assert_eq!(bench.started, vec![root.clone(), user.clone()]);

    bench.reach_running(&root, &root_script);
    bench.reach_user_running(&user);
    // Both at work at the same time.
    assert_eq!(bench.state(&root), S::Running { critical: false });
    assert_eq!(bench.state(&user), S::Running { critical: false });

    user_script.cross_pnr();
    user_script.finish();
    bench.pump_to_end(&user);
    assert_eq!(bench.state(&root), S::Running { critical: false });
    root_script.cross_pnr();
    root_script.finish();
    bench.pump_to_end(&root);
    assert_eq!((bench.state(&root), bench.state(&user)), (done(), done()));
    assert!(has(&pacman, "vlc") && has(&flatpak, "vlc"));
}

#[test]
fn cancel_while_queued_never_starts() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (first, first_script) = bench.click(&backend, update_all());
    let (second, second_script) = bench.click(&backend, install_vlc());

    assert_eq!(bench.engine.cancel(&second), CancelVerdict::Removed);
    assert_eq!(bench.state(&second), cancelled_nothing());
    bench.finish_root(&first, &first_script);

    // It never got a thread, a stream or a turn, and its runner never ran.
    assert_eq!(bench.started, vec![first]);
    assert!(!bench.streams.contains_key(&second));
    assert!(!second_script.cancel_requested());
    assert!(!has(&backend, "vlc"));
}

#[test]
fn cancel_before_the_point_of_no_return_ends_cancelled_and_nothing_changed() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);
    script.line("downloading");

    assert_eq!(bench.engine.cancel(&id), CancelVerdict::Requested);
    assert_eq!(bench.state(&id), S::Cancelling);
    // The runner is asleep in `poll`: only the request wakes it.
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), cancelled_nothing());
    assert!(script.cancel_requested());
    assert!(!has(&backend, "vlc"));
}

#[test]
fn cancel_after_the_point_of_no_return_is_refused_and_the_action_finishes() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_critical(&id, &script);

    assert_eq!(bench.engine.cancel(&id), CancelVerdict::TooLate);
    assert_eq!(bench.state(&id), S::Running { critical: true });
    assert!(
        bench
            .engine
            .view()
            .action(&id)
            .unwrap()
            .marks()
            .cancel_refused
    );
    // Asked again, the same.
    assert_eq!(bench.engine.cancel(&id), CancelVerdict::TooLate);

    script.finish();
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), done());
    assert!(has(&backend, "vlc"));
    // Nothing was sent to the runner.
    assert!(!script.cancel_requested());
}

/// The keyring step crosses its point of no return and releases it: the
/// cancel is honest again, and what ends is `Cancelled`, with the crossing
/// remembered ("some of it was applied").
#[test]
fn a_cancel_after_a_released_point_of_no_return_cancels_and_remembers_the_crossing() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_critical(&id, &script);
    script.release_pnr();
    bench.pump_until(&id, S::Running { critical: false });

    assert_eq!(bench.engine.cancel(&id), CancelVerdict::Requested);
    bench.pump_to_end(&id);
    assert_eq!(
        bench.state(&id),
        S::Cancelled {
            changed: Changed::Partial
        }
    );
    assert!(script.cancel_requested());
    assert!(!has(&backend, "vlc"));
}

/// Cancel asked during a critical step is kept, not dropped: when the step
/// releases its point of no return, it applies. What the critical step did
/// stays done; the next step does not run.
#[test]
fn a_cancel_refused_during_the_critical_step_applies_when_the_step_releases() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let reviewed = two_step_plan(&backend, Privilege::Root);
    let (id, script) = bench.click_with(&backend, install_vlc(), reviewed);
    bench.reach_critical(&id, &script);

    assert_eq!(bench.engine.cancel(&id), CancelVerdict::TooLate);
    // Nothing is raised while the step is critical.
    assert_eq!(bench.state(&id), S::Running { critical: true });
    assert!(!script.cancel_requested());

    // The step releases, and its last write was under way.
    script.release_pnr();
    script.finish_after_cancel();
    bench.pump_to_end(&id);
    assert_eq!(
        bench.state(&id),
        S::Cancelled {
            changed: Changed::Partial
        }
    );
    assert!(script.cancel_requested());
    assert!(has(&backend, "vlc"));
    assert!(!gimp_upgraded(&backend));
}

/// A cancel refused during the last critical step has nothing left to
/// apply to: the action finishes `Done`, whole, and nothing was raised.
#[test]
fn a_cancel_refused_during_the_last_critical_step_leaves_the_action_done() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let reviewed = two_step_plan(&backend, Privilege::Root);
    let (id, script) = bench.click_with(&backend, install_vlc(), reviewed);
    bench.reach_critical(&id, &script);
    script.finish();
    // The second step starts critical: no release came in between.
    assert_eq!(bench.engine.cancel(&id), CancelVerdict::TooLate);
    script.cross_pnr();
    script.finish();
    bench.pump_to_end(&id);

    assert_eq!(bench.state(&id), done());
    assert!(
        bench
            .engine
            .view()
            .action(&id)
            .unwrap()
            .marks()
            .cancel_refused
    );
    assert!(!script.cancel_requested());
    assert!(has(&backend, "vlc"));
    assert!(gimp_upgraded(&backend));
}

/// Cancel wins the race with the crossing, so the runner is told to stop;
/// it ignores the request while critical, and stops at its release: the
/// action ends `Cancelled`, not failed, with the crossing remembered.
#[test]
fn a_cancel_that_won_the_race_stops_the_step_at_its_release() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);

    script.cross_pnr();
    let crossing = bench.next_event(&id);
    assert_eq!(bench.engine.cancel(&id), CancelVerdict::Requested);
    bench.feed(&id, crossing);
    assert_eq!(bench.state(&id), S::Running { critical: true });

    script.release_pnr();
    bench.pump_to_end(&id);
    assert_eq!(
        bench.state(&id),
        S::Cancelled {
            changed: Changed::Partial
        }
    );
    assert!(!has(&backend, "vlc"));
}

/// A step that stops with `Cancelled` while the engine still reads it as
/// running (the table's `Running` and `Failed(Cancelled)`): a choice, not
/// a failure, with what was changed.
#[test]
fn a_step_that_ends_cancelled_while_running_is_cancelled_not_failed() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);
    bench.feed(&id, Event::Done(Err(StoreError::Cancelled)));
    assert_eq!(bench.state(&id), cancelled_nothing());
    drop(script);

    let (second, script) = bench.click(&backend, update_all());
    bench.reach_critical(&second, &script);
    bench.feed(&second, Event::Done(Err(StoreError::Cancelled)));
    assert_eq!(
        bench.state(&second),
        S::Cancelled {
            changed: Changed::Partial
        }
    );
}

#[test]
fn a_failure_does_not_block_the_queue() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (first, first_script) = bench.click(&backend, install_vlc());
    let (second, second_script) = bench.click(&backend, update_all());
    bench.reach_running(&first, &first_script);

    first_script.fail();
    bench.pump_to_end(&first);
    assert_eq!(
        bench.state(&first),
        S::Failed(Failure::Store(StoreErrorKind::Refused))
    );
    assert!(!has(&backend, "vlc"));

    // The lane went on to the next click, which runs to its end.
    assert_eq!(bench.started, vec![first, second.clone()]);
    bench.finish_root(&second, &second_script);
    assert_eq!(bench.state(&second), done());
}

/// The runner reports its crossing, and Cancel is asked before the engine
/// has read the report: the table's `Cancelling` and `Cancellable(false)`.
#[test]
fn cancel_racing_the_point_of_no_return_finishes_done() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);

    script.cross_pnr();
    let crossing = bench.next_event(&id);
    assert!(matches!(
        crossing,
        Event::Progress(Progress::Cancellable(false))
    ));
    // The engine still thinks the step can be cancelled.
    assert_eq!(bench.engine.cancel(&id), CancelVerdict::Requested);
    assert_eq!(bench.state(&id), S::Cancelling);
    bench.feed(&id, crossing);
    assert_eq!(bench.state(&id), S::Running { critical: true });
    assert!(
        bench
            .engine
            .view()
            .action(&id)
            .unwrap()
            .marks()
            .cancel_refused
    );

    // The runner, past its point, ignores the request and finishes.
    script.finish();
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), done());
    assert!(has(&backend, "vlc"));
}

/// A backend whose planning call waits for the test, to hold an action in
/// `Planning`: it says it was reached, then waits to be let go.
struct Gated {
    inner: Arc<SimBackend>,
    reached: UnixStream,
    go: UnixStream,
}

impl Backend for Gated {
    fn source(&self) -> SourceId {
        self.inner.source()
    }

    fn installed(&self) -> Result<Vec<InstalledPackage>, BackendError> {
        self.inner.installed()
    }

    fn fingerprint(&self) -> Result<crate::backend::transaction::DbFingerprint, BackendError> {
        self.inner.fingerprint()
    }

    fn installer(&self) -> Option<&dyn Installer> {
        Some(self)
    }
}

impl Installer for Gated {
    fn plan_install(
        &self,
        targets: &[crate::ident::PackageName],
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        (&self.reached).write_all(&[1]).unwrap();
        let mut byte = [0u8];
        (&self.go)
            .read_exact(&mut byte)
            .expect("the test lets it go");
        self.inner.plan_install(targets, cancel)
    }
}

#[test]
fn cancel_while_planning_stops_the_plan() {
    let inner = root_backend();
    let (reached, reached_here) = UnixStream::pair().unwrap();
    let (go_here, go) = UnixStream::pair().unwrap();
    go.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let gated = Arc::new(Gated {
        inner: Arc::clone(&inner),
        reached,
        go,
    });
    // A plan made, then the databases change: it is planned again.
    let reviewed = plan(&inner, &install_vlc());
    inner.touch();
    let mut bench = Bench::new();
    let (runner, script) = scripted(Arc::clone(&inner));
    let (id, effects) = bench
        .engine
        .enqueue(install_vlc(), reviewed, gated, runner)
        .unwrap();
    bench.run(effects);

    // The thread is in the planning call, and the engine says so.
    let mut byte = [0u8];
    (&reached_here).read_exact(&mut byte).unwrap();
    assert_eq!(bench.state(&id), S::Planning);
    assert_eq!(bench.engine.cancel(&id), CancelVerdict::Requested);
    assert_eq!(bench.state(&id), S::Cancelling);
    // The planning call sees the request and stops; no step ever runs.
    (&go_here).write_all(&[1]).unwrap();
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), cancelled_nothing());
    assert!(!has(&inner, "vlc"));
    assert!(!script.cancel_requested());
}

#[test]
fn cancel_while_waiting_for_password_cancels() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_password(&id, &script);

    assert_eq!(bench.engine.cancel(&id), CancelVerdict::Requested);
    assert_eq!(bench.state(&id), S::Cancelling);
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), cancelled_nothing());
    assert!(!has(&backend, "vlc"));
}

#[test]
fn a_dismissed_password_is_cancelled_not_failed() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    let (next, _next_script) = bench.click(&backend, update_all());
    bench.reach_password(&id, &script);

    script.dismiss();
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), cancelled_nothing());
    // The lane goes on all the same.
    assert_eq!(bench.started, vec![id, next]);
}

#[test]
fn a_lost_job_frees_the_lane() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    let (next, _next_script) = bench.click(&backend, update_all());
    bench.reach_running(&id, &script);

    // The runner's thread panics: no `Done` is ever sent.
    script.panic();
    bench.pump_to_end(&id);
    assert_eq!(
        bench.state(&id),
        S::Failed(Failure::Lost {
            changed: Changed::Nothing
        })
    );
    assert_eq!(bench.started, vec![id, next.clone()]);
    assert_eq!(bench.state(&next), S::Planning);
}

#[test]
fn a_lost_job_after_the_point_of_no_return_is_unknown() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_critical(&id, &script);

    script.panic();
    bench.pump_to_end(&id);
    assert_eq!(
        bench.state(&id),
        S::Failed(Failure::Lost {
            changed: Changed::Unknown
        })
    );
}

#[test]
fn a_stale_queued_plan_is_planned_again_and_runs_when_equal() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (first, first_script) = bench.click(&backend, install_vlc());
    // Reviewed on the state before the first one's change.
    let (second, second_script) = bench.click(&backend, update_all());
    let reviewed = bench
        .engine
        .view()
        .action(&second)
        .unwrap()
        .reviewed()
        .unwrap()
        .clone();

    bench.finish_root(&first, &first_script);
    assert_ne!(
        reviewed.fingerprint(),
        backend.fingerprint().unwrap(),
        "the queued plan is stale"
    );
    // Planned again it is the same plan: it runs without a new click.
    bench.finish_root(&second, &second_script);
    assert_eq!(bench.state(&second), done());
    assert!(backend
        .installed()
        .unwrap()
        .iter()
        .any(|package| package.name == name("gimp") && package.version == "3.0.4-2"));
}

#[test]
fn a_queued_plan_that_changed_ends_plan_changed_and_frees_the_lane() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (first, first_script) = bench.click(&backend, install_vlc());
    // Both add vlc: after the first, the second has nothing left to add.
    let (second, second_script) = bench.click(&backend, install_vlc());
    let (third, third_script) = bench.click(&backend, update_all());

    bench.finish_root(&first, &first_script);
    bench.pump_to_end(&second);
    match bench.state(&second) {
        S::Failed(Failure::PlanChanged(fresh)) => {
            // The plan to review again: nothing is left to install.
            assert!(fresh.changes().is_empty());
        }
        other => panic!("{other:?}"),
    }
    assert!(!second_script.cancel_requested());
    // It never ran, and the lane went on to the third click.
    assert_eq!(bench.started, vec![first, second, third.clone()]);
    bench.finish_root(&third, &third_script);
    assert_eq!(bench.state(&third), done());
}

#[test]
fn a_second_root_step_asks_for_the_password_again() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let reviewed = two_step_plan(&backend, Privilege::Root);
    let (id, script) = bench.click_with(&backend, install_vlc(), reviewed);
    for _ in 0..2 {
        script.ask_password();
        script.give_password();
        script.cross_pnr();
        script.finish();
    }

    let mut seen = vec![bench.state(&id)];
    while !bench.state(&id).is_final() {
        bench.pump(&id);
        let state = bench.state(&id);
        if seen.last() != Some(&state) {
            seen.push(state);
        }
    }
    let running = |critical| S::Running { critical };
    assert_eq!(
        seen,
        vec![
            S::Planning,
            running(false),
            S::WaitingForPassword,
            running(false),
            running(true),
            // The second step, after the first one's crossing.
            S::WaitingForPassword,
            running(false),
            running(true),
            done(),
        ]
    );
    assert!(has(&backend, "vlc"));
}

#[test]
fn a_plan_change_that_arrives_after_a_cancel_is_a_cancel() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);
    assert_eq!(bench.engine.cancel(&id), CancelVerdict::Requested);

    let fresh = plan(&backend, &update_all());
    bench.feed(
        &id,
        Event::Done(Err(StoreError::PlanChanged(Box::new(fresh)))),
    );
    assert_eq!(bench.state(&id), cancelled_nothing());
}

/// A Flatpak install's runner finds the app changed while the action is
/// already running: before its download (the point of no return not crossed)
/// or after it (crossed, but nothing deployed). Both are the plan to review
/// again: the table takes them from `Running`, and nothing is refused.
#[test]
fn a_flatpak_install_found_changed_while_running_is_a_plan_to_review() {
    let backend = user_backend();
    for crossed in [false, true] {
        let mut bench = Bench::new();
        let (id, script) = bench.click(&backend, install_vlc());
        bench.reach_user_running(&id);
        if crossed {
            script.cross_pnr();
            bench.pump_until(&id, S::Running { critical: true });
        }
        let fresh = plan(&backend, &install_vlc());
        bench.feed(
            &id,
            Event::Done(Err(StoreError::PlanChanged(Box::new(fresh.clone())))),
        );
        assert_eq!(
            bench.state(&id),
            S::Failed(Failure::PlanChanged(fresh)),
            "crossed: {crossed}"
        );
        assert_eq!(bench.engine.view().refused(), 0);
    }
}

/// A Flatpak plan of two installs: the first one deployed, so the second
/// one's runner that returns the changed plan leaves a system that moved. No
/// new plan to review over it, and no panic: a plain failure.
#[test]
fn a_changed_plan_after_an_earlier_step_ended_is_a_failure_not_a_review() {
    let backend = user_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_user_running(&id);
    script.cross_pnr();
    bench.pump_until(&id, S::Running { critical: true });
    // The second step starts: the first one ended.
    bench.feed(&id, Event::Progress(Progress::Step { done: 1, total: 2 }));
    let fresh = plan(&backend, &install_vlc());
    bench.feed(
        &id,
        Event::Done(Err(StoreError::PlanChanged(Box::new(fresh)))),
    );
    assert_eq!(
        bench.state(&id),
        S::Failed(Failure::Store(StoreErrorKind::PlanChanged))
    );
    assert_eq!(bench.engine.view().refused(), 0);
}

/// The root helper that announces another plan than the confirmed one has
/// applied nothing while the action runs before its crossing: the plan to
/// review (this input used to be refused from `Running`). After the
/// crossing something may have been applied: a failure, not a review.
#[test]
fn a_helpers_other_plan_is_a_review_before_the_crossing_and_a_failure_after_it() {
    let backend = root_backend();
    let fresh = plan(&backend, &update_all());

    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);
    bench.feed(
        &id,
        Event::Done(Err(StoreError::PlanChanged(Box::new(fresh.clone())))),
    );
    assert_eq!(
        bench.state(&id),
        S::Failed(Failure::PlanChanged(fresh.clone()))
    );

    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_critical(&id, &script);
    bench.feed(
        &id,
        Event::Done(Err(StoreError::PlanChanged(Box::new(fresh)))),
    );
    assert_eq!(
        bench.state(&id),
        S::Failed(Failure::Store(StoreErrorKind::PlanChanged))
    );
    assert_eq!(bench.engine.view().refused(), 0);
}

/// A reviewed plan's run can ask about a keyring offer, an install's as an
/// update's: `answer_keyring` gives the one question asked its confirm,
/// once, and refuses any other (another question, a second answer, the
/// AUR's path). The plan the helper makes after the keys is the plan to
/// review, never a failure. Fails if a plan's action has no answers, or if
/// the keyring's install counts as the plan applied.
#[test]
fn a_plans_keyring_question_is_answered_once_and_the_plan_after_it_is_reviewed() {
    use crate::planner::aur_runner::answers::Reply;
    use crate::planner::aur_runner::{AskId, AurAnswer};

    let backend = root_backend();
    let fresh = plan(&backend, &update_all());
    for intent in [update_all(), install_vlc()] {
        let mut bench = Bench::new();
        let (id, script) = bench.click(&backend, intent.clone());
        bench.reach_running(&id, &script);
        let ask = AskId(7);
        // No question open yet.
        assert!(bench.engine.answer_keyring(&id, ask).is_err());
        script.offer_keyring(ask);
        loop {
            let event = bench.next_event(&id);
            let offered = matches!(event, Event::Progress(Progress::KeyringOffer { .. }));
            bench.feed(&id, event);
            if offered {
                break;
            }
        }
        assert!(bench.engine.answer_keyring(&id, AskId(8)).is_err());
        assert!(bench
            .engine
            .answer_aur(&id, AurAnswer::Confirm(ask))
            .is_err());
        bench.engine.answer_keyring(&id, ask).unwrap();
        assert!(bench.engine.answer_keyring(&id, ask).is_err(), "{intent:?}");
        script.cross_keyring();
        bench.pump_until(&id, S::Running { critical: true });
        script.release_pnr();
        bench.pump_until(&id, S::Running { critical: false });
        assert!(bench.engine.view().action(&id).unwrap().marks().unapplied());
        bench.feed(
            &id,
            Event::Done(Err(StoreError::PlanChanged(Box::new(fresh.clone())))),
        );
        assert_eq!(
            bench.state(&id),
            S::Failed(Failure::PlanChanged(fresh.clone())),
            "{intent:?}"
        );
        assert_eq!(script.keyring_replies(), [Reply::Confirm]);
    }
}

#[test]
fn a_finished_action_with_problems_is_done_with_problems() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);

    bench.feed(
        &id,
        Event::Done(Ok(Ended {
            problems: true,
            ..Ended::default()
        })),
    );
    assert_eq!(bench.state(&id), S::Done { problems: true });
}

/// An end the table does not take from where the action is (a runner that
/// finished while the password was still being asked). Straight to the
/// engine: the bench's own checks would refuse it first.
fn refused_end() -> (Bench, ActionId, Vec<Effect>) {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    let (next, _next_script) = bench.click(&backend, update_all());
    bench.reach_password(&id, &script);
    let effects = bench
        .engine
        .on_event(&id, Event::Done(Ok(Ended::default())));
    (bench, next, effects)
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "the engine was given what the table refuses")]
fn an_input_the_table_refuses_trips_a_debug_assertion() {
    refused_end();
}

/// Without the assertion (release), the refusal is counted, and the action
/// whose worker is gone is lost, so it does not hold its lane.
#[cfg(not(debug_assertions))]
#[test]
fn an_end_the_table_refuses_is_counted_and_frees_the_lane() {
    let (bench, next, effects) = refused_end();
    assert_eq!(bench.engine.view().refused(), 1);
    let ended = bench.engine.view().actions().next().unwrap();
    assert_eq!(
        *ended.state(),
        S::Failed(Failure::Lost {
            changed: Changed::Nothing
        })
    );
    assert!(matches!(effects.as_slice(), [Effect::Start(started)] if started.id == next));
}

#[test]
fn only_the_last_50_finished_actions_are_kept() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (_working, _script) = bench.click(&backend, install_vlc());
    let queued: Vec<ActionId> = (0..FINISHED_KEPT + 10)
        .map(|_| bench.click(&backend, update_all()).0)
        .collect();
    for id in &queued {
        assert_eq!(bench.engine.cancel(id), CancelVerdict::Removed);
    }
    let view = bench.engine.view();
    let finished: Vec<&ActionId> = view
        .actions()
        .filter(|action| action.state().is_final())
        .map(|action| action.id())
        .collect();
    assert_eq!(finished.len(), FINISHED_KEPT);
    // The oldest went, the newest stayed, and the one at work is still there.
    assert!(view.action(&queued[0]).is_none());
    assert!(view.action(queued.last().unwrap()).is_some());
    assert_eq!(view.actions().count(), FINISHED_KEPT + 1);
}

#[test]
fn an_unknown_or_finished_action_is_too_late_to_cancel() {
    let backend = user_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.finish_user(&id, &script);
    assert_eq!(bench.engine.cancel(&id), CancelVerdict::TooLate);
    let other: ActionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
    assert_eq!(bench.engine.cancel(&other), CancelVerdict::TooLate);
    assert!(bench
        .engine
        .on_event(&other, Event::Done(Ok(Ended::default())))
        .is_empty());
}

#[test]
fn close_with_nothing_running_closes_now() {
    let mut bench = Bench::new();
    assert_eq!(bench.engine.close_requested(), CloseVerdict::CloseNow);
    // Finished actions hold nothing either.
    let backend = user_backend();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.finish_user(&id, &script);
    assert_eq!(bench.engine.close_requested(), CloseVerdict::CloseNow);
}

#[test]
fn close_during_the_critical_step_opens_the_dialog_and_cancels_nothing() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    let (queued, queued_script) = bench.click(&backend, update_all());
    bench.reach_critical(&id, &script);

    assert_eq!(bench.engine.close_requested(), CloseVerdict::Dialog);
    // Nothing was cancelled, and nothing was marked as a refused cancel.
    assert_eq!(bench.state(&id), S::Running { critical: true });
    assert!(
        !bench
            .engine
            .view()
            .action(&id)
            .unwrap()
            .marks()
            .cancel_refused
    );
    assert_eq!(bench.state(&queued), S::Queued);
    // Asked again, the same.
    assert_eq!(bench.engine.close_requested(), CloseVerdict::Dialog);

    // "Keep open": the step ends by itself and the queue goes on.
    script.finish();
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), done());
    assert!(!script.cancel_requested());
    assert_eq!(bench.state(&queued), S::Planning);
    assert_eq!(bench.closed, 0);
    // Nobody answered, and the step it was about has ended.
    assert_eq!(bench.dropped, 1);
    drop(queued_script);
}

/// A question stays while the step it is about runs, goes once when it
/// ends, and a second step past its point of no return can ask again.
#[test]
fn the_question_is_withdrawn_once_when_its_step_ends_and_can_come_again() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (first, first_script) = bench.click(&backend, install_vlc());
    let (second, second_script) = bench.click(&backend, update_all());
    bench.reach_critical(&first, &first_script);

    assert_eq!(bench.engine.close_requested(), CloseVerdict::Dialog);
    assert_eq!(bench.dropped, 0);
    // Reports of the step that still runs leave the question alone.
    first_script.line("still going");
    bench.pump(&first);
    assert_eq!(bench.state(&first), S::Running { critical: true });
    assert_eq!(bench.dropped, 0);
    first_script.finish();
    bench.pump_to_end(&first);
    assert_eq!((bench.dropped, bench.closed), (1, 0));

    // The queue went on; its step crosses, and the next request asks.
    bench.reach_critical(&second, &second_script);
    assert_eq!(bench.engine.close_requested(), CloseVerdict::Dialog);
    assert_eq!(bench.dropped, 1);
    second_script.finish();
    bench.pump_to_end(&second);
    assert_eq!((bench.dropped, bench.closed), (2, 0));
    // Nothing is pending any more: the request closes at once.
    assert_eq!(bench.engine.close_requested(), CloseVerdict::CloseNow);
}

/// The question the engine asked by itself while the actions stopped is
/// withdrawn the same way when the step ends.
#[test]
fn the_question_the_engine_asked_is_withdrawn_too() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);
    script.cross_pnr();
    let crossing = bench.next_event(&id);
    assert_eq!(bench.engine.close_requested(), CloseVerdict::Stopping);
    bench.feed(&id, crossing);
    assert_eq!((bench.asked_to_close, bench.dropped), (1, 0));
    script.finish();
    bench.pump_to_end(&id);
    assert_eq!((bench.dropped, bench.closed), (1, 0));
}

/// A question pending does not stop the queue from taking more actions.
#[test]
fn a_pending_question_still_takes_new_actions() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_critical(&id, &script);
    assert_eq!(bench.engine.close_requested(), CloseVerdict::Dialog);
    let (queued, _queued_script) = bench.click(&backend, update_all());
    assert_eq!(bench.state(&queued), S::Queued);
}

#[test]
fn close_while_waiting_for_password_cancels_then_closes() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_password(&id, &script);

    assert_eq!(bench.engine.close_requested(), CloseVerdict::Stopping);
    assert_eq!(bench.state(&id), S::Cancelling);
    assert_eq!(bench.closed, 0, "the window stays until it has stopped");
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), cancelled_nothing());
    assert_eq!((bench.closed, bench.asked_to_close), (1, 0));
}

#[test]
fn close_while_running_before_the_point_of_no_return_cancels_then_closes() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);

    assert_eq!(bench.engine.close_requested(), CloseVerdict::Stopping);
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), cancelled_nothing());
    assert!(!has(&backend, "vlc"));
    assert_eq!((bench.closed, bench.asked_to_close), (1, 0));
}

#[test]
fn close_empties_the_queue() {
    let (pacman, flatpak) = (root_backend(), user_backend());
    let mut bench = Bench::new();
    let (working, working_script) = bench.click(&pacman, install_vlc());
    let (queued_one, _one) = bench.click(&pacman, update_all());
    let (queued_two, _two) = bench.click(&pacman, install_vlc());
    let (user, user_script) = bench.click(&flatpak, install_vlc());
    bench.reach_running(&working, &working_script);
    bench.reach_user_running(&user);

    assert_eq!(bench.engine.close_requested(), CloseVerdict::Stopping);
    // The queue is empty at once, and nothing of it ever started.
    assert_eq!(bench.state(&queued_one), cancelled_nothing());
    assert_eq!(bench.state(&queued_two), cancelled_nothing());
    assert_eq!(bench.state(&working), S::Cancelling);
    assert_eq!(bench.state(&user), S::Cancelling);

    // The window closes once, when the last one has ended.
    bench.pump_to_end(&working);
    assert_eq!(bench.closed, 0);
    bench.pump_to_end(&user);
    assert_eq!(bench.closed, 1);
    assert_eq!(bench.started, vec![working, user]);
    drop(user_script);
}

#[test]
fn a_second_close_request_closes_at_once_when_nothing_critical_was_crossed() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_password(&id, &script);

    assert_eq!(bench.engine.close_requested(), CloseVerdict::Stopping);
    assert_eq!(bench.engine.close_requested(), CloseVerdict::CloseNow);
}

#[test]
fn close_racing_the_point_of_no_return_opens_the_dialog() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);

    // The runner crosses before the engine has read it, and the person
    // closes in that gap.
    script.cross_pnr();
    let crossing = bench.next_event(&id);
    assert_eq!(bench.engine.close_requested(), CloseVerdict::Stopping);
    bench.feed(&id, crossing);

    // The dialog opens by itself, and the window does not close.
    assert_eq!(bench.state(&id), S::Running { critical: true });
    assert_eq!((bench.asked_to_close, bench.closed), (1, 0));
    // Asked to close again: the dialog, not a close.
    assert_eq!(bench.engine.close_requested(), CloseVerdict::Dialog);
    // And the pending close is gone: the step ending closes nothing.
    script.finish();
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), done());
    assert_eq!(bench.closed, 0);
    assert!(has(&backend, "vlc"));
}

#[test]
fn nothing_is_queued_while_the_store_closes() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_password(&id, &script);
    assert_eq!(bench.engine.close_requested(), CloseVerdict::Stopping);

    let (runner, _script) = scripted(Arc::clone(&backend));
    let refused = bench.engine.enqueue(
        update_all(),
        plan(&backend, &update_all()),
        backend.clone(),
        runner,
    );
    assert!(matches!(refused, Err(StoreError::Refused(_))));
}

/// « Fermer » with only a step past its point of no return: the window
/// closes at once, nothing reaches the step, and it goes on and ends by
/// itself.
#[test]
fn close_now_with_only_a_critical_step_closes_at_once_and_sends_nothing() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (critical, critical_script) = bench.click(&backend, install_vlc());
    bench.reach_critical(&critical, &critical_script);

    assert_eq!(bench.engine.close_requested(), CloseVerdict::Dialog);
    assert_eq!(bench.engine.close_now(), CloseVerdict::CloseNow);
    assert_eq!(bench.state(&critical), S::Running { critical: true });
    assert!(!critical_script.cancel_requested());
    assert!(
        !bench
            .engine
            .view()
            .action(&critical)
            .unwrap()
            .marks()
            .cancel_refused
    );
    // The step ends by itself, and the engine asks nothing more.
    critical_script.finish();
    bench.pump_to_end(&critical);
    assert_eq!(bench.state(&critical), done());
    assert_eq!((bench.closed, bench.dropped), (0, 0));
}

/// « Fermer » in the mixed case: what can stop is stopped (the same cancel
/// as a plain request) and the queue is dropped; the step past its point of
/// no return is never touched, and the window closes when the stoppable ones
/// have ended, not when the critical one does.
#[test]
fn close_now_stops_only_what_can_stop_and_closes_when_it_has_ended() {
    let (pacman, flatpak) = (root_backend(), user_backend());
    let mut bench = Bench::new();
    let (critical, critical_script) = bench.click(&pacman, install_vlc());
    let (queued, _queued_script) = bench.click(&pacman, update_all());
    let (user, user_script) = bench.click(&flatpak, install_vlc());
    bench.reach_critical(&critical, &critical_script);
    bench.reach_user_running(&user);

    assert_eq!(bench.engine.close_requested(), CloseVerdict::Dialog);
    assert_eq!(bench.engine.close_now(), CloseVerdict::Stopping);
    assert_eq!(bench.closed, 0, "the stopping one is waited for");
    assert_eq!(bench.state(&user), S::Cancelling);
    assert!(bench.state(&queued).is_final(), "the queue is dropped");
    // The critical step is left alone.
    assert_eq!(bench.state(&critical), S::Running { critical: true });
    assert!(!critical_script.cancel_requested());
    assert!(
        !bench
            .engine
            .view()
            .action(&critical)
            .unwrap()
            .marks()
            .cancel_refused
    );

    bench.pump_to_end(&user);
    assert!(user_script.cancel_requested(), "the other one was stopped");
    assert_eq!(bench.closed, 1, "closed once the stoppable one ended");
    assert_eq!(bench.state(&critical), S::Running { critical: true });
    assert!(!critical_script.cancel_requested());

    // The step still ends by itself.
    critical_script.finish();
    bench.pump_to_end(&critical);
    assert_eq!(bench.state(&critical), done());
    assert_eq!(bench.closed, 1);
}

/// While the stoppable ones stop after « Fermer », another request closes
/// at once (the step past its point of no return is not asked about again),
/// and nothing new is taken.
#[test]
fn a_second_request_after_close_now_closes_at_once() {
    let (pacman, flatpak) = (root_backend(), user_backend());
    let mut bench = Bench::new();
    let (critical, critical_script) = bench.click(&pacman, install_vlc());
    let (user, _user_script) = bench.click(&flatpak, install_vlc());
    bench.reach_critical(&critical, &critical_script);
    bench.reach_user_running(&user);
    assert_eq!(bench.engine.close_requested(), CloseVerdict::Dialog);
    assert_eq!(bench.engine.close_now(), CloseVerdict::Stopping);

    let refused = bench.engine.enqueue(
        update_all(),
        plan(&pacman, &update_all()),
        pacman.clone(),
        scripted(Arc::clone(&pacman)).0,
    );
    assert!(matches!(refused, Err(StoreError::Refused(_))));
    assert_eq!(bench.engine.close_requested(), CloseVerdict::CloseNow);
    assert!(!critical_script.cancel_requested());
}

/// What the question says follows the step: nothing while none is past its
/// point of no return, then the keyring's install, then the commit.
#[test]
fn the_question_follows_the_step_past_its_point_of_no_return() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    assert_eq!(bench.engine.close_question(), None);
    bench.reach_running(&id, &script);
    assert_eq!(bench.engine.close_question(), None);

    script.cross_keyring();
    bench.pump_until(&id, S::Running { critical: true });
    assert_eq!(bench.engine.close_question(), Some(CloseQuestion::Keyring));
    // Released: nothing is past a point of no return, and the cancel is
    // honest again.
    script.release_pnr();
    bench.pump_until(&id, S::Running { critical: false });
    assert_eq!(bench.engine.close_question(), None);
    // The commit is another crossing, and says so.
    script.cross_pnr();
    bench.pump_until(&id, S::Running { critical: true });
    assert_eq!(
        bench.engine.close_question(),
        Some(CloseQuestion::Commit(Some(Work::Install)))
    );
    script.finish();
    bench.pump_to_end(&id);
    assert_eq!(bench.engine.close_question(), None);
}

/// The commit is named by what it is for.
#[test]
fn the_commit_question_names_the_work() {
    let backend = root_backend();
    for (intent, work) in [
        (install_vlc(), Work::Install),
        (update_all(), Work::Update),
        (
            Intent::Remove(vec![name("vlc")], RemoveMode::WithOrphans),
            Work::Remove,
        ),
    ] {
        let mut bench = Bench::new();
        let reviewed = if let Intent::Remove(..) = intent {
            // Something to remove first.
            let (id, script) = bench.click(&backend, install_vlc());
            bench.finish_root(&id, &script);
            plan(&backend, &intent)
        } else {
            plan(&backend, &intent)
        };
        let (id, script) = bench.click_with(&backend, intent, reviewed);
        bench.reach_critical(&id, &script);
        assert_eq!(
            bench.engine.close_question(),
            Some(CloseQuestion::Commit(Some(work)))
        );
    }
}

/// Several steps past their point of no return: the commit's words win over
/// the keyring's, and kinds of work that differ get no noun.
#[test]
fn the_question_with_several_steps_says_the_commit_and_names_a_common_work() {
    let (pacman, flatpak) = (root_backend(), user_backend());
    let mut bench = Bench::new();
    let (keyring, keyring_script) = bench.click(&pacman, install_vlc());
    let (user, user_script) = bench.click(&flatpak, install_vlc());
    bench.reach_running(&keyring, &keyring_script);
    keyring_script.cross_keyring();
    bench.pump_until(&keyring, S::Running { critical: true });
    assert_eq!(bench.engine.close_question(), Some(CloseQuestion::Keyring));

    // A commit elsewhere: its words, for the install it is.
    bench.reach_user_running(&user);
    user_script.cross_pnr();
    bench.pump_until(&user, S::Running { critical: true });
    assert_eq!(
        bench.engine.close_question(),
        Some(CloseQuestion::Commit(Some(Work::Install)))
    );
    drop((keyring_script, user_script));
}

/// Commits of different kinds of work get no noun: the question says what
/// holds for all of them.
#[test]
fn the_question_with_commits_of_different_work_names_none() {
    let (pacman, flatpak) = (root_backend(), user_backend());
    let mut bench = Bench::new();
    let (first, first_script) = bench.click(&pacman, install_vlc());
    bench.finish_root(&first, &first_script);
    let remove = Intent::Remove(vec![name("vlc")], RemoveMode::WithOrphans);
    let (removal, removal_script) = bench.click(&pacman, remove);
    let (install, install_script) = bench.click(&flatpak, install_vlc());
    bench.reach_critical(&removal, &removal_script);
    assert_eq!(
        bench.engine.close_question(),
        Some(CloseQuestion::Commit(Some(Work::Remove)))
    );
    bench.reach_user_running(&install);
    install_script.cross_pnr();
    bench.pump_until(&install, S::Running { critical: true });
    assert_eq!(
        bench.engine.close_question(),
        Some(CloseQuestion::Commit(None))
    );
}

/// The mixed case: one action stops, another goes past its point of no
/// return while it does. The question wins over the status, and « Fermer »
/// closes once the stopping one has ended.
#[test]
fn a_critical_step_while_another_action_stops_asks_and_close_now_stops_it_then_closes() {
    let (pacman, flatpak) = (root_backend(), user_backend());
    let mut bench = Bench::new();
    let (root, root_script) = bench.click(&pacman, install_vlc());
    let (user, user_script) = bench.click(&flatpak, install_vlc());
    bench.reach_running(&root, &root_script);
    bench.reach_user_running(&user);
    // The root step crosses before the engine has read it, and the person
    // closes in that gap.
    root_script.cross_pnr();
    let crossing = bench.next_event(&root);
    assert_eq!(bench.engine.close_requested(), CloseVerdict::Stopping);
    assert_eq!(bench.state(&user), S::Cancelling);
    bench.feed(&root, crossing);

    assert_eq!((bench.asked_to_close, bench.closed), (1, 0));
    assert_eq!(bench.state(&root), S::Running { critical: true });
    assert_eq!(bench.state(&user), S::Cancelling, "the other still stops");
    assert_eq!(
        bench.engine.close_question(),
        Some(CloseQuestion::Commit(Some(Work::Install)))
    );
    assert_eq!(bench.engine.close_now(), CloseVerdict::Stopping);
    bench.pump_to_end(&user);
    assert_eq!(bench.closed, 1);
    assert_eq!(bench.state(&root), S::Running { critical: true });
    assert!(!root_script.cancel_requested());
    drop(user_script);
}

/// What stops stays what it was: a request with nothing past its point of
/// no return still stops the actions and asks nothing.
#[test]
fn stoppable_actions_are_stopped_with_no_question() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);
    assert_eq!(bench.engine.close_requested(), CloseVerdict::Stopping);
    assert_eq!(bench.engine.close_question(), None);
    bench.pump_to_end(&id);
    assert_eq!((bench.closed, bench.asked_to_close), (1, 0));
    assert!(script.cancel_requested());
}

#[test]
fn close_now_with_nothing_running_closes_at_once() {
    let mut engine = Engine::new(Journal::new(StateDir::Refuse));
    assert_eq!(engine.close_now(), CloseVerdict::CloseNow);
}

/// The timers a clock-free engine must not hold.
fn timers_in(source: &str) -> Vec<&'static str> {
    ["sleep(", "recv_timeout", "Instant::now", "Duration::from"]
        .into_iter()
        .filter(|pattern| source.contains(pattern))
        .collect()
}

#[test]
fn the_engine_has_no_timer() {
    // The checker sees each one.
    for caught in [
        "std::thread::sleep(wait)",
        "rx.recv_timeout(wait)",
        "let t = std::time::Instant::now();",
        "Duration::from_secs(1)",
    ] {
        assert!(!timers_in(caught).is_empty(), "{caught}");
    }
    for (file, source) in [
        ("engine.rs", include_str!("../engine.rs")),
        ("action.rs", include_str!("../action.rs")),
        ("journal.rs", include_str!("../journal.rs")),
    ] {
        assert_eq!(timers_in(source), Vec::<&str>::new(), "{file}");
    }
}

/// A cancel refused during a critical step and applied at its release is
/// no longer pending, and nothing is critical any more: a close then stops
/// the action, with no dialog.
#[test]
fn a_close_after_an_applied_deferred_cancel_is_stopping() {
    let backend = root_backend();
    let mut bench = Bench::new();
    let reviewed = two_step_plan(&backend, Privilege::Root);
    let (id, script) = bench.click_with(&backend, install_vlc(), reviewed);
    bench.reach_critical(&id, &script);
    assert_eq!(bench.engine.cancel(&id), CancelVerdict::TooLate);
    let marks = bench.engine.view().action(&id).unwrap().marks();
    assert!(marks.cancel_refused && marks.cancel_pending);

    script.release_pnr();
    bench.pump_until(&id, S::Cancelling);
    // Applied: no longer pending, and the UI still says it came too late.
    let marks = bench.engine.view().action(&id).unwrap().marks();
    assert!(marks.cancel_refused && !marks.cancel_pending);

    assert_eq!(bench.engine.close_requested(), CloseVerdict::Stopping);
    assert_eq!(bench.asked_to_close, 0);
    bench.pump_to_end(&id);
    assert_eq!(
        bench.state(&id),
        S::Cancelled {
            changed: Changed::Partial
        }
    );
    assert!(!gimp_upgraded(&backend));
    assert_eq!((bench.closed, bench.asked_to_close), (1, 0));
}

fn sandbox_journal(scratch: &Scratch) -> Journal {
    Journal::new(StateDir::Sandbox(scratch.path().join("state")))
}

fn a_helper() -> TransactionId {
    "0123456789abcdef".parse().unwrap()
}

/// A root runner that looks at the journal on disk right after its report
/// of the point of no return, where it would write the helper's `confirm`:
/// what a crash then would leave.
struct CheckingRunner {
    backend: Arc<SimBackend>,
    journal: Journal,
    /// At each crossing: the milestone on disk, and whether the folder was
    /// flushed since the report began.
    seen: Mutex<Vec<(Option<Milestone>, bool)>>,
}

impl CheckingRunner {
    fn new(backend: &Arc<SimBackend>, journal: &Journal) -> Arc<Self> {
        Arc::new(Self {
            backend: Arc::clone(backend),
            journal: journal.clone(),
            seen: Mutex::default(),
        })
    }

    fn seen(&self) -> Vec<(Option<Milestone>, bool)> {
        self.seen.lock().unwrap().clone()
    }
}

impl StepRunner for CheckingRunner {
    fn run(&self, step: &Step, context: &JobContext) -> Result<StepEnd, StoreError> {
        let StepCommand::Sim(sim) = step.command() else {
            return Err(StoreError::Refused("not a sim step".into()));
        };
        context.progress(Progress::Accepted(a_helper()))?;
        context.check_cancel()?;
        let flushes = self.journal.folder_flushes();
        context.progress(Progress::Cancellable(false))?;
        // Here the helper would be told `confirm`.
        let on_disk = self
            .journal
            .records()
            .first()
            .map(|record| record.milestone());
        let flushed = self.journal.folder_flushes() > flushes;
        self.seen.lock().unwrap().push((on_disk, flushed));
        self.backend.apply(sim)?;
        Ok(StepEnd::default())
    }
}

#[test]
fn the_committing_milestone_is_on_disk_before_confirm() {
    let scratch = Scratch::new("engine-journal-committing");
    let journal = sandbox_journal(&scratch);
    let backend = root_backend();
    let runner = CheckingRunner::new(&backend, &journal);
    let mut bench = Bench::with_journal(journal.clone());
    let reviewed = plan(&backend, &install_vlc());
    let (id, effects) = bench
        .engine
        .enqueue(install_vlc(), reviewed, backend.clone(), runner.clone())
        .unwrap();
    bench.run(effects);
    bench.pump_to_end(&id);

    assert_eq!(bench.state(&id), done());
    assert_eq!(runner.seen(), vec![(Some(Milestone::Committing), true)]);
    let record = bench.engine.journal().read(&id).unwrap();
    assert_eq!(record.milestone(), Milestone::Ended);
    assert_eq!(record.state(), Some(EndState::Done));
    assert_eq!(record.helper(), Some(&a_helper()));
    assert_eq!(journal.failed_writes(), 0);
    assert!(has(&backend, "vlc"));
}

#[test]
fn a_failed_committing_write_never_crosses_the_point_of_no_return() {
    let scratch = Scratch::new("engine-journal-not-recorded");
    let journal = sandbox_journal(&scratch);
    journal.refuse_writes(&[Milestone::Committing]);
    let backend = root_backend();
    let mut bench = Bench::with_journal(journal.clone());

    // The scripted runner: told to cross, then to finish.
    let (id, script) = bench.click(&backend, install_vlc());
    bench.reach_running(&id, &script);
    script.cross_pnr();
    script.finish();
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), cancelled_nothing());
    let marks = bench.engine.view().action(&id).unwrap().marks();
    assert!(marks.not_recorded && !marks.ever_critical);
    assert!(!has(&backend, "vlc"));
    let record = journal.read(&id).unwrap();
    assert_eq!(record.milestone(), Milestone::Ended);
    assert_eq!(record.state(), Some(EndState::Cancelled));
    assert_eq!(record.failure(), Some(StoreErrorKind::NotRecorded));
    assert_eq!(record.changed(), Some(Changed::Nothing));

    // The checking runner never reaches its confirm, nor the sim runner
    // its apply.
    let checking = CheckingRunner::new(&backend, &journal);
    for runner in [
        checking.clone() as Arc<dyn StepRunner>,
        Arc::new(SimRunner(Arc::clone(&backend))),
    ] {
        let reviewed = plan(&backend, &install_vlc());
        let (id, effects) = bench
            .engine
            .enqueue(install_vlc(), reviewed, backend.clone(), runner)
            .unwrap();
        bench.run(effects);
        bench.pump_to_end(&id);
        assert_eq!(bench.state(&id), cancelled_nothing());
        assert!(
            bench
                .engine
                .view()
                .action(&id)
                .unwrap()
                .marks()
                .not_recorded
        );
    }
    assert!(checking.seen().is_empty());
    assert!(!has(&backend, "vlc"));
}

#[test]
fn a_refusing_state_dir_writes_nothing_and_the_action_runs() {
    let backend = root_backend();
    let mut bench = Bench::new();
    assert!(!bench.engine.journal().is_active());
    let (id, script) = bench.click(&backend, install_vlc());
    bench.finish_root(&id, &script);
    assert_eq!(bench.state(&id), done());
    assert!(has(&backend, "vlc"));
    assert_eq!(bench.engine.journal().read(&id), None);
    assert!(bench.engine.journal().records().is_empty());
    assert_eq!(bench.engine.journal().failed_writes(), 0);
}

#[test]
fn a_failed_write_never_stops_an_action() {
    let scratch = Scratch::new("engine-journal-failed-writes");
    let journal = sandbox_journal(&scratch);
    // Every write but a root step's crossing, which holds the step.
    journal.refuse_writes(&[Milestone::Started, Milestone::Accepted, Milestone::Ended]);
    let (pacman, flatpak) = (root_backend(), user_backend());
    let mut bench = Bench::with_journal(journal.clone());
    let (root, root_script) = bench.click(&pacman, install_vlc());
    root_script.accept(&a_helper());
    root_script.line("downloading");
    bench.finish_root(&root, &root_script);
    assert_eq!(bench.state(&root), done());
    assert!(has(&pacman, "vlc"));
    // Started, accepted, the output and the end; committing was written.
    assert_eq!(journal.failed_writes(), 4);
    assert_eq!(
        journal.read(&root).unwrap().milestone(),
        Milestone::Committing
    );

    // A step that runs as the user goes on even when its crossing is not
    // recorded.
    journal.refuse_writes(&[Milestone::Committing]);
    let (user, user_script) = bench.click(&flatpak, install_vlc());
    bench.finish_user(&user, &user_script);
    assert_eq!(bench.state(&user), done());
    assert!(has(&flatpak, "vlc"));
    assert_eq!(journal.failed_writes(), 8);
    assert_eq!(journal.read(&user), None);
}

// ---------------------------------------------------------------------------
// What the helper's other plan becomes (`adopted`)

/// A root source that adopts the helper's plan as `adopted`, or refuses.
struct Adopting {
    inner: SimBackend,
    adopted: Mutex<Option<Result<Transaction, BackendError>>>,
}

impl Backend for Adopting {
    fn source(&self) -> SourceId {
        self.inner.source()
    }

    fn installed(&self) -> Result<Vec<InstalledPackage>, BackendError> {
        self.inner.installed()
    }

    fn fingerprint(&self) -> Result<crate::backend::transaction::DbFingerprint, BackendError> {
        self.inner.fingerprint()
    }

    fn installer(&self) -> Option<&dyn Installer> {
        Some(self)
    }
}

impl Installer for Adopting {
    fn plan_install(
        &self,
        targets: &[crate::ident::PackageName],
        cancel: &CancelToken,
    ) -> Result<Transaction, BackendError> {
        self.inner.plan_install(targets, cancel)
    }

    fn adopt_helper_plan(
        &self,
        _: &Transaction,
        _: crate::helper::protocol::Outcome,
    ) -> Result<Transaction, BackendError> {
        self.adopted.lock().unwrap().take().expect("adopted once")
    }
}

fn helper_outcome() -> crate::helper::protocol::Outcome {
    crate::helper::protocol::Outcome {
        id: crate::test_support::keyring::id(),
        verb: "install".into(),
        targets: vec!["vlc".into()],
        plan: Vec::new(),
        replacements: Vec::new(),
        removals: Vec::new(),
        download_bytes: 0,
        commit_argv: Vec::new(),
    }
}

fn adopting(adopted: Result<Transaction, BackendError>) -> (Arc<dyn Backend>, Transaction) {
    let inner = pacman_like(SimCapabilities::ALL);
    let run = plan(&inner, &install_vlc());
    (
        Arc::new(Adopting {
            inner,
            adopted: Mutex::new(Some(adopted)),
        }),
        run,
    )
}

#[test]
fn an_installs_adopted_helper_plan_is_the_plan_to_review() {
    let theirs = plan(&root_backend(), &update_all());
    let (backend, run) = adopting(Ok(theirs.clone()));
    match adopted(&install_vlc(), &run, helper_outcome(), &backend) {
        StoreError::PlanChanged(fresh) => assert_eq!(*fresh, theirs),
        other => panic!("{other:?}"),
    }
}

#[test]
fn another_intent_never_adopts_the_helper_plan() {
    let theirs = plan(&root_backend(), &update_all());
    let (backend, run) = adopting(Ok(theirs));
    for intent in [
        update_all(),
        Intent::Remove(vec![name("vlc")], RemoveMode::WithOrphans),
    ] {
        assert!(
            matches!(
                adopted(&intent, &run, helper_outcome(), &backend),
                StoreError::StalePlan
            ),
            "{intent:?}"
        );
    }
}

#[test]
fn a_helper_plan_the_backend_refuses_to_adopt_is_a_stale_plan() {
    let (backend, run) = adopting(Err(BackendError::Refused("not this one".into())));
    assert!(matches!(
        adopted(&install_vlc(), &run, helper_outcome(), &backend),
        StoreError::StalePlan
    ));
    // A source with no installer at all is the same.
    let (bare, run) = (
        Arc::new(pacman_like(SimCapabilities::NONE)) as Arc<dyn Backend>,
        plan(&root_backend(), &install_vlc()),
    );
    assert!(matches!(
        adopted(&install_vlc(), &run, helper_outcome(), &bare),
        StoreError::StalePlan
    ));
}
