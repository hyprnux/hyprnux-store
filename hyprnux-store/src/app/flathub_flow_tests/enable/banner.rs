//! The banner that keeps the Flathub offer: once the card
//! was put aside while Flatpak or Flathub is still missing, Discover (that
//! page alone) carries one slim line with « Activer », which sends exactly
//! what the card's main button sends. It goes as soon as Flathub is there,
//! and the `flathub-offer=card-only` variant has none.
//!
//! The window is the same bench as the card's tests (a sandbox system whose
//! fixture runner answers only the argv it was given); the whole window is
//! drawn with the headless simulator and read as a person reads it: the
//! words that are on the page, and the message a press on a word sends.

use iced_test::Simulator;

use super::*;
use crate::cli::Command;
use crate::ui::welcome::banner::Banner;
use crate::ui::welcome::Offer;

/// What the banner says in English, and its button.
const LINE: &str = "More apps with Flathub: the Store can install everything for you.";
const BUTTON: &str = "Turn on";

/// The whole window at `route`, drawn.
fn drawn(world: &mut World, route: Route) -> Simulator<'_, Message> {
    world.bench.app.browsing = Browsing::new(History::new(route));
    Simulator::with_size(
        iced::Settings::default(),
        iced::Size::new(1200.0, 800.0),
        world.bench.app.view(world.bench.app.window_id),
    )
}

/// Whether the window at `route` shows `text`.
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

/// The one card message a press on `text` sent.
fn card_message(sent: Vec<Message>) -> FlathubMsg {
    let [Message::Flathub(msg)] = <[Message; 1]>::try_from(sent).expect("one message") else {
        panic!("a message of the card");
    };
    msg
}

/// Every screen but Discover and an app's page.
fn other_routes() -> Vec<Route> {
    vec![
        Route::Category(crate::catalog::categories::Category::Internet),
        Route::Installed,
        Route::Updates,
        Route::System,
        Route::Activity,
        Route::Search,
    ]
}

/// A system whose Flatpak is installed from the card, Flathub's add refused:
/// the card for « Flatpak installed, Flathub not added », its try failed.
fn flatpak_installed_flathub_failed() -> World {
    let mut world = without_flatpak();
    world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(true);
    let id = world.enable_and_confirm();
    world.install_flatpak();
    let found = flathub_message(world.end(&id, Event::Done(Ok(Ended::default()))));
    world.bench.app.flathub_ui.file_root = FileRoot {
        root: std::path::PathBuf::from("/nonexistent/hyprnux-store-test-file-root"),
        owner: 0,
    };
    let adding = world.bench.app.flathub(found);
    world.press(flathub_message(messages(adding)));
    let card = world.card().expect("the card stays");
    assert_eq!(card.variant, CardVariant::FlatpakInstalled);
    assert!(card.failed && !card.busy);
    world
}

/// After « Pas maintenant », on a system without Flatpak, Discover shows
/// the banner and no other page does; while the card is there (not put
/// aside) there is no banner anywhere. Fails on a banner over the card, a
/// banner on any page but Discover, or no banner after the refusal.
#[test]
fn after_not_now_discover_shows_the_banner_and_no_other_page_does() {
    let mut world = without_flatpak();
    assert!(world.card().is_some());
    assert_eq!(world.bench.app.flathub_banner(), None);
    assert!(!shows(&mut world, Route::Discover, LINE));

    assert_eq!(world.press(FlathubMsg::NotNow), 1);
    assert_eq!(world.answer(), Some(Answer::Declined));
    assert_eq!(world.card(), None);
    assert_eq!(
        world.bench.app.flathub_banner(),
        Some(Banner {
            variant: CardVariant::NoFlatpak,
            busy: false,
            failed: false,
        })
    );
    assert!(shows(&mut world, Route::Discover, LINE));
    assert!(shows(&mut world, Route::Discover, BUTTON));
    for route in other_routes() {
        assert!(!shows(&mut world, route.clone(), LINE), "{route:?}");
        assert!(!shows(&mut world, route.clone(), BUTTON), "{route:?}");
    }
    let app_page = Route::App(world.bench.item());
    assert!(!shows(&mut world, app_page, LINE));
    // The card does not come back with it, nor does the banner ask for
    // anything by being drawn.
    assert_eq!(world.card(), None);
    assert_eq!(world.bench.count(), 0);
    assert!(world.argvs().is_empty());
}

