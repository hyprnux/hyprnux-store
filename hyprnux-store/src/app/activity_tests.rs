//! Activity through `update`: the indicator the header gets, when an end
//! stops being told, where the button leads for each value of the
//! `activity` variant, the sheet's Escape, and the two other ways in (the
//! closing question and the review's « Continuer en arrière-plan »). The
//! runners are scripted ones: nothing here starts a process.

use futures_lite::StreamExt;
use hyprnux_ui::primitives::{IconBadge, SemanticColor};
use iced_test::Simulator;

use super::action_tests::Bench;
use super::*;
use crate::planner::test_runner::scripted;
use crate::planner::{Progress, StoreError};
use crate::ui::activity::{indicator_id, BadgeStyle, Mode};
use crate::ui::level::Level;
use crate::ui::shortcuts::Shortcut;

/// An action queued as the Confirm queues it, whose events the test feeds.
fn queued(bench: &mut Bench) -> ActionId {
    let (runner, script) = scripted(Arc::clone(&bench.backend));
    let (subject, plan) = (bench.subject(), bench.plan());
    let (id, effects) = bench
        .app
        .actions
        .enqueue(subject, plan, runner)
        .expect("queued");
    // Kept alive for the test: the stream and the script are the runner's.
    std::mem::forget((effects, script));
    id
}

/// An action past its point of no return: the engine then has a question
/// to ask when the window closes.
fn at_the_point_of_no_return(bench: &mut Bench) -> ActionId {
    let (runner, script) = scripted(Arc::clone(&bench.backend));
    let (subject, plan) = (bench.subject(), bench.plan());
    let (id, effects) = bench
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
        .expect("it started");
    let state = |bench: &Bench| bench.app.actions.get(&id).unwrap().action.state().clone();
    script.ask_password();
    while state(bench) != ActionState::WaitingForPassword {
        let event = futures_lite::future::block_on(events.next()).expect("an event");
        bench.feed(&id, event);
    }
    script.give_password();
    while state(bench) != (ActionState::Running { critical: false }) {
        let event = futures_lite::future::block_on(events.next()).expect("an event");
        bench.feed(&id, event);
    }
    script.cross_pnr();
    while state(bench) != (ActionState::Running { critical: true }) {
        let event = futures_lite::future::block_on(events.next()).expect("an event");
        bench.feed(&id, event);
    }
    std::mem::forget((events, script));
    id
}

/// An action that ended badly.
fn failed(bench: &mut Bench) -> ActionId {
    let id = queued(bench);
    bench.feed(&id, Event::Done(Err(StoreError::JobLost)));
    assert!(bench
        .app
        .actions
        .get(&id)
        .unwrap()
        .action
        .state()
        .is_final());
    id
}

fn bench() -> Bench {
    Bench::scripted().0
}

/// The screen moved to `route`, as `Message::Left` does once the scroll is
/// read.
fn go(bench: &mut Bench, route: Route, from: Option<ItemId>) {
    bench.send(Message::Left(Move::To(route, from), None));
}

fn badge(bench: &Bench) -> Option<IconBadge> {
    bench
        .app
        .activity_indicator()
        .map(|indicator| indicator.badge)
}

/// Work under way whose extent is not known, with its count.
const fn turning(count: u32) -> IconBadge {
    IconBadge::Progress {
        fraction: None,
        count: Some(count),
    }
}

const FAILED: IconBadge =
    IconBadge::Glyph(hyprnux_ui::icons::IconName::Warning, SemanticColor::Danger);

#[test]
fn a_window_with_no_action_has_no_indicator() {
    let bench = bench();
    assert!(bench.app.activity_indicator().is_none());
}

#[test]
fn an_action_under_way_gives_the_indicator_a_turning_ring_and_a_count() {
    let mut bench = bench();
    queued(&mut bench);
    assert_eq!(badge(&bench), Some(turning(1)));
}

/// The ring fills as the action reports what it downloaded: the app's
/// state, not the header, holds the share.
#[test]
fn the_indicator_ring_follows_the_download() {
    let mut bench = bench();
    let id = queued(&mut bench);
    bench.feed(
        &id,
        Event::Progress(Progress::Bytes {
            done: 30,
            total: Some(120),
        }),
    );
    assert_eq!(
        badge(&bench),
        Some(IconBadge::Progress {
            fraction: Some(0.25),
            count: Some(1)
        })
    );
}

