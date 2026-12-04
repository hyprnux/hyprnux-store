//! The Sources screen: reached from the sidebar's foot and by
//! the `sources` action; it lists what the detection found, offers Flatpak
//! while it is absent (the Flathub card's own install, then Flathub), even
//! after a kept « added », and opens Settings on its Sources page through
//! the process seam's fixture: no test starts the real Settings.
//!
//! Same bench as the card's tests; the window is drawn with the headless
//! simulator and read as a person reads it.

use iced_test::Simulator;

use super::*;
use crate::link::{self, OpenRequest};
use crate::process::SETTINGS_SOURCES_ARGS;
use crate::ui::sources::{AddFlatpak, SettingsNote, SourcesMsg};

/// What the screen says in English.
const ADD: &str = "Turn on Flatpak";
const NOTHING: &str = "Nothing to add for now.";
const HINT: &str = "To choose your sources: Settings › Sources";
const MANAGE: &str = "Manage sources";
const SNAP: &str = "Snap: not offered here. It needs system setup that the Store does not do.";

/// The whole window at `route`, drawn.
fn drawn(world: &mut World, route: Route) -> Simulator<'_, Message> {
    world.bench.app.browsing = Browsing::new(History::new(route));
    Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 800.0),
        world.bench.app.view(world.bench.app.window_id),
    )
}

fn shows(world: &mut World, route: Route, text: &str) -> bool {
    drawn(world, route).find(text).is_ok()
}

/// What a press on `text` sends, in the window at `route`.
fn press_on(world: &mut World, route: Route, text: &str) -> Vec<Message> {
    let mut ui = drawn(world, route.clone());
    ui.click(text)
        .unwrap_or_else(|why| panic!("{text:?} cannot be pressed at {route:?}: {why:?}"));
    ui.into_messages().collect()
}

/// The screen entered from Discover, as the sidebar's press or a link
/// ends: what that started.
fn enter(world: &mut World, movement: Move) -> Vec<Message> {
    world.bench.app.browsing = Browsing::new(History::new(Route::Discover));
    messages(world.bench.app.update(Message::Left(movement, None)))
}

/// A Flatpak removed after Flathub was added: the card kept « added ».
fn kept_added(world: &World) {
    flathub_offer::write(
        &world.state,
        &OfferRecord {
            answer: Answer::Added,
            at: 1,
        },
    )
    .unwrap();
}

/// Settings started by `fixture`, as the window's.
fn settings_by(world: &mut World, fixture: &Arc<FixtureExec>) {
    world.bench.app.sources_screen =
        super::super::super::sources_flow::SourcesScreen::new(Exec::Fixture(Arc::clone(fixture)));
}

/// The offer the screen shows for a Flatpak to turn on, nothing under way.
fn turn_on() -> Option<AddFlatpak> {
    Some(AddFlatpak {
        button: keys::WELCOME_FLATPAK_ENABLE,
        busy: None,
        failed: None,
    })
}

/// The sidebar's foot leads to the screen, which lights its entry; the
/// `sources` action opens it as a link (no longer kept for later). Fails
/// on no entry, an entry that goes elsewhere, or an action that opens
/// nothing.
#[test]
fn the_sidebar_and_the_sources_action_reach_the_screen() {
    let mut world = launch(Setup::nowhere());
    let sent = press_on(&mut world, Route::Discover, "Sources");
    assert!(
        sent.iter()
            .any(|message| matches!(message, Message::Navigate(Route::Sources, None))),
        "the foot's entry"
    );
    enter(&mut world, Move::To(Route::Sources, None));
    assert_eq!(*world.bench.app.browsing.route(), Route::Sources);
    assert!(shows(&mut world, Route::Sources, HINT));

    // The action another launch sends, as the bus reads it, lands here.
    let link::Action::Open(request) = link::action(link::ACTION_SOURCES, None) else {
        panic!("the sources action opens a page");
    };
    assert_eq!(request, OpenRequest::Sources);
    assert_eq!(super::super::super::page_of(&request), Some(Route::Sources));
    enter(
        &mut world,
        Move::Link(Box::new(Move::To(Route::Sources, None))),
    );
    assert_eq!(*world.bench.app.browsing.route(), Route::Sources);
    // A link names the page and nothing else: nothing queued, nothing run.
    assert_eq!(world.bench.count(), 0);
    assert!(only_the_detection_ran(&world));
}