/// Escape puts the card aside for this run and keeps nothing: the banner
/// shows over Discover now, and at the next launch the card is back (no
/// banner). Fails on a banner that outlives the launch it was made in, or
/// an answer written by Escape.
#[test]
fn escape_puts_the_card_aside_for_the_run_and_the_banner_takes_over() {
    let mut world = launch(Setup::nowhere());
    assert_eq!(world.press(FlathubMsg::Dismiss), 0);
    assert_eq!(world.card(), None);
    assert_eq!(world.answer(), None);
    assert_eq!(
        world
            .bench
            .app
            .flathub_banner()
            .map(|banner| banner.variant),
        Some(CardVariant::Standard)
    );
    assert!(shows(&mut world, Route::Discover, LINE));
    let next = world.relaunch();
    assert!(next.app.flathub_card().is_some());
    assert_eq!(next.app.flathub_banner(), None);
}

/// A kept « no » is still an offer at the next launch: no card, and the
/// banner. Any other kept answer (Flathub was added, or a source that is
/// not Flathub) is not a refusal and brings no banner, even when Flathub
/// has gone since. Fails on a banner that nags after an add, or none after
/// a refusal.
#[test]
fn a_kept_no_brings_the_banner_at_the_next_launch_and_no_other_answer_does() {
    let world = launch(Setup::nowhere());
    for (answer, banner) in [
        (Answer::Declined, Some(CardVariant::Standard)),
        (Answer::Added, None),
        (Answer::AddedUnverified, None),
    ] {
        flathub_offer::write(&world.state, &OfferRecord { answer, at: 1 }).unwrap();
        let next = world.relaunch();
        assert_eq!(next.app.flathub_card(), None, "{answer:?}");
        assert_eq!(
            next.app.flathub_banner().map(|banner| banner.variant),
            banner,
            "{answer:?}"
        );
    }
    // Without Flatpak too.
    let (bench, _script) = Bench::scripted();
    let world = launch_on(
        Setup {
            missing: true,
            ..Setup::nowhere()
        },
        bench,
    );
    flathub_offer::write(
        &world.state,
        &OfferRecord {
            answer: Answer::Declined,
            at: 1,
        },
    )
    .unwrap();
    let next = world.relaunch();
    assert_eq!(
        next.app.flathub_banner().map(|banner| banner.variant),
        Some(CardVariant::NoFlatpak)
    );
}