#[test]
fn the_indicator_says_it_in_words_too() {
    let mut bench = bench();
    queued(&mut bench);
    let indicator = bench.app.activity_indicator().unwrap();
    assert_eq!(indicator.tip, "1 in progress");
}

#[test]
fn the_indicator_leads_where_the_variant_says() {
    for (mode, press) in [
        (Mode::Page, Message::Navigate(Route::Activity, None)),
        (Mode::Sidebar, Message::Navigate(Route::Activity, None)),
        (Mode::Sheet, Message::Activity(ActivityMsg::OpenSheet)),
    ] {
        let mut bench = bench();
        bench.app.look.activity = mode;
        queued(&mut bench);
        let indicator = bench.app.activity_indicator().unwrap();
        assert_eq!(
            format!("{:?}", indicator.press),
            format!("{press:?}"),
            "{mode:?}"
        );
    }
}

#[test]
fn a_failure_is_told_until_it_is_seen_on_screen() {
    let mut bench = bench();
    failed(&mut bench);
    assert_eq!(badge(&bench), Some(FAILED));
    // Messages that show nothing of it do not see it.
    bench.send(Message::Done);
    bench.send(Message::ActionTick(Instant::now()));
    go(&mut bench, Route::Installed, None);
    assert_eq!(badge(&bench), Some(FAILED));
    // The Activity screen shows it: it is seen.
    go(&mut bench, Route::Activity, None);
    assert_eq!(badge(&bench), None);
    // And it stays seen when the person leaves.
    go(&mut bench, Route::Discover, None);
    assert_eq!(badge(&bench), None);
}

#[test]
fn a_failure_is_seen_on_the_page_of_its_app() {
    let mut bench = bench();
    failed(&mut bench);
    let item = bench.item();
    go(&mut bench, Route::App(item.clone()), Some(item));
    assert_eq!(badge(&bench), None);
}

#[test]
fn closing_an_end_sees_it() {
    let mut bench = bench();
    let id = failed(&mut bench);
    assert_eq!(badge(&bench), Some(FAILED));
    bench.send(Message::Action(ActionMsg::Dismiss(id)));
    assert_eq!(badge(&bench), None);
}

#[test]
fn an_action_that_is_not_over_is_not_seen_by_looking_at_its_page() {
    let mut bench = bench();
    let id = queued(&mut bench);
    let item = bench.item();
    go(&mut bench, Route::App(item.clone()), Some(item));
    assert_eq!(badge(&bench), Some(turning(1)));
    // Its end arrives while the page is open: the page draws it, so it is
    // seen at once.
    bench.feed(&id, Event::Done(Err(StoreError::JobLost)));
    assert_eq!(badge(&bench), None);
}

#[test]
fn the_sheet_shows_the_ends_so_it_sees_them() {
    let mut bench = bench();
    bench.app.look.activity = Mode::Sheet;
    failed(&mut bench);
    assert_eq!(badge(&bench), Some(FAILED));
    bench.send(Message::Activity(ActivityMsg::OpenSheet));
    assert!(bench.app.activity.sheet);
    assert_eq!(badge(&bench), None);
}

#[test]
fn escape_closes_the_sheet_and_a_move_does_too() {
    let mut bench = bench();
    bench.app.look.activity = Mode::Sheet;
    bench.send(Message::Activity(ActivityMsg::OpenSheet));
    bench.send(Message::Shortcut(Shortcut::Escape));
    assert!(!bench.app.activity.sheet);
    // Escape with the sheet shut is Back: nothing to go back to.
    assert_eq!(*bench.app.browsing.route(), Route::Discover);

    bench.send(Message::Activity(ActivityMsg::OpenSheet));
    // The sheet takes the keys: a shortcut for another screen does nothing.
    bench.send(Message::Shortcut(Shortcut::Open(
        crate::ui::shortcuts::MainScreen::Installed,
    )));
    assert!(bench.app.activity.sheet);
    go(&mut bench, Route::Installed, None);
    assert!(!bench.app.activity.sheet);
}

#[test]
fn open_in_the_sheet_variant_opens_the_sheet_and_closes_the_review() {
    let mut bench = bench();
    bench.app.look.activity = Mode::Sheet;
    let (subject, plan) = (bench.subject(), bench.plan());
    bench
        .app
        .reviews
        .start_ready("VLC".into(), Level::Basic, subject, plan);
    assert!(bench.app.reviews.is_open());
    bench.send(Message::Activity(ActivityMsg::Open));
    assert!(!bench.app.reviews.is_open());
    assert!(bench.app.activity.sheet);
    assert_eq!(bench.count(), 0, "opening Activity queues nothing");
}