/// Flatpak present: listed among the sources, not offered. Fails on an
/// offer to add what is there.
#[test]
fn flatpak_present_is_listed_and_not_offered() {
    let mut world = launch(Setup::nowhere());
    let page = world.bench.app.sources_page();
    assert!(page
        .present
        .as_ref()
        .is_some_and(|present| present.contains(&SourceId::Flatpak)));
    assert_eq!(page.flatpak, None);
    assert!(shows(&mut world, Route::Sources, "Flatpak"));
    assert!(shows(&mut world, Route::Sources, NOTHING));
    assert!(!shows(&mut world, Route::Sources, ADD));
}

/// Flatpak absent: the screen offers it with the card's words, and its
/// press is the card's: the review of Flatpak's install alone, under the
/// enabler origin; only that review's confirm queues, and the offer waits
/// while it runs. Fails on no offer, a press that queues, or another
/// review.
#[test]
fn without_flatpak_the_screen_offers_it_and_its_press_opens_the_same_review() {
    let mut world = without_flatpak();
    // The card put aside, so the screen's button is the only one drawn.
    world.press(FlathubMsg::Dismiss);
    assert_eq!(world.bench.app.sources_page().flatpak, turn_on());
    let sent = press_on(&mut world, Route::Sources, ADD);
    assert!(matches!(
        <[Message; 1]>::try_from(sent),
        Ok([Message::Sources(SourcesMsg::AddFlatpak)])
    ));

    world.bench.send(Message::Sources(SourcesMsg::AddFlatpak));
    let open = world.bench.app.reviews.open().expect("the review opens");
    assert_eq!(open.intent(), &Intent::Install(vec![flatpak_package()]));
    let (intent, origin) = open.asked();
    assert_eq!(intent, Enabler::Flatpak.intent());
    assert_eq!(origin, Origin::Enabler(Enabler::Flatpak));
    assert_eq!(world.bench.count(), 0, "a press queues nothing");

    let review = open.id();
    let plan = world.bench.plan();
    world.bench.send(Message::Action(ActionMsg::Planned(
        review,
        Arc::new(Ok(plan)),
    )));
    world
        .bench
        .send(Message::Action(ActionMsg::Confirm(review)));
    assert_eq!(world.bench.count(), 1);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Installing);
    let waiting = world
        .bench
        .app
        .sources_page()
        .flatpak
        .expect("still offered");
    assert_eq!(waiting.busy, Some(keys::WELCOME_FLATPAK_INSTALLING));
    // A second press while it installs does nothing.
    world.bench.send(Message::Sources(SourcesMsg::AddFlatpak));
    assert_eq!(world.bench.count(), 1);
    assert!(
        world.argvs().is_empty(),
        "no Flatpak run before its install"
    );
}