/// The banner's button sends exactly what the card's main button sends, in
/// both states, and the window answers it as it answers the card's: without
/// Flatpak, the normal review of Flatpak's install and nothing queued; with
/// Flatpak, Flathub's add, once. Fails on a banner that adds a message or
/// an action of its own.
#[test]
fn the_banner_button_does_what_the_cards_main_button_does_in_both_states() {
    // Without Flatpak: the card's button, then the banner's.
    let mut card_world = without_flatpak();
    let from_card = card_message(press_on(
        &mut card_world,
        Route::Discover,
        "Turn on Flatpak",
    ));
    assert!(matches!(from_card, FlathubMsg::Enable), "{from_card:?}");

    let mut world = without_flatpak();
    world.press(FlathubMsg::NotNow);
    let from_banner = card_message(press_on(&mut world, Route::Discover, BUTTON));
    assert_eq!(format!("{from_banner:?}"), format!("{from_card:?}"));
    // The window answers it: the review of Flatpak alone, queued by nothing.
    world.bench.send(Message::Flathub(from_banner));
    let open = world.bench.app.reviews.open().expect("the review opens");
    assert_eq!(open.intent(), &Intent::Install(vec![flatpak_package()]));
    assert_eq!(open.asked().1, Origin::Enabler(Enabler::Flatpak));
    assert_eq!(world.bench.count(), 0);
    assert!(world.argvs().is_empty());

    // Flatpak there, Flathub not: « Ajouter Flathub » on the card, the same
    // add from the banner, once, as the person.
    let mut card_world = launch(Setup::nowhere());
    let from_card = card_message(press_on(
        &mut card_world,
        Route::Discover,
        "Add Flathub (recommended)",
    ));
    assert!(matches!(from_card, FlathubMsg::Add), "{from_card:?}");

    let mut world = launch(Setup::nowhere());
    world.press(FlathubMsg::NotNow);
    let from_banner = card_message(press_on(&mut world, Route::Discover, BUTTON));
    assert_eq!(format!("{from_banner:?}"), format!("{from_card:?}"));
    assert_eq!(
        world.ran(&FlatpakArgv::AddFlathub),
        0,
        "a press is not a run"
    );
    world.bench.send(Message::Flathub(from_banner));
    assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 1);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Adding);
    assert_eq!(world.ran(&for_everyone()), 0);

    // Flatpak installed from the card and Flathub failed: the banner offers
    // Flathub's part alone, as the card does: no review, no second install.
    let mut world = flatpak_installed_flathub_failed();
    world.press(FlathubMsg::NotNow);
    assert_eq!(
        world.bench.app.flathub_banner(),
        Some(Banner {
            variant: CardVariant::FlatpakInstalled,
            busy: false,
            failed: false,
        }),
        "put aside, the old failure is not shown again"
    );
    world.bench.app.flathub_ui.file_root = world.file_root.clone();
    world.flathub_written(true);
    let from_banner = card_message(press_on(&mut world, Route::Discover, BUTTON));
    assert!(matches!(from_banner, FlathubMsg::Add), "{from_banner:?}");
    let adding = world.bench.app.flathub(from_banner);
    assert!(world.bench.app.reviews.open().is_none());
    assert_eq!(world.bench.count(), 1, "no second install");
    assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 1);
    world.press(flathub_message(messages(adding)));
    assert_eq!(world.answer(), Some(Answer::Added));
    assert_eq!(world.bench.app.flathub_banner(), None);
}

/// The banner goes where the card would not show: Flathub the person's (in
/// any of the shapes the card's tests list), however the offer was put
/// aside; and once an add ended on Flathub the banner does not come back
/// over the sources that still say « missing ». Fails on a banner over a
/// Flathub that is there, or a flash of it after a good add.
#[test]
fn the_banner_goes_as_soon_as_flathub_is_there() {
    let cases = [
        ("the person's", Setup::with_remotes(REMOTES_FLATHUB)),
        (
            "the person's and the system's",
            Setup {
                system: Some(SYSTEM_FLATHUB),
                ..Setup::with_remotes(REMOTES_FLATHUB)
            },
        ),
        ("switched off", Setup::with_remotes(REMOTES_FLATHUB_OFF)),
        (
            "under another name",
            Setup::with_remotes(REMOTES_FLATHUB_RENAMED),
        ),
        ("another address", Setup::with_remotes(REMOTES_OTHER_URL)),
        ("signatures off", Setup::with_remotes(REMOTES_NO_GPG)),
    ];
    for (label, setup) in cases {
        let mut world = launch(setup);
        // Put aside in this run and as a kept no.
        world.press(FlathubMsg::Dismiss);
        flathub_offer::write(
            &world.state,
            &OfferRecord {
                answer: Answer::Declined,
                at: 1,
            },
        )
        .unwrap();
        assert_eq!(world.bench.app.flathub_banner(), None, "{label}");
        assert!(!shows(&mut world, Route::Discover, LINE), "{label}");
        let next = world.relaunch();
        assert_eq!(next.app.flathub_banner(), None, "{label}");
        assert_eq!(next.app.flathub_card(), None, "{label}");
    }

    // An add that ends on Flathub: the banner is gone at once, though the
    // sources the window holds still say « missing » until it reads again.
    let mut world = launch(Setup::nowhere());
    world.press(FlathubMsg::NotNow);
    assert!(world.bench.app.flathub_banner().is_some());
    assert_eq!(world.press(FlathubMsg::Add), 1);
    let waiting = world.bench.app.flathub_banner().expect("it waits");
    assert!(waiting.busy);
    world.press(added(Ok(user())));
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Finishing);
    assert_eq!(world.bench.app.flathub_banner(), None);
    assert!(!shows(&mut world, Route::Discover, LINE));
}

