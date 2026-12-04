//! The Flathub card without Flatpak: the card offers to turn
//! Flatpak on, its press opens the normal review of Flatpak's install
//! alone, only that review's confirm queues it, the end of the install
//! detects Flatpak again (no timer), and Flathub is then added with no
//! second card: for everyone when the account may, then for the person. A
//! failure anywhere is said, and nothing claims success.
//!
//! The window is the parent's bench, over a sandbox whose fixture runner
//! answers only the argv it was given. A confirm queues on a scripted
//! runner, whose end each test feeds by hand: nothing reaches pacman,
//! pkexec or the helper here (`pacman_runner::e2e_tests` holds what the
//! helper receives). « Installed » is the fixture no longer declaring the
//! program missing.

use futures_lite::StreamExt;
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::{task, Action};

use super::*;
use crate::actions::{Enabler, Origin};
use crate::backend::flatpak::FLATPAK_PACKAGE;
use crate::backend::traits::Detection;
use crate::planner::engine::Ended;
use crate::sources::FlatpakProbe;

mod banner;
mod sources_screen;

/// The detection's check of the program, which the fixture answers as
/// missing until Flatpak is « installed ».
fn program() -> Call {
    Call {
        program: Program::Flatpak,
        args: &[],
        class: CallClass::LocalRead,
        limits: FlatpakArgv::Remotes.limits(),
    }
}

/// A system without Flatpak, whose confirm queues (a scripted runner).
fn without_flatpak() -> World {
    let (bench, _script) = Bench::scripted();
    launch_on(
        Setup {
            missing: true,
            ..Setup::nowhere()
        },
        bench,
    )
}

/// Flatpak's package, as the code names it.
fn flatpak_package() -> crate::ident::PackageName {
    FLATPAK_PACKAGE.parse().unwrap()
}

/// The run that adds Flathub for everyone.
fn for_everyone() -> FlatpakArgv {
    FlatpakArgv::AddFlathub
        .in_scope(FlatpakInstallation::System)
        .unwrap()
}

/// Every message `task` gives, in order: what the window would be sent.
fn messages(task: Task<Message>) -> Vec<Message> {
    let Some(mut actions) = task::into_stream(task) else {
        return Vec::new();
    };
    let mut messages = Vec::new();
    while let Some(action) = block_on(actions.next()) {
        if let Action::Output(message) = action {
            messages.push(message);
        }
    }
    messages
}

/// The one Flathub message among `messages`.
fn flathub_message(messages: Vec<Message>) -> FlathubMsg {
    let mut found = messages.into_iter().filter_map(|message| match message {
        Message::Flathub(msg) => Some(msg),
        _ => None,
    });
    let msg = found.next().expect("a message of the card");
    assert!(found.next().is_none(), "one message of the card");
    msg
}

impl World {
    /// Presses « Activer Flatpak », then plans and confirms the review it
    /// opened (any plan stands for the sim's): the action queued.
    fn enable_and_confirm(&mut self) -> ActionId {
        self.press(FlathubMsg::Enable);
        let review = self.bench.app.reviews.open().expect("a review").id();
        let plan = self.bench.plan();
        self.bench.send(Message::Action(ActionMsg::Planned(
            review,
            Arc::new(Ok(plan)),
        )));
        self.bench.send(Message::Action(ActionMsg::Confirm(review)));
        self.bench
            .app
            .flathub_ui
            .installing
            .clone()
            .expect("the card follows the install")
    }

    /// Starts action `id`, then ends it with `end`; the messages its end
    /// gives.
    fn end(&mut self, id: &ActionId, end: Event<Ended>) -> Vec<Message> {
        self.bench.feed(
            id,
            Event::Progress(crate::planner::Progress::Step { done: 0, total: 1 }),
        );
        messages(self.bench.app.update(Message::Action(ActionMsg::Event(
            id.clone(),
            Delivery::new(end),
        ))))
    }

    /// Flatpak is on the system now: the detection finds the program.
    fn install_flatpak(&self) {
        self.exec.set_answer(
            program(),
            FixtureAnswer::Error(ExecError::Refused("installed".into())),
        );
    }