/// The gap the Sources screen closes: Flathub was added (the card kept « added »),
/// then Flatpak was removed. No card, no banner, and the card's own press
/// is refused; the screen offers Flatpak again, and the whole flow
/// follows: the review, the install's end, the detection again, then
/// Flathub. Fails without the fix: nothing anywhere offers Flatpak back.
#[test]
fn a_kept_added_with_flatpak_absent_is_offered_again_and_the_flow_follows() {
    let mut world = without_flatpak();
    kept_added(&world);
    world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(false);
    assert_eq!(world.card(), None, "the card keeps its answer");
    assert_eq!(world.bench.app.flathub_banner(), None);
    assert_eq!(
        world.press(FlathubMsg::Enable),
        0,
        "the card's press is refused"
    );
    assert!(world.bench.app.reviews.open().is_none());

    assert_eq!(world.bench.app.sources_page().flatpak, turn_on());
    assert!(shows(&mut world, Route::Sources, ADD));
    let sent = press_on(&mut world, Route::Sources, ADD);
    let [message] = <[Message; 1]>::try_from(sent).expect("one message");
    world.bench.send(message);
    let open = world.bench.app.reviews.open().expect("the review opens");
    assert_eq!(open.asked().1, Origin::Enabler(Enabler::Flatpak));
    let review = open.id();
    let plan = world.bench.plan();
    world.bench.send(Message::Action(ActionMsg::Planned(
        review,
        Arc::new(Ok(plan)),
    )));
    world
        .bench
        .send(Message::Action(ActionMsg::Confirm(review)));
    let id = world
        .bench
        .app
        .flathub_ui
        .installing
        .clone()
        .expect("the flow follows the install");

    // Its end detects Flatpak again (no timer), then adds Flathub.
    world.install_flatpak();
    let ended = world.end(&id, Event::Done(Ok(Ended::default())));
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Detecting);
    let found = flathub_message(ended);
    world.flathub_written(false);
    let adding = world.bench.app.flathub(found);
    assert!(matches!(world.detection(), Some(Detection::Present(_))));
    assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 1);
    world.press(flathub_message(messages(adding)));
    assert_eq!(world.answer(), Some(Answer::Added));
    assert_eq!(
        world.bench.app.sources_page().flatpak,
        None,
        "nothing left to add"
    );
    assert_eq!(world.bench.count(), 1, "one install");
}

/// Opening the screen detects an absent Flatpak once more, with the
/// sources' probe and no timer: one installed meanwhile is listed and no
/// longer offered, and nothing is added. Fails on a stale offer, or an add
/// that nobody asked for.
#[test]
fn opening_the_screen_detects_flatpak_again_and_adds_nothing() {
    let mut world = without_flatpak();
    world.press(FlathubMsg::Dismiss);
    world.install_flatpak();
    let detected = enter(&mut world, Move::To(Route::Sources, None));
    assert_eq!(world.ran(&FlatpakArgv::Remotes), 1, "detected again, once");
    let mut found = detected.into_iter().filter_map(|message| match message {
        Message::Sources(SourcesMsg::FlatpakDetected(found)) => Some(found),
        _ => None,
    });
    let found = found.next().expect("the detection's end");
    assert!(found.is_some(), "Flatpak found");
    world
        .bench
        .send(Message::Sources(SourcesMsg::FlatpakDetected(found)));
    assert!(matches!(world.detection(), Some(Detection::Present(_))));
    let page = world.bench.app.sources_page();
    assert_eq!(page.flatpak, None);
    assert!(page
        .present
        .is_some_and(|present| present.contains(&SourceId::Flatpak)));
    assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 0, "nothing added");
    assert_eq!(world.answer(), None);
    assert_eq!(world.bench.count(), 0);

    // Still absent: the end changes nothing, and the offer stays.
    let mut world = without_flatpak();
    let detected = enter(&mut world, Move::To(Route::Sources, None));
    for message in detected {
        world.bench.send(message);
    }
    assert!(matches!(world.detection(), Some(Detection::Absent(_))));
    assert_eq!(world.bench.app.sources_page().flatpak, turn_on());
}

/// Basic says nothing of the other managers; Advanced names Snap, apt and
/// AppImage, each with its reason. Fails on a manager named in Basic or a
/// reason missing in Advanced.
#[test]
fn advanced_shows_the_three_reasons_and_basic_does_not() {
    let mut world = launch(Setup::nowhere());
    world.bench.app.level = Level::Basic;
    for other in [
        SNAP,
        "apt: not available on this system.",
        "AppImage: coming later.",
    ] {
        assert!(!shows(&mut world, Route::Sources, other), "{other}");
    }
    world.bench.app.level = Level::Advanced;
    for other in [
        SNAP,
        "apt: not available on this system.",
        "AppImage: coming later.",
    ] {
        assert!(shows(&mut world, Route::Sources, other), "{other}");
    }
}

