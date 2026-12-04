//! The window's side of the engine, driven by sim backends and scripted
//! runners: no pacman, no pkexec. A test plays the app: it reads each
//! action's events off its stream and hands them to [`ActionsState`].

use std::collections::HashMap;

use futures_lite::StreamExt;

use super::*;
use crate::backend::sim::fixtures::{name, pacman_like};
use crate::backend::sim::{SimBackend, SimCapabilities};
use crate::backend::traits::Installer;
use crate::backend::types::CancelToken;
use crate::catalog::search::DocId;
use crate::planner::action::{ActionState, Changed};
use crate::planner::engine::Events;
use crate::planner::test_runner::{scripted, Script};
use crate::planner::{HelperFailure, Phase, Progress};

use ActionState as S;

/// The app's side of [`ActionsState`].
pub(crate) struct Bench {
    pub actions: ActionsState,
    pub backend: Arc<SimBackend>,
    streams: HashMap<ActionId, Events>,
}

/// The app the actions of these tests are for.
pub(crate) fn vlc() -> ItemId {
    DocId::App("org.videolan.VLC".parse().unwrap())
}

impl Bench {
    pub fn new() -> Self {
        Self {
            actions: ActionsState::default(),
            backend: Arc::new(pacman_like(SimCapabilities::ALL)),
            streams: HashMap::new(),
        }
    }

    pub fn subject(&self, item: ItemId) -> Subject {
        Subject {
            origin: Origin::Item(item),
            intent: Intent::Install(vec![name("vlc")]),
            planner: Planner {
                backend: self.backend.clone(),
                pacman: None,
            },
        }
    }

    /// A confirmed review of installing VLC for `item`, run by a script.
    pub fn click_for(&mut self, item: ItemId) -> (ActionId, Script) {
        let plan = self
            .backend
            .plan_install(&[name("vlc")], &CancelToken::new())
            .unwrap();
        let (runner, script) = scripted(Arc::clone(&self.backend));
        let (id, effects) = self
            .actions
            .enqueue(self.subject(item), plan, runner)
            .unwrap();
        self.run(effects);
        (id, script)
    }

    pub fn click(&mut self) -> (ActionId, Script) {
        self.click_for(vlc())
    }

    /// A confirmed review of a Flatpak install for VLC's item: the plan
    /// the review of an install makes, on the person's lane. Its events are
    /// fed by hand (the script drives sim steps only).
    #[cfg(feature = "net")]
    pub fn click_flatpak(&mut self) -> (ActionId, Script) {
        let plan = crate::backend::transaction::flatpak_plan_for_tests(None, false);
        let (runner, script) = scripted(Arc::clone(&self.backend));
        let (id, effects) = self
            .actions
            .enqueue(self.subject(vlc()), plan, runner)
            .unwrap();
        self.run(effects);
        (id, script)
    }

    fn run(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Start(started) => {
                    self.streams.insert(started.id, started.events);
                }
                Effect::AskToClose | Effect::DropQuestion | Effect::CloseWindow => {
                    panic!("nothing asked to close")
                }
            }
        }
        assert_eq!(self.actions.view().refused(), 0);
    }

    pub fn state(&self, id: &ActionId) -> ActionState {
        self.actions.get(id).unwrap().action.state().clone()
    }

    pub fn feed(&mut self, id: &ActionId, event: Event<Ended>) {
        let effects = self.actions.on_event(id, event);
        self.run(effects);
    }

    /// Ends `id` as a failed helper run does: an end of the weight Danger.
    /// The script's own `fail` is a refusal of the seam, which the panel
    /// weighs as a Warning.
    pub fn fail(&mut self, id: &ActionId) {
        self.feed(
            id,
            Event::Done(Err(StoreError::Helper(HelperFailure::Failed))),
        );
    }

    pub fn pump(&mut self, id: &ActionId) {
        let stream = self.streams.get_mut(id).expect("the action started");
        let event = futures_lite::future::block_on(stream.next()).expect("an event");
        self.feed(id, event);
    }

    pub fn pump_until(&mut self, id: &ActionId, wanted: ActionState) {
        while self.state(id) != wanted {
            self.pump(id);
        }
    }

    pub fn pump_to_end(&mut self, id: &ActionId) {
        while !self.state(id).is_final() {
            self.pump(id);
        }
    }

    /// Up to the point of no return.
    pub fn reach_critical(&mut self, id: &ActionId, script: &Script) {
        script.ask_password();
        self.pump_until(id, S::WaitingForPassword);
        script.give_password();
        self.pump_until(id, S::Running { critical: false });
        script.cross_pnr();
        self.pump_until(id, S::Running { critical: true });
    }
}