    /// What Flathub's add writes, as Flatpak would: the system's config when
    /// `everyone`, and the person's remote.
    fn flathub_written(&self, everyone: bool) {
        if everyone {
            let base = self._settings.root().base().to_owned();
            put(
                &base,
                &base.join("var/lib/flatpak/repo/config"),
                SYSTEM_FLATHUB,
            );
        }
        self.exec
            .set_query(key(&FlatpakArgv::Remotes), output(REMOTES_FLATHUB));
    }

    fn detection(&self) -> Option<Detection> {
        match &self.bench.app.sources {
            SourcesState::Detected(update) => update
                .sources
                .as_ref()
                .ok()?
                .registry()
                .detection(SourceId::Flatpak)
                .cloned(),
            _ => None,
        }
    }
}

/// (a) No `flatpak` program: the card invites to turn Flatpak on, at both
/// levels, with the same « Pas maintenant »; drawing it runs nothing. A
/// window that cannot install the system's apps gets no such card. Fails
/// on no card for a system without Flatpak (the card does not exist then).
#[test]
fn without_flatpak_the_card_invites_to_turn_it_on() {
    let mut world = without_flatpak();
    for level in [Level::Basic, Level::Advanced] {
        world.bench.app.level = level;
        assert_eq!(
            world.card(),
            Some(FlathubCard::new(CardVariant::NoFlatpak, None)),
            "{level:?}"
        );
    }
    assert!(world.argvs().is_empty(), "drawing it runs nothing");
    // « Pas maintenant » is the kept no, as on every card.
    assert_eq!(world.press(FlathubMsg::NotNow), 1);
    assert_eq!(world.answer(), Some(Answer::Declined));
    assert_eq!(world.card(), None);
    assert_eq!(world.relaunch().app.flathub_card(), None);
    // Nothing installs the system's apps here: no card offers it.
    let mut world = without_flatpak();
    world.bench.app.planner = None;
    assert_eq!(world.card(), None);
    assert_eq!(world.press(FlathubMsg::Enable), 0);
}

/// The press opens the normal review of the install of Flatpak's package
/// alone, from the code's constant, under the enabler origin; nothing is
/// queued until that review's confirm, and the card waits while the
/// install runs. A second press, « Pas maintenant » and Escape then do
/// nothing. Fails on an action queued by the press, a review of anything
/// else, or a card that answers while it runs.
#[test]
fn the_press_opens_the_review_of_flatpak_alone_and_only_its_confirm_queues() {
    let mut world = without_flatpak();
    assert_eq!(FLATPAK_PACKAGE, "flatpak");
    assert!(world.press(FlathubMsg::Enable) > 0, "the plan is made");
    let open = world.bench.app.reviews.open().expect("the review opens");
    assert_eq!(open.intent(), &Intent::Install(vec![flatpak_package()]));
    let (intent, origin) = open.asked();
    assert_eq!(intent, Enabler::Flatpak.intent());
    assert_eq!(origin, Origin::Enabler(Enabler::Flatpak));
    assert_eq!(world.bench.count(), 0, "a press queues nothing");
    assert!(!world.card().unwrap().busy);

    let id = world.enable_and_confirm();
    assert_eq!(world.bench.count(), 1);
    let queued = world.bench.app.actions.get(&id).unwrap();
    assert_eq!(
        queued.action.intent(),
        &Intent::Install(vec![flatpak_package()])
    );
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Installing);
    let card = world.card().expect("the card stays while it installs");
    assert!(card.busy && !card.failed && card.variant == CardVariant::NoFlatpak);
    for msg in [FlathubMsg::Enable, FlathubMsg::NotNow, FlathubMsg::Dismiss] {
        assert_eq!(world.press(msg), 0);
    }
    assert!(world.card().is_some());
    assert_eq!(world.bench.count(), 1);
    assert_eq!(world.answer(), None);
    assert!(
        world.argvs().is_empty(),
        "no Flatpak run before its install"
    );
}