/// The move to a screen reads the page's scroll first (one task, ending in
/// `Left`), whatever the screen shown. On Activity already, the move it
/// ends in changes nothing (`History::push`): no second entry to go back
/// through.
#[test]
fn open_in_the_page_variant_leads_to_the_activity_screen() {
    for mode in [Mode::Page, Mode::Sidebar] {
        let mut bench = bench();
        bench.app.look.activity = mode;
        let task = bench.app.update(Message::Activity(ActivityMsg::Open));
        assert!(
            leads_to_activity(&bench, task),
            "{mode:?}: from Discover there is a move"
        );
        assert!(!bench.app.activity.sheet, "{mode:?}");
        go(&mut bench, Route::Activity, None);
        let task = bench.app.update(Message::Activity(ActivityMsg::Open));
        assert!(leads_to_activity(&bench, task), "{mode:?}");
        go(&mut bench, Route::Activity, None);
        assert_eq!(*bench.app.browsing.route(), Route::Activity, "{mode:?}");
        bench.send(Message::Left(Move::Back, None));
        assert_eq!(*bench.app.browsing.route(), Route::Discover, "{mode:?}");
        // From another screen than Activity, it is a move again.
        go(&mut bench, Route::Installed, None);
        let task = bench.app.update(Message::Activity(ActivityMsg::Open));
        assert!(leads_to_activity(&bench, task), "{mode:?}");
    }
}

/// Whether `task` ends in the move to Activity, once the page's scroll is
/// read.
fn leads_to_activity(bench: &Bench, task: Task<Message>) -> bool {
    run(bench, task)
        .messages
        .iter()
        .any(|message| matches!(message, Message::Left(Move::To(Route::Activity, None), _)))
}

#[test]
fn open_in_the_sheet_variant_makes_no_move() {
    let mut bench = bench();
    bench.app.look.activity = Mode::Sheet;
    let task = bench.app.update(Message::Activity(ActivityMsg::Open));
    assert_eq!(task.units(), 0);
    assert!(bench.app.activity.sheet);
    assert_eq!(*bench.app.browsing.route(), Route::Discover);
}

/// « Continue in the background »: the review goes, its action goes on.
#[test]
fn open_on_a_confirmed_review_keeps_the_action_going() {
    let (mut bench, _script) = Bench::scripted();
    bench.app.look.review = review::Layout::Progress;
    let (subject, plan) = (bench.subject(), bench.plan());
    let review = bench
        .app
        .reviews
        .start_ready("VLC".into(), Level::Basic, subject, plan);
    bench.send(Message::Action(ActionMsg::Confirm(review)));
    assert_eq!(bench.count(), 1);
    let id = bench
        .app
        .actions
        .view()
        .actions()
        .next()
        .unwrap()
        .id()
        .clone();
    bench.send(Message::Activity(ActivityMsg::Open));
    assert!(!bench.app.reviews.is_open());
    assert_eq!(bench.count(), 1);
    let state = bench.app.actions.get(&id).unwrap().action.state().clone();
    assert!(
        !matches!(
            state,
            ActionState::Cancelling | ActionState::Cancelled { .. }
        ) && !state.is_final(),
        "{state:?}"
    );
}

/// A review opened from the sheet (a Retry) is drawn over it: Escape closes
/// the review first, then the sheet.
#[test]
fn escape_closes_a_review_over_the_sheet_before_the_sheet() {
    let mut bench = bench();
    bench.app.look.activity = Mode::Sheet;
    bench.send(Message::Activity(ActivityMsg::OpenSheet));
    let (subject, plan) = (bench.subject(), bench.plan());
    bench
        .app
        .reviews
        .start_ready("VLC".into(), Level::Basic, subject, plan);
    assert!(bench.app.reviews.is_open());
    bench.send(Message::Shortcut(Shortcut::Escape));
    assert!(!bench.app.reviews.is_open());
    assert!(bench.app.activity.sheet, "the sheet under it stays open");
    bench.send(Message::Shortcut(Shortcut::Escape));
    assert!(!bench.app.activity.sheet);
}