fn display(bench: &Bench, id: &ActionId) -> Display {
    bench.actions.get(id).unwrap().display.clone()
}

#[test]
fn a_run_folds_its_reports_and_keeps_its_steps_at_the_end() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    assert_eq!(bench.actions.of_item(&vlc()).unwrap().action.id(), &id);
    bench.reach_critical(&id, &script);
    script.line("unpacking vlc");
    script.finish();
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), S::Done { problems: false });
    let shown = display(&bench, &id);
    assert_eq!(shown.last_line.as_deref(), Some("unpacking vlc"));
    assert_eq!(shown.phase, Some(Phase::Finishing));
    // The step's report reached the display, for the end text.
    assert_eq!(shown.ends.len(), 1);
    assert!(!bench.actions.any_live());
}

/// The wait for another installation's lock is display only: the app
/// folds it before the engine, which keeps none of it.
#[test]
fn the_wait_for_the_lock_reaches_the_display() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.feed(&id, Event::Progress(Progress::WaitingForLock));
    assert!(display(&bench, &id).waiting_for_lock);
    script.ask_password();
    bench.pump_until(&id, S::WaitingForPassword);
    assert!(!display(&bench, &id).waiting_for_lock);
    script.dismiss();
    bench.pump_to_end(&id);
    // The engine says Cancelled; the display says why.
    assert_eq!(
        bench.state(&id),
        S::Cancelled {
            changed: Changed::Nothing
        }
    );
    assert!(display(&bench, &id).password_dismissed);
}

#[test]
fn a_cancel_too_late_is_remembered_for_the_button() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.reach_critical(&id, &script);
    assert_eq!(bench.actions.cancel(&id), CancelVerdict::TooLate);
    assert!(display(&bench, &id).too_late);
    let marks = bench.actions.get(&id).unwrap().action.marks();
    assert!(marks.cancel_refused && marks.cancel_pending);
    script.finish();
    bench.pump_to_end(&id);
}

#[test]
fn a_dismissed_end_lets_the_buttons_go_and_a_live_action_stays() {
    let mut bench = Bench::new();
    let (id, script) = bench.click();
    bench.actions.dismiss(&id);
    assert!(bench.actions.of_item(&vlc()).is_some(), "not over yet");
    bench.reach_critical(&id, &script);
    script.finish();
    bench.pump_to_end(&id);
    bench.actions.dismiss(&id);
    assert!(bench.actions.of_item(&vlc()).is_none());
    // The action itself is still the engine's.
    assert!(bench.actions.get(&id).is_some());
}

#[test]
fn a_delivery_is_taken_once() {
    let delivery = Delivery::new(Event::Progress(Progress::OutputTruncated));
    let copy = delivery.clone();
    assert!(matches!(
        copy.take(),
        Some(Event::Progress(Progress::OutputTruncated))
    ));
    assert!(delivery.take().is_none());
}

/// An event for an action the window does not know is dropped, and folds
/// into nothing.
#[test]
fn an_event_for_no_action_changes_nothing() {
    let mut bench = Bench::new();
    let stranger: ActionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
    let effects = bench
        .actions
        .on_event(&stranger, Event::Progress(Progress::WaitingForLock));
    assert!(effects.is_empty());
    assert_eq!(bench.actions.view().actions().count(), 0);
}

/// The system update is shown on its own, not on an app: « Mettre à jour
/// le système » follows it until its end is dismissed, and no app's
/// buttons change for it. Fails if a system action is filed under an app
/// or never let go.
#[test]
fn the_system_update_is_shown_apart_from_the_apps() {
    use crate::backend::traits::{UpdateScope, Updater};

    let mut bench = Bench::new();
    let plan = bench
        .backend
        .plan_update(&UpdateScope::All, &CancelToken::new())
        .unwrap();
    let (runner, script) = scripted(Arc::clone(&bench.backend));
    let subject = Subject {
        origin: Origin::System,
        intent: Intent::Update(UpdateScope::All),
        ..bench.subject(vlc())
    };
    let (id, effects) = bench.actions.enqueue(subject, plan, runner).unwrap();
    bench.run(effects);
    assert_eq!(bench.actions.of_system().unwrap().action.id(), &id);
    assert!(bench.actions.of_item(&vlc()).is_none());
    bench.actions.dismiss(&id);
    assert!(bench.actions.of_system().is_some(), "not over yet");
    bench.reach_critical(&id, &script);
    script.finish();
    bench.pump_to_end(&id);
    assert_eq!(bench.state(&id), S::Done { problems: false });
    bench.actions.dismiss(&id);
    assert!(bench.actions.of_system().is_none());
}