/// While the work runs the banner says so (the card's own line) and has no
/// button, so a second press is not possible; a message nobody drew does
/// nothing. A try that failed is said in the card's words, with the button
/// to try again. Fails on a button that answers while the work runs, or a
/// failure nobody sees.
#[test]
fn the_banner_says_the_work_under_way_and_a_failure() {
    let mut world = without_flatpak();
    world.press(FlathubMsg::NotNow);
    let id = world.enable_and_confirm();
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Installing);
    assert_eq!(
        world.bench.app.flathub_banner(),
        Some(Banner {
            variant: CardVariant::NoFlatpak,
            busy: true,
            failed: false,
        })
    );
    assert!(shows(&mut world, Route::Discover, "Installing Flatpak…"));
    assert!(!shows(&mut world, Route::Discover, BUTTON));
    assert!(!shows(&mut world, Route::Discover, LINE));
    for msg in [FlathubMsg::Enable, FlathubMsg::Add, FlathubMsg::NotNow] {
        assert_eq!(world.press(msg), 0);
    }
    assert_eq!(world.bench.count(), 1);

    // The install fails: said on the banner, which asks again.
    let ended = world.end(&id, Event::Done(Err(StoreError::JobLost)));
    assert!(ended.is_empty(), "{ended:?}");
    assert_eq!(
        world.bench.app.flathub_banner(),
        Some(Banner {
            variant: CardVariant::NoFlatpak,
            busy: false,
            failed: true,
        })
    );
    let said = "Flatpak could not be installed. You can try again.";
    assert!(shows(&mut world, Route::Discover, said));
    assert!(!shows(&mut world, Route::Discover, LINE));
    let again = card_message(press_on(&mut world, Route::Discover, BUTTON));
    assert!(matches!(again, FlathubMsg::Enable), "{again:?}");
    assert!(!shows(&mut world, Route::Updates, said));
}

/// `--variant flathub-offer=card-only`: no banner after « Pas maintenant »,
/// nor at the next launch after a kept no, and the messages the banner would
/// send do nothing since nothing was drawn for them. The default is the
/// banner. The pick is read from the command line as the window reads it.
/// Fails on a banner under `card-only`, or a window that ignores the pick.
#[test]
fn the_card_only_variant_shows_no_banner() {
    let look = |line: &[&str]| {
        let args: Vec<String> = line.iter().map(|word| word.to_string()).collect();
        match crate::cli::parse(&args) {
            Ok(Command::Run(options)) => Look::of(&options.variants),
            other => panic!("a run, got {other:?}"),
        }
    };
    assert_eq!(look(&[]).flathub_offer, Offer::Banner);
    assert_eq!(Look::default().flathub_offer, Offer::Banner);
    #[cfg(debug_assertions)]
    {
        assert_eq!(
            look(&["--variant", "flathub-offer=banner"]).flathub_offer,
            Offer::Banner
        );
        assert_eq!(
            look(&["--variant", "flathub-offer=card-only"]).flathub_offer,
            Offer::CardOnly
        );
    }

    let mut world = without_flatpak();
    world.bench.app.look.flathub_offer = Offer::CardOnly;
    world.press(FlathubMsg::NotNow);
    assert_eq!(world.card(), None);
    assert_eq!(world.bench.app.flathub_banner(), None);
    assert!(!shows(&mut world, Route::Discover, LINE));
    assert!(!shows(&mut world, Route::Discover, BUTTON));
    // Nobody drew a button: its message does nothing.
    for msg in [FlathubMsg::Enable, FlathubMsg::Add] {
        assert_eq!(world.press(msg), 0);
    }
    assert!(world.bench.app.reviews.open().is_none());
    assert_eq!(world.bench.count(), 0);

    // At the next launch, over a kept no: still nothing.
    let mut next = world.relaunch();
    next.app.look.flathub_offer = Offer::CardOnly;
    assert_eq!(next.app.flathub_card(), None);
    assert_eq!(next.app.flathub_banner(), None);
    // The same launch with the default look has the banner.
    let next = world.relaunch();
    assert!(next.app.flathub_banner().is_some());
}
