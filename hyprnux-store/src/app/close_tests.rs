//! Closing the window through `update`: nothing running closes at once; a
//! step that can stop is stopped and the window closes when it has; a step
//! past its point of no return is asked about, « Rester ouvert »
//! changes nothing, and a question nobody answered goes when the step ends.
//! The runners are scripted ones: nothing here can start a process.

use futures_lite::StreamExt;
use iced::keyboard::key::{Code, Named, Physical};
use iced::keyboard::{Key, Modifiers};
use iced_test::Simulator;

use super::action_tests::Bench;
use super::*;
use crate::actions::Planner;
use crate::backend::sim::fixtures::{entry, name};
use crate::backend::sim::{SimBackend, SimCapabilities};
use crate::backend::traits::Installer;
use crate::backend::types::CancelToken;
use crate::ident::SourceId;
use crate::planner::action::Changed;
use crate::planner::action::Work;
use crate::planner::engine::CloseQuestion;
use crate::planner::engine::Events;
use crate::planner::test_runner::{scripted, Script};
use crate::ui::closing;
use crate::ui::shortcuts::MainScreen;

use ActionState as S;

/// An action the window follows, run by a script: its events are read off
/// the stream by the test, as the runtime would deliver them.
struct Run {
    bench: Bench,
    script: Script,
    id: ActionId,
    events: Events,
}

impl Run {
    fn start() -> Self {
        // The bench's own runner is never used: the action is queued here,
        // to keep its stream.
        let (mut bench, _unused) = Bench::scripted();
        let (runner, script) = scripted(Arc::clone(&bench.backend));
        let (subject, plan) = (bench.subject(), bench.plan());
        let (id, effects) = bench
            .app
            .actions
            .enqueue(subject, plan, runner)
            .expect("queued");
        let events = effects
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Start(started) => Some(started.events),
                _ => None,
            })
            .expect("it started");
        Self {
            bench,
            script,
            id,
            events,
        }
    }

    fn state_of(&self, id: &ActionId) -> ActionState {
        self.bench
            .app
            .actions
            .get(id)
            .unwrap()
            .action
            .state()
            .clone()
    }

    fn state(&self) -> ActionState {
        self.state_of(&self.id)
    }

    /// The next event of the action, handed to the window.
    fn pump(&mut self) {
        let event = futures_lite::future::block_on(self.events.next()).expect("an event");
        let id = self.id.clone();
        self.bench.feed(&id, event);
    }

    fn pump_until(&mut self, wanted: ActionState) {
        while self.state() != wanted {
            self.pump();
        }
    }

    fn pump_to_end(&mut self) {
        while !self.state().is_final() {
            self.pump();
        }
    }

    /// Up to a step that runs and can still be cancelled.
    fn reach_running(&mut self) {
        self.script.ask_password();
        self.pump_until(S::WaitingForPassword);
        self.script.give_password();
        self.pump_until(S::Running { critical: false });
    }

    fn reach_critical(&mut self) {
        self.reach_running();
        self.script.cross_pnr();
        self.pump_until(S::Running { critical: true });
    }

    /// Another click of the same lane: it waits its turn.
    fn queue_another(&mut self) -> ActionId {
        let (runner, _script) = scripted(Arc::clone(&self.bench.backend));
        let (subject, plan) = (self.bench.subject(), self.bench.plan());
        let (id, effects) = self
            .bench
            .app
            .actions
            .enqueue(subject, plan, runner)
            .expect("queued");
        assert!(effects.is_empty());
        id
    }

    /// An action of the user lane, which runs beside the first one: it is
    /// stopped by a close request, and is at work when this returns.
    fn start_user(&mut self) -> (ActionId, Script, Events) {
        let backend = Arc::new(
            SimBackend::new(SourceId::Flatpak, SimCapabilities::ALL).with_catalog(vec![entry(
                SourceId::Flatpak,
                "vlc",
                "3.0.21",
            )]),
        );
        let (runner, script) = scripted(Arc::clone(&backend));
        let mut subject = self.bench.subject();
        subject.planner = Planner {
            backend: backend.clone(),
            pacman: None,
        };
        let plan = backend
            .plan_install(&[name("vlc")], &CancelToken::new())
            .unwrap();
        let (id, effects) = self
            .bench
            .app
            .actions
            .enqueue(subject, plan, runner)
            .expect("queued");
        let mut events = effects
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Start(started) => Some(started.events),
                _ => None,
            })
            .expect("its own lane starts it");
        // `Running` is reported before the thread's last look at the request
        // to stop (the one before a step): a cancel that came in between
        // ends the action without its script ever being run, and the script
        // then never sees it. The step's own report comes after that look,
        // so the script is listening once it is read.
        let mut entered = false;
        while !entered {
            let event = futures_lite::future::block_on(events.next()).expect("an event");
            entered = matches!(
                event,
                crate::planner::job::Event::Progress(crate::planner::Progress::Step { .. })
            );
            self.bench.feed(&id, event);
        }
        assert_eq!(self.state_of(&id), S::Running { critical: false });
        (id, script, events)
    }

    fn closing(&self) -> Closing {
        self.bench.app.closing
    }

    fn send(&mut self, message: CloseMsg) {
        self.bench.send(Message::Close(message));
    }

    fn cancel_refused(&self) -> bool {
        self.bench
            .app
            .actions
            .get(&self.id)
            .unwrap()
            .action
            .marks()
            .cancel_refused
    }
}