/// (c) The install's end detects Flatpak again, by that end's own message
/// (no timer), with the sources' probe; the Flatpak found takes the absent
/// one's place, and Flathub is added with no second card: for everyone
/// first (default « pour tout le monde », an administrator), then for the
/// person. The add's end keeps `added` and the card goes, and a later
/// update of the sources that still says « absent » does not bring it
/// back. Fails on no detection after the end, no add, an add before the
/// everyone's, or a card that stays.
#[test]
fn after_the_install_flatpak_is_detected_again_and_flathub_is_added() {
    let mut world = without_flatpak();
    world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(true);
    let id = world.enable_and_confirm();
    world.install_flatpak();

    let ended = world.end(&id, Event::Done(Ok(Ended::default())));
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Detecting);
    assert_eq!(world.ran(&FlatpakArgv::Remotes), 1, "detected again, once");
    assert!(world.bench.app.flathub_ui.installed);
    let card = world.card().expect("the card waits");
    assert!(card.busy && !card.failed);
    let FlathubMsg::Detected(Some(found)) = flathub_message(ended) else {
        panic!("Flatpak found again");
    };
    assert_eq!(found.flathub(), &FlathubState::Nowhere);

    // What the adds write, for the reads after them.
    world.flathub_written(true);
    let adding = world.bench.app.flathub(FlathubMsg::Detected(Some(found)));
    assert!(matches!(world.detection(), Some(Detection::Present(_))));
    assert!(world.bench.app.flatpak_backend().is_some());
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Adding);
    let adds: Vec<_> = world
        .argvs()
        .into_iter()
        .filter(|argv| *argv == for_everyone().argv() || *argv == FlatpakArgv::AddFlathub.argv())
        .collect();
    assert_eq!(
        adds,
        [for_everyone().argv(), FlatpakArgv::AddFlathub.argv()],
        "everyone's first, then the person's, once each"
    );
    let card = world.card().expect("the card waits");
    assert!(card.busy && card.variant == CardVariant::FlatpakInstalled);

    let added = flathub_message(messages(adding));
    assert!(
        matches!(&added, FlathubMsg::Added(result) if matches!(**result, Ok(FlathubState::User { .. })))
    );
    world.press(added);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Finishing);
    assert_eq!(world.answer(), Some(Answer::Added));
    assert_eq!(world.card(), None);
    assert_eq!(world.bench.app.flathub_ui.alert(), None);
    // One install, nothing queued since.
    assert_eq!(world.bench.count(), 1);

    // The sources' thread detects again only on a change of the settings:
    // an update that still says « absent » keeps the Flatpak found.
    world
        .bench
        .send(Message::SourcesUpdated(Arc::clone(&world.update)));
    assert!(matches!(world.detection(), Some(Detection::Present(_))));
    assert_eq!(world.card(), None);
}

/// Without the right to install for everyone (a standard account, or the
/// person's choice of « Seulement moi »), only the person's Flathub is
/// added: no run for everyone. Fails on a `--system` run for them.
#[test]
fn a_standard_account_adds_only_the_persons_flathub() {
    let only_me = r#"{ "sources": { "flatpak": { "scope": "user" } } }"#;
    for (label, admin, settings) in [
        ("a standard account", false, None),
        ("only me", true, Some(only_me)),
    ] {
        let (bench, _script) = Bench::scripted();
        let mut world = launch_on(
            Setup {
                missing: true,
                settings,
                ..Setup::nowhere()
            },
            bench,
        );
        world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(admin);
        let id = world.enable_and_confirm();
        world.install_flatpak();
        let found = flathub_message(world.end(&id, Event::Done(Ok(Ended::default()))));
        world.flathub_written(false);
        world.press(found);
        assert_eq!(world.ran(&for_everyone()), 0, "{label}");
        assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 1, "{label}");
    }
}