#[test]
fn the_sheet_opens_only_in_the_variant_that_has_one() {
    for mode in [Mode::Page, Mode::Sidebar] {
        let mut bench = bench();
        bench.app.look.activity = mode;
        bench.send(Message::Activity(ActivityMsg::OpenSheet));
        assert!(!bench.app.activity.sheet, "{mode:?}");
    }
}

/// The indicator, in either style, carries the sheet's focus back: once
/// the sheet is shut, the indicator the header draws holds the focus; a
/// close with the sheet shut has nothing to give back.
#[test]
fn closing_the_sheet_hands_the_focus_to_the_indicator() {
    for style in [BadgeStyle::Ring, BadgeStyle::Label] {
        let mut bench = bench();
        bench.app.look.activity = Mode::Sheet;
        bench.app.look.activity_badge = style;
        queued(&mut bench);
        bench.send(Message::Activity(ActivityMsg::OpenSheet));
        let task = bench.app.update(Message::Activity(ActivityMsg::CloseSheet));
        assert!(!bench.app.activity.sheet);
        assert_eq!(run(&bench, task).focused, Some(indicator_id()), "{style:?}");
        let task = bench.app.update(Message::Activity(ActivityMsg::CloseSheet));
        assert_eq!(
            task.units(),
            0,
            "{style:?}: shut already, nothing to give back"
        );

        bench.send(Message::Activity(ActivityMsg::OpenSheet));
        let task = bench.app.update(Message::Shortcut(Shortcut::Escape));
        assert!(!bench.app.activity.sheet);
        assert_eq!(
            run(&bench, task).focused,
            Some(indicator_id()),
            "{style:?}: Escape closes it the same way"
        );
    }
}

/// A sheet over ends alone sees them all, and the indicator that opened it
/// goes with them: the focus then lands on the search field, never on
/// nothing.
#[test]
fn closing_a_sheet_over_ends_alone_hands_the_focus_to_the_search_field() {
    for style in [BadgeStyle::Ring, BadgeStyle::Label] {
        let mut bench = bench();
        bench.app.look.activity = Mode::Sheet;
        bench.app.look.activity_badge = style;
        failed(&mut bench);
        assert!(drawn(&bench).find(indicator_id()).is_ok(), "{style:?}");
        bench.send(Message::Activity(ActivityMsg::OpenSheet));
        assert!(bench.app.activity_indicator().is_none(), "{style:?}: seen");
        let task = bench.app.update(Message::Activity(ActivityMsg::CloseSheet));
        assert_eq!(
            run(&bench, task).focused,
            Some(page::search_field_id()),
            "{style:?}"
        );

        bench.send(Message::Activity(ActivityMsg::OpenSheet));
        let task = bench.app.update(Message::Shortcut(Shortcut::Escape));
        assert_eq!(
            run(&bench, task).focused,
            Some(page::search_field_id()),
            "{style:?}: Escape the same"
        );
    }
}

/// The output of an action reaches the Advanced log of its open details
/// through `update`, and what the reader does in the log comes back to it.
#[test]
fn the_output_reaches_the_log_of_the_open_details() {
    use hyprnux_ui::components::LogViewEvent;

    let mut bench = bench();
    bench.app.level = Level::Advanced;
    let id = queued(&mut bench);
    bench.feed(&id, Event::Progress(Progress::Line("resolving".into())));
    bench.send(Message::Activity(ActivityMsg::ToggleDetails(id.clone())));
    assert_eq!(
        bench.app.activity.log(&id).map(|log| log.full_text()),
        Some("resolving".to_string())
    );
    // A line that comes while the details are open follows.
    bench.feed(&id, Event::Progress(Progress::Line("downloading".into())));
    assert_eq!(
        bench.app.activity.log(&id).unwrap().full_text(),
        "resolving\ndownloading"
    );
    // « Copy all » writes the whole text to the clipboard; a log that is not
    // there asks for nothing.
    let task = bench.app.update(Message::Activity(ActivityMsg::Log(
        id.clone(),
        LogViewEvent::CopyAll,
    )));
    assert_eq!(run(&bench, task).copied, ["resolving\ndownloading"]);
    let stranger: ActionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
    let task = bench.app.update(Message::Activity(ActivityMsg::Log(
        stranger,
        LogViewEvent::CopyAll,
    )));
    assert_eq!(task.units(), 0);
    // Back to Basic: the log goes, the output is not held twice.
    bench.app.level = Level::Basic;
    bench.send(Message::Inert);
    assert!(bench.app.activity.log(&id).is_none());
}