fn cancelled_nothing() -> ActionState {
    S::Cancelled {
        changed: Changed::Nothing,
    }
}

/// Nothing runs: the request closes the window. Fails on a window that
/// ignores the request, or that asks or waits for nothing.
#[test]
fn no_action_a_request_closes() {
    let (mut bench, _script) = Bench::scripted();
    assert_eq!(bench.app.closing, Closing::Idle);
    bench.send(Message::Close(CloseMsg::Request));
    assert_eq!(bench.app.closing, Closing::Gone);
}

/// Finished actions hold nothing either.
#[test]
fn a_finished_action_holds_nothing() {
    let mut run = Run::start();
    run.reach_critical();
    run.script.finish();
    run.pump_to_end();
    assert_eq!(run.state(), S::Done { problems: false });
    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Gone);
}

/// A step that can still stop is told to: the window stays, says so, and
/// closes when the action has ended `Cancelled`, not before.
#[test]
fn a_running_action_is_stopped_then_the_window_closes() {
    let mut run = Run::start();
    let waiting = run.queue_another();
    run.reach_running();

    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Stopping);
    assert_eq!(run.state(), S::Cancelling);
    // The queue was emptied at once.
    assert_eq!(run.state_of(&waiting), cancelled_nothing());

    run.pump_to_end();
    assert_eq!(run.state(), cancelled_nothing());
    assert!(run.script.cancel_requested());
    assert_eq!(run.closing(), Closing::Gone);
}

/// Asked again while the actions stop, the engine closes at once.
#[test]
fn a_second_request_while_stopping_closes() {
    let mut run = Run::start();
    run.reach_running();
    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Stopping);
    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Gone);
}

/// A step past its point of no return: the question shows, nothing is
/// cancelled, and « Rester ouvert » changes nothing more: the action and
/// the queue go on, and the window never closes by itself.
#[test]
fn a_critical_step_asks_and_staying_open_changes_nothing() {
    let mut run = Run::start();
    let waiting = run.queue_another();
    run.reach_critical();

    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Asking);
    assert_eq!(run.state(), S::Running { critical: true });
    assert!(!run.cancel_refused());
    assert_eq!(run.state_of(&waiting), S::Queued);

    run.send(CloseMsg::Stay);
    assert_eq!(run.closing(), Closing::Idle);
    assert_eq!(run.state(), S::Running { critical: true });
    assert!(!run.cancel_refused());
    assert_eq!(run.state_of(&waiting), S::Queued);

    // The step ends by itself and the queue goes on: no close.
    run.script.finish();
    run.pump_to_end();
    assert_eq!(run.state(), S::Done { problems: false });
    assert!(!run.script.cancel_requested());
    assert_eq!(run.closing(), Closing::Idle);
    assert_ne!(run.state_of(&waiting), S::Queued);
}