/// (d) An install that failed says so on the card, which offers it again:
/// nothing is detected, added or kept. One cancelled (the password
/// dismissed, a cancel before it started) says nothing and answers again.
/// Fails on a Flatpak run, an answer, or a card that claims anything after
/// an install that did not end well.
#[test]
fn a_failed_install_says_so_and_nothing_follows() {
    let mut world = without_flatpak();
    let id = world.enable_and_confirm();
    let ended = world.end(&id, Event::Done(Err(StoreError::JobLost)));
    assert!(ended.is_empty(), "{ended:?}");
    let card = world.card().expect("the card stays");
    assert_eq!(card.variant, CardVariant::NoFlatpak);
    assert!(card.failed && !card.busy);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Idle);
    assert!(!world.bench.app.flathub_ui.installed);
    assert!(world.argvs().is_empty());
    assert_eq!(world.answer(), None);
    assert!(matches!(world.detection(), Some(Detection::Absent(_))));
    // A forged end of a detection or an add changes nothing.
    assert_eq!(world.press(FlathubMsg::Detected(None)), 0);
    assert_eq!(world.press(added(Ok(user()))), 0);
    assert!(world.card().unwrap().failed);
    // Another try is the review again.
    world.press(FlathubMsg::Enable);
    assert!(world.bench.app.reviews.open().is_some());

    let mut world = without_flatpak();
    let id = world.enable_and_confirm();
    assert!(world
        .end(&id, Event::Done(Err(StoreError::Cancelled)))
        .is_empty());
    let card = world.card().expect("the card stays");
    assert!(!card.failed && !card.busy, "a cancel is no failure");
    assert!(world.argvs().is_empty());

    // Taken out of its lane before it started (another action holds the
    // lane): no end comes, and the card answers again.
    let mut world = without_flatpak();
    let other = Subject {
        origin: Origin::System,
        intent: Intent::Install(vec![name("vlc")]),
        planner: world.bench.app.planner.clone().unwrap(),
    };
    let plan = world.bench.plan();
    let review = world
        .bench
        .app
        .reviews
        .start_ready("VLC".into(), Level::Basic, other, plan);
    world
        .bench
        .send(Message::Action(ActionMsg::Confirm(review)));
    world.bench.send(Message::Action(ActionMsg::CloseReview));
    let id = world.enable_and_confirm();
    assert_eq!(world.bench.count(), 2);
    assert!(world.card().unwrap().busy);
    world.bench.send(Message::Action(ActionMsg::Cancel(id)));
    let card = world.card().expect("the card stays");
    assert!(!card.failed && !card.busy, "unqueued");
}

/// The install found a bigger plan at the last moment (the
/// system was behind: the helper's fresh lists hold its updates too). The
/// card does not say it failed: the new plan's review opens at once, as
/// « Voir le nouveau plan » would open it, and its confirm is followed by
/// the card again. Fails on « Flatpak n’a pas pu être installé », on no
/// review, or on a confirm the card does not follow.
#[test]
fn a_changed_plan_opens_the_new_review_instead_of_a_failure() {
    let mut world = without_flatpak();
    let id = world.enable_and_confirm();
    let bigger = crate::backend::sim::fixtures::install_with_updates_plan(
        &world.bench.backend,
        &["flatpak", "ostree", "bubblewrap", "xdg-dbus-proxy"],
        32,
        1_000,
    );
    let ended = world.end(
        &id,
        Event::Done(Err(StoreError::PlanChanged(Box::new(bigger.clone())))),
    );
    assert!(ended.is_empty(), "{ended:?}");
    let card = world.card().expect("the card stays");
    assert!(!card.failed && !card.busy, "no failure is said");
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Idle);
    let open = world
        .bench
        .app
        .reviews
        .open()
        .expect("the new plan's review");
    let crate::ui::review::Plan::Done(result) = open.plan() else {
        panic!("the plan is made already: {:?}", open.plan());
    };
    let shown = result.as_ref().as_ref().expect("a plan");
    assert!(shown.same_plan(&bigger), "the bigger plan is the one shown");
    assert_eq!(
        open.asked(),
        (Enabler::Flatpak.intent(), Origin::Enabler(Enabler::Flatpak))
    );
    // Its confirm queues the new plan, and the card follows it.
    let review = open.id();
    world
        .bench
        .send(Message::Action(ActionMsg::Confirm(review)));
    let new_id = world
        .bench
        .app
        .flathub_ui
        .installing
        .clone()
        .expect("the card follows the new install");
    assert_ne!(new_id, id);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Installing);
    assert!(world.card().unwrap().busy);
}