/// « Gérer les sources » starts Settings through the seam with the fixed
/// program and argv, and nothing else; Settings missing, there is no
/// button and the plain text stays, and a press then starts nothing. The
/// Settings the Store opened still open is said. Fails on another program
/// or argv, a start without Settings, or a button that stays.
#[test]
fn manage_sources_opens_settings_on_its_page_through_the_seam() {
    let mut world = launch(Setup::nowhere());
    let fixture = FixtureExec::new().into_shared();
    settings_by(&mut world, &fixture);
    assert!(shows(&mut world, Route::Sources, HINT));
    let sent = press_on(&mut world, Route::Sources, MANAGE);
    let [message] = <[Message; 1]>::try_from(sent).expect("one message");
    assert!(matches!(
        message,
        Message::Sources(SourcesMsg::OpenSettings)
    ));
    world.bench.send(message);
    let mut wanted = vec![OsString::from("/usr/bin/hyprnux-settings")];
    wanted.extend(SETTINGS_SOURCES_ARGS.iter().map(OsString::from));
    assert_eq!(fixture.settings_opened(), [wanted]);
    assert_eq!(SETTINGS_SOURCES_ARGS, ["--page", "store-sources"]);
    assert_eq!(world.bench.app.sources_page().note, None);
    assert_eq!(fixture.runs(), 0, "no call ran");
    assert_eq!(world.bench.count(), 0);

    // Settings missing: no button, the plain text stays, nothing starts.
    let missing = FixtureExec::new().without_settings().into_shared();
    settings_by(&mut world, &missing);
    assert!(!world.bench.app.sources_page().settings);
    assert!(!shows(&mut world, Route::Sources, MANAGE));
    assert!(shows(&mut world, Route::Sources, HINT));
    world.bench.send(Message::Sources(SourcesMsg::OpenSettings));
    assert!(missing.settings_opened().is_empty());

    // The refusing runner: the button shows (it has nothing missing), a
    // press says Settings did not open.
    world.bench.app.sources_screen =
        super::super::super::sources_flow::SourcesScreen::new(Exec::Refuse);
    world.bench.send(Message::Sources(SourcesMsg::OpenSettings));
    assert_eq!(
        world.bench.app.sources_page().note,
        Some(SettingsNote::Failed)
    );
    assert!(shows(
        &mut world,
        Route::Sources,
        "Settings could not open."
    ));
    // Leaving and entering again forgets it.
    enter(&mut world, Move::To(Route::Sources, None));
    assert_eq!(world.bench.app.sources_page().note, None);
}

/// The `sources` variant: by default the sidebar has the Sources entry and
/// Installed has no block; with `sources=installed` the entry is gone, the
/// same content closes Installed, and the `sources` link opens Installed.
/// Fails on an entry that stays, a block that does not show, or a link that
/// opens a screen with no entry.
#[test]
fn the_installed_variant_moves_the_sources_into_installed() {
    use crate::ui::sources::Placement;

    let mut world = launch(Setup::nowhere());
    assert_eq!(world.bench.app.look.sources, Placement::Sidebar);
    assert!(
        shows(&mut world, Route::Discover, "Sources"),
        "sidebar entry"
    );
    assert!(!shows(&mut world, Route::Installed, HINT), "no block");

    world.bench.app.look.sources = Placement::from_variant(Some("installed"));
    assert!(!shows(&mut world, Route::Discover, "Sources"), "no entry");
    assert!(shows(&mut world, Route::Installed, "ADD A SOURCE"));
    assert!(shows(&mut world, Route::Installed, HINT));
    assert!(shows(&mut world, Route::Installed, MANAGE));
    // The `sources` link opens Installed (no scroll): the screen has no
    // entry here. Entering Installed reads what the block shows.
    assert_eq!(Placement::Installed.route(), Route::Installed);
    assert_eq!(Placement::Sidebar.route(), Route::Sources);
    let mut world = without_flatpak();
    world.bench.app.look.sources = Placement::Installed;
    world.press(FlathubMsg::Dismiss);
    world.install_flatpak();
    enter(&mut world, Move::To(Route::Installed, None));
    assert_eq!(world.ran(&FlatpakArgv::Remotes), 1, "detected on entering");
}