/// « Fermer » with only a step past its point of no return (and what waits
/// behind it): the window closes at once. Nothing reaches the step, it goes
/// on by itself, and the queue is dropped. Fails if the answer waits for the
/// step, cancels it, or leaves the queue.
#[test]
fn closing_now_closes_at_once_and_cancels_nothing() {
    let mut run = Run::start();
    let waiting = run.queue_another();
    run.reach_critical();
    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Asking);

    run.send(CloseMsg::CloseNow);
    assert_eq!(run.closing(), Closing::Gone);
    assert_eq!(run.state(), S::Running { critical: true });
    assert!(!run.script.cancel_requested());
    assert!(!run.cancel_refused());
    assert!(run.state_of(&waiting).is_final(), "the queue is dropped");
}

/// « Fermer » when something else can still stop: it is stopped under the
/// status, the window closes when it has ended, and the step past its point
/// of no return is neither touched nor waited for. Fails if the window
/// closes at once, waits for the critical step, or the step is cancelled.
#[test]
fn closing_now_stops_what_can_stop_then_closes_without_the_critical_step() {
    let mut run = Run::start();
    run.reach_critical();
    let (user, user_script, mut user_events) = run.start_user();
    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Asking);

    run.send(CloseMsg::CloseNow);
    assert_eq!(run.closing(), Closing::Stopping);
    assert_eq!(run.state_of(&user), S::Cancelling);
    assert_eq!(run.state(), S::Running { critical: true });
    assert!(!run.script.cancel_requested());

    while !run.state_of(&user).is_final() {
        let event = futures_lite::future::block_on(user_events.next()).expect("an event");
        run.bench.feed(&user, event);
    }
    assert_eq!(run.closing(), Closing::Gone);
    assert!(user_script.cancel_requested(), "the other one was stopped");
    assert_eq!(run.state(), S::Running { critical: true });
    assert!(!run.script.cancel_requested());
    assert!(!run.cancel_refused());
}

/// The step ended while nobody answered: the question was about it, so it
/// goes, the window stays, and a request after it closes at once.
#[test]
fn an_unanswered_question_goes_when_the_critical_step_ends() {
    let mut run = Run::start();
    run.reach_critical();
    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Asking);
    run.script.finish();
    run.pump_to_end();
    assert_eq!(run.state(), S::Done { problems: false });
    assert_eq!(run.closing(), Closing::Idle, "the question is gone");

    // The answer of the question that is gone does nothing.
    run.send(CloseMsg::CloseNow);
    assert_eq!(run.closing(), Closing::Idle);
    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Gone);
}

/// The state after the engine withdrew the question: only the question
/// goes, and `Gone` is final. A later question comes back.
#[test]
fn withdrawing_the_question_changes_only_the_question() {
    assert_eq!(Closing::Asking.after_question_dropped(), Closing::Idle);
    for closing in [Closing::Idle, Closing::Stopping, Closing::Gone] {
        assert_eq!(closing.after_question_dropped(), closing);
    }
    assert_eq!(
        Closing::Idle.after_question_dropped().after_ask(),
        Closing::Asking
    );
    assert_eq!(Closing::Gone.after_ask(), Closing::Gone);
}

/// A step crosses its point of no return while the actions stop: the
/// engine asks by itself, and the window does not close.
#[test]
fn the_engine_asking_while_stopping_shows_the_question() {
    let mut run = Run::start();
    run.reach_running();
    // The runner crosses before the window has read it, and the person
    // closes in that gap.
    run.script.cross_pnr();
    let crossing = futures_lite::future::block_on(run.events.next()).expect("an event");
    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Stopping);
    let id = run.id.clone();
    run.bench.feed(&id, crossing);

    assert_eq!(run.closing(), Closing::Asking);
    assert_eq!(run.state(), S::Running { critical: true });
    // Staying open leaves the step to end by itself.
    run.send(CloseMsg::Stay);
    run.script.finish();
    run.pump_to_end();
    assert_eq!(run.state(), S::Done { problems: false });
    assert_eq!(run.closing(), Closing::Idle);
}