/// (d) Flatpak installed and Flathub not added (here its file refused, for
/// everyone's add and the person's alike): the card says Flatpak is there
/// and Flathub is not, keeps nothing, and its button tries Flathub's part
/// alone: no second review, no second install. Fails on a card that goes,
/// an answer kept, or a retry that installs again.
#[test]
fn flatpak_installed_and_flathub_failed_offers_flathubs_part_alone() {
    let mut world = without_flatpak();
    world.bench.app.flathub_ui.accounts = crate::admin::tests::accounts(true);
    let id = world.enable_and_confirm();
    world.install_flatpak();
    let found = flathub_message(world.end(&id, Event::Done(Ok(Ended::default()))));
    let refused = FileRoot {
        root: std::path::PathBuf::from("/nonexistent/hyprnux-store-test-file-root"),
        owner: 0,
    };
    world.bench.app.flathub_ui.file_root = refused;
    let adding = world.bench.app.flathub(found);
    world.press(flathub_message(messages(adding)));
    let card = world.card().expect("the card stays");
    assert_eq!(card.variant, CardVariant::FlatpakInstalled);
    assert!(card.failed && !card.busy);
    assert_eq!(world.answer(), None);
    assert_eq!(world.ran(&for_everyone()), 0, "the file is checked first");
    assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 0);

    // The try again: Flathub's part, no review, no second install.
    world.bench.app.flathub_ui.file_root = world.file_root.clone();
    world.flathub_written(true);
    let adding = world.bench.app.flathub(FlathubMsg::Add);
    assert!(world.bench.app.reviews.open().is_none());
    assert_eq!(world.bench.count(), 1);
    assert_eq!(world.ran(&for_everyone()), 1);
    assert_eq!(world.ran(&FlatpakArgv::AddFlathub), 1);
    world.press(flathub_message(messages(adding)));
    assert_eq!(world.answer(), Some(Answer::Added));
    assert_eq!(world.card(), None);
}

/// (d) The install ended and Flatpak is still not found: the card says
/// Flathub is not added, and its button detects again (no review, no
/// install). Fails on a card that claims Flatpak's source, or a press that
/// installs again.
#[test]
fn flatpak_not_found_after_its_install_is_said_and_detected_again_on_press() {
    let mut world = without_flatpak();
    let id = world.enable_and_confirm();
    // The fixture still says the program is missing.
    let found = flathub_message(world.end(&id, Event::Done(Ok(Ended::default()))));
    assert!(matches!(found, FlathubMsg::Detected(None)), "{found:?}");
    assert_eq!(world.press(found), 0);
    let card = world.card().expect("the card stays");
    assert_eq!(card.variant, CardVariant::FlatpakInstalled);
    assert!(card.failed && !card.busy);
    assert!(world.bench.app.flatpak_backend().is_none());
    assert_eq!(world.answer(), None);

    world.install_flatpak();
    let detecting = world.bench.app.flathub(FlathubMsg::Add);
    assert_eq!(world.bench.app.flathub_ui.stage, Stage::Detecting);
    assert!(world.bench.app.reviews.open().is_none());
    assert_eq!(world.bench.count(), 1);
    assert!(matches!(
        flathub_message(messages(detecting)),
        FlathubMsg::Detected(Some(_))
    ));
}

/// (e) Once Flathub is there for everyone and for the person, no card at
/// the next launch, and none on a system that has Flatpak with both. The
/// probe the window detects with is the sources' own. Fails on a card over
/// a system Flathub the person also has.
#[test]
fn the_card_is_hidden_once_flathub_is_there() {
    let world = launch(Setup {
        system: Some(SYSTEM_FLATHUB),
        ..Setup::with_remotes(REMOTES_FLATHUB)
    });
    assert_eq!(world.card(), None);
    assert_eq!(world.relaunch().app.flathub_card(), None);
    let probe: &FlatpakProbe = &world.probe;
    let detected = probe.detect().expect("Flatpak is there");
    assert!(matches!(
        detected.flathub(),
        FlathubState::User {
            also_system: true,
            ..
        }
    ));
}