#[test]
fn the_details_of_a_line_open_and_close() {
    let mut bench = bench();
    let id = queued(&mut bench);
    let open = |bench: &Bench| bench.app.activity.details_open(&id);
    assert!(!open(&bench));
    bench.send(Message::Activity(ActivityMsg::ToggleDetails(id.clone())));
    assert!(open(&bench));
    bench.send(Message::Activity(ActivityMsg::ToggleDetails(id.clone())));
    assert!(!open(&bench));
}

/// The engine lets go of its oldest ends; the lines' open details go too.
#[test]
fn the_details_of_an_action_the_engine_forgot_are_forgotten() {
    let mut bench = bench();
    let first = queued(&mut bench);
    let waiting: Vec<ActionId> = (0..crate::planner::engine::FINISHED_KEPT + 2)
        .map(|_| queued(&mut bench))
        .collect();
    bench.send(Message::Activity(ActivityMsg::ToggleDetails(
        waiting[0].clone(),
    )));
    bench.send(Message::Activity(ActivityMsg::ToggleDetails(
        waiting.last().unwrap().clone(),
    )));
    assert!(bench.app.activity.details_open(&waiting[0]));
    // Each cancelled one is an end; past the 50 kept, the oldest goes.
    for id in &waiting {
        bench.send(Message::Action(ActionMsg::Cancel(id.clone())));
    }
    assert!(bench.app.actions.get(&waiting[0]).is_none());
    assert!(!bench.app.activity.details_open(&waiting[0]));
    assert!(bench.app.activity.details_open(waiting.last().unwrap()));
    assert!(bench.app.actions.get(&first).is_some());
}

#[test]
fn the_closing_question_leads_to_activity_and_stops_nothing() {
    let mut bench = bench();
    bench.app.look.activity = Mode::Sheet;
    let id = queued(&mut bench);
    bench.app.closing = Closing::Asking;
    bench.send(Message::Close(CloseMsg::Activity));
    assert_eq!(bench.app.closing, Closing::Idle);
    assert!(bench.app.activity.sheet);
    assert!(!bench
        .app
        .actions
        .get(&id)
        .unwrap()
        .action
        .state()
        .is_final());
}

#[test]
fn a_stale_activity_answer_does_nothing() {
    for closing in [Closing::Idle, Closing::Stopping] {
        let mut bench = bench();
        bench.app.look.activity = Mode::Sheet;
        bench.app.closing = closing;
        bench.send(Message::Close(CloseMsg::Activity));
        assert_eq!(bench.app.closing, closing);
        assert!(!bench.app.activity.sheet);
    }
}

fn drawn(bench: &Bench) -> Simulator<'_, Message> {
    Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 800.0),
        bench.app.view(bench.app.window_id),
    )
}

/// What a task did to the window as drawn now.
struct Ran {
    /// The messages it ended in.
    messages: Vec<Message>,
    /// The id of the Tab stop that holds the focus after it, if any.
    focused: Option<iced::widget::Id>,
    /// What it wrote to the clipboard.
    copied: Vec<String>,
}

/// Runs `task` on the window as drawn now, as the runtime runs one: each
/// widget operation over the screen until it chains no more, its outputs
/// kept, its clipboard writes noted. Anything else it asks fails the test.
fn run(bench: &Bench, task: Task<Message>) -> Ran {
    use iced::advanced::widget::operation::{Focusable, Outcome};
    use iced::advanced::widget::Operation;
    use iced_test::core::renderer::Headless;
    use iced_test::futures::futures::executor::block_on;
    use iced_test::runtime::user_interface::{Cache, UserInterface};
    use iced_test::runtime::{clipboard, task, Action};

    /// The id of the focused Tab stop.
    struct Focused(Option<iced::widget::Id>);

    impl Operation for Focused {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn focusable(
            &mut self,
            id: Option<&iced::widget::Id>,
            _bounds: iced::Rectangle,
            state: &mut dyn Focusable,
        ) {
            if state.is_focused() {
                self.0 = id.cloned();
            }
        }
    }

    let mut renderer = block_on(<iced::Renderer as Headless>::new(
        iced::Font::DEFAULT,
        iced::Pixels(14.0),
        None,
    ))
    .expect("a headless renderer");
    let mut screen = UserInterface::build(
        bench.app.view(bench.app.window_id),
        iced::Size::new(1200.0, 800.0),
        Cache::default(),
        &mut renderer,
    );
    let mut ran = Ran {
        messages: Vec::new(),
        focused: None,
        copied: Vec::new(),
    };
    if let Some(mut actions) = task::into_stream(task) {
        while let Some(action) = block_on(actions.next()) {
            match action {
                Action::Output(message) => ran.messages.push(message),
                Action::Widget(operation) => {
                    let mut next = Some(operation);
                    while let Some(mut operation) = next.take() {
                        screen.operate(&renderer, operation.as_mut());
                        if let Outcome::Chain(chained) = operation.finish() {
                            next = Some(chained);
                        }
                    }
                }
                Action::Clipboard(clipboard::Action::Write { contents, .. }) => {
                    ran.copied.push(contents);
                }
                _ => panic!("the task asks the runtime for something else"),
            }
        }
    }
    let mut focused = Focused(None);
    screen.operate(&renderer, &mut focused);
    ran.focused = focused.0;
    ran
}