/// The answers of a question that is not there do nothing.
#[test]
fn a_stale_answer_does_nothing() {
    let mut run = Run::start();
    run.reach_critical();
    run.send(CloseMsg::Stay);
    run.send(CloseMsg::CloseNow);
    assert_eq!(run.closing(), Closing::Idle);
    assert_eq!(run.state(), S::Running { critical: true });
    // Nothing was told to close afterwards.
    run.script.finish();
    run.pump_to_end();
    assert_eq!(run.closing(), Closing::Idle);
}

/// The window controls' close asks like the compositor does: the question
/// over a critical step, a close with nothing to wait for. The controller
/// itself never closes the window.
#[test]
fn the_chrome_close_goes_through_the_engine() {
    let close = || Message::Chrome(chrome::Msg::Action(components::ChromeAction::Close));
    let mut run = Run::start();
    run.reach_critical();
    run.bench.send(close());
    assert_eq!(run.closing(), Closing::Asking);

    let (mut bench, _script) = Bench::scripted();
    bench.send(close());
    assert_eq!(bench.app.closing, Closing::Gone);
}

/// Every shortcut, found by a match that names each variant: a new one
/// must be placed here.
fn every_shortcut() -> Vec<Shortcut> {
    let all = vec![
        Shortcut::FocusSearch,
        Shortcut::Back,
        Shortcut::Forward,
        Shortcut::Open(MainScreen::Discover),
        Shortcut::Open(MainScreen::Installed),
        Shortcut::Escape,
    ];
    for shortcut in &all {
        match shortcut {
            Shortcut::FocusSearch
            | Shortcut::Back
            | Shortcut::Forward
            | Shortcut::Open(_)
            | Shortcut::Escape => {}
        }
    }
    all
}

/// Escape is « Rester ouvert » on the question, nothing on the status; no
/// other key answers, and Enter is no shortcut at all.
#[test]
fn escape_stays_open_and_no_key_closes() {
    for shortcut in every_shortcut() {
        for closing in [Closing::Idle, Closing::Stopping, Closing::Gone] {
            assert_eq!(closing::key(closing, shortcut), None, "{closing:?}");
        }
        let answer = closing::key(Closing::Asking, shortcut);
        if shortcut == Shortcut::Escape {
            assert_eq!(answer, Some(CloseMsg::Stay));
        } else {
            assert_eq!(answer, None, "{shortcut:?}");
        }
    }
    for modifiers in [Modifiers::empty(), Modifiers::SHIFT, Modifiers::CTRL] {
        assert_eq!(
            Shortcut::of(
                &Key::Named(Named::Enter),
                Physical::Code(Code::Enter),
                modifiers
            ),
            None
        );
    }
}

/// Through the window: Escape answers the question, and the keys that move
/// the page under it are swallowed; the status takes no key at all.
#[test]
fn the_question_takes_the_keyboard() {
    let mut run = Run::start();
    run.reach_critical();
    run.send(CloseMsg::Request);
    let route = run.bench.app.browsing.route().clone();
    run.bench
        .send(Message::Shortcut(Shortcut::Open(MainScreen::Installed)));
    assert_eq!(run.bench.app.browsing.route(), &route);
    assert_eq!(run.closing(), Closing::Asking);
    run.bench.send(Message::Shortcut(Shortcut::Escape));
    assert_eq!(run.closing(), Closing::Idle);
    assert_eq!(run.state(), S::Running { critical: true });

    run.script.finish();
    run.pump_to_end();

    // The status: Escape dismisses nothing.
    let mut run = Run::start();
    run.reach_running();
    run.send(CloseMsg::Request);
    assert_eq!(run.closing(), Closing::Stopping);
    run.bench.send(Message::Shortcut(Shortcut::Escape));
    assert_eq!(run.closing(), Closing::Stopping);
    run.pump_to_end();
    assert_eq!(run.closing(), Closing::Gone);
}

/// The simulator's settings with the fonts the Store loads at start (main.rs):
/// the toolkit's own, which ship in the tree. Without them the text is the
/// system's, and a machine with no font installed (the release container)
/// measures every word 0 wide, so no button can be found or clicked.
fn settings_with_embedded_fonts() -> iced::Settings {
    let mut settings = iced::Settings::default();
    settings
        .fonts
        .push(hyprnux_ui::icons::PHOSPHOR_FONT_BYTES.into());
    settings
        .fonts
        .extend(hyprnux_ui::fonts::EMBEDDED.into_iter().map(Into::into));
    settings
}

/// The window as drawn with `closing` shown.
fn drawn(bench: &mut Bench, closing: Closing) -> Simulator<'_, Message> {
    bench.app.closing = closing;
    Simulator::with_size(
        settings_with_embedded_fonts(),
        iced::Size::new(1200.0, 800.0),
        bench.app.view(bench.app.window_id),
    )
}

fn close_messages(ui: Simulator<'_, Message>) -> Vec<CloseMsg> {
    ui.into_messages()
        .filter_map(|message| match message {
            Message::Close(close) => Some(close),
            _ => None,
        })
        .collect()
}

/// The question is drawn with its two buttons, each sending its own
/// answer; a click beside it is « Rester ouvert », and Enter sends
/// nothing. Fails if « Fermer » can be reached by Enter or by a click beside
/// the question.
#[test]
fn the_question_is_drawn_with_its_answers() {
    let mut run = Run::start();
    run.reach_critical();
    let bench = &mut run.bench;
    let mut ui = drawn(bench, Closing::Asking);
    // The title is engraved text, which the simulator cannot find: its
    // words are held below.
    assert!(ui.find(COMMIT).is_ok());
    ui.click("Stay open").unwrap();
    assert_eq!(close_messages(ui), [CloseMsg::Stay]);

    let mut ui = drawn(bench, Closing::Asking);
    ui.click("Close").unwrap();
    assert_eq!(close_messages(ui), [CloseMsg::CloseNow]);

    let mut ui = drawn(bench, Closing::Asking);
    ui.tap_key(Key::Named(Named::Enter));
    assert_eq!(close_messages(ui), []);

    let mut ui = drawn(bench, Closing::Asking);
    ui.point_at(iced::Point::new(600.0, 20.0));
    ui.simulate(iced_test::simulator::click());
    assert_eq!(close_messages(ui), [CloseMsg::Stay]);
}

/// « See activity » is a button of the same kind as « Close »: the secondary
/// one, not a bare link. Fails if its button is not as tall as « Close »'s
/// (a link is the height of its text), and the click still sends its answer.
#[test]
fn the_activity_answer_is_a_secondary_button_like_close() {
    let mut run = Run::start();
    run.reach_critical();
    let bench = &mut run.bench;
    let mut ui = drawn(bench, Closing::Asking);
    let button_of = |ui: &mut Simulator<'_, Message>, label: &str| {
        let at = ui.find(label).unwrap().bounds().center();
        ui.find(
            move |candidate: iced_test::selector::Candidate<'_>| match candidate {
                iced_test::selector::Candidate::Focusable { bounds, .. } if bounds.contains(at) => {
                    Some(bounds)
                }
                _ => None,
            },
        )
        .unwrap()
    };
    let close = button_of(&mut ui, "Close");
    let see = button_of(&mut ui, "See activity");
    assert_eq!(see.height, close.height);
    ui.click("See activity").unwrap();
    assert_eq!(close_messages(ui), [CloseMsg::Activity]);
}

const KEYRING: &str = "The security keys finish installing, then the update stops.";
const COMMIT: &str = "The installation carries on, but you won’t see its result.";