#[test]
fn the_question_offers_the_activity() {
    let mut bench = bench();
    at_the_point_of_no_return(&mut bench);
    bench.app.closing = Closing::Asking;
    let mut ui = drawn(&bench);
    ui.click("See activity").unwrap();
    let sent: Vec<Message> = ui.into_messages().collect();
    assert!(sent
        .iter()
        .any(|message| matches!(message, Message::Close(CloseMsg::Activity))));
}

#[test]
fn the_label_style_indicator_is_a_button_in_the_header() {
    let mut bench = bench();
    bench.app.look.activity_badge = BadgeStyle::Label;
    queued(&mut bench);
    let mut ui = drawn(&bench);
    ui.click("1 in progress").unwrap();
    let sent: Vec<Message> = ui.into_messages().collect();
    assert!(sent
        .iter()
        .any(|message| matches!(message, Message::Navigate(Route::Activity, None))));
}

/// In either style, nothing to say draws no indicator at all, and the
/// same window with an action under way draws one.
#[test]
fn no_indicator_is_drawn_when_there_is_nothing_to_say() {
    for style in [BadgeStyle::Ring, BadgeStyle::Label] {
        let mut bench = bench();
        bench.app.look.activity_badge = style;
        assert!(drawn(&bench).find(indicator_id()).is_err(), "{style:?}");
        queued(&mut bench);
        assert!(drawn(&bench).find(indicator_id()).is_ok(), "{style:?}");
    }
}

#[test]
fn the_sidebar_variant_adds_its_entry_at_the_foot() {
    let mut bench = bench();
    {
        let mut ui = drawn(&bench);
        assert!(ui.find("Activity").is_err());
    }
    bench.app.look.activity = Mode::Sidebar;
    let mut ui = drawn(&bench);
    ui.click("Activity").unwrap();
    let sent: Vec<Message> = ui.into_messages().collect();
    assert!(sent
        .iter()
        .any(|message| matches!(message, Message::Navigate(Route::Activity, None))));
}

#[test]
fn the_running_review_offers_to_keep_going_in_the_background() {
    let (mut bench, _script) = Bench::scripted();
    bench.app.look.review = review::Layout::Progress;
    let (subject, plan) = (bench.subject(), bench.plan());
    let id = bench
        .app
        .reviews
        .start_ready("VLC".into(), Level::Basic, subject, plan);
    bench.send(Message::Action(ActionMsg::Confirm(id)));
    assert_eq!(bench.count(), 1);
    let mut ui = drawn(&bench);
    ui.click("Continue in the background").unwrap();
    let sent: Vec<Message> = ui.into_messages().collect();
    assert!(sent
        .iter()
        .any(|message| matches!(message, Message::Activity(ActivityMsg::Open))));
}

#[test]
fn a_review_not_confirmed_has_no_such_button() {
    let mut bench = bench();
    let (subject, plan) = (bench.subject(), bench.plan());
    bench
        .app
        .reviews
        .start_ready("VLC".into(), Level::Basic, subject, plan);
    let mut ui = drawn(&bench);
    assert!(ui.find("Continue in the background").is_err());
}

#[test]
fn the_sheet_variant_draws_the_session_over_the_page() {
    let mut bench = bench();
    bench.app.look.activity = Mode::Sheet;
    failed(&mut bench);
    bench.send(Message::Activity(ActivityMsg::OpenSheet));
    let mut ui = drawn(&bench);
    assert!(ui.find("Activity").is_ok(), "the sheet's title");
    assert!(ui.find("FINISHED").is_ok(), "the end it lists");
}