/// The question says what the engine knows: the keyring's words while its
/// install is the step, the commit's once it is, and nothing is drawn when
/// no step is past its point of no return.
#[test]
fn the_question_is_drawn_for_the_step_that_runs() {
    let mut run = Run::start();
    // The whole script up front: the runner reads it at once, and its
    // reports wait in the stream, which only `pump` hands to the window, so
    // each draw below sees the state it is for. The runner then never waits
    // for a word while the test draws (a slow draw under load would have
    // run out its watchdog, taken for a stalled script).
    run.script.ask_password();
    run.script.give_password();
    run.script.cross_keyring();
    run.script.release_pnr();
    run.script.cross_pnr();
    run.script.finish();
    run.pump_until(S::Running { critical: true });
    let mut ui = drawn(&mut run.bench, Closing::Asking);
    assert!(ui.find(KEYRING).is_ok());
    assert!(ui.find(COMMIT).is_err());
    drop(ui);

    run.pump_until(S::Running { critical: false });
    run.pump_until(S::Running { critical: true });
    let mut ui = drawn(&mut run.bench, Closing::Asking);
    assert!(ui.find(COMMIT).is_ok());
    assert!(ui.find(KEYRING).is_err());
    drop(ui);

    run.pump_to_end();
    let mut ui = drawn(&mut run.bench, Closing::Asking);
    assert!(ui.find(COMMIT).is_err());
    assert!(ui.find("Stay open").is_err());
}

/// The status says what is happening, and nothing on it dismisses it.
#[test]
fn the_status_cannot_be_dismissed() {
    let (mut bench, _script) = Bench::scripted();
    let mut ui = drawn(&mut bench, Closing::Stopping);
    assert!(ui
        .find("Stopping… the window will close afterwards")
        .is_ok());
    assert!(ui.find("Stay open").is_err());
    ui.point_at(iced::Point::new(600.0, 20.0));
    ui.simulate(iced_test::simulator::click());
    ui.tap_key(Key::Named(Named::Enter));
    assert_eq!(close_messages(ui), []);

    for closing in [Closing::Idle, Closing::Gone] {
        let mut ui = drawn(&mut bench, closing);
        assert!(ui.find("Stay open").is_err(), "{closing:?}");
        assert!(ui.find("Stopping…").is_err(), "{closing:?}");
    }
}

/// The words are in both languages, one for each thing the question can say.
#[test]
fn the_words_are_french_too() {
    let en = I18n::builtin_for("en");
    let fr = I18n::builtin_for("fr");
    assert_eq!(en.t(keys::CLOSE_QUESTION_TITLE), "Close the Store?");
    assert_eq!(
        fr.t(keys::CLOSE_QUESTION_TITLE),
        "Fermer la Boutique\u{a0}?"
    );
    assert_eq!(fr.t(keys::CLOSE_STAY), "Rester ouvert");
    assert_eq!(fr.t(keys::CLOSE_NOW), "Fermer");
    assert_eq!(en.t(keys::CLOSE_NOW), "Close");
    assert_eq!(
        fr.t(keys::CLOSE_STOPPING),
        "Arrêt en cours… la fenêtre se fermera ensuite"
    );
    let said = |question| {
        let key = closing::question_key(question);
        (en.t(key), fr.t(key))
    };
    let carries_on = |noun: &str, nom: &str| {
        (
            format!("{noun} carries on, but you won’t see its result."),
            format!("{nom}, mais vous ne verrez pas son résultat."),
        )
    };
    for (question, (english, french)) in [
        (
            CloseQuestion::Commit(Some(Work::Install)),
            carries_on("The installation", "L’installation continue"),
        ),
        (
            CloseQuestion::Commit(Some(Work::Update)),
            carries_on("The update", "La mise à jour continue"),
        ),
        (
            CloseQuestion::Commit(Some(Work::Remove)),
            carries_on("The removal", "Le retrait continue"),
        ),
        (
            CloseQuestion::Commit(None),
            carries_on("The operation", "L’opération continue"),
        ),
        (
            CloseQuestion::Keyring,
            (
                "The security keys finish installing, then the update stops.".to_string(),
                "Les clés de sécurité s’installent, puis la mise à jour s’arrête.".to_string(),
            ),
        ),
    ] {
        assert_eq!(said(question), (english, french), "{question:?}");
    }
}
